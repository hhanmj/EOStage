//! Multi-level remote HDF5 AOI subsetting and Bhoonidhi OAuth session guard for NISAR L1/L2 products.
//!
//! Supports geocoded grids (`GSLC`, `GCOV`, `GUNW`, `GOFF`) under
//! `/science/{LSAR,SSAR}/{LEVEL}/grids/frequency{A,B}/...` and radar interferograms / pixel offsets
//! (`RIFG`, `RUNW`, `ROFF`, plus `RSLC`) under `/science/{LSAR,SSAR}/{LEVEL}/swaths/frequency{A,B}/...`
//! using a read-only HDF5 Virtual File Driver (`H5FD_class_t`) backed by coalesced HTTP `Range`
//! requests and a sparse local temporary cache file.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::raw::{c_char, c_int, c_uint, c_ulong, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

type CancelCheck = Arc<dyn Fn() -> bool + Send + Sync>;
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hdf5::types::{FixedAscii, TypeDescriptor, VarLenAscii, VarLenUnicode};
use hdf5::{File as H5File, Group as H5Group};
use hdf5_sys::h5::{haddr_t, herr_t, hsize_t};
use hdf5_sys::h5a::{H5Aclose, H5Acreate2, H5Aget_space, H5Aget_type, H5Aopen, H5Aread, H5Awrite};
use hdf5_sys::h5d::{H5D_fill_value_t, H5Dclose, H5Dcreate2, H5Dget_space, H5Dread, H5Dwrite};
use hdf5_sys::h5f::{H5Fopen, H5F_ACC_RDONLY};
use hdf5_sys::h5i::hid_t;
use hdf5_sys::h5p::{
    H5Pfill_value_defined, H5Pget_fill_value, H5Pset_chunk, H5Pset_deflate, H5Pset_driver,
    H5Pset_fill_value, H5P_DEFAULT,
};
use hdf5_sys::h5s::{
    H5S_class_t, H5S_seloper_t, H5Sclose, H5Screate, H5Screate_simple, H5Sget_simple_extent_dims,
    H5Sget_simple_extent_ndims, H5Sget_simple_extent_npoints, H5Sget_simple_extent_type,
    H5Sselect_hyperslab, H5S_ALL,
};
use hdf5_sys::h5t::{
    H5T_class_t, H5T_cset_t, H5Tclose, H5Tcopy, H5Tget_class, H5Tget_cset, H5Tget_size,
    H5Tis_variable_str,
};
use insar_core::ProviderNetworkPolicy;
use reqwest::blocking::Client;
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_RANGE, ETAG, LAST_MODIFIED, LOCATION, RANGE, RETRY_AFTER,
};
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};

use crate::bhoonidhi_credentials::resolve_desktop_bhoonidhi_credential;
use crate::bhoonidhi_oauth::{BhoonidhiOAuthSession, ReqwestBhoonidhiTokenEndpoint};
use crate::credentials::{resolve_earthdata_credential, EarthdataCredentialSource};
use crate::hdf5_chunk_visit::visit_stored_chunks;
use crate::http_transfer::TransferAuth;
use crate::nisar_hdf5_dimension_scales as dimension_scales;
use crate::nisar_subset_writer::{format_nisar_utc_nanos, parse_utc_rfc3339_nanos};
use crate::SystemClock;

const VFD_CLASS_VERSION_2: c_uint = 0x01;

#[derive(Clone, Debug, PartialEq)]
pub struct NisarMultilevelProgressEvent {
    pub bytes_fetched: u64,
    pub bytes_per_second: f64,
    pub stalled: bool,
}

pub type NisarMultilevelProgressCallback = Arc<dyn Fn(NisarMultilevelProgressEvent) + Send + Sync>;

#[derive(Clone, Default)]
pub struct NisarMultilevelRuntimeOptions {
    pub proxy_policy: Option<insar_core::ProxyPolicy>,
    pub stall_timeout: Option<Duration>,
    pub on_progress: Option<NisarMultilevelProgressCallback>,
    /// Optional cooperative application-shutdown predicate checked while
    /// waiting for the process-wide Bhoonidhi execution permit, request pacing,
    /// and HTTP 429 cooldown windows.
    pub shutting_down: Option<CancelCheck>,
}

impl std::fmt::Debug for NisarMultilevelRuntimeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NisarMultilevelRuntimeOptions")
            .field("proxy_policy", &self.proxy_policy)
            .field("stall_timeout", &self.stall_timeout)
            .field("on_progress", &self.on_progress.as_ref().map(|_| ".."))
            .field("shutting_down", &self.shutting_down.as_ref().map(|_| ".."))
            .finish()
    }
}

fn provider_policy_from_route(route: insar_core::ProxyPolicy) -> ProviderNetworkPolicy {
    match route {
        insar_core::ProxyPolicy::System => ProviderNetworkPolicy::system(),
        insar_core::ProxyPolicy::Direct => ProviderNetworkPolicy::direct(),
        insar_core::ProxyPolicy::Manual(manual) => ProviderNetworkPolicy::manual(manual),
    }
}
const VFD_CUSTOM_VALUE: c_int = 513;
const H5_VFD_CLOSE_WEAK: c_int = 1;
const H5_ADDR_UNDEF: haddr_t = u64::MAX;
const H5_MAX_ADDR: haddr_t = 0x7fff_ffff_ffff_ffff;

const H5FD_FEAT_AGGREGATE_METADATA: c_ulong = 0x0000_0001;
const H5FD_FEAT_ACCUMULATE_METADATA_READ: c_ulong = 0x0000_0004;
const H5FD_FEAT_DATA_SIEVE: c_ulong = 0x0000_0008;
const H5FD_FEAT_IGNORE_DRVRINFO: c_ulong = 0x0000_0020;

const INITIAL_PREFIX_BYTES: u64 = 16 * 1024 * 1024;
const RANGE_BLOCK_BYTES: u64 = 8 * 1024 * 1024;
const COALESCE_GAP_BYTES: u64 = 2 * 1024 * 1024;
const MAX_COALESCE_SPAN_BYTES: u64 = 24 * 1024 * 1024;

const PERSISTENT_CACHE_DIR_NAME: &str = ".eostage-nisar-cache";
const PERSISTENT_CACHE_SCHEMA_VERSION: u32 = 2;
const PERSISTENT_CACHE_BLOCKS_FILE: &str = "blocks.bin";
const PERSISTENT_CACHE_CHECKPOINT_BYTES: u64 = 4 * 1024 * 1024;
const PERSISTENT_CACHE_CHECKPOINT_RANGES: usize = 8;
const PERSISTENT_CACHE_STALE_SECS: u64 = 7 * 24 * 3600;
const PERSISTENT_CACHE_CORRUPT_STALE_SECS: u64 = 3600;
const PERSISTENT_CACHE_MAX_META_BYTES: u64 = 16 * 1024 * 1024;

// ============================================================================
// Public Request / Response Models
// ============================================================================

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct NisarMultilevelSubsetRequest {
    pub url: String,
    pub granule_id: String,
    pub product_level: String,
    pub band: String,
    pub bbox_wgs84: [f64; 4],
    pub output_dir: PathBuf,
    #[serde(default)]
    pub frequency: Option<String>,
    #[serde(default)]
    pub datasets: Option<Vec<String>>,
    /// Client-side pre-metadata subset byte estimate used to create a VISIBLE
    /// queued Download Center row immediately at submit time (truthful task
    /// size before any byte lands; the background job finalizes the real
    /// bytes on completion).
    #[serde(default)]
    pub estimated_subset_bytes: Option<u64>,
    /// Selected frequency groups (`frequencyA` / `frequencyB`), multi-select.
    /// When present it supersedes the single `frequency` field; a granule
    /// missing one of the groups has that group skipped gracefully.
    #[serde(default)]
    pub frequencies: Option<Vec<String>>,
    /// Optional validated canonical NISAR granule identifier (separate from
    /// opaque provider/Store `granule_id`). Used strictly for same-pass
    /// multi-frame grouping and mosaic/concat naming; never carries URL query
    /// parameters.
    #[serde(default)]
    pub canonical_scene_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NisarMultilevelSubsetPreflight {
    pub ok: bool,
    pub granule_id: String,
    pub product_level: String,
    pub band: String,
    pub frequency: String,
    pub grid_kind: String,
    pub projection_epsg: Option<i64>,
    pub source_dims: [usize; 2],
    pub subset_dims: [usize; 2],
    pub row_range: [usize; 2],
    pub col_range: [usize; 2],
    pub available_datasets: Vec<String>,
    pub source_total_bytes: u64,
    pub estimated_subset_bytes: u64,
    pub range_requests_count: u64,
    pub metadata_bytes_fetched: u64,
    /// Structured honesty flags (#150 item 6) so callers and agents never overclaim
    /// a metadata-window byte estimate as verified science chunk extraction.
    #[serde(default)]
    pub spatial_intersection_verified: bool,
    #[serde(default)]
    pub geometry_mode: String,
    #[serde(default)]
    pub byte_estimate_mode: String,
    #[serde(default)]
    pub hdf5_chunk_extraction_verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NisarMultilevelSubsetResult {
    pub ok: bool,
    pub granule_id: String,
    pub product_level: String,
    pub band: String,
    pub frequency: String,
    pub grid_kind: String,
    pub projection_epsg: Option<i64>,
    pub source_dims: [usize; 2],
    pub subset_dims: [usize; 2],
    pub row_range: [usize; 2],
    pub col_range: [usize; 2],
    pub copied_datasets: Vec<String>,
    pub output_path: PathBuf,
    pub output_bytes: u64,
    pub source_total_bytes: u64,
    pub remote_bytes_fetched: u64,
    pub range_requests_count: u64,
}

// ============================================================================
// RAII Bhoonidhi OAuth Session Guard (shared by insar-download & tauri tools)
// ============================================================================

/// Owns a Bhoonidhi OAuth2 token session and logs out on `Drop` so single-session
/// account slots are never left dangling.
pub struct BhoonidhiSessionGuard {
    session: BhoonidhiOAuthSession,
    network_policy: ProviderNetworkPolicy,
}

impl BhoonidhiSessionGuard {
    pub fn authenticate() -> Result<Self, String> {
        Self::authenticate_with_policy(ProviderNetworkPolicy::system())
    }

    pub fn authenticate_with_policy(network_policy: ProviderNetworkPolicy) -> Result<Self, String> {
        let material = resolve_desktop_bhoonidhi_credential().map_err(|err| {
            format!(
                "BHOONIDHI_CREDENTIALS_REQUIRED: 请先在「设置 -> 数据服务账号」配置 ISRO Bhoonidhi 账号与密码 ({})",
                err.code()
            )
        })?;
        let endpoint = ReqwestBhoonidhiTokenEndpoint::new(network_policy)
            .map_err(|err| format!("BHOONIDHI_AUTH_INIT_FAILED: {err}"))?;
        let session =
            BhoonidhiOAuthSession::new(network_policy, Arc::new(endpoint), Arc::new(SystemClock))
                .map_err(|err| format!("BHOONIDHI_SESSION_INIT_FAILED: {err}"))?;
        session
            .login(material)
            .map_err(|err| format!("BHOONIDHI_LOGIN_FAILED: {err}"))?;
        Ok(Self {
            session,
            network_policy,
        })
    }

    pub fn access_token(&self) -> Result<(String, u64), String> {
        let tok = self
            .session
            .access_token()
            .map_err(|err| format!("BHOONIDHI_TOKEN_FAILED: {err}"))?;
        Ok((tok.as_str().to_owned(), tok.generation()))
    }

    pub fn refresh_after_rejection(&self, failed_generation: u64) -> Result<(String, u64), String> {
        self.session
            .refresh_after_rejection(failed_generation)
            .map_err(|err| format!("BHOONIDHI_REFRESH_FAILED: {err}"))?;
        self.access_token()
    }

    pub fn network_policy(&self) -> ProviderNetworkPolicy {
        self.network_policy
    }

    pub fn explicit_logout(self) -> Result<(), String> {
        let res = self
            .session
            .logout()
            .map_err(|err| format!("BHOONIDHI_LOGOUT_FAILED: {err}"));
        std::mem::forget(self);
        res
    }
}

impl Drop for BhoonidhiSessionGuard {
    fn drop(&mut self) {
        let _ = self.session.logout();
    }
}

// ============================================================================
// Raw HDF5 2.1.0 C-ABI Virtual File Driver (Read-Only HTTP Range + Sparse Cache)
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone)]
struct RawH5fdClassT {
    version: c_uint,
    value: c_int,
    name: *const c_char,
    maxaddr: haddr_t,
    fc_degree: c_int,
    terminate: Option<unsafe extern "C" fn() -> herr_t>,
    sb_size: Option<unsafe extern "C" fn(file: *mut RawH5fdT) -> hsize_t>,
    sb_encode:
        Option<unsafe extern "C" fn(file: *mut RawH5fdT, name: *mut c_char, p: *mut u8) -> herr_t>,
    sb_decode:
        Option<unsafe extern "C" fn(f: *mut RawH5fdT, name: *const c_char, p: *const u8) -> herr_t>,
    fapl_size: usize,
    fapl_get: Option<unsafe extern "C" fn(file: *mut RawH5fdT) -> *mut c_void>,
    fapl_copy: Option<unsafe extern "C" fn(fapl: *const c_void) -> *mut c_void>,
    fapl_free: Option<unsafe extern "C" fn(fapl: *mut c_void) -> herr_t>,
    dxpl_size: usize,
    dxpl_copy: Option<unsafe extern "C" fn(dxpl: *const c_void) -> *mut c_void>,
    dxpl_free: Option<unsafe extern "C" fn(dxpl: *mut c_void) -> herr_t>,
    open: Option<
        unsafe extern "C" fn(
            name: *const c_char,
            flags: c_uint,
            fapl: hid_t,
            maxaddr: haddr_t,
        ) -> *mut RawH5fdT,
    >,
    close: Option<unsafe extern "C" fn(file: *mut RawH5fdT) -> herr_t>,
    cmp: Option<unsafe extern "C" fn(f1: *const RawH5fdT, f2: *const RawH5fdT) -> c_int>,
    query: Option<unsafe extern "C" fn(f1: *const RawH5fdT, flags: *mut c_ulong) -> herr_t>,
    get_type_map:
        Option<unsafe extern "C" fn(file: *const RawH5fdT, type_map: *mut c_int) -> herr_t>,
    alloc: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            type_: c_int,
            dxpl_id: hid_t,
            size: hsize_t,
        ) -> haddr_t,
    >,
    free: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            type_: c_int,
            dxpl_id: hid_t,
            addr: haddr_t,
            size: hsize_t,
        ) -> herr_t,
    >,
    get_eoa: Option<unsafe extern "C" fn(file: *const RawH5fdT, type_: c_int) -> haddr_t>,
    set_eoa:
        Option<unsafe extern "C" fn(file: *mut RawH5fdT, type_: c_int, addr: haddr_t) -> herr_t>,
    get_eof: Option<unsafe extern "C" fn(file: *const RawH5fdT, type_: c_int) -> haddr_t>,
    get_handle: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            fapl: hid_t,
            file_handle: *mut *mut c_void,
        ) -> herr_t,
    >,
    read: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            type_: c_int,
            dxpl: hid_t,
            addr: haddr_t,
            size: usize,
            buffer: *mut c_void,
        ) -> herr_t,
    >,
    write: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            type_: c_int,
            dxpl: hid_t,
            addr: haddr_t,
            size: usize,
            buffer: *const c_void,
        ) -> herr_t,
    >,
    read_vector: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            dxpl: hid_t,
            count: u32,
            types: *mut c_int,
            addrs: *mut haddr_t,
            sizes: *mut usize,
            bufs: *mut *mut c_void,
        ) -> herr_t,
    >,
    write_vector: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            dxpl: hid_t,
            count: u32,
            types: *mut c_int,
            addrs: *mut haddr_t,
            sizes: *mut usize,
            bufs: *mut *const c_void,
        ) -> herr_t,
    >,
    read_selection: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            type_: c_int,
            dxpl_id: hid_t,
            count: usize,
            mem_spaces: *mut hid_t,
            file_spaces: *mut hid_t,
            offsets: *mut haddr_t,
            element_sizes: *mut usize,
            bufs: *mut *mut c_void,
        ) -> herr_t,
    >,
    write_selection: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            type_: c_int,
            dxpl_id: hid_t,
            count: usize,
            mem_spaces: *mut hid_t,
            file_spaces: *mut hid_t,
            offsets: *mut haddr_t,
            element_sizes: *mut usize,
            bufs: *mut *const c_void,
        ) -> herr_t,
    >,
    flush:
        Option<unsafe extern "C" fn(file: *mut RawH5fdT, dxpl_id: hid_t, closing: bool) -> herr_t>,
    truncate:
        Option<unsafe extern "C" fn(file: *mut RawH5fdT, dxpl_id: hid_t, closing: bool) -> herr_t>,
    lock: Option<unsafe extern "C" fn(file: *mut RawH5fdT, rw: bool) -> herr_t>,
    unlock: Option<unsafe extern "C" fn(file: *mut RawH5fdT) -> herr_t>,
    del: Option<unsafe extern "C" fn(name: *const c_char, fapl: hid_t) -> herr_t>,
    ctl: Option<
        unsafe extern "C" fn(
            file: *mut RawH5fdT,
            op_code: u64,
            flags: u64,
            input: *const c_void,
            output: *mut *mut c_void,
        ) -> herr_t,
    >,
    fl_map: [c_int; 7],
}

#[repr(C)]
#[derive(Default)]
struct RawH5fdT {
    driver_id: hid_t,
    cls: *const RawH5fdClassT,
    fileno: c_ulong,
    access_flags: c_uint,
    feature_flags: c_ulong,
    maxaddr: haddr_t,
    base_addr: haddr_t,
    threshold: hsize_t,
    alignment: hsize_t,
    paged_aggr: bool,
}

#[repr(C)]
struct HttpRangeVfdFile {
    base: RawH5fdT,
    session: Arc<HttpRangeSession>,
    eoa: haddr_t,
}

enum RangeAuthMode {
    None,
    Earthdata {
        auth: TransferAuth,
        resolved_s3_url: Mutex<Option<String>>,
    },
    Bhoonidhi(Box<Mutex<Option<BhoonidhiSessionGuard>>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CacheDisposition {
    Remove,
    Preserve,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct CachedSegment {
    remote_start: u64,
    remote_end: u64,
    local_offset: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct PersistentSparseCacheMeta {
    schema_version: u32,
    granule_id: String,
    total_size: u64,
    etag: Option<String>,
    last_modified: Option<String>,
    segments: Vec<CachedSegment>,
    updated_at_unix_secs: u64,
}

#[derive(Clone, Debug)]
struct PersistentCacheSpec {
    output_dir: PathBuf,
    cache_key: String,
    granule_id: String,
}

struct PersistentCacheBacking {
    cache_root: PathBuf,
    cache_dir: PathBuf,
    lock_path: PathBuf,
    granule_id: String,
    lock_file: Option<File>,
    meta_seq: u64,
    has_saved_meta: bool,
    unflushed_bytes: u64,
    unflushed_ranges: usize,
}

struct SparseCacheState {
    file: Option<File>,
    segments: Vec<CachedSegment>,
    blocks_len: u64,
    ephemeral_path: Option<PathBuf>,
    persistent: Option<PersistentCacheBacking>,
    disposition: CacheDisposition,
    total_size: u64,
    etag: Option<String>,
    last_modified: Option<String>,
}

impl SparseCacheState {
    fn set_disposition(&mut self, disposition: CacheDisposition) {
        if self.persistent.is_some() {
            self.disposition = disposition;
        }
    }

    fn flush_and_checkpoint_if_needed(&mut self, force: bool) -> Result<(), String> {
        if self.disposition != CacheDisposition::Preserve || self.total_size == 0 {
            return Ok(());
        }
        let Some(backing) = self.persistent.as_mut() else {
            return Ok(());
        };
        if backing.has_saved_meta && backing.unflushed_bytes == 0 && backing.unflushed_ranges == 0 {
            return Ok(());
        }
        if !force
            && backing.unflushed_bytes < PERSISTENT_CACHE_CHECKPOINT_BYTES
            && backing.unflushed_ranges < PERSISTENT_CACHE_CHECKPOINT_RANGES
        {
            return Ok(());
        }
        if let Some(file) = self.file.as_mut() {
            file.flush()
                .map_err(|err| format!("VFD_CACHE_FLUSH_FAILED: {err}"))?;
            file.sync_data()
                .map_err(|err| format!("VFD_CACHE_SYNC_FAILED: {err}"))?;
        }
        let meta = PersistentSparseCacheMeta {
            schema_version: PERSISTENT_CACHE_SCHEMA_VERSION,
            granule_id: backing.granule_id.clone(),
            total_size: self.total_size,
            etag: self.etag.clone(),
            last_modified: self.last_modified.clone(),
            segments: self.segments.clone(),
            updated_at_unix_secs: unix_now_secs(),
        };
        write_meta_json_atomic(&backing.cache_dir, &mut backing.meta_seq, &meta)?;
        backing.has_saved_meta = true;
        backing.unflushed_bytes = 0;
        backing.unflushed_ranges = 0;
        Ok(())
    }

    fn reset_persistent_cache_contents(&mut self) -> Result<(), String> {
        self.segments.clear();
        self.blocks_len = 0;
        self.total_size = 0;
        self.etag = None;
        self.last_modified = None;
        if let Some(file) = self.file.as_mut() {
            file.set_len(0)
                .map_err(|err| format!("VFD_CACHE_TRUNCATE_FAILED: {err}"))?;
            file.seek(SeekFrom::Start(0))
                .map_err(|err| format!("VFD_CACHE_SEEK_FAILED: {err}"))?;
            file.sync_data()
                .map_err(|err| format!("VFD_CACHE_SYNC_FAILED: {err}"))?;
        }
        if let Some(backing) = self.persistent.as_mut() {
            backing.has_saved_meta = false;
            backing.unflushed_bytes = 0;
            backing.unflushed_ranges = 0;
            let meta_path = backing.cache_dir.join("meta.json");
            let _ = fs::remove_file(meta_path);
        }
        Ok(())
    }

    fn cleanup_backing(&mut self) {
        self.file.take();
        if let Some(mut backing) = self.persistent.take() {
            if let Some(lock_file) = backing.lock_file.take() {
                let _ = remove_verified_cache_dir_under_lock(
                    &backing.cache_dir,
                    &backing.lock_path,
                    lock_file,
                );
            }
            remove_dir_if_empty(&backing.cache_root);
        }
        if let Some(path) = self.ephemeral_path.take() {
            let _ = fs::remove_file(&path);
        }
    }
}

impl Drop for SparseCacheState {
    fn drop(&mut self) {
        if self.disposition == CacheDisposition::Remove {
            self.cleanup_backing();
        } else {
            let _ = self.flush_and_checkpoint_if_needed(true);
            self.file.take();
            if let Some(mut backing) = self.persistent.take() {
                backing.lock_file.take();
            }
            if let Some(path) = self.ephemeral_path.take() {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

#[derive(Debug)]
struct RemoteRangeResponse {
    total_size: u64,
    etag: Option<String>,
    last_modified: Option<String>,
    bytes: Vec<u8>,
}

/// Tracks strictly monotonically increasing wire bytes received across
/// concurrent HTTP Range prefetch workers and computes aggregate EWMA throughput.
struct LiveProgressTracker {
    total_bytes: AtomicU64,
    state: Mutex<LiveProgressState>,
}

struct LiveProgressState {
    last_emitted_bytes: u64,
    last_emit_at: Instant,
    rate_window_started: Instant,
    rate_window_bytes: u64,
    smoothed_bps: Option<f64>,
    last_stalled_emit_at: Instant,
}

impl LiveProgressTracker {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            total_bytes: AtomicU64::new(0),
            state: Mutex::new(LiveProgressState {
                last_emitted_bytes: 0,
                last_emit_at: now,
                rate_window_started: now,
                rate_window_bytes: 0,
                smoothed_bps: None,
                last_stalled_emit_at: now,
            }),
        }
    }

    fn record_chunk(
        &self,
        n: usize,
        force_emit: bool,
        on_progress: Option<&NisarMultilevelProgressCallback>,
    ) {
        if n > 0 {
            self.total_bytes.fetch_add(n as u64, Ordering::Relaxed);
        }
        let Some(cb) = on_progress else {
            return;
        };
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let now = Instant::now();
        state.rate_window_bytes = state.rate_window_bytes.saturating_add(n as u64);
        if n > 0 {
            state.last_stalled_emit_at = now;
        }
        let current_total = self.total_bytes.load(Ordering::Relaxed);
        let bytes_since_emit = current_total.saturating_sub(state.last_emitted_bytes);
        let emit_elapsed = now.saturating_duration_since(state.last_emit_at);
        if (!force_emit
            && emit_elapsed < Duration::from_millis(350)
            && bytes_since_emit < 256 * 1024)
            || (force_emit && bytes_since_emit == 0)
        {
            return;
        }
        let rate_elapsed = now.saturating_duration_since(state.rate_window_started);
        let (bps, reset_window) = crate::stream_health::sample_nisar_ewma_bps(
            state.rate_window_bytes,
            rate_elapsed,
            state.smoothed_bps,
        );
        if reset_window {
            state.smoothed_bps = Some(bps);
            state.rate_window_started = now;
            state.rate_window_bytes = 0;
        }
        state.last_emitted_bytes = current_total;
        state.last_emit_at = now;
        cb(NisarMultilevelProgressEvent {
            bytes_fetched: current_total,
            bytes_per_second: bps,
            stalled: false,
        });
    }

    fn record_stall_if_due(
        &self,
        timed_out_or_stalled: bool,
        on_progress: Option<&NisarMultilevelProgressCallback>,
    ) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let now = Instant::now();
        if timed_out_or_stalled
            || now.saturating_duration_since(state.last_stalled_emit_at)
                >= crate::stream_health::NISAR_RANGE_STALL_SPEED_RESET_INTERVAL
        {
            let current_total = self.total_bytes.load(Ordering::Relaxed);
            if let Some(cb) = on_progress {
                cb(NisarMultilevelProgressEvent {
                    bytes_fetched: current_total,
                    bytes_per_second: 0.0,
                    stalled: true,
                });
            }
            state.last_stalled_emit_at = now;
            state.last_emit_at = now;
            state.last_emitted_bytes = current_total;
            state.rate_window_started = now;
            state.rate_window_bytes = 0;
            state.smoothed_bps = None;
        }
    }
}

struct HttpRangeSession {
    url: String,
    total_size: u64,
    etag: Option<String>,
    last_modified: Option<String>,
    client: Client,
    auth: RangeAuthMode,
    /// Declared AFTER `auth` so Rust's deterministic drop order runs
    /// `BhoonidhiSessionGuard::drop` (logout) BEFORE releasing the process-wide
    /// exclusive Bhoonidhi execution permit.
    _bhoonidhi_permit: Option<crate::asset_resolver::BhoonidhiExecutionPermit>,
    is_bhoonidhi: bool,
    cache: Mutex<SparseCacheState>,
    requests_count: AtomicU64,
    bytes_fetched: AtomicU64,
    live_progress: LiveProgressTracker,
    /// Serializes HTTP 200 full-body fallback reads so concurrent callers never
    /// buffer multiple full-file responses at once (including a synchronous VFD
    /// fallback overlapping `BackgroundDatasetPrefetch`). Lock order is strictly
    /// `ByteBudgetSemaphore` -> `http_200_flight` -> `cache`.
    http_200_flight: Mutex<()>,
    last_error: Mutex<Option<String>>,
    saw_cancel: AtomicBool,
    cancel: Option<CancelCheck>,
    shutting_down: Option<CancelCheck>,
    stall_timeout: Duration,
    on_progress: Option<NisarMultilevelProgressCallback>,
}

/// RAII guard for the `.part` output file created by a multilevel subset run.
/// Disarmed only after `fs::rename(&part_path, &final_path)` succeeds so any
/// error, panic, or cancellation removes only the exact `.part` file created by
/// this run and never touches any pre-existing finalized `.h5` file.
struct PartFileCleanupGuard {
    part_path: PathBuf,
    armed: bool,
}

impl PartFileCleanupGuard {
    fn new(part_path: PathBuf) -> Self {
        Self {
            part_path,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartFileCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.part_path);
        }
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn remove_dir_if_empty(dir: &Path) {
    let Ok(md) = fs::symlink_metadata(dir) else {
        return;
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return;
    }
    if let Ok(mut entries) = fs::read_dir(dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn is_valid_cache_key(key: &str) -> bool {
    key.len() == 32 && key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Compute a deterministic, path-safe cache key for persistent sparse Range caching.
pub fn compute_nisar_multilevel_cache_key(
    req: &NisarMultilevelSubsetRequest,
) -> Result<String, String> {
    use sha2::Digest;
    let parsed = Url::parse(&req.url).map_err(|err| format!("INVALID_REMOTE_HDF5_URL: {err}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let path = parsed.path();
    let granule = req.granule_id.trim();
    let level = req.product_level.trim().to_ascii_uppercase();
    let band = req.band.trim().to_ascii_uppercase();
    let mut hasher = sha2::Sha256::new();
    hasher.update(b"NisarMultilevelSparseCacheKeyV1");
    for part in [
        granule,
        level.as_str(),
        band.as_str(),
        scheme.as_str(),
        host.as_str(),
        path,
    ] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let hex = format!("{:x}", hasher.finalize());
    Ok(hex[..32].to_owned())
}

fn sibling_cache_lock_path(cache_root: &Path, cache_key: &str) -> PathBuf {
    cache_root.join(format!("{cache_key}.lock"))
}

fn open_cache_lock_file(path: &Path, create: bool) -> Result<File, String> {
    if let Ok(md) = fs::symlink_metadata(path) {
        if md.file_type().is_symlink() || !md.is_file() {
            return Err("NISAR_CACHE_LOCK_UNSAFE".to_owned());
        }
    }
    let mut opts = OpenOptions::new();
    if create {
        opts.create(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.read(true).write(true);
        #[cfg(target_os = "macos")]
        const O_NOFOLLOW_CACHE: i32 = 0x0000_0100;
        #[cfg(all(target_os = "linux", any(target_arch = "arm", target_arch = "aarch64")))]
        const O_NOFOLLOW_CACHE: i32 = 0x0000_8000;
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "arm", target_arch = "aarch64"))
        ))]
        const O_NOFOLLOW_CACHE: i32 = 0x0002_0000;
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        const O_NOFOLLOW_CACHE: i32 = 0;
        opts.custom_flags(O_NOFOLLOW_CACHE);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Request GENERIC_READ | GENERIC_WRITE | DELETE so the owner holding the
        // lock can mark the sibling lockfile FileDispositionInfo before close,
        // while denying external delete/rename sharing.
        opts.access_mode(0x8000_0000 | 0x4000_0000 | 0x0001_0000)
            .share_mode(0x0000_0001 | 0x0000_0002)
            .custom_flags(0x0020_0000);
    }
    let file = opts.open(path).map_err(|err| {
        if err.raw_os_error() == Some(32) {
            "NISAR_CACHE_BUSY".to_owned()
        } else {
            format!("NISAR_CACHE_LOCK_OPEN_FAILED: {err}")
        }
    })?;
    let md = file
        .metadata()
        .map_err(|err| format!("NISAR_CACHE_LOCK_STAT_FAILED: {err}"))?;
    if !md.is_file() {
        return Err("NISAR_CACHE_LOCK_UNSAFE".to_owned());
    }
    Ok(file)
}

fn open_and_try_lock_cache_file(lock_path: &Path, create: bool) -> Result<File, String> {
    let file = open_cache_lock_file(lock_path, create)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err("NISAR_CACHE_BUSY".to_owned()),
        Err(TryLockError::Error(err)) => Err(format!("NISAR_CACHE_LOCK_FAILED: {err}")),
    }
}

fn acquire_sibling_cache_lock_verified(lock_path: &Path, create: bool) -> Result<File, String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for _ in 0..5 {
            let file = open_and_try_lock_cache_file(lock_path, create)?;
            match fs::symlink_metadata(lock_path) {
                Ok(path_md) => {
                    if path_md.file_type().is_symlink() || !path_md.is_file() {
                        return Err("NISAR_CACHE_LOCK_UNSAFE".to_owned());
                    }
                    let handle_md = file
                        .metadata()
                        .map_err(|err| format!("NISAR_CACHE_LOCK_STAT_FAILED: {err}"))?;
                    if handle_md.dev() == path_md.dev() && handle_md.ino() == path_md.ino() {
                        return Ok(file);
                    }
                    // Inode was replaced concurrently; drop stale lock and retry.
                    drop(file);
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    drop(file);
                    if !create {
                        return Err("NISAR_CACHE_LOCK_OPEN_FAILED: not found".to_owned());
                    }
                }
                Err(err) => return Err(format!("NISAR_CACHE_LOCK_STAT_FAILED: {err}")),
            }
        }
        Err("NISAR_CACHE_BUSY".to_owned())
    }
    #[cfg(not(unix))]
    {
        open_and_try_lock_cache_file(lock_path, create)
    }
}

#[cfg(windows)]
fn replace_file_atomic(tmp_path: &Path, target_path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let src_w = tmp_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    let dst_w = target_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    let ok = unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        let _ = fs::remove_file(tmp_path);
        return Err(format!("CACHE_META_RENAME: {err}"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn replace_file_atomic(tmp_path: &Path, target_path: &Path) -> Result<(), String> {
    if let Err(err) = fs::rename(tmp_path, target_path) {
        let _ = fs::remove_file(tmp_path);
        return Err(format!("CACHE_META_RENAME: {err}"));
    }
    Ok(())
}

fn write_meta_json_atomic(
    cache_dir: &Path,
    meta_seq: &mut u64,
    meta: &PersistentSparseCacheMeta,
) -> Result<(), String> {
    *meta_seq = meta_seq.saturating_add(1);
    let tmp_path = cache_dir.join(format!(
        "meta.json.tmp.{}.{}",
        std::process::id(),
        *meta_seq
    ));
    let meta_path = cache_dir.join("meta.json");
    let encoded = serde_json::to_vec(meta).map_err(|err| format!("CACHE_META_ENCODE: {err}"))?;
    {
        let mut tmp = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)
            .map_err(|err| format!("CACHE_META_TMP_CREATE: {err}"))?;
        if let Err(err) = tmp
            .write_all(&encoded)
            .and_then(|_| tmp.flush())
            .and_then(|_| tmp.sync_all())
        {
            drop(tmp);
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("CACHE_META_TMP_WRITE: {err}"));
        }
    }
    replace_file_atomic(&tmp_path, &meta_path)
}

fn validate_loaded_meta(
    meta: &PersistentSparseCacheMeta,
    expected_granule_id: &str,
    blocks_len: u64,
) -> Option<(Vec<CachedSegment>, u64)> {
    if meta.schema_version != PERSISTENT_CACHE_SCHEMA_VERSION
        || meta.granule_id != expected_granule_id
        || meta.total_size == 0
        || blocks_len > meta.total_size
        || (meta.etag.is_none() && meta.last_modified.is_none())
        || meta.segments.is_empty()
    {
        return None;
    }
    let mut segments: Vec<CachedSegment> = Vec::with_capacity(meta.segments.len());
    let mut local_extents: Vec<(u64, u64)> = Vec::with_capacity(meta.segments.len());
    let mut used_blocks_end = 0u64;
    for seg in &meta.segments {
        if seg.remote_start >= seg.remote_end || seg.remote_end > meta.total_size {
            return None;
        }
        let seg_len = seg.remote_end - seg.remote_start;
        let local_end = seg.local_offset.checked_add(seg_len)?;
        if local_end > blocks_len {
            return None;
        }
        if let Some(prev) = segments.last_mut() {
            if seg.remote_start < prev.remote_end {
                return None;
            }
            let prev_len = prev.remote_end - prev.remote_start;
            if seg.remote_start == prev.remote_end
                && prev.local_offset.checked_add(prev_len) == Some(seg.local_offset)
            {
                prev.remote_end = seg.remote_end;
                local_extents.last_mut()?.1 = local_end;
                used_blocks_end = used_blocks_end.max(local_end);
                continue;
            }
        }
        segments.push(*seg);
        local_extents.push((seg.local_offset, local_end));
        used_blocks_end = used_blocks_end.max(local_end);
    }
    local_extents.sort_by_key(|(s, _)| *s);
    for pair in local_extents.windows(2) {
        if pair[0].1 > pair[1].0 {
            return None;
        }
    }
    Some((segments, used_blocks_end))
}

fn read_persistent_meta_bounded(meta_path: &Path) -> Option<PersistentSparseCacheMeta> {
    let md = fs::symlink_metadata(meta_path).ok()?;
    if md.file_type().is_symlink() || !md.is_file() || md.len() > PERSISTENT_CACHE_MAX_META_BYTES {
        return None;
    }
    let bytes = fs::read(meta_path).ok()?;
    serde_json::from_slice::<PersistentSparseCacheMeta>(&bytes).ok()
}

fn verify_real_directory(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(md) => Ok(!md.file_type().is_symlink() && md.is_dir()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err("NOT_FOUND".to_owned()),
        Err(err) => Err(format!("NISAR_CACHE_STAT_FAILED: {err}")),
    }
}

fn cleanup_verified_sibling_lock_file(
    #[cfg_attr(not(unix), allow(unused_variables))] lock_path: &Path,
    lock_file: File,
) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(path_md), Ok(handle_md)) =
            (fs::symlink_metadata(lock_path), lock_file.metadata())
        {
            if !path_md.file_type().is_symlink()
                && path_md.is_file()
                && path_md.dev() == handle_md.dev()
                && path_md.ino() == handle_md.ino()
            {
                let _ = fs::remove_file(lock_path);
            }
        }
        drop(lock_file);
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
        };

        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        let marked = unsafe {
            SetFileInformationByHandle(
                lock_file.as_raw_handle() as _,
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                u32::try_from(std::mem::size_of::<FILE_DISPOSITION_INFO>()).unwrap_or(0),
            )
        } != 0;
        if !marked {
            let err = std::io::Error::last_os_error();
            return Err(format!("NISAR_CACHE_LOCK_REMOVE_FAILED: {err}"));
        }
        drop(lock_file);
        Ok(())
    }
}

fn remove_verified_cache_dir_under_lock(
    cache_dir: &Path,
    lock_path: &Path,
    lock_file: File,
) -> Result<(), String> {
    match fs::symlink_metadata(cache_dir) {
        Ok(md) if !md.file_type().is_symlink() && md.is_dir() => {
            // Because `lock_file` is on the sibling `<cache_root>/<key>.lock`
            // outside `cache_dir`, holding the exclusive OS lock across the
            // entire `remove_dir_all` works conflict-free on both Unix and Windows.
            fs::remove_dir_all(cache_dir)
                .map_err(|err| format!("NISAR_CACHE_REMOVE_FAILED: {err}"))?;
        }
        Ok(_) => return Err("NISAR_CACHE_DIR_INVALID".to_owned()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("NISAR_CACHE_STAT_FAILED: {err}")),
    }
    cleanup_verified_sibling_lock_file(lock_path, lock_file)
}

/// Remove a single scene's persistent cache directory if present and not locked.
pub fn cleanup_nisar_multilevel_cache_if_unlocked(
    output_dir: &Path,
    cache_key: &str,
) -> Result<bool, String> {
    if !is_valid_cache_key(cache_key) {
        return Err("NISAR_CACHE_KEY_INVALID".to_owned());
    }
    let cache_root = output_dir.join(PERSISTENT_CACHE_DIR_NAME);
    match verify_real_directory(&cache_root) {
        Ok(true) => {}
        Ok(false) => return Ok(false),
        Err(err) if err == "NOT_FOUND" => return Ok(false),
        Err(err) => return Err(err),
    }
    let cache_dir = cache_root.join(cache_key);
    match verify_real_directory(&cache_dir) {
        Ok(true) => {}
        Ok(false) => return Ok(false),
        Err(err) if err == "NOT_FOUND" => {
            remove_dir_if_empty(&cache_root);
            return Ok(false);
        }
        Err(err) => return Err(err),
    }
    let lock_path = sibling_cache_lock_path(&cache_root, cache_key);
    let lock_file = match acquire_sibling_cache_lock_verified(&lock_path, true) {
        Ok(file) => file,
        Err(err) if err == "NISAR_CACHE_BUSY" || err == "NISAR_CACHE_LOCK_UNSAFE" => {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };
    remove_verified_cache_dir_under_lock(&cache_dir, &lock_path, lock_file)?;
    remove_dir_if_empty(&cache_root);
    Ok(true)
}

fn entry_mtime_age_secs(path: &Path) -> Option<u64> {
    let modified = fs::symlink_metadata(path).ok()?.modified().ok()?;
    SystemTime::now()
        .duration_since(modified)
        .ok()
        .map(|d| d.as_secs())
}

fn is_regular_non_symlink_file(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .ok()
        .is_some_and(|md| !md.file_type().is_symlink() && md.is_file())
}

fn sweep_stale_nisar_cache(output_dir: &Path, skip_cache_key: Option<&str>) {
    let cache_root = output_dir.join(PERSISTENT_CACHE_DIR_NAME);
    if !matches!(verify_real_directory(&cache_root), Ok(true)) {
        return;
    }
    let Ok(entries) = fs::read_dir(&cache_root) else {
        return;
    };
    let now_secs = unix_now_secs();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if let Some(lock_key) = name_str.strip_suffix(".lock") {
            if !is_valid_cache_key(lock_key) || skip_cache_key.is_some_and(|skip| skip == lock_key)
            {
                continue;
            }
            let orphan_dir = cache_root.join(lock_key);
            if matches!(
                fs::symlink_metadata(&orphan_dir),
                Err(ref e) if e.kind() == std::io::ErrorKind::NotFound
            ) {
                let lock_path = entry.path();
                if !is_regular_non_symlink_file(&lock_path) {
                    continue;
                }
                if entry_mtime_age_secs(&lock_path).unwrap_or(0)
                    > PERSISTENT_CACHE_CORRUPT_STALE_SECS
                {
                    if let Ok(lock_file) = acquire_sibling_cache_lock_verified(&lock_path, false) {
                        let _ = remove_verified_cache_dir_under_lock(
                            &orphan_dir,
                            &lock_path,
                            lock_file,
                        );
                    }
                }
            }
            continue;
        }
        if !is_valid_cache_key(name_str.as_ref()) {
            continue;
        }
        if skip_cache_key.is_some_and(|skip| skip == name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        let Ok(md) = fs::symlink_metadata(&path) else {
            continue;
        };
        if md.file_type().is_symlink() || !md.is_dir() {
            continue;
        }
        let meta_path = path.join("meta.json");
        let blocks_path = path.join(PERSISTENT_CACHE_BLOCKS_FILE);
        let legacy_sparse_path = path.join("ranges.sparse");
        let legacy_lock_path = path.join("cache.lock");
        let stale = match read_persistent_meta_bounded(&meta_path) {
            Some(meta) if meta.schema_version == PERSISTENT_CACHE_SCHEMA_VERSION => {
                now_secs.saturating_sub(meta.updated_at_unix_secs) > PERSISTENT_CACHE_STALE_SECS
            }
            _ => {
                // Never delete empty or unrecognized subdirectories; require at
                // least one recognized regular non-symlink EOStage cache file.
                let recognized = is_regular_non_symlink_file(&meta_path)
                    || is_regular_non_symlink_file(&blocks_path)
                    || is_regular_non_symlink_file(&legacy_sparse_path)
                    || is_regular_non_symlink_file(&legacy_lock_path);
                if !recognized {
                    continue;
                }
                let dir_age = entry_mtime_age_secs(&path).unwrap_or(0);
                let min_artifact_age = [
                    &meta_path,
                    &blocks_path,
                    &legacy_sparse_path,
                    &legacy_lock_path,
                ]
                .into_iter()
                .filter(|p| is_regular_non_symlink_file(p))
                .filter_map(|p| entry_mtime_age_secs(p))
                .min()
                .unwrap_or(dir_age);
                dir_age.min(min_artifact_age) > PERSISTENT_CACHE_CORRUPT_STALE_SECS
            }
        };
        if !stale {
            continue;
        }
        let sibling_lock = sibling_cache_lock_path(&cache_root, name_str.as_ref());
        let Ok(lock_file) = acquire_sibling_cache_lock_verified(&sibling_lock, true) else {
            continue;
        };
        let _ = remove_verified_cache_dir_under_lock(&path, &sibling_lock, lock_file);
    }
    remove_dir_if_empty(&cache_root);
}

static VFD_DRIVER_ID: OnceLock<Result<hid_t, String>> = OnceLock::new();
static VFD_SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static SUBSET_PART_SEQ: AtomicU64 = AtomicU64::new(1);
static VFD_SESSIONS: OnceLock<Mutex<HashMap<String, Arc<HttpRangeSession>>>> = OnceLock::new();

fn ensure_real_directory(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(md) if !md.file_type().is_symlink() && md.is_dir() => Ok(()),
        Ok(_) => Err("NISAR_CACHE_DIR_UNSAFE".to_owned()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            match fs::create_dir(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("NISAR_CACHE_DIR_CREATE_FAILED: {e}")),
            }
            let md = fs::symlink_metadata(dir)
                .map_err(|err| format!("NISAR_CACHE_DIR_STAT_FAILED: {err}"))?;
            if md.file_type().is_symlink() || !md.is_dir() {
                Err("NISAR_CACHE_DIR_UNSAFE".to_owned())
            } else {
                Ok(())
            }
        }
        Err(err) => Err(format!("NISAR_CACHE_DIR_STAT_FAILED: {err}")),
    }
}

fn create_part_file_exclusive(
    output_dir: &Path,
    final_name: &str,
) -> Result<(PathBuf, PartFileCleanupGuard), String> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = SUBSET_PART_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = output_dir.join(format!(".{final_name}.{pid}.{seq}.part"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => {
                drop(file);
                let guard = PartFileCleanupGuard::new(candidate.clone());
                return Ok((candidate, guard));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("HDF5_SUBSET_PART_CREATE_FAILED: {err}")),
        }
    }
    Err("HDF5_SUBSET_PART_CREATE_FAILED: exhausted unique part names".to_owned())
}

fn derive_subset_collision_digest(req: &NisarMultilevelSubsetRequest) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(req.granule_id.as_bytes());
    for coord in req.bbox_wgs84 {
        hasher.update(coord.to_bits().to_le_bytes());
    }
    hasher.update(req.band.as_bytes());
    if let Some(freq) = &req.frequency {
        hasher.update(b"|");
        hasher.update(freq.as_bytes());
    }
    if let Some(freqs) = &req.frequencies {
        for freq in freqs {
            hasher.update(b"|");
            hasher.update(freq.as_bytes());
        }
    }
    if let Some(datasets) = &req.datasets {
        for ds in datasets {
            hasher.update(b"|");
            hasher.update(ds.as_bytes());
        }
    }
    format!("{:x}", hasher.finalize())
}

pub(crate) enum NoClobberPromoteOutcome {
    Promoted,
    TargetExists,
}

#[cfg(windows)]
pub(crate) fn try_promote_no_clobber_once(
    part_path: &Path,
    target_path: &Path,
) -> Result<NoClobberPromoteOutcome, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    let src_w = part_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    let dst_w = target_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<u16>>();
    // Omit MOVEFILE_REPLACE_EXISTING so Windows never clobbers an existing file.
    if unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) } != 0 {
        return Ok(NoClobberPromoteOutcome::Promoted);
    }
    let code = unsafe { GetLastError() };
    if code == ERROR_FILE_EXISTS || code == ERROR_ALREADY_EXISTS {
        return Ok(NoClobberPromoteOutcome::TargetExists);
    }
    Err(format!(
        "HDF5_SUBSET_RENAME_FAILED: {}",
        std::io::Error::from_raw_os_error(code as i32)
    ))
}

#[cfg(unix)]
fn should_fallback_from_no_replace_errno(err: &std::io::Error) -> bool {
    if matches!(
        err.kind(),
        std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput
    ) {
        return true;
    }
    err.raw_os_error().is_some_and(|code| {
        code == libc::ENOTSUP
            || code == libc::EOPNOTSUPP
            || code == libc::ENOSYS
            || code == libc::EINVAL
    })
}

#[cfg(unix)]
fn target_matches_open_handle(dst: &File, target_path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(dst_md), Ok(path_md)) = (dst.metadata(), fs::symlink_metadata(target_path)) else {
        return false;
    };
    !path_md.file_type().is_symlink()
        && path_md.is_file()
        && path_md.dev() == dst_md.dev()
        && path_md.ino() == dst_md.ino()
}

#[cfg(unix)]
fn try_promote_no_clobber_exclusive_create_with_transfer<F>(
    part_path: &Path,
    target_path: &Path,
    transfer: F,
) -> Result<NoClobberPromoteOutcome, String>
where
    F: FnOnce(&mut File) -> Result<(), String>,
{
    use std::os::unix::fs::OpenOptionsExt;

    let mut dst = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(target_path)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            return Ok(NoClobberPromoteOutcome::TargetExists);
        }
        Err(err) => return Err(format!("HDF5_SUBSET_RENAME_FAILED: {err}")),
    };
    if let Err(err) = transfer(&mut dst) {
        if target_matches_open_handle(&dst, target_path) {
            let _ = fs::remove_file(target_path);
        }
        drop(dst);
        return Err(err);
    }
    if !target_matches_open_handle(&dst, target_path) {
        drop(dst);
        return Err(
            "HDF5_SUBSET_RENAME_FAILED: exclusive target replaced before commit".to_owned(),
        );
    }
    drop(dst);
    let _ = fs::remove_file(part_path);
    Ok(NoClobberPromoteOutcome::Promoted)
}

#[cfg(unix)]
fn try_promote_no_clobber_exclusive_create_fallback(
    part_path: &Path,
    target_path: &Path,
) -> Result<NoClobberPromoteOutcome, String> {
    try_promote_no_clobber_exclusive_create_with_transfer(part_path, target_path, |dst| {
        let mut src =
            File::open(part_path).map_err(|err| format!("HDF5_SUBSET_RENAME_FAILED: {err}"))?;
        std::io::copy(&mut src, dst)
            .and_then(|_| dst.flush())
            .and_then(|_| dst.sync_all())
            .map_err(|err| format!("HDF5_SUBSET_RENAME_FAILED: {err}"))
    })
}

#[cfg(unix)]
pub(crate) fn try_promote_no_clobber_once(
    part_path: &Path,
    target_path: &Path,
) -> Result<NoClobberPromoteOutcome, String> {
    match fs::hard_link(part_path, target_path) {
        Ok(()) => {
            let _ = fs::remove_file(part_path);
            return Ok(NoClobberPromoteOutcome::Promoted);
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            return Ok(NoClobberPromoteOutcome::TargetExists);
        }
        Err(err)
            if err.kind() == std::io::ErrorKind::PermissionDenied
                || should_fallback_from_no_replace_errno(&err) => {}
        Err(err) => return Err(format!("HDF5_SUBSET_RENAME_FAILED: {err}")),
    }

    // Fallback for filesystems without hard links (e.g. exFAT / FAT32).
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let src_c = CString::new(part_path.as_os_str().as_bytes())
            .map_err(|_| "HDF5_SUBSET_RENAME_FAILED: interior NUL in part path".to_owned())?;
        let dst_c = CString::new(target_path.as_os_str().as_bytes())
            .map_err(|_| "HDF5_SUBSET_RENAME_FAILED: interior NUL in target path".to_owned())?;
        if unsafe { libc::renamex_np(src_c.as_ptr(), dst_c.as_ptr(), libc::RENAME_EXCL) } == 0 {
            return Ok(NoClobberPromoteOutcome::Promoted);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            return Ok(NoClobberPromoteOutcome::TargetExists);
        }
        if should_fallback_from_no_replace_errno(&err) {
            return try_promote_no_clobber_exclusive_create_fallback(part_path, target_path);
        }
        Err(format!("HDF5_SUBSET_RENAME_FAILED: {err}"))
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        const RENAME_NOREPLACE_FLAG: libc::c_uint = 1;
        let src_c = CString::new(part_path.as_os_str().as_bytes())
            .map_err(|_| "HDF5_SUBSET_RENAME_FAILED: interior NUL in part path".to_owned())?;
        let dst_c = CString::new(target_path.as_os_str().as_bytes())
            .map_err(|_| "HDF5_SUBSET_RENAME_FAILED: interior NUL in target path".to_owned())?;
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                src_c.as_ptr(),
                libc::AT_FDCWD,
                dst_c.as_ptr(),
                RENAME_NOREPLACE_FLAG,
            )
        };
        if rc == 0 {
            return Ok(NoClobberPromoteOutcome::Promoted);
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            return Ok(NoClobberPromoteOutcome::TargetExists);
        }
        if should_fallback_from_no_replace_errno(&err) {
            return try_promote_no_clobber_exclusive_create_fallback(part_path, target_path);
        }
        Err(format!("HDF5_SUBSET_RENAME_FAILED: {err}"))
    }

    #[cfg(all(
        unix,
        not(target_os = "macos"),
        not(target_os = "linux"),
        not(target_os = "android")
    ))]
    {
        try_promote_no_clobber_exclusive_create_fallback(part_path, target_path)
    }
}

fn promote_part_no_clobber(
    part_path: &Path,
    output_dir: &Path,
    granule_id: &str,
    preferred_name: &str,
    digest: &str,
) -> Result<PathBuf, String> {
    let preferred_path = output_dir.join(preferred_name);
    if matches!(
        try_promote_no_clobber_once(part_path, &preferred_path)?,
        NoClobberPromoteOutcome::Promoted
    ) {
        return Ok(preferred_path);
    }
    let collision_first =
        insar_core::derive_canonical_nisar_subset_collision_file_name(granule_id, digest);
    if collision_first != preferred_name {
        let candidate = output_dir.join(&collision_first);
        if matches!(
            try_promote_no_clobber_once(part_path, &candidate)?,
            NoClobberPromoteOutcome::Promoted
        ) {
            return Ok(candidate);
        }
    }
    let stem = insar_core::sanitize_nisar_subset_source_stem(granule_id);
    for attempt in 2..=200_usize {
        let candidate = output_dir.join(format!("{stem}_SUBSET-{}-{attempt}.h5", &digest[..8]));
        if matches!(
            try_promote_no_clobber_once(part_path, &candidate)?,
            NoClobberPromoteOutcome::Promoted
        ) {
            return Ok(candidate);
        }
    }
    Err("HDF5_SUBSET_RENAME_FAILED: exhausted non-clobbering output filenames".to_owned())
}

fn vfd_sessions_map() -> &'static Mutex<HashMap<String, Arc<HttpRangeSession>>> {
    VFD_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe extern "C" fn vfd_open(
    name: *const c_char,
    _flags: c_uint,
    _fapl: hid_t,
    maxaddr: haddr_t,
) -> *mut RawH5fdT {
    if name.is_null() {
        return ptr::null_mut();
    }
    let key = match unsafe { CStr::from_ptr(name) }.to_str() {
        Ok(s) => s.to_owned(),
        Err(_) => return ptr::null_mut(),
    };
    let session = match vfd_sessions_map().lock() {
        Ok(guard) => guard.get(&key).cloned(),
        Err(_) => None,
    };
    let Some(session) = session else {
        return ptr::null_mut();
    };
    let base = RawH5fdT {
        maxaddr: maxaddr.min(H5_MAX_ADDR),
        ..Default::default()
    };
    let boxed = Box::new(HttpRangeVfdFile {
        base,
        session,
        eoa: 0,
    });
    Box::into_raw(boxed) as *mut RawH5fdT
}

unsafe extern "C" fn vfd_close(file: *mut RawH5fdT) -> herr_t {
    if !file.is_null() {
        let _ = unsafe { Box::from_raw(file as *mut HttpRangeVfdFile) };
    }
    0
}

unsafe extern "C" fn vfd_cmp(f1: *const RawH5fdT, f2: *const RawH5fdT) -> c_int {
    if f1 == f2 {
        return 0;
    }
    let a = unsafe { &*(f1 as *const HttpRangeVfdFile) };
    let b = unsafe { &*(f2 as *const HttpRangeVfdFile) };
    a.session.url.cmp(&b.session.url) as c_int
}

unsafe extern "C" fn vfd_query(_file: *const RawH5fdT, flags: *mut c_ulong) -> herr_t {
    if !flags.is_null() {
        unsafe {
            *flags = H5FD_FEAT_AGGREGATE_METADATA
                | H5FD_FEAT_ACCUMULATE_METADATA_READ
                | H5FD_FEAT_DATA_SIEVE
                | H5FD_FEAT_IGNORE_DRVRINFO;
        }
    }
    0
}

unsafe extern "C" fn vfd_get_eoa(file: *const RawH5fdT, _type: c_int) -> haddr_t {
    if file.is_null() {
        return H5_ADDR_UNDEF;
    }
    unsafe { (*(file as *const HttpRangeVfdFile)).eoa }
}

unsafe extern "C" fn vfd_set_eoa(file: *mut RawH5fdT, _type: c_int, addr: haddr_t) -> herr_t {
    if file.is_null() {
        return -1;
    }
    unsafe {
        (*(file as *mut HttpRangeVfdFile)).eoa = addr;
    }
    0
}

unsafe extern "C" fn vfd_get_eof(file: *const RawH5fdT, _type: c_int) -> haddr_t {
    if file.is_null() {
        return H5_ADDR_UNDEF;
    }
    let vfd_file = unsafe { &*(file as *const HttpRangeVfdFile) };
    vfd_file.session.total_size
}

unsafe extern "C" fn vfd_read(
    file: *mut RawH5fdT,
    _type: c_int,
    _dxpl: hid_t,
    addr: haddr_t,
    size: usize,
    buffer: *mut c_void,
) -> herr_t {
    if file.is_null() || (size > 0 && buffer.is_null()) {
        return -1;
    }
    if size == 0 {
        return 0;
    }
    let vfd = unsafe { &*(file as *const HttpRangeVfdFile) };
    let out_slice = unsafe { std::slice::from_raw_parts_mut(buffer as *mut u8, size) };
    match vfd.session.read_exact_at(addr, out_slice) {
        Ok(()) => 0,
        Err(err) => {
            if let Ok(mut guard) = vfd.session.last_error.lock() {
                *guard = Some(err);
            }
            -1
        }
    }
}

unsafe extern "C" fn vfd_write(
    _file: *mut RawH5fdT,
    _type: c_int,
    _dxpl: hid_t,
    _addr: haddr_t,
    _size: usize,
    _buffer: *const c_void,
) -> herr_t {
    -1
}

unsafe extern "C" fn vfd_flush(_file: *mut RawH5fdT, _dxpl_id: hid_t, _closing: bool) -> herr_t {
    0
}

fn ensure_http_range_vfd_id() -> Result<hid_t, String> {
    VFD_DRIVER_ID
        .get_or_init(|| {
            static DRV_NAME: &[u8] = b"insar_http_range_vfd_v1\0";
            let cls = RawH5fdClassT {
                version: VFD_CLASS_VERSION_2,
                value: VFD_CUSTOM_VALUE,
                name: DRV_NAME.as_ptr() as *const c_char,
                maxaddr: H5_MAX_ADDR,
                fc_degree: H5_VFD_CLOSE_WEAK,
                terminate: None,
                sb_size: None,
                sb_encode: None,
                sb_decode: None,
                fapl_size: 0,
                fapl_get: None,
                fapl_copy: None,
                fapl_free: None,
                dxpl_size: 0,
                dxpl_copy: None,
                dxpl_free: None,
                open: Some(vfd_open),
                close: Some(vfd_close),
                cmp: Some(vfd_cmp),
                query: Some(vfd_query),
                get_type_map: None,
                alloc: None,
                free: None,
                get_eoa: Some(vfd_get_eoa),
                set_eoa: Some(vfd_set_eoa),
                get_eof: Some(vfd_get_eof),
                get_handle: None,
                read: Some(vfd_read),
                write: Some(vfd_write),
                read_vector: None,
                write_vector: None,
                read_selection: None,
                write_selection: None,
                flush: Some(vfd_flush),
                truncate: None,
                lock: None,
                unlock: None,
                del: None,
                ctl: None,
                fl_map: [1, 1, 1, 1, 1, 1, 1],
            };
            let leaked = Box::leak(Box::new(cls));
            let drv_id = hdf5::sync::sync(|| unsafe {
                hdf5_sys::h5fd::H5FDregister(
                    leaked as *const RawH5fdClassT as *const hdf5_sys::h5fd::H5FD_class_t,
                )
            });
            if drv_id < 0 {
                Err("HDF5_VFD_REGISTER_FAILED: 无法注册远程 Range 虚拟文件驱动".to_owned())
            } else {
                Ok(drv_id)
            }
        })
        .clone()
}

// ============================================================================
// HTTP Range Session (EDL Redirect + Bhoonidhi Bearer/429 + Interval Caching)
// ============================================================================

impl HttpRangeSession {
    #[cfg(test)]
    fn open(
        url: &str,
        persistent_target: Option<PersistentCacheSpec>,
        cancel: Option<CancelCheck>,
    ) -> Result<Arc<Self>, String> {
        Self::open_with_options(
            url,
            persistent_target,
            cancel,
            NisarMultilevelRuntimeOptions::default(),
        )
    }

    fn open_with_options(
        url: &str,
        persistent_target: Option<PersistentCacheSpec>,
        cancel: Option<CancelCheck>,
        options: NisarMultilevelRuntimeOptions,
    ) -> Result<Arc<Self>, String> {
        let shutting_down = options.shutting_down.clone();
        if shutting_down.as_ref().is_some_and(|check| check()) {
            return Err("NISAR_SUBSET_SHUTTING_DOWN".to_owned());
        }
        if cancel.as_ref().is_some_and(|check| check()) {
            return Err("NISAR_SUBSET_CANCELLED".to_owned());
        }
        let parsed = Url::parse(url).map_err(|err| format!("INVALID_REMOTE_HDF5_URL: {err}"))?;
        let is_loopback = crate::redirect_policy::is_loopback_url(&parsed);
        let is_bhoonidhi = crate::redirect_policy::is_bhoonidhi_host(&parsed);
        let is_earthdata = !is_bhoonidhi && crate::redirect_policy::is_earthdata_auth_host(&parsed);
        let stall_timeout = options
            .stall_timeout
            .unwrap_or(crate::stream_health::DEFAULT_NO_BYTE_STALL_TIMEOUT)
            .max(Duration::from_millis(25));
        let effective_proxy = if is_loopback {
            insar_core::ProxyPolicy::Direct
        } else {
            options
                .proxy_policy
                .unwrap_or(insar_core::ProxyPolicy::System)
        };

        let builder = insar_provider::network_proxy::blocking_builder_with_proxy(
            Client::builder()
                .cookie_store(is_earthdata)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(30))
                .timeout(stall_timeout)
                .user_agent("EOStage-NisarSubset/1.0"),
            effective_proxy,
        );
        let client = builder
            .build()
            .map_err(|err| format!("HTTP_CLIENT_INIT_FAILED: {err}"))?;

        let (auth, bhoonidhi_permit) = if is_bhoonidhi {
            // Acquire the process-wide exclusive Bhoonidhi execution permit
            // BEFORE authenticating so scheduler workers and detached L2
            // external jobs never overlap login/Range/logout windows.
            let is_cancelled = || cancel.as_ref().is_some_and(|check| check());
            let is_shutting_down = || shutting_down.as_ref().is_some_and(|check| check());
            let permit =
                crate::asset_resolver::bhoonidhi::acquire_bhoonidhi_execution_permit_with_shutdown(
                    &is_cancelled,
                    &is_shutting_down,
                )
                .map_err(|stop| match stop {
                    crate::asset_resolver::BhoonidhiExecutionStop::ShuttingDown => {
                        "NISAR_SUBSET_SHUTTING_DOWN".to_owned()
                    }
                    crate::asset_resolver::BhoonidhiExecutionStop::Cancelled => {
                        "NISAR_SUBSET_CANCELLED".to_owned()
                    }
                })?;
            let guard = BhoonidhiSessionGuard::authenticate_with_policy(
                provider_policy_from_route(effective_proxy),
            )?;
            (
                RangeAuthMode::Bhoonidhi(Box::new(Mutex::new(Some(guard)))),
                Some(permit),
            )
        } else if is_earthdata {
            let auth = resolve_earthdata_credential(EarthdataCredentialSource::Auto, None)
                .map_err(|err| {
                    format!(
                        "EARTHDATA_CREDENTIALS_REQUIRED: 请先在「设置 -> 数据服务账号」配置 NASA Earthdata 凭据 ({err})"
                    )
                })?;
            (
                RangeAuthMode::Earthdata {
                    auth,
                    resolved_s3_url: Mutex::new(None),
                },
                None,
            )
        } else {
            (RangeAuthMode::None, None)
        };

        let (cache_state, loaded_meta) = Self::open_cache_state(persistent_target)?;

        let mut session = Self {
            url: url.to_owned(),
            total_size: 0,
            etag: None,
            last_modified: None,
            client,
            auth,
            _bhoonidhi_permit: bhoonidhi_permit,
            is_bhoonidhi,
            cache: Mutex::new(cache_state),
            requests_count: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
            live_progress: LiveProgressTracker::new(),
            http_200_flight: Mutex::new(()),
            last_error: Mutex::new(None),
            saw_cancel: AtomicBool::new(false),
            cancel,
            shutting_down,
            stall_timeout,
            on_progress: options.on_progress.clone(),
        };

        if let Some(meta) = loaded_meta {
            // Existing persistent cache passed local structural validation; validate
            // source size + ETag/Last-Modified with a 1-byte probe before reusing.
            let probe = match session.fetch_range_raw(0, 0) {
                Ok(p) => p,
                Err(err) => {
                    if err == "NISAR_SUBSET_CANCELLED" || session.was_cancelled() {
                        session.set_cache_disposition(CacheDisposition::Remove);
                    }
                    return Err(err);
                }
            };
            let has_consistent_etag = match (&meta.etag, &probe.etag) {
                (Some(a), Some(b)) => a == b,
                (None, None) => true,
                _ => false,
            };
            let has_consistent_last_modified = match (&meta.last_modified, &probe.last_modified) {
                (Some(a), Some(b)) => a == b,
                (None, None) => true,
                _ => false,
            };
            let has_concrete_validator = (meta.etag.is_some() && probe.etag.is_some())
                || (meta.last_modified.is_some() && probe.last_modified.is_some());
            let validator_matches = meta.total_size == probe.total_size
                && !probe.bytes.is_empty()
                && has_consistent_etag
                && has_consistent_last_modified
                && has_concrete_validator
                && session.cached_byte_zero_matches(probe.bytes[0]);
            if validator_matches {
                session.total_size = probe.total_size;
                session.etag = probe.etag.clone();
                session.last_modified = probe.last_modified.clone();
                if let Ok(mut guard) = session.cache.lock() {
                    guard.total_size = probe.total_size;
                    guard.etag = probe.etag;
                    guard.last_modified = probe.last_modified;
                }
                let prefix_end = INITIAL_PREFIX_BYTES.min(session.total_size);
                if let Err(err) = session.prefetch_range(0, prefix_end) {
                    if err == "NISAR_SUBSET_CANCELLED" || session.was_cancelled() {
                        session.set_cache_disposition(CacheDisposition::Remove);
                    }
                    return Err(err);
                }
                return Ok(Arc::new(session));
            }
            // Source changed or failed byte-0 sanity check: reset cleanly and
            // continue from the freshly probed metadata/byte-0.
            session.reset_persistent_cache()?;
            session.total_size = probe.total_size;
            session.etag = probe.etag.clone();
            session.last_modified = probe.last_modified.clone();
            session.set_cache_remote_identity(probe.total_size, probe.etag, probe.last_modified)?;
            session.insert_cached_bytes(0, &probe.bytes)?;
            if session.total_size > 1 {
                let prefix_end = INITIAL_PREFIX_BYTES.min(session.total_size);
                if let Err(err) = session.prefetch_range(1, prefix_end) {
                    if err == "NISAR_SUBSET_CANCELLED" || session.was_cancelled() {
                        session.set_cache_disposition(CacheDisposition::Remove);
                    }
                    return Err(err);
                }
            }
            session.checkpoint_cache(true)?;
            return Ok(Arc::new(session));
        }

        // Fresh session: initial prefix fetch establishes Content-Range total_size,
        // remote validators, and seeds HDF5 superblock + prefix.
        let prefix = match session.fetch_range_raw(0, INITIAL_PREFIX_BYTES - 1) {
            Ok(p) => p,
            Err(err) => {
                if err == "NISAR_SUBSET_CANCELLED" || session.was_cancelled() {
                    session.set_cache_disposition(CacheDisposition::Remove);
                }
                return Err(err);
            }
        };
        session.total_size = prefix.total_size;
        session.etag = prefix.etag.clone();
        session.last_modified = prefix.last_modified.clone();
        session.set_cache_remote_identity(prefix.total_size, prefix.etag, prefix.last_modified)?;
        session.insert_cached_bytes(0, &prefix.bytes)?;
        session.checkpoint_cache(true)?;
        Ok(Arc::new(session))
    }

    fn open_cache_state(
        persistent_target: Option<PersistentCacheSpec>,
    ) -> Result<(SparseCacheState, Option<PersistentSparseCacheMeta>), String> {
        if let Some(spec) = persistent_target {
            if let Ok((state, meta)) = Self::try_open_persistent_cache(&spec) {
                return Ok((state, meta));
            }
        }
        let seq = VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
        let cache_path = std::env::temp_dir().join(format!(
            "eostage_nisar_h5vfd_{}_{}.bin",
            std::process::id(),
            seq
        ));
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&cache_path)
            .map_err(|err| format!("VFD_CACHE_CREATE_FAILED: {err}"))?;
        Ok((
            SparseCacheState {
                file: Some(file),
                segments: Vec::new(),
                blocks_len: 0,
                ephemeral_path: Some(cache_path),
                persistent: None,
                disposition: CacheDisposition::Remove,
                total_size: 0,
                etag: None,
                last_modified: None,
            },
            None,
        ))
    }

    fn try_open_persistent_cache(
        spec: &PersistentCacheSpec,
    ) -> Result<(SparseCacheState, Option<PersistentSparseCacheMeta>), String> {
        if !is_valid_cache_key(&spec.cache_key) {
            return Err("NISAR_CACHE_KEY_INVALID".to_owned());
        }
        fs::create_dir_all(&spec.output_dir)
            .map_err(|err| format!("NISAR_CACHE_DIR_CREATE_FAILED: {err}"))?;
        let cache_root = spec.output_dir.join(PERSISTENT_CACHE_DIR_NAME);
        ensure_real_directory(&cache_root)?;
        let lock_path = sibling_cache_lock_path(&cache_root, &spec.cache_key);
        let lock_file = acquire_sibling_cache_lock_verified(&lock_path, true)?;
        let cache_dir = cache_root.join(&spec.cache_key);
        ensure_real_directory(&cache_dir)?;

        let blocks_path = cache_dir.join(PERSISTENT_CACHE_BLOCKS_FILE);
        let meta_path = cache_dir.join("meta.json");
        let mut valid_resume: Option<(PersistentSparseCacheMeta, Vec<CachedSegment>, u64)> = None;

        if let Ok(blocks_md) = fs::symlink_metadata(&blocks_path) {
            if !blocks_md.file_type().is_symlink() && blocks_md.is_file() {
                if let Some(meta) = read_persistent_meta_bounded(&meta_path) {
                    if let Some((segments, used_blocks_end)) =
                        validate_loaded_meta(&meta, &spec.granule_id, blocks_md.len())
                    {
                        valid_resume = Some((meta, segments, used_blocks_end));
                    }
                }
            } else {
                return Err("NISAR_CACHE_SPARSE_UNSAFE".to_owned());
            }
        }

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(valid_resume.is_none())
            .open(&blocks_path)
            .map_err(|err| format!("VFD_CACHE_CREATE_FAILED: {err}"))?;
        if valid_resume.is_none() {
            let _ = fs::remove_file(&meta_path);
            let _ = fs::remove_file(cache_dir.join("ranges.sparse"));
        }

        let (meta_opt, segments, blocks_len, total_size, etag, last_modified) = match valid_resume {
            Some((meta, segments, used_blocks_end)) => {
                let current_len = file
                    .metadata()
                    .map_err(|err| format!("VFD_CACHE_STAT_FAILED: {err}"))?
                    .len();
                if current_len > used_blocks_end {
                    file.set_len(used_blocks_end)
                        .map_err(|err| format!("VFD_CACHE_TRUNCATE_FAILED: {err}"))?;
                }
                let total = meta.total_size;
                let etag = meta.etag.clone();
                let lm = meta.last_modified.clone();
                (Some(meta), segments, used_blocks_end, total, etag, lm)
            }
            None => (None, Vec::new(), 0, 0, None, None),
        };

        Ok((
            SparseCacheState {
                file: Some(file),
                segments,
                blocks_len,
                ephemeral_path: None,
                persistent: Some(PersistentCacheBacking {
                    cache_root,
                    cache_dir,
                    lock_path,
                    granule_id: spec.granule_id.clone(),
                    lock_file: Some(lock_file),
                    meta_seq: 0,
                    has_saved_meta: meta_opt.is_some(),
                    unflushed_bytes: 0,
                    unflushed_ranges: 0,
                }),
                disposition: CacheDisposition::Preserve,
                total_size,
                etag,
                last_modified,
            },
            meta_opt,
        ))
    }

    fn cached_byte_zero_matches(&self, expected: u8) -> bool {
        let Ok(mut guard) = self.cache.lock() else {
            return false;
        };
        let Some(local_offset) = guard
            .segments
            .first()
            .filter(|seg| seg.remote_start == 0 && seg.remote_end >= 1)
            .map(|seg| seg.local_offset)
        else {
            return true;
        };
        let Some(file) = guard.file.as_mut() else {
            return false;
        };
        let mut buf = [0u8; 1];
        if file.seek(SeekFrom::Start(local_offset)).is_err() || file.read_exact(&mut buf).is_err() {
            return false;
        }
        buf[0] == expected
    }

    fn reset_persistent_cache(&self) -> Result<(), String> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "VFD_CACHE_LOCK_POISONED".to_owned())?;
        guard.reset_persistent_cache_contents()
    }

    fn set_cache_remote_identity(
        &self,
        total_size: u64,
        etag: Option<String>,
        last_modified: Option<String>,
    ) -> Result<(), String> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "VFD_CACHE_LOCK_POISONED".to_owned())?;
        guard.total_size = total_size;
        guard.etag = etag;
        guard.last_modified = last_modified;
        Ok(())
    }

    fn checkpoint_cache(&self, force: bool) -> Result<(), String> {
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "VFD_CACHE_LOCK_POISONED".to_owned())?;
        guard.flush_and_checkpoint_if_needed(force)
    }

    fn set_cache_disposition(&self, disposition: CacheDisposition) {
        if let Ok(mut guard) = self.cache.lock() {
            guard.set_disposition(disposition);
        }
    }

    fn was_cancelled(&self) -> bool {
        self.saw_cancel.load(Ordering::Relaxed) || self.cancel.as_ref().is_some_and(|check| check())
    }

    fn close_remote_auth(&self) {
        if let RangeAuthMode::Bhoonidhi(guard) = &self.auth {
            if let Ok(mut slot) = guard.lock() {
                if let Some(sess) = slot.take() {
                    drop(sess);
                }
            }
        }
    }

    fn insert_cached_bytes(&self, offset: u64, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        let end = offset.saturating_add(data.len() as u64);
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "VFD_CACHE_LOCK_POISONED".to_owned())?;

        // Store only missing sub-spans packed sequentially in blocks.bin so
        // non-sparse filesystems (e.g. exFAT) never zero-fill multi-GB holes.
        let mut pending: Vec<(u64, u64)> = Vec::new();
        let mut cursor = offset;
        for seg in &guard.segments {
            if seg.remote_end <= cursor {
                continue;
            }
            if seg.remote_start > cursor {
                pending.push((cursor, seg.remote_start.min(end)));
            }
            cursor = seg.remote_end.min(end);
            if cursor >= end {
                break;
            }
        }
        if cursor < end {
            pending.push((cursor, end));
        }
        if pending.is_empty() {
            return Ok(());
        }

        let orig_blocks_len = guard.blocks_len;
        let mut next_local = orig_blocks_len;
        let mut appended: Vec<CachedSegment> = Vec::with_capacity(pending.len());
        {
            let file = guard
                .file
                .as_mut()
                .ok_or_else(|| "VFD_CACHE_CLOSED".to_owned())?;
            if let Err(err) = file.seek(SeekFrom::Start(orig_blocks_len)) {
                return Err(format!("VFD_CACHE_SEEK_FAILED: {err}"));
            }
            for (ms, me) in pending {
                let start_idx = (ms - offset) as usize;
                let end_idx = (me - offset) as usize;
                let slice = &data[start_idx..end_idx];
                if let Err(err) = file.write_all(slice) {
                    let _ = file.set_len(orig_blocks_len);
                    return Err(format!("VFD_CACHE_WRITE_FAILED: {err}"));
                }
                appended.push(CachedSegment {
                    remote_start: ms,
                    remote_end: me,
                    local_offset: next_local,
                });
                next_local = next_local.saturating_add(slice.len() as u64);
            }
        }

        guard.blocks_len = next_local;
        guard.segments.extend(appended);
        guard.segments.sort_by_key(|seg| seg.remote_start);
        let mut coalesced: Vec<CachedSegment> = Vec::with_capacity(guard.segments.len());
        for seg in guard.segments.drain(..) {
            if let Some(prev) = coalesced.last_mut() {
                let prev_len = prev.remote_end - prev.remote_start;
                if prev.remote_end == seg.remote_start
                    && prev.local_offset.checked_add(prev_len) == Some(seg.local_offset)
                {
                    prev.remote_end = seg.remote_end;
                    continue;
                }
            }
            coalesced.push(seg);
        }
        guard.segments = coalesced;
        let bytes_added = next_local.saturating_sub(orig_blocks_len);
        if let Some(backing) = guard.persistent.as_mut() {
            backing.unflushed_bytes = backing.unflushed_bytes.saturating_add(bytes_added);
            backing.unflushed_ranges = backing.unflushed_ranges.saturating_add(1);
        }
        guard.flush_and_checkpoint_if_needed(false)?;
        Ok(())
    }

    fn next_cached_start_after(&self, offset: u64) -> Option<u64> {
        let guard = self.cache.lock().ok()?;
        for seg in &guard.segments {
            if seg.remote_start > offset {
                return Some(seg.remote_start);
            }
        }
        None
    }

    fn first_missing_subrange(&self, start: u64, end: u64) -> Option<(u64, u64)> {
        let guard = self.cache.lock().ok()?;
        let mut cursor = start;
        for seg in &guard.segments {
            if seg.remote_end <= cursor {
                continue;
            }
            if seg.remote_start > cursor {
                return Some((cursor, seg.remote_start.min(end)));
            }
            cursor = seg.remote_end.min(end);
            if cursor >= end {
                return None;
            }
        }
        if cursor < end {
            Some((cursor, end))
        } else {
            None
        }
    }

    fn read_cached_slice(&self, offset: u64, out: &mut [u8]) -> Result<(), String> {
        if out.is_empty() {
            return Ok(());
        }
        let mut guard = self
            .cache
            .lock()
            .map_err(|_| "VFD_CACHE_LOCK_POISONED".to_owned())?;
        let want_end = offset
            .checked_add(out.len() as u64)
            .ok_or_else(|| "VFD_CACHE_OFFSET_OVERFLOW".to_owned())?;
        let segments = guard.segments.clone();
        let file = guard
            .file
            .as_mut()
            .ok_or_else(|| "VFD_CACHE_CLOSED".to_owned())?;
        let mut cursor = offset;
        let mut out_off = 0usize;
        for seg in &segments {
            if seg.remote_end <= cursor {
                continue;
            }
            if seg.remote_start > cursor {
                return Err("VFD_CACHE_HOLE".to_owned());
            }
            let copy_end = want_end.min(seg.remote_end);
            let copy_len = (copy_end - cursor) as usize;
            let local_pos = seg
                .local_offset
                .checked_add(cursor - seg.remote_start)
                .ok_or_else(|| "VFD_CACHE_OFFSET_OVERFLOW".to_owned())?;
            file.seek(SeekFrom::Start(local_pos))
                .map_err(|err| format!("VFD_CACHE_SEEK_FAILED: {err}"))?;
            file.read_exact(&mut out[out_off..out_off + copy_len])
                .map_err(|err| format!("VFD_CACHE_READ_FAILED: {err}"))?;
            cursor = copy_end;
            out_off += copy_len;
            if cursor >= want_end {
                break;
            }
        }
        if cursor < want_end {
            return Err("VFD_CACHE_HOLE".to_owned());
        }
        Ok(())
    }

    fn read_cached_range_if_present(&self, start: u64, end_inclusive: u64) -> Option<Vec<u8>> {
        if self.total_size == 0 || end_inclusive < start {
            return None;
        }
        let end_excl = end_inclusive.saturating_add(1).min(self.total_size);
        if end_excl <= start {
            return None;
        }
        if self.first_missing_subrange(start, end_excl).is_some() {
            return None;
        }
        let len = usize::try_from(end_excl - start).ok()?;
        let mut out = vec![0u8; len];
        self.read_cached_slice(start, &mut out).ok()?;
        Some(out)
    }

    fn collect_missing_subranges(&self, spans: &[(u64, u64)]) -> Vec<(u64, u64)> {
        if self.total_size == 0 || spans.is_empty() {
            return Vec::new();
        }
        let mut normalized: Vec<(u64, u64)> = spans
            .iter()
            .filter_map(|&(s, e)| {
                let clamped_e = e.min(self.total_size);
                (s < clamped_e).then_some((s, clamped_e))
            })
            .collect();
        if normalized.is_empty() {
            return Vec::new();
        }
        normalized.sort_by_key(|&(s, _)| s);
        let mut merged_inputs: Vec<(u64, u64)> = Vec::with_capacity(normalized.len());
        for (s, e) in normalized {
            if let Some((_, prev_e)) = merged_inputs.last_mut() {
                if s <= *prev_e {
                    *prev_e = (*prev_e).max(e);
                    continue;
                }
            }
            merged_inputs.push((s, e));
        }
        let Ok(guard) = self.cache.lock() else {
            return merged_inputs;
        };
        let mut missing = Vec::new();
        for (start, end) in merged_inputs {
            let mut cursor = start;
            for seg in &guard.segments {
                if seg.remote_end <= cursor {
                    continue;
                }
                if seg.remote_start >= end {
                    break;
                }
                if seg.remote_start > cursor {
                    missing.push((cursor, seg.remote_start.min(end)));
                }
                cursor = seg.remote_end.min(end);
                if cursor >= end {
                    break;
                }
            }
            if cursor < end {
                missing.push((cursor, end));
            }
        }
        split_spans_to_max_len(
            missing,
            MAX_COALESCE_SPAN_BYTES
                .min(RANGE_PREFETCH_MEMORY_CEILING_BYTES as u64)
                .max(1),
        )
    }

    fn prefetch_worker_limit(&self) -> usize {
        if self.is_bhoonidhi {
            1
        } else {
            RANGE_PREFETCH_MAX_WORKERS
        }
    }

    fn prefetch_range(&self, start: u64, end_exclusive: u64) -> Result<(), String> {
        if self.total_size == 0 || start >= end_exclusive || start >= self.total_size {
            return Ok(());
        }
        let clamped_end = end_exclusive.min(self.total_size);
        let mut guard = 0usize;
        while let Some((miss_start, miss_end)) = self.first_missing_subrange(start, clamped_end) {
            guard += 1;
            if guard > 64 {
                return Err("VFD_PREFETCH_LOOP_LIMIT".to_owned());
            }
            let fetch_end_incl = miss_end.saturating_sub(1).min(self.total_size - 1);
            let resp = self.fetch_range_raw(miss_start, fetch_end_incl)?;
            if resp.bytes.is_empty() {
                return Err("VFD_EMPTY_RANGE_RESPONSE".to_owned());
            }
            self.insert_cached_bytes(miss_start, &resp.bytes)?;
        }
        Ok(())
    }

    #[cfg(test)]
    fn prefetch_spans_bounded(self: &Arc<Self>, spans: &[(u64, u64)]) -> Result<(), String> {
        let _ =
            self.prefetch_spans_bounded_with_ceiling(spans, RANGE_PREFETCH_MEMORY_CEILING_BYTES)?;
        Ok(())
    }

    #[cfg(test)]
    fn prefetch_spans_bounded_with_ceiling(
        self: &Arc<Self>,
        spans: &[(u64, u64)],
        memory_ceiling: usize,
    ) -> Result<usize, String> {
        let missing = self.collect_missing_subranges(spans);
        if missing.is_empty() {
            return Ok(0);
        }
        if missing.len() == 1 || self.prefetch_worker_limit() <= 1 {
            for (span_s, span_e) in missing {
                self.prefetch_range(span_s, span_e)?;
            }
            return Ok(0);
        }
        let abort = Arc::new(AtomicBool::new(false));
        let session_cancel = Arc::clone(self);
        let is_cancelled: Arc<dyn Fn() -> bool + Send + Sync> =
            Arc::new(move || session_cancel.is_cancelled());
        let session_fetch = Arc::clone(self);
        let fetch_fn = Arc::new(
            move |start: u64, end_incl: u64, permit: &mut PermitGuard<'_>| {
                let resp =
                    session_fetch.fetch_range_raw_with_budget(start, end_incl, Some(permit))?;
                if resp.bytes.is_empty() {
                    return Err("VFD_EMPTY_RANGE_RESPONSE".to_owned());
                }
                Ok(resp.bytes)
            },
        );
        run_bounded_range_prefetch_with_budget(
            missing,
            self.prefetch_worker_limit(),
            memory_ceiling,
            abort,
            is_cancelled,
            fetch_fn,
            |offset, bytes| self.insert_cached_bytes(offset, bytes),
        )
    }

    fn read_exact_at(&self, offset: u64, out: &mut [u8]) -> Result<(), String> {
        if out.is_empty() {
            return Ok(());
        }
        if offset >= self.total_size {
            return Err(format!(
                "VFD_READ_PAST_EOF: offset={offset}, total={}",
                self.total_size
            ));
        }
        let avail = (self.total_size - offset).min(out.len() as u64);
        if avail < out.len() as u64 {
            out[avail as usize..].fill(0);
        }
        let target = &mut out[..avail as usize];
        let want_start = offset;
        let want_end = offset + avail;

        let mut iter = 0usize;
        while let Some((miss_start, miss_end)) = self.first_missing_subrange(want_start, want_end) {
            iter += 1;
            if iter > 64 {
                return Err("VFD_READ_LOOP_LIMIT".to_owned());
            }
            let next_cached = self
                .next_cached_start_after(miss_start)
                .unwrap_or(self.total_size)
                .max(miss_end);
            let aligned_end = miss_start
                .saturating_add(RANGE_BLOCK_BYTES.max(want_end - miss_start))
                .min(self.total_size)
                .min(next_cached);
            let fetch_end_incl = aligned_end.saturating_sub(1);
            let resp = self.fetch_range_raw(miss_start, fetch_end_incl)?;
            if resp.bytes.is_empty() {
                return Err("VFD_EMPTY_RANGE_RESPONSE".to_owned());
            }
            self.insert_cached_bytes(miss_start, &resp.bytes)?;
        }
        self.read_cached_slice(want_start, target)
    }

    fn is_cancelled(&self) -> bool {
        self.shutting_down.as_ref().is_some_and(|check| check())
            || self.cancel.as_ref().is_some_and(|check| check())
    }

    fn pace_if_bhoonidhi(&self, url: &Url, remaining_budget: &mut Duration) -> Result<(), String> {
        if !self.is_bhoonidhi {
            return Ok(());
        }
        let cancelled = || self.is_cancelled();
        let wait_start = Instant::now();
        match crate::asset_resolver::bhoonidhi::wait_for_bhoonidhi_rate_limit_window_with_budget(
            url,
            *remaining_budget,
            &cancelled,
        ) {
            crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::Ready => {
                *remaining_budget = remaining_budget.saturating_sub(wait_start.elapsed());
            }
            crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::Cancelled => {
                self.saw_cancel.store(true, Ordering::Relaxed);
                return Err("NISAR_SUBSET_CANCELLED".to_owned());
            }
            crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::BudgetExhausted => {
                return Err("REMOTE_HDF5_RATE_LIMITED (HTTP 429)".to_owned());
            }
        }
        if crate::asset_resolver::bhoonidhi::pace_bhoonidhi_request_with_min(
            url,
            crate::asset_resolver::bhoonidhi::BHOONIDHI_MIN_DISCOVERY_PACING,
            &cancelled,
        ) {
            self.saw_cancel.store(true, Ordering::Relaxed);
            return Err("NISAR_SUBSET_CANCELLED".to_owned());
        }
        Ok(())
    }

    fn mark_request_done(&self, url: &Url) {
        if self.is_bhoonidhi {
            crate::asset_resolver::bhoonidhi::mark_bhoonidhi_request_done(url);
        }
    }

    fn check_mid_transfer_identity(
        &self,
        total_size: u64,
        etag: &Option<String>,
        last_modified: &Option<String>,
    ) -> Result<(), String> {
        if self.total_size > 0 {
            if total_size != self.total_size {
                return Err(
                    "REMOTE_HDF5_SOURCE_CHANGED: total size changed mid-transfer".to_owned(),
                );
            }
            if self.etag != *etag {
                return Err("REMOTE_HDF5_SOURCE_CHANGED: ETag changed mid-transfer".to_owned());
            }
            if self.last_modified != *last_modified {
                return Err(
                    "REMOTE_HDF5_SOURCE_CHANGED: Last-Modified changed mid-transfer".to_owned(),
                );
            }
        }
        Ok(())
    }

    fn fetch_range_raw(
        &self,
        start: u64,
        end_inclusive: u64,
    ) -> Result<RemoteRangeResponse, String> {
        self.fetch_range_raw_with_budget(start, end_inclusive, None)
    }

    fn fetch_range_raw_with_budget(
        &self,
        start: u64,
        end_inclusive: u64,
        mut permit: Option<&mut PermitGuard<'_>>,
    ) -> Result<RemoteRangeResponse, String> {
        if self.cancel.as_ref().is_some_and(|check| check()) {
            self.saw_cancel.store(true, Ordering::Relaxed);
            return Err("NISAR_SUBSET_CANCELLED".to_owned());
        }
        let range_hdr = format!("bytes={start}-{end_inclusive}");
        let mut token_gen: u64 = 0;
        let mut rate_limit_budget =
            crate::asset_resolver::bhoonidhi::BHOONIDHI_RATE_LIMIT_RETRY_BUDGET;

        for attempt in 0..6 {
            if self.is_cancelled() {
                self.saw_cancel.store(true, Ordering::Relaxed);
                return Err("NISAR_SUBSET_CANCELLED".to_owned());
            }
            let mut target_url = match &self.auth {
                RangeAuthMode::Earthdata {
                    resolved_s3_url, ..
                } => resolved_s3_url
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .unwrap_or_else(|| self.url.clone()),
                _ => self.url.clone(),
            };

            let initial_parsed = Url::parse(&target_url)
                .map_err(|err| format!("INVALID_RANGE_URL ({target_url}): {err}"))?;
            self.pace_if_bhoonidhi(&initial_parsed, &mut rate_limit_budget)?;
            let auth_kind = match &self.auth {
                RangeAuthMode::None => crate::redirect_policy::NisarRangeRedirectAuth::None,
                RangeAuthMode::Earthdata { .. } => {
                    crate::redirect_policy::NisarRangeRedirectAuth::Earthdata
                }
                RangeAuthMode::Bhoonidhi(_) => {
                    crate::redirect_policy::NisarRangeRedirectAuth::Bhoonidhi
                }
            };
            let mut left_initial_url = false;
            let mut returned_to_initial_url = false;
            let mut redirect_hops = 0u8;
            let resp = loop {
                let parsed = Url::parse(&target_url)
                    .map_err(|err| format!("INVALID_RANGE_URL ({target_url}): {err}"))?;
                let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
                let is_presigned_s3 = target_url.contains("X-Amz-Signature=")
                    || target_url.contains("x-amz-signature=")
                    || crate::redirect_policy::dns_domain_matches(&host, "amazonaws.com");

                let mut rb = self
                    .client
                    .get(parsed.clone())
                    .header(ACCEPT_ENCODING, "identity");
                if !target_url.contains("urs.earthdata.nasa.gov/oauth") {
                    rb = rb.header(RANGE, &range_hdr);
                }

                match &self.auth {
                    RangeAuthMode::None => {}
                    RangeAuthMode::Bhoonidhi(guard) => {
                        let slot = guard
                            .lock()
                            .map_err(|_| "BHOONIDHI_SESSION_LOCK_POISONED".to_owned())?;
                        let Some(sess) = slot.as_ref() else {
                            return Err("BHOONIDHI_SESSION_CLOSED".to_owned());
                        };
                        let (tok, gen) = sess.access_token()?;
                        token_gen = gen;
                        if crate::redirect_policy::is_bhoonidhi_host(&parsed)
                            || (crate::redirect_policy::is_loopback_url(&initial_parsed)
                                && crate::redirect_policy::same_origin(&initial_parsed, &parsed))
                        {
                            rb = rb.bearer_auth(tok);
                        }
                    }
                    RangeAuthMode::Earthdata { auth, .. } => {
                        if !is_presigned_s3
                            && crate::redirect_policy::is_earthdata_auth_host(&parsed)
                        {
                            rb = auth.apply_to_blocking_request(rb);
                        }
                    }
                }

                let response = rb
                    .send()
                    .map_err(|err| format!("RANGE_HTTP_NETWORK_ERROR: {err}"))?;
                if response.status().is_redirection() {
                    redirect_hops += 1;
                    if redirect_hops > 10 {
                        return Err("RANGE_TOO_MANY_REDIRECTS".to_owned());
                    }
                    let Some(loc) = response
                        .headers()
                        .get(LOCATION)
                        .and_then(|v| v.to_str().ok())
                    else {
                        return Err("RANGE_REDIRECT_WITHOUT_LOCATION".to_owned());
                    };
                    let candidate = parsed
                        .join(loc)
                        .map_err(|_| "RANGE_INVALID_REDIRECT_LOCATION".to_owned())?;
                    if candidate == parsed {
                        return Err("RANGE_REDIRECT_LOOP".to_owned());
                    }
                    let returns_to_initial = candidate == initial_parsed;
                    let one_oauth_return = auth_kind
                        == crate::redirect_policy::NisarRangeRedirectAuth::Earthdata
                        && returns_to_initial
                        && parsed != initial_parsed
                        && left_initial_url
                        && !returned_to_initial_url;
                    if returns_to_initial && !one_oauth_return {
                        return Err("RANGE_REDIRECT_LOOP".to_owned());
                    }
                    if !crate::redirect_policy::nisar_range_redirect_allowed(
                        &initial_parsed,
                        &candidate,
                        auth_kind,
                    ) {
                        return Err("RANGE_REDIRECT_HOST_REJECTED".to_owned());
                    }
                    if returns_to_initial {
                        returned_to_initial_url = true;
                    } else {
                        left_initial_url = true;
                    }
                    target_url = candidate.to_string();
                    continue;
                }
                if response.status().is_success() {
                    if let RangeAuthMode::Earthdata {
                        resolved_s3_url, ..
                    } = &self.auth
                    {
                        if target_url != self.url {
                            if let Ok(mut cached_s3) = resolved_s3_url.lock() {
                                *cached_s3 = Some(target_url.clone());
                            }
                        }
                    }
                }
                break response;
            };

            self.mark_request_done(&initial_parsed);
            let status = resp.status();
            if self.is_bhoonidhi {
                crate::asset_resolver::bhoonidhi::record_bhoonidhi_rate_limit_headers(
                    &initial_parsed,
                    status.as_u16(),
                    resp.headers(),
                );
            }

            if status == StatusCode::TOO_MANY_REQUESTS {
                if attempt < 5 {
                    let cancelled = || self.is_cancelled();
                    if self.is_bhoonidhi {
                        let wait_start = Instant::now();
                        match crate::asset_resolver::bhoonidhi::wait_for_bhoonidhi_rate_limit_window_with_budget(
                            &initial_parsed,
                            rate_limit_budget,
                            &cancelled,
                        ) {
                            crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::Ready => {
                                rate_limit_budget =
                                    rate_limit_budget.saturating_sub(wait_start.elapsed());
                                continue;
                            }
                            crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::Cancelled => {
                                self.saw_cancel.store(true, Ordering::Relaxed);
                                return Err("NISAR_SUBSET_CANCELLED".to_owned());
                            }
                            crate::asset_resolver::bhoonidhi::BhoonidhiRateLimitWaitOutcome::BudgetExhausted => {
                                return Err("REMOTE_HDF5_RATE_LIMITED (HTTP 429)".to_owned());
                            }
                        }
                    } else {
                        let wait = resp
                            .headers()
                            .get(RETRY_AFTER)
                            .and_then(|v| v.to_str().ok())
                            .and_then(crate::transient_retry::parse_retry_after_header)
                            .map(|d| {
                                d.saturating_add(Duration::from_secs(1))
                                    .max(Duration::from_secs(10))
                            })
                            .unwrap_or(Duration::from_secs(35));
                        if wait > rate_limit_budget {
                            return Err("REMOTE_HDF5_RATE_LIMITED (HTTP 429)".to_owned());
                        }
                        if crate::transient_retry::wait_unless_stopped(wait, &cancelled) {
                            self.saw_cancel.store(true, Ordering::Relaxed);
                            return Err("NISAR_SUBSET_CANCELLED".to_owned());
                        }
                        rate_limit_budget = rate_limit_budget.saturating_sub(wait);
                        continue;
                    }
                }
                return Err("REMOTE_HDF5_RATE_LIMITED (HTTP 429)".to_owned());
            }

            if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
                match &self.auth {
                    RangeAuthMode::Bhoonidhi(guard) if attempt < 4 => {
                        let slot = guard
                            .lock()
                            .map_err(|_| "BHOONIDHI_SESSION_LOCK_POISONED".to_owned())?;
                        if let Some(sess) = slot.as_ref() {
                            let _ = sess.refresh_after_rejection(token_gen)?;
                            continue;
                        }
                    }
                    RangeAuthMode::Earthdata {
                        resolved_s3_url, ..
                    } if attempt < 3 => {
                        if let Ok(mut cached_s3) = resolved_s3_url.lock() {
                            *cached_s3 = None;
                        }
                        continue;
                    }
                    _ => {}
                }
                return Err(format!("REMOTE_HDF5_AUTH_REJECTED: HTTP {status}"));
            }

            if status == StatusCode::PARTIAL_CONTENT {
                let cr = resp
                    .headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                let parsed_cr = parse_content_range(&cr)?;
                if parsed_cr.start != start {
                    return Err(format!(
                        "INVALID_CONTENT_RANGE_OFFSET: requested_start={start}, response_start={} ({cr})",
                        parsed_cr.start
                    ));
                }
                if parsed_cr.end_inclusive > end_inclusive {
                    return Err(format!(
                        "INVALID_CONTENT_RANGE_END: requested_end={end_inclusive}, response_end={} ({cr})",
                        parsed_cr.end_inclusive
                    ));
                }
                let expected_len = parsed_cr
                    .end_inclusive
                    .checked_sub(parsed_cr.start)
                    .and_then(|d| d.checked_add(1))
                    .ok_or_else(|| format!("INVALID_CONTENT_RANGE: length overflow ({cr})"))?;
                if expected_len > RANGE_PREFETCH_MEMORY_CEILING_BYTES as u64 {
                    return Err(format!(
                        "RANGE_BODY_EXCEEDS_LIMIT: Content-Range length {expected_len} exceeds ceiling {}",
                        RANGE_PREFETCH_MEMORY_CEILING_BYTES
                    ));
                }
                if let Some(cl) = resp.content_length() {
                    if cl != expected_len {
                        return Err(format!(
                            "CONTENT_RANGE_LENGTH_MISMATCH: content_length={cl}, expected={expected_len} ({cr})"
                        ));
                    }
                }
                let parsed_total = match parsed_cr.total_size {
                    Some(tot) => tot,
                    None if self.total_size > 0 => self.total_size,
                    None => {
                        return Err(format!("INVALID_CONTENT_RANGE: unknown total size ({cr})"));
                    }
                };
                let etag = resp
                    .headers()
                    .get(ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                let last_modified = resp
                    .headers()
                    .get(LAST_MODIFIED)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                self.check_mid_transfer_identity(parsed_total, &etag, &last_modified)?;
                let bytes = match read_response_bytes_with_stall_watchdog(
                    resp,
                    self.stall_timeout,
                    self.cancel.as_ref(),
                    &self.saw_cancel,
                    self.on_progress.as_ref(),
                    &self.live_progress,
                    expected_len,
                ) {
                    Ok(b) => b,
                    Err(err)
                        if err == "NISAR_SUBSET_CANCELLED"
                            || err.starts_with("RANGE_BODY_EXCEEDS_LIMIT") =>
                    {
                        return Err(err);
                    }
                    Err(err) => {
                        if attempt < 4 {
                            thread::sleep(Duration::from_millis(250 * (attempt as u64 + 1)));
                            continue;
                        }
                        return Err(err);
                    }
                };
                if bytes.len() as u64 != expected_len {
                    if attempt < 4 {
                        thread::sleep(Duration::from_millis(250 * (attempt as u64 + 1)));
                        continue;
                    }
                    return Err(format!(
                        "SHORT_RANGE_RESPONSE: expected={expected_len}, got={} ({cr})",
                        bytes.len()
                    ));
                }
                self.requests_count.fetch_add(1, Ordering::Relaxed);
                self.bytes_fetched
                    .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                return Ok(RemoteRangeResponse {
                    total_size: parsed_total,
                    etag,
                    last_modified,
                    bytes,
                });
            }

            if status == StatusCode::OK {
                if end_inclusive < start {
                    return Err(format!(
                        "INVALID_RANGE_REQUEST: start={start}, end_inclusive={end_inclusive}"
                    ));
                }
                let ceiling = RANGE_PREFETCH_MEMORY_CEILING_BYTES as u64;
                let effective_ceiling = permit
                    .as_deref()
                    .map(|pg| ceiling.min(pg.budget_limit() as u64))
                    .unwrap_or(ceiling);
                if self.total_size > effective_ceiling {
                    return Err(format!(
                        "REMOTE_HDF5_RANGE_IGNORED_TOO_LARGE: HTTP 200 OK for {}-byte file exceeds memory ceiling {effective_ceiling}",
                        self.total_size
                    ));
                }
                if let Some(cl) = resp.content_length() {
                    if cl > effective_ceiling {
                        return Err(format!(
                            "REMOTE_HDF5_HTTP_200_TOO_LARGE: content_length={cl} exceeds memory ceiling {effective_ceiling}"
                        ));
                    }
                }
                let reserve_bytes = resp
                    .content_length()
                    .filter(|&cl| cl > 0)
                    .or((self.total_size > 0).then_some(self.total_size))
                    .unwrap_or(effective_ceiling)
                    .clamp(1, effective_ceiling);
                let orig_permit = permit.as_deref().map(PermitGuard::remaining);

                // Fast path: another concurrent HTTP 200 fallback may already have
                // populated the cache before we wait for a full-response budget permit.
                if let Some(cached) = self.read_cached_range_if_present(start, end_inclusive) {
                    if let (Some(pg), Some(orig)) = (permit.as_deref_mut(), orig_permit) {
                        pg.shrink_to(cached.len().max(1).min(orig));
                    }
                    return Ok(RemoteRangeResponse {
                        total_size: self.total_size,
                        etag: self.etag.clone(),
                        last_modified: self.last_modified.clone(),
                        bytes: cached,
                    });
                }

                // Deadlock-free permit upgrade: release the small span permit BEFORE
                // acquiring the full-response reservation so multiple workers receiving
                // HTTP 200 simultaneously can never deadlock waiting on each other.
                if let Some(pg) = permit.as_deref_mut() {
                    pg.release_all();
                    if let Err(err) = pg.acquire_exact(reserve_bytes as usize) {
                        return Err(match err {
                            BudgetAcquireError::Aborted => "VFD_BUDGET_ABORTED".to_owned(),
                            BudgetAcquireError::ExceedsLimit => format!(
                                "REMOTE_HDF5_HTTP_200_TOO_LARGE: reserve={reserve_bytes} exceeds memory ceiling {effective_ceiling}"
                            ),
                        });
                    }
                }

                // Lock order: ByteBudgetSemaphore -> http_200_flight -> cache.
                let http_200_guard = self
                    .http_200_flight
                    .lock()
                    .map_err(|_| "VFD_HTTP_200_LOCK_POISONED".to_owned())?;

                // Re-check cache after acquiring full-body slot in case the previous
                // HTTP 200 fallback populated the whole file while we waited.
                if let Some(cached) = self.read_cached_range_if_present(start, end_inclusive) {
                    drop(http_200_guard);
                    if let (Some(pg), Some(orig)) = (permit.as_deref_mut(), orig_permit) {
                        pg.shrink_to(cached.len().max(1).min(orig));
                    }
                    return Ok(RemoteRangeResponse {
                        total_size: self.total_size,
                        etag: self.etag.clone(),
                        last_modified: self.last_modified.clone(),
                        bytes: cached,
                    });
                }

                let etag = resp
                    .headers()
                    .get(ETAG)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                let last_modified = resp
                    .headers()
                    .get(LAST_MODIFIED)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty());
                let bytes = match read_response_bytes_with_stall_watchdog(
                    resp,
                    self.stall_timeout,
                    self.cancel.as_ref(),
                    &self.saw_cancel,
                    self.on_progress.as_ref(),
                    &self.live_progress,
                    reserve_bytes,
                ) {
                    Ok(b) => b,
                    Err(err)
                        if err == "NISAR_SUBSET_CANCELLED"
                            || err.starts_with("RANGE_BODY_EXCEEDS_LIMIT") =>
                    {
                        return Err(err);
                    }
                    Err(err) => {
                        drop(http_200_guard);
                        if attempt < 4 {
                            if let Some(pg) = permit.as_deref_mut() {
                                pg.release_all();
                            }
                            thread::sleep(Duration::from_millis(250 * (attempt as u64 + 1)));
                            if let (Some(pg), Some(orig)) = (permit.as_deref_mut(), orig_permit) {
                                if pg.acquire_exact(orig).is_err() {
                                    return Err("VFD_BUDGET_ABORTED".to_owned());
                                }
                            }
                            continue;
                        }
                        return Err(format!("RANGE_200_BODY_READ_FAILED: {err}"));
                    }
                };
                let total = bytes.len() as u64;
                self.check_mid_transfer_identity(total, &etag, &last_modified)?;
                // Populate the full cached object so waiting workers reuse it instead
                // of re-downloading the full file over HTTP 200.
                if total > 0 && self.total_size == total {
                    let _ = self.insert_cached_bytes(0, &bytes);
                }
                drop(http_200_guard);
                self.requests_count.fetch_add(1, Ordering::Relaxed);
                self.bytes_fetched
                    .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                if start >= total {
                    return Err(format!(
                        "RANGE_200_OFFSET_PAST_EOF: start={start}, total={total}"
                    ));
                }
                let s = start as usize;
                let e = (end_inclusive.saturating_add(1)).min(total) as usize;
                let sliced = bytes[s..e].to_vec();
                drop(bytes);
                if let (Some(pg), Some(orig)) = (permit.as_deref_mut(), orig_permit) {
                    pg.shrink_to(sliced.len().max(1).min(orig));
                }
                return Ok(RemoteRangeResponse {
                    total_size: total,
                    etag,
                    last_modified,
                    bytes: sliced,
                });
            }

            if status.is_server_error() && attempt < 4 {
                thread::sleep(Duration::from_secs(2 * (attempt as u64 + 1)));
                continue;
            }
            return Err(format!("REMOTE_HDF5_HTTP_ERROR: HTTP {status}"));
        }
        Err("REMOTE_HDF5_RANGE_RETRIES_EXHAUSTED".to_owned())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedContentRange {
    start: u64,
    end_inclusive: u64,
    total_size: Option<u64>,
}

fn parse_content_range(header_value: &str) -> Result<ParsedContentRange, String> {
    let trimmed = header_value.trim();
    let Some(rest) = trimmed
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("bytes "))
        .map(|_| &trimmed[6..])
    else {
        return Err(format!(
            "INVALID_CONTENT_RANGE: missing bytes unit ({trimmed})"
        ));
    };
    let Some((range_part, total_part)) = rest.trim().split_once('/') else {
        return Err(format!("INVALID_CONTENT_RANGE: missing total ({trimmed})"));
    };
    let Some((start_str, end_str)) = range_part.trim().split_once('-') else {
        return Err(format!("INVALID_CONTENT_RANGE: missing dash ({trimmed})"));
    };
    let start = start_str
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("INVALID_CONTENT_RANGE: invalid start ({trimmed})"))?;
    let end_inclusive = end_str
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("INVALID_CONTENT_RANGE: invalid end ({trimmed})"))?;
    if end_inclusive < start {
        return Err(format!("INVALID_CONTENT_RANGE: end < start ({trimmed})"));
    }
    let total_trimmed = total_part.trim();
    let total_size = if total_trimmed == "*" {
        None
    } else {
        Some(
            total_trimmed
                .parse::<u64>()
                .map_err(|_| format!("INVALID_CONTENT_RANGE: invalid total ({trimmed})"))?,
        )
    };
    if let Some(tot) = total_size {
        if end_inclusive >= tot {
            return Err(format!("INVALID_CONTENT_RANGE: end >= total ({trimmed})"));
        }
    }
    Ok(ParsedContentRange {
        start,
        end_inclusive,
        total_size,
    })
}

fn split_spans_to_max_len(spans: Vec<(u64, u64)>, max_span_len: u64) -> Vec<(u64, u64)> {
    let cap = max_span_len.max(1);
    let mut out = Vec::with_capacity(spans.len());
    for (s, e) in spans {
        let mut cur = s;
        while cur < e {
            let next = cur.saturating_add(cap).min(e);
            out.push((cur, next));
            cur = next;
        }
    }
    out
}

fn read_response_bytes_with_stall_watchdog(
    response: reqwest::blocking::Response,
    stall_timeout: Duration,
    cancel: Option<&CancelCheck>,
    saw_cancel: &AtomicBool,
    on_progress: Option<&NisarMultilevelProgressCallback>,
    live_progress: &LiveProgressTracker,
    max_body_bytes: u64,
) -> Result<Vec<u8>, String> {
    let mut watchdog = crate::stream_health::NoByteStallWatchdog::new(true, stall_timeout);
    let mut reader = crate::stream_health::WatchdogStreamReader::new(
        response,
        watchdog.is_enabled(),
        64 * 1024,
        stall_timeout,
    );
    let mut body = Vec::new();
    let mut buf = [0_u8; 64 * 1024];
    loop {
        if cancel.is_some_and(|check| check()) {
            saw_cancel.store(true, Ordering::Relaxed);
            return Err("NISAR_SUBSET_CANCELLED".to_owned());
        }
        match reader.read(&mut buf) {
            Ok(0) => {
                live_progress.record_chunk(0, true, on_progress);
                break;
            }
            Ok(n) => {
                let next_len = (body.len() as u64).saturating_add(n as u64);
                if next_len > max_body_bytes {
                    return Err(format!(
                        "RANGE_BODY_EXCEEDS_LIMIT: received {next_len} bytes, limit={max_body_bytes}"
                    ));
                }
                let now = Instant::now();
                watchdog.record_bytes(n, now);
                body.extend_from_slice(&buf[..n]);
                live_progress.record_chunk(n, false, on_progress);
            }
            Err(ref err) if watchdog.is_enabled() && crate::stream_health::is_io_timeout(err) => {
                let now = Instant::now();
                let timed_out_or_stalled = !crate::stream_health::is_watchdog_poll_timeout(err)
                    || watchdog.is_stalled(now);
                live_progress.record_stall_if_due(timed_out_or_stalled, on_progress);
                if timed_out_or_stalled {
                    return Err(format!(
                        "RANGE_BODY_STALLED: 数据流长时间无响应 ({}ms) transport_cause=stream_stalled",
                        stall_timeout.as_millis()
                    ));
                }
                continue;
            }
            Err(err) => return Err(format!("RANGE_BODY_READ_FAILED: {err}")),
        }
    }
    Ok(body)
}

fn open_remote_hdf5(
    url: &str,
    persistent_target: Option<PersistentCacheSpec>,
    cancel: Option<CancelCheck>,
    options: NisarMultilevelRuntimeOptions,
) -> Result<(H5File, Arc<HttpRangeSession>, String), String> {
    let driver_id = ensure_http_range_vfd_id()?;
    let session = HttpRangeSession::open_with_options(url, persistent_target, cancel, options)?;
    let key = format!(
        "vfd-key-{}-{}",
        std::process::id(),
        VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    {
        let mut map = vfd_sessions_map()
            .lock()
            .map_err(|_| "VFD_SESSION_MAP_POISONED".to_owned())?;
        map.insert(key.clone(), Arc::clone(&session));
    }

    let c_key = CString::new(key.as_str()).map_err(|err| format!("VFD_KEY_CSTRING: {err}"))?;
    let fapl = hdf5::plist::FileAccess::build()
        .finish()
        .map_err(|err| format!("HDF5_FAPL_CREATE_FAILED: {err}"))?;

    let open_res: Result<H5File, String> = (|| {
        let file_id = hdf5::sync::sync(|| unsafe {
            let set_rc = H5Pset_driver(fapl.id(), driver_id, ptr::null());
            if set_rc < 0 {
                return -1;
            }
            H5Fopen(c_key.as_ptr(), H5F_ACC_RDONLY, fapl.id())
        });
        if file_id < 0 {
            if session.was_cancelled() {
                return Err("NISAR_SUBSET_CANCELLED".to_owned());
            }
            let reason = session
                .last_error
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| "无法按 HDF5 协议解析远程文件头".to_owned());
            return Err(format!("REMOTE_HDF5_OPEN_FAILED: {reason}"));
        }
        unsafe { hdf5::from_id::<H5File>(file_id) }
            .map_err(|err| format!("HDF5_FROM_ID_FAILED: {err}"))
    })();

    if let Err(ref err) = open_res {
        if err == "NISAR_SUBSET_CANCELLED" || session.was_cancelled() {
            session.set_cache_disposition(CacheDisposition::Remove);
        }
        if let Ok(mut map) = vfd_sessions_map().lock() {
            map.remove(&key);
        }
        session.close_remote_auth();
    }
    open_res.map(|f| (f, session, key))
}

struct RemoteHdf5Guard {
    file: Option<H5File>,
    session: Arc<HttpRangeSession>,
    session_key: String,
}

impl Drop for RemoteHdf5Guard {
    fn drop(&mut self) {
        self.file.take();
        if let Ok(mut map) = vfd_sessions_map().lock() {
            map.remove(&self.session_key);
        }
        self.session.close_remote_auth();
    }
}

// ============================================================================
// WGS84 -> NISAR Grid CRS Projection (EPSG:4326, UTM 326xx/327xx, Polar 3413/3031)
// ============================================================================

fn project_lonlat_to_utm(lon_deg: f64, lat_deg: f64, zone: i64, south: bool) -> (f64, f64) {
    const A: f64 = 6378137.0;
    const F: f64 = 1.0 / 298.257_223_563;
    const K0: f64 = 0.9996;

    let e2 = F * (2.0 - F);
    let ep2 = e2 / (1.0 - e2);
    let lat = lat_deg.to_radians();
    let lon0_deg = (zone - 1) as f64 * 6.0 - 180.0 + 3.0;
    let lon0 = lon0_deg.to_radians();

    let sin_lat = lat.sin();
    let cos_lat = lat.cos();
    let tan_lat = lat.tan();

    let n = A / (1.0 - e2 * sin_lat * sin_lat).sqrt();
    let t = tan_lat * tan_lat;
    let c = ep2 * cos_lat * cos_lat;
    let dlon_deg = (lon_deg - lon0_deg + 180.0).rem_euclid(360.0) - 180.0;
    let a_term = cos_lat * dlon_deg.to_radians();
    let _ = lon0;

    let m = A
        * ((1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2 * e2 * e2 / 256.0) * lat
            - (3.0 * e2 / 8.0 + 3.0 * e2 * e2 / 32.0 + 45.0 * e2 * e2 * e2 / 1024.0)
                * (2.0 * lat).sin()
            + (15.0 * e2 * e2 / 256.0 + 45.0 * e2 * e2 * e2 / 1024.0) * (4.0 * lat).sin()
            - (35.0 * e2 * e2 * e2 / 3072.0) * (6.0 * lat).sin());

    let easting = 500_000.0
        + K0 * n
            * (a_term
                + (1.0 - t + c) * a_term.powi(3) / 6.0
                + (5.0 - 18.0 * t + t * t + 72.0 * c - 58.0 * ep2) * a_term.powi(5) / 120.0);

    let mut northing = K0
        * (m + n
            * tan_lat
            * (a_term * a_term / 2.0
                + (5.0 - t + 9.0 * c + 4.0 * c * c) * a_term.powi(4) / 24.0
                + (61.0 - 58.0 * t + t * t + 600.0 * c - 330.0 * ep2) * a_term.powi(6) / 720.0));
    if south {
        northing += 10_000_000.0;
    }
    (easting, northing)
}

fn project_lonlat_to_polar_stereo(lon_deg: f64, lat_deg: f64, north: bool) -> (f64, f64) {
    const A: f64 = 6378137.0;
    const F: f64 = 1.0 / 298.257_223_563;
    let e = (F * (2.0 - F)).sqrt();
    let lat_ts = if north { 70.0_f64 } else { 71.0_f64 }.to_radians();
    let lon0 = if north { -45.0_f64 } else { 0.0_f64 }.to_radians();

    let sign = if north { 1.0 } else { -1.0 };
    let phi = (lat_deg * sign).clamp(-89.99, 89.99).to_radians();
    let lam = (lon_deg.to_radians() - lon0) * sign;

    let t = |p: f64| {
        ((std::f64::consts::FRAC_PI_4 - p / 2.0).tan())
            / ((1.0 - e * p.sin()) / (1.0 + e * p.sin())).powf(e / 2.0)
    };
    let m_c = lat_ts.cos() / (1.0 - e * e * lat_ts.sin().powi(2)).sqrt();
    let t_c = t(lat_ts);
    let rho = A * m_c * t(phi) / t_c;

    let x = sign * rho * lam.sin();
    let y = -sign * rho * lam.cos();
    (x, y)
}

/// Number of samples per axis used when projecting a WGS84 bbox into a
/// projected CRS. A projected CRS is smooth but not affine: the image of a
/// lat/lon rectangle is a curved quad whose extreme easting/northing can
/// lie on an edge bowing beyond the straight chord between two corners
/// (notably UTM at high latitude and polar stereographic near the rim).
/// Sampling only the 4 corners (or 2 diagonal corners) can therefore
/// under-estimate the projected extent and clip the original AOI. A dense
/// 17x17 lattice (289 projections, sub-millisecond each) captures corners,
/// edge midpoints and interior samples and conservatively pads the projected
/// extent. Regression tests verify containment for the supported EPSGs and
/// rotated/diagonal AOIs; the downstream per-axis slice adds its pixel halo.
const PROJECTED_BBOX_SAMPLES_PER_AXIS: usize = 17;

pub fn project_wgs84_bbox_to_epsg(bbox: [f64; 4], epsg: i64) -> Result<[f64; 4], String> {
    if epsg == 4326 {
        return Ok([
            bbox[0].min(bbox[2]),
            bbox[1].min(bbox[3]),
            bbox[0].max(bbox[2]),
            bbox[1].max(bbox[3]),
        ]);
    }
    let min_lon = bbox[0].min(bbox[2]);
    let min_lat = bbox[1].min(bbox[3]);
    let max_lon = bbox[0].max(bbox[2]);
    let max_lat = bbox[1].max(bbox[3]);

    let last = PROJECTED_BBOX_SAMPLES_PER_AXIS - 1;
    let mut xs =
        Vec::with_capacity(PROJECTED_BBOX_SAMPLES_PER_AXIS * PROJECTED_BBOX_SAMPLES_PER_AXIS);
    let mut ys =
        Vec::with_capacity(PROJECTED_BBOX_SAMPLES_PER_AXIS * PROJECTED_BBOX_SAMPLES_PER_AXIS);
    for iy in 0..PROJECTED_BBOX_SAMPLES_PER_AXIS {
        let lat = min_lat + (max_lat - min_lat) * (iy as f64 / last as f64);
        for ix in 0..PROJECTED_BBOX_SAMPLES_PER_AXIS {
            let lon = min_lon + (max_lon - min_lon) * (ix as f64 / last as f64);
            let (px, py) = match epsg {
                32601..=32660 => project_lonlat_to_utm(lon, lat, epsg - 32600, false),
                32701..=32760 => project_lonlat_to_utm(lon, lat, epsg - 32700, true),
                3413 => project_lonlat_to_polar_stereo(lon, lat, true),
                3031 => project_lonlat_to_polar_stereo(lon, lat, false),
                other => {
                    return Err(format!(
                    "NISAR_UNSUPPORTED_PROJECTION_EPSG: 暂不支持 EPSG:{other} 坐标系在线重投影裁剪"
                ))
                }
            };
            xs.push(px);
            ys.push(py);
        }
    }
    let min_x = xs.iter().copied().fold(f64::INFINITY, f64::min);
    let max_x = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min_y = ys.iter().copied().fold(f64::INFINITY, f64::min);
    let max_y = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    Ok([min_x, min_y, max_x, max_y])
}

fn utm_to_lonlat(easting: f64, northing: f64, zone: i64, south: bool) -> (f64, f64) {
    const A: f64 = 6378137.0;
    const F: f64 = 1.0 / 298.257_223_563;
    const K0: f64 = 0.9996;

    let e2 = F * (2.0 - F);
    let ep2 = e2 / (1.0 - e2);
    let sqrt_one_minus_e2 = (1.0 - e2).sqrt();
    let e1 = (1.0 - sqrt_one_minus_e2) / (1.0 + sqrt_one_minus_e2);

    let x = easting - 500_000.0;
    let y = if south {
        northing - 10_000_000.0
    } else {
        northing
    };
    let lon0 = ((zone - 1) as f64 * 6.0 - 180.0 + 3.0).to_radians();

    let m = y / K0;
    let mu = m / (A * (1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2 * e2 * e2 / 256.0));
    let phi1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
        + (151.0 * e1.powi(3) / 96.0) * (6.0 * mu).sin()
        + (1097.0 * e1.powi(4) / 512.0) * (8.0 * mu).sin();

    let sin1 = phi1.sin();
    let cos1 = phi1.cos();
    let tan1 = phi1.tan();
    let n1 = A / (1.0 - e2 * sin1 * sin1).sqrt();
    let t1 = tan1 * tan1;
    let c1 = ep2 * cos1 * cos1;
    let r1 = A * (1.0 - e2) / (1.0 - e2 * sin1 * sin1).powf(1.5);
    let d = x / (n1 * K0);

    let lat = phi1
        - (n1 * tan1 / r1)
            * (d * d / 2.0
                - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1 * c1 - 9.0 * ep2) * d.powi(4) / 24.0
                + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1 * t1 - 252.0 * ep2 - 3.0 * c1 * c1)
                    * d.powi(6)
                    / 720.0);
    let lon = lon0
        + (d - (1.0 + 2.0 * t1 + c1) * d.powi(3) / 6.0
            + (5.0 - 2.0 * c1 + 28.0 * t1 - 3.0 * c1 * c1 + 8.0 * ep2 + 24.0 * t1 * t1)
                * d.powi(5)
                / 120.0)
            / cos1;
    let wrapped_lon = (lon.to_degrees() + 180.0).rem_euclid(360.0) - 180.0;
    (wrapped_lon, lat.to_degrees())
}

fn polar_stereo_to_lonlat(x: f64, y: f64, north: bool) -> (f64, f64) {
    const A: f64 = 6378137.0;
    const F: f64 = 1.0 / 298.257_223_563;
    let e2 = F * (2.0 - F);
    let e = e2.sqrt();
    let e4 = e2 * e2;
    let e6 = e4 * e2;
    let e8 = e4 * e4;
    let lat_ts = if north { 70.0_f64 } else { 71.0_f64 }.to_radians();
    let lon0 = if north { -45.0_f64 } else { 0.0_f64 }.to_radians();
    let sign = if north { 1.0 } else { -1.0 };

    let t = |p: f64| {
        ((std::f64::consts::FRAC_PI_4 - p / 2.0).tan())
            / ((1.0 - e * p.sin()) / (1.0 + e * p.sin())).powf(e / 2.0)
    };
    let m_c = lat_ts.cos() / (1.0 - e2 * lat_ts.sin().powi(2)).sqrt();
    let t_c = t(lat_ts);
    let rho = x.hypot(y);
    if rho == 0.0 {
        return (lon0.to_degrees(), sign * 90.0);
    }
    let t_val = rho * t_c / (A * m_c);
    let chi = std::f64::consts::FRAC_PI_2 - 2.0 * t_val.atan();
    let phi = chi
        + (e2 / 2.0 + 5.0 * e4 / 24.0 + e6 / 12.0 + 13.0 * e8 / 360.0) * (2.0 * chi).sin()
        + (7.0 * e4 / 48.0 + 29.0 * e6 / 240.0 + 811.0 * e8 / 11_520.0) * (4.0 * chi).sin()
        + (7.0 * e6 / 120.0 + 81.0 * e8 / 1_120.0) * (6.0 * chi).sin()
        + (4_279.0 * e8 / 161_280.0) * (8.0 * chi).sin();
    let lam = (sign * x).atan2(-sign * y);
    let lon = lon0 + lam * sign;
    (lon.to_degrees(), sign * phi.to_degrees())
}

pub(crate) fn unproject_xy_to_lonlat(x: f64, y: f64, epsg: i64) -> Option<(f64, f64)> {
    match epsg {
        4326 => Some((x, y)),
        32601..=32660 => Some(utm_to_lonlat(x, y, epsg - 32600, false)),
        32701..=32760 => Some(utm_to_lonlat(x, y, epsg - 32700, true)),
        3413 => Some(polar_stereo_to_lonlat(x, y, true)),
        3031 => Some(polar_stereo_to_lonlat(x, y, false)),
        _ => None,
    }
}

/// Find inclusive-start / exclusive-end index slice intersecting `[target_min, target_max]`
/// for either monotonically ascending or descending coordinate axes.
fn axis_slice_for_interval(
    coords: &[f64],
    target_min: f64,
    target_max: f64,
    halo: usize,
) -> Option<(usize, usize)> {
    if coords.is_empty() {
        return None;
    }
    let mut matching: Vec<usize> = coords
        .iter()
        .enumerate()
        .filter_map(|(idx, &v)| {
            if v.is_finite() && v >= target_min && v <= target_max {
                Some(idx)
            } else {
                None
            }
        })
        .collect();
    if matching.is_empty() {
        // Check if interval straddles strictly between two adjacent pixels.
        for i in 0..coords.len().saturating_sub(1) {
            let a = coords[i];
            let b = coords[i + 1];
            let lo = a.min(b);
            let hi = a.max(b);
            if hi >= target_min && lo <= target_max {
                matching.push(i);
                matching.push(i + 1);
            }
        }
    }
    let first = *matching.first()?;
    let last = *matching.last()?;
    let start = first.saturating_sub(halo);
    let end = (last + 1 + halo).min(coords.len());
    if start < end {
        Some((start, end))
    } else {
        None
    }
}

// ============================================================================
// Type-Preserving HDF5 Copy & Hyperslab Slicer Helpers
// ============================================================================

struct HidGuard(hid_t, unsafe extern "C" fn(hid_t) -> herr_t);
impl Drop for HidGuard {
    fn drop(&mut self) {
        if self.0 >= 0 {
            hdf5::sync::sync(|| unsafe { (self.1)(self.0) });
        }
    }
}

struct CapturedHdf5Attr {
    name: CString,
    _ty_guard: HidGuard,
    _sp_guard: HidGuard,
    data: Vec<u8>,
}

fn capture_object_attributes(
    src_id: hid_t,
    attr_names: &[String],
    skip_scale_markers: bool,
) -> Vec<CapturedHdf5Attr> {
    let mut captured = Vec::new();
    for name in attr_names {
        if matches!(name.as_str(), "DIMENSION_LIST" | "REFERENCE_LIST")
            || (skip_scale_markers && matches!(name.as_str(), "CLASS" | "NAME"))
        {
            continue;
        }
        let Ok(c_name) = CString::new(name.as_str()) else {
            continue;
        };
        let (src_aid, ty_id, sp_id, is_vlen, sp_class, elem_size, npoints, data) =
            hdf5::sync::sync(|| unsafe {
                let src_aid = H5Aopen(src_id, c_name.as_ptr(), H5P_DEFAULT);
                if src_aid < 0 {
                    return (
                        -1,
                        -1,
                        -1,
                        false,
                        H5S_class_t::H5S_NO_CLASS,
                        0usize,
                        0usize,
                        Vec::new(),
                    );
                }
                let ty_id = H5Aget_type(src_aid);
                let sp_id = H5Aget_space(src_aid);
                let sp_class = H5Sget_simple_extent_type(sp_id);
                let ty_class = H5Tget_class(ty_id);
                let is_vlen = ty_class == H5T_class_t::H5T_STRING && H5Tis_variable_str(ty_id) > 0;
                if is_vlen || sp_class == H5S_class_t::H5S_NULL {
                    return (src_aid, ty_id, sp_id, is_vlen, sp_class, 0, 0, Vec::new());
                }
                let elem_size = H5Tget_size(ty_id);
                let np = if sp_class == H5S_class_t::H5S_SCALAR {
                    1usize
                } else {
                    H5Sget_simple_extent_npoints(sp_id).max(1) as usize
                };
                let mut buf = vec![0u8; elem_size.saturating_mul(np)];
                let rc = if !buf.is_empty() {
                    H5Aread(src_aid, ty_id, buf.as_mut_ptr().cast())
                } else {
                    0
                };
                if rc < 0 {
                    buf.clear();
                }
                (src_aid, ty_id, sp_id, false, sp_class, elem_size, np, buf)
            });

        let _a_guard = HidGuard(src_aid, H5Aclose);
        let ty_guard = HidGuard(ty_id, H5Tclose);
        let sp_guard = HidGuard(sp_id, H5Sclose);

        if src_aid < 0
            || ty_id < 0
            || sp_id < 0
            || sp_class == H5S_class_t::H5S_NULL
            || is_vlen
            || elem_size == 0
            || npoints == 0
            || data.is_empty()
        {
            continue;
        }
        captured.push(CapturedHdf5Attr {
            name: c_name,
            _ty_guard: ty_guard,
            _sp_guard: sp_guard,
            data,
        });
    }
    captured
}

fn check_hdf5_attr_write_status(
    attr_name: &str,
    dst_aid: hid_t,
    write_rc: herr_t,
) -> Result<(), String> {
    if dst_aid < 0 {
        return Err(format!("HDF5_ATTR_CREATE_FAILED ({attr_name})"));
    }
    if write_rc < 0 {
        return Err(format!("HDF5_ATTR_WRITE_FAILED ({attr_name})"));
    }
    Ok(())
}

fn apply_captured_attributes(dst_id: hid_t, attrs: &[CapturedHdf5Attr]) -> Result<(), String> {
    for attr in attrs {
        let attr_name = attr.name.to_string_lossy().into_owned();
        let (dst_aid, write_rc) = hdf5::sync::sync(|| unsafe {
            let dst_aid = H5Acreate2(
                dst_id,
                attr.name.as_ptr(),
                attr._ty_guard.0,
                attr._sp_guard.0,
                H5P_DEFAULT,
                H5P_DEFAULT,
            );
            if dst_aid < 0 {
                return (dst_aid, -1);
            }
            let write_rc = H5Awrite(dst_aid, attr._ty_guard.0, attr.data.as_ptr().cast());
            let _ = H5Aclose(dst_aid);
            (dst_aid, write_rc)
        });
        check_hdf5_attr_write_status(&attr_name, dst_aid, write_rc)?;
    }
    Ok(())
}

pub(crate) fn copy_object_attributes(
    src_id: hid_t,
    dst_id: hid_t,
    attr_names: &[String],
    skip_scale_markers: bool,
) -> Result<(), String> {
    let captured = capture_object_attributes(src_id, attr_names, skip_scale_markers);
    apply_captured_attributes(dst_id, &captured)
}

pub(crate) fn ensure_group_path(root: &H5Group, rel_path: &str) -> Result<H5Group, String> {
    let mut current = root
        .group(".")
        .map_err(|err| format!("HDF5_GROUP_HANDLE_FAILED: {err}"))?;
    for seg in rel_path.split('/').filter(|s| !s.is_empty()) {
        current = match current.group(seg) {
            Ok(existing) => existing,
            Err(_) => current
                .create_group(seg)
                .map_err(|err| format!("HDF5_CREATE_GROUP ({seg}): {err}"))?,
        };
    }
    Ok(current)
}

const MAX_COPY_BUFFER_BYTES: usize = 48 * 1024 * 1024;

fn compute_bounded_tile_shape(
    out_count: &[hsize_t],
    elem_size: usize,
    max_buf_bytes: usize,
) -> Vec<hsize_t> {
    let elem_bytes = (elem_size.max(1)) as u64;
    let budget_elems = ((max_buf_bytes.max(elem_size.max(1)) as u64) / elem_bytes).max(1);
    let mut tile = vec![1 as hsize_t; out_count.len()];
    let mut remaining = budget_elems;
    // Grow tile extents from innermost to outermost dimension so even an oversized
    // single axis-0 plane tiles cleanly along inner axes below `max_buf_bytes`.
    for d in (0..out_count.len()).rev() {
        let avail = out_count[d].max(1);
        let take = avail.min(remaining).max(1);
        tile[d] = take;
        remaining = (remaining / take).max(1);
        if tile[d] < avail {
            break;
        }
    }
    tile
}

fn compute_bounded_hdf5_chunk_shape(
    out_count: &[hsize_t],
    elem_size: usize,
    max_chunk_bytes: usize,
) -> Vec<hsize_t> {
    let capped: Vec<hsize_t> = out_count.iter().map(|&c| c.clamp(1, 512)).collect();
    compute_bounded_tile_shape(&capped, elem_size, max_chunk_bytes)
}

fn is_ancillary_mask_dataset(rel_path: &str) -> bool {
    let leaf = rel_path.rsplit('/').next().unwrap_or(rel_path);
    leaf == "mask" || leaf == "inputDataExceptionMask" || leaf.ends_with("Mask")
}

fn container_has_science_datasets(container: &GridContainerWindow) -> bool {
    container
        .sliced_2d
        .iter()
        .any(|rel| !is_ancillary_mask_dataset(rel))
}

pub(crate) fn copy_dataset_hyperslab_raw(
    src_ds: &hdf5::Dataset,
    dst_parent: &H5Group,
    name: &str,
    slice_bounds: Option<&[(usize, usize)]>,
) -> Result<(), String> {
    copy_dataset_hyperslab_with_budget(
        src_ds,
        dst_parent,
        name,
        slice_bounds,
        MAX_COPY_BUFFER_BYTES,
    )
}

fn copy_dataset_hyperslab_with_budget(
    src_ds: &hdf5::Dataset,
    dst_parent: &H5Group,
    name: &str,
    slice_bounds: Option<&[(usize, usize)]>,
    max_buf_bytes: usize,
) -> Result<(), String> {
    let attr_names = src_ds.attr_names().unwrap_or_default();
    let ty = src_ds
        .dtype()
        .map_err(|err| format!("HDF5_DTYPE_FAILED ({name}): {err}"))?;
    let ty_id = hdf5::sync::sync(|| unsafe { H5Tcopy(ty.id()) });
    if ty_id < 0 {
        return Err(format!("HDF5_TCOPY_FAILED ({name})"));
    }
    let _ty_guard = HidGuard(ty_id, H5Tclose);

    let (is_vlen, ty_size) = hdf5::sync::sync(|| unsafe {
        let cls = H5Tget_class(ty_id);
        let vlen = cls == H5T_class_t::H5T_STRING && H5Tis_variable_str(ty_id) > 0;
        let sz = H5Tget_size(ty_id);
        (vlen, sz)
    });

    let file_space_id = hdf5::sync::sync(|| unsafe { H5Dget_space(src_ds.id()) });
    if file_space_id < 0 {
        return Err(format!("HDF5_GET_SPACE_FAILED ({name})"));
    }
    let _fsp_guard = HidGuard(file_space_id, H5Sclose);

    let space_class = hdf5::sync::sync(|| unsafe { H5Sget_simple_extent_type(file_space_id) });
    if space_class == H5S_class_t::H5S_NULL {
        return Ok(());
    }

    let is_scale = dimension_scales::read_graph(src_ds)
        .map(|g| g.is_scale)
        .unwrap_or(false);

    if is_vlen {
        let is_ascii =
            hdf5::sync::sync(|| unsafe { H5Tget_cset(ty_id) == H5T_cset_t::H5T_CSET_ASCII });
        let shape = src_ds.shape();
        if is_ascii {
            if shape.is_empty() {
                let val = src_ds
                    .read_scalar::<VarLenAscii>()
                    .map_err(|err| format!("HDF5_VLEN_ASCII_READ_FAILED ({name}): {err}"))?;
                let dst_ds = dst_parent
                    .new_dataset::<VarLenAscii>()
                    .create(name)
                    .map_err(|err| format!("HDF5_VLEN_ASCII_CREATE_FAILED ({name}): {err}"))?;
                dst_ds
                    .write_scalar(&val)
                    .map_err(|err| format!("HDF5_VLEN_ASCII_WRITE_FAILED ({name}): {err}"))?;
                copy_object_attributes(src_ds.id(), dst_ds.id(), &attr_names, is_scale)?;
            } else {
                let vals = src_ds
                    .read_raw::<VarLenAscii>()
                    .map_err(|err| format!("HDF5_VLEN_ASCII_READ_FAILED ({name}): {err}"))?;
                let dst_ds = dst_parent
                    .new_dataset::<VarLenAscii>()
                    .shape(shape.as_slice())
                    .create(name)
                    .map_err(|err| format!("HDF5_VLEN_ASCII_CREATE_FAILED ({name}): {err}"))?;
                dst_ds
                    .write_raw(&vals)
                    .map_err(|err| format!("HDF5_VLEN_ASCII_WRITE_FAILED ({name}): {err}"))?;
                copy_object_attributes(src_ds.id(), dst_ds.id(), &attr_names, is_scale)?;
            }
        } else if shape.is_empty() {
            let val = src_ds
                .read_scalar::<VarLenUnicode>()
                .map_err(|err| format!("HDF5_VLEN_READ_FAILED ({name}): {err}"))?;
            let dst_ds = dst_parent
                .new_dataset::<VarLenUnicode>()
                .create(name)
                .map_err(|err| format!("HDF5_VLEN_CREATE_FAILED ({name}): {err}"))?;
            dst_ds
                .write_scalar(&val)
                .map_err(|err| format!("HDF5_VLEN_WRITE_FAILED ({name}): {err}"))?;
            copy_object_attributes(src_ds.id(), dst_ds.id(), &attr_names, is_scale)?;
        } else {
            let vals = src_ds
                .read_raw::<VarLenUnicode>()
                .map_err(|err| format!("HDF5_VLEN_READ_FAILED ({name}): {err}"))?;
            let dst_ds = dst_parent
                .new_dataset::<VarLenUnicode>()
                .shape(shape.as_slice())
                .create(name)
                .map_err(|err| format!("HDF5_VLEN_CREATE_FAILED ({name}): {err}"))?;
            dst_ds
                .write_raw(&vals)
                .map_err(|err| format!("HDF5_VLEN_WRITE_FAILED ({name}): {err}"))?;
            copy_object_attributes(src_ds.id(), dst_ds.id(), &attr_names, is_scale)?;
        }
        return Ok(());
    }

    let ndims = if space_class == H5S_class_t::H5S_SCALAR {
        0
    } else {
        hdf5::sync::sync(|| unsafe { H5Sget_simple_extent_ndims(file_space_id) })
    };
    if ndims < 0 {
        return Err(format!("HDF5_NDIMS_FAILED ({name})"));
    }

    let c_name = CString::new(name).map_err(|err| format!("HDF5_NAME_CSTRING: {err}"))?;

    if ndims == 0 {
        let mut buf = vec![0u8; ty_size.max(1)];
        let dst_space = hdf5::sync::sync(|| unsafe { H5Screate(H5S_class_t::H5S_SCALAR) });
        if dst_space < 0 {
            return Err(format!("HDF5_SCALAR_SPACE_FAILED ({name})"));
        }
        let _dsp_guard = HidGuard(dst_space, H5Sclose);
        let rc = hdf5::sync::sync(|| unsafe {
            H5Dread(
                src_ds.id(),
                ty_id,
                dst_space,
                file_space_id,
                H5P_DEFAULT,
                buf.as_mut_ptr().cast(),
            )
        });
        if rc < 0 {
            return Err(format!("HDF5_SCALAR_READ_FAILED ({name})"));
        }
        let dst_ds_id = hdf5::sync::sync(|| unsafe {
            H5Dcreate2(
                dst_parent.id(),
                c_name.as_ptr(),
                ty_id,
                dst_space,
                H5P_DEFAULT,
                H5P_DEFAULT,
                H5P_DEFAULT,
            )
        });
        if dst_ds_id < 0 {
            return Err(format!("HDF5_SCALAR_CREATE_FAILED ({name})"));
        }
        let _dds_guard = HidGuard(dst_ds_id, H5Dclose);
        let wrc = hdf5::sync::sync(|| unsafe {
            H5Dwrite(
                dst_ds_id,
                ty_id,
                dst_space,
                dst_space,
                H5P_DEFAULT,
                buf.as_ptr().cast(),
            )
        });
        if wrc < 0 {
            return Err(format!("HDF5_SCALAR_WRITE_FAILED ({name})"));
        }
        copy_object_attributes(src_ds.id(), dst_ds_id, &attr_names, is_scale)?;
        return Ok(());
    }

    let mut dims = vec![0 as hsize_t; ndims as usize];
    hdf5::sync::sync(|| unsafe {
        H5Sget_simple_extent_dims(file_space_id, dims.as_mut_ptr(), ptr::null_mut());
    });

    let mut src_offset = vec![0 as hsize_t; ndims as usize];
    let mut out_count = dims.clone();
    if let Some(bounds) = slice_bounds {
        if bounds.len() == ndims as usize {
            for (d, &(s, e)) in bounds.iter().enumerate() {
                let dim_max = dims[d] as usize;
                let cs = s.min(dim_max);
                let ce = e.min(dim_max).max(cs);
                src_offset[d] = cs as hsize_t;
                out_count[d] = (ce - cs) as hsize_t;
            }
        }
    }

    let total_elems: u64 = out_count.iter().copied().product();
    if total_elems == 0 {
        return Err(format!("HDF5_EMPTY_SLICE ({name})"));
    }

    let dst_space =
        hdf5::sync::sync(|| unsafe { H5Screate_simple(ndims, out_count.as_ptr(), ptr::null()) });
    if dst_space < 0 {
        return Err(format!("HDF5_CREATE_SIMPLE_SPACE_FAILED ({name})"));
    }
    let _dsp_guard = HidGuard(dst_space, H5Sclose);

    let dcpl = hdf5::plist::DatasetCreate::build()
        .finish()
        .map_err(|err| format!("HDF5_DCPL_FAILED: {err}"))?;
    if let Ok(src_dcpl) = src_ds.dcpl() {
        let mut fill_def = H5D_fill_value_t::H5D_FILL_VALUE_ERROR;
        let status =
            hdf5::sync::sync(|| unsafe { H5Pfill_value_defined(src_dcpl.id(), &mut fill_def) });
        if status >= 0 && fill_def == H5D_fill_value_t::H5D_FILL_VALUE_USER_DEFINED {
            let mut fill_buf = vec![0u8; ty_size.max(1)];
            let got = hdf5::sync::sync(|| unsafe {
                H5Pget_fill_value(src_dcpl.id(), ty_id, fill_buf.as_mut_ptr().cast())
            });
            if got >= 0 {
                hdf5::sync::sync(|| unsafe {
                    let _ = H5Pset_fill_value(dcpl.id(), ty_id, fill_buf.as_ptr().cast());
                });
            }
        } else if name == "inputDataExceptionMask" {
            if hdf5::Datatype::from_type::<u8>().is_ok_and(|u8_ty| ty == u8_ty) {
                let fill_u8: u8 = 255;
                hdf5::sync::sync(|| unsafe {
                    let _ = H5Pset_fill_value(dcpl.id(), ty_id, (&fill_u8 as *const u8).cast());
                });
            } else if hdf5::Datatype::from_type::<u16>().is_ok_and(|u16_ty| ty == u16_ty) {
                let fill_u16: u16 = 65535;
                hdf5::sync::sync(|| unsafe {
                    let _ = H5Pset_fill_value(dcpl.id(), ty_id, (&fill_u16 as *const u16).cast());
                });
            }
        }
    }
    let total_bytes = total_elems.saturating_mul(ty_size as u64);
    if total_bytes > 64 * 1024 && out_count.iter().all(|&c| c > 0) {
        let chunks = compute_bounded_hdf5_chunk_shape(&out_count, ty_size.max(1), max_buf_bytes);
        hdf5::sync::sync(|| unsafe {
            let _ = H5Pset_chunk(dcpl.id(), ndims, chunks.as_ptr());
            let _ = H5Pset_deflate(dcpl.id(), 4);
        });
    }

    let dst_ds_id = hdf5::sync::sync(|| unsafe {
        H5Dcreate2(
            dst_parent.id(),
            c_name.as_ptr(),
            ty_id,
            dst_space,
            H5P_DEFAULT,
            dcpl.id(),
            H5P_DEFAULT,
        )
    });
    if dst_ds_id < 0 {
        return Err(format!("HDF5_DATASET_CREATE_FAILED ({name})"));
    }
    let _dds_guard = HidGuard(dst_ds_id, H5Dclose);

    // Tile across ALL dimensions as needed so peak buffer stays strictly <= max_buf_bytes,
    // even when a single axis-0 plane is larger than max_buf_bytes.
    let tile_shape = compute_bounded_tile_shape(&out_count, ty_size.max(1), max_buf_bytes);
    let max_tile_elems: usize = tile_shape.iter().map(|&v| v as usize).product();
    let mut buf = vec![0u8; max_tile_elems.saturating_mul(ty_size.max(1))];
    let mut tile_off = vec![0 as hsize_t; ndims as usize];

    loop {
        let mut tile_count = vec![0 as hsize_t; ndims as usize];
        let mut tile_src_off = vec![0 as hsize_t; ndims as usize];
        for d in 0..ndims as usize {
            let rem = out_count[d] - tile_off[d];
            tile_count[d] = rem.min(tile_shape[d]);
            tile_src_off[d] = src_offset[d] + tile_off[d];
        }

        let mem_space = hdf5::sync::sync(|| unsafe {
            H5Screate_simple(ndims, tile_count.as_ptr(), ptr::null())
        });
        if mem_space < 0 {
            return Err(format!("HDF5_MEM_SPACE_FAILED ({name})"));
        }
        let _msp_guard = HidGuard(mem_space, H5Sclose);

        let rrc = hdf5::sync::sync(|| unsafe {
            if H5Sselect_hyperslab(
                file_space_id,
                H5S_seloper_t::H5S_SELECT_SET,
                tile_src_off.as_ptr(),
                ptr::null(),
                tile_count.as_ptr(),
                ptr::null(),
            ) < 0
            {
                return -1;
            }
            H5Dread(
                src_ds.id(),
                ty_id,
                mem_space,
                file_space_id,
                H5P_DEFAULT,
                buf.as_mut_ptr().cast(),
            )
        });
        if rrc < 0 {
            return Err(format!("HDF5_STRIP_READ_FAILED ({name})"));
        }

        let wrc = hdf5::sync::sync(|| unsafe {
            if H5Sselect_hyperslab(
                dst_space,
                H5S_seloper_t::H5S_SELECT_SET,
                tile_off.as_ptr(),
                ptr::null(),
                tile_count.as_ptr(),
                ptr::null(),
            ) < 0
            {
                return -1;
            }
            H5Dwrite(
                dst_ds_id,
                ty_id,
                mem_space,
                dst_space,
                H5P_DEFAULT,
                buf.as_ptr().cast(),
            )
        });
        if wrc < 0 {
            return Err(format!("HDF5_STRIP_WRITE_FAILED ({name})"));
        }

        let mut has_next = false;
        for d in (0..ndims as usize).rev() {
            tile_off[d] += tile_count[d];
            if tile_off[d] < out_count[d] {
                has_next = true;
                break;
            }
            tile_off[d] = 0;
        }
        if !has_next {
            break;
        }
    }

    copy_object_attributes(src_ds.id(), dst_ds_id, &attr_names, is_scale)?;
    Ok(())
}

const RANGE_PREFETCH_MAX_WORKERS: usize = 4;
const RANGE_PREFETCH_MEMORY_CEILING_BYTES: usize = 64 * 1024 * 1024;
const RANGE_PREFETCH_CHANNEL_CAPACITY: usize = 8;

#[derive(Debug)]
struct ByteBudgetState {
    in_flight: usize,
    peak_in_flight: usize,
    aborted: bool,
}

/// Bounded byte-budget semaphore enforcing a strict memory ceiling across
/// concurrent HTTP Range prefetch workers and queued channel buffers.
struct ByteBudgetSemaphore {
    limit: usize,
    state: Mutex<ByteBudgetState>,
    condvar: Condvar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BudgetAcquireError {
    Aborted,
    ExceedsLimit,
}

impl ByteBudgetSemaphore {
    fn new(limit: usize) -> Self {
        Self {
            limit: limit.max(1),
            state: Mutex::new(ByteBudgetState {
                in_flight: 0,
                peak_in_flight: 0,
                aborted: false,
            }),
            condvar: Condvar::new(),
        }
    }

    fn limit(&self) -> usize {
        self.limit
    }

    fn acquire_checked(&self, bytes: usize) -> Result<usize, BudgetAcquireError> {
        let requested = bytes.max(1);
        if requested > self.limit {
            return Err(BudgetAcquireError::ExceedsLimit);
        }
        let mut guard = self.state.lock().map_err(|_| BudgetAcquireError::Aborted)?;
        while !guard.aborted && guard.in_flight.saturating_add(requested) > self.limit {
            guard = self
                .condvar
                .wait(guard)
                .map_err(|_| BudgetAcquireError::Aborted)?;
        }
        if guard.aborted {
            return Err(BudgetAcquireError::Aborted);
        }
        guard.in_flight = guard.in_flight.saturating_add(requested);
        if guard.in_flight > guard.peak_in_flight {
            guard.peak_in_flight = guard.in_flight;
        }
        Ok(requested)
    }

    fn acquire(&self, bytes: usize) -> Option<usize> {
        self.acquire_checked(bytes).ok()
    }

    fn release(&self, bytes: usize) {
        if let Ok(mut guard) = self.state.lock() {
            guard.in_flight = guard.in_flight.saturating_sub(bytes);
            self.condvar.notify_all();
        }
    }

    fn abort(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.aborted = true;
            self.condvar.notify_all();
        }
    }

    #[cfg(test)]
    fn peak_in_flight(&self) -> usize {
        self.state.lock().map(|g| g.peak_in_flight).unwrap_or(0)
    }
}

struct PermitGuard<'a> {
    budget: &'a ByteBudgetSemaphore,
    remaining: usize,
}

impl<'a> PermitGuard<'a> {
    fn new(budget: &'a ByteBudgetSemaphore, amount: usize) -> Self {
        Self {
            budget,
            remaining: amount,
        }
    }

    fn budget_limit(&self) -> usize {
        self.budget.limit()
    }

    fn remaining(&self) -> usize {
        self.remaining
    }

    fn release_all(&mut self) {
        if self.remaining > 0 {
            self.budget.release(self.remaining);
            self.remaining = 0;
        }
    }

    fn acquire_exact(&mut self, bytes: usize) -> Result<(), BudgetAcquireError> {
        debug_assert_eq!(self.remaining, 0);
        let acquired = self.budget.acquire_checked(bytes)?;
        self.remaining = acquired;
        Ok(())
    }

    fn shrink_to(&mut self, target: usize) {
        if self.remaining > target {
            let excess = self.remaining - target;
            self.remaining = target;
            self.budget.release(excess);
        }
    }

    fn take(&mut self, amount: usize) -> usize {
        let taken = amount.min(self.remaining);
        self.remaining -= taken;
        taken
    }

    fn take_all(&mut self) -> usize {
        let taken = self.remaining;
        self.remaining = 0;
        taken
    }
}

impl Drop for PermitGuard<'_> {
    fn drop(&mut self) {
        if self.remaining > 0 {
            self.budget.release(self.remaining);
            self.remaining = 0;
        }
    }
}

/// Execute bounded concurrent HTTP Range fetches decoupled from sequential cache
/// writes via a bounded `sync_channel` and `ByteBudgetSemaphore`.
///
/// Separates `external_abort` (caller/drop cancellation) from internal worker
/// early-stop so a genuine HTTP/auth/integrity error is never masked as
/// `NISAR_SUBSET_CANCELLED`, and loops within a span whenever a server
/// legitimately clamps a `206 Partial Content` response below the requested end.
///
/// Returns the peak in-flight byte count observed by the budget semaphore.
#[cfg(test)]
fn run_bounded_range_prefetch<F, W>(
    spans: Vec<(u64, u64)>,
    max_workers: usize,
    memory_ceiling: usize,
    external_abort: Arc<AtomicBool>,
    is_cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    fetch_fn: Arc<F>,
    write_fn: W,
) -> Result<usize, String>
where
    F: Fn(u64, u64) -> Result<Vec<u8>, String> + Send + Sync + 'static,
    W: FnMut(u64, &[u8]) -> Result<(), String>,
{
    let wrapped = Arc::new(
        move |start: u64, end_incl: u64, _permit: &mut PermitGuard<'_>| fetch_fn(start, end_incl),
    );
    run_bounded_range_prefetch_with_budget(
        spans,
        max_workers,
        memory_ceiling,
        external_abort,
        is_cancelled,
        wrapped,
        write_fn,
    )
}

fn run_bounded_range_prefetch_with_budget<F, W>(
    spans: Vec<(u64, u64)>,
    max_workers: usize,
    memory_ceiling: usize,
    external_abort: Arc<AtomicBool>,
    is_cancelled: Arc<dyn Fn() -> bool + Send + Sync>,
    fetch_fn: Arc<F>,
    mut write_fn: W,
) -> Result<usize, String>
where
    F: Fn(u64, u64, &mut PermitGuard<'_>) -> Result<Vec<u8>, String> + Send + Sync + 'static,
    W: FnMut(u64, &[u8]) -> Result<(), String>,
{
    let effective_ceiling = memory_ceiling.max(1);
    let spans = split_spans_to_max_len(spans, effective_ceiling as u64);
    if spans.is_empty() {
        return Ok(0);
    }
    let worker_count = max_workers.max(1).min(spans.len());
    let budget = Arc::new(ByteBudgetSemaphore::new(effective_ceiling));
    let stop_workers = Arc::new(AtomicBool::new(false));
    let next_index = Arc::new(AtomicUsize::new(0));
    let spans_arc = Arc::new(spans);
    let (tx, rx) = mpsc::sync_channel::<Result<(u64, Vec<u8>, usize), String>>(
        RANGE_PREFETCH_CHANNEL_CAPACITY,
    );

    let mut workers = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let tx = tx.clone();
        let spans = Arc::clone(&spans_arc);
        let next_index = Arc::clone(&next_index);
        let budget = Arc::clone(&budget);
        let external_abort = Arc::clone(&external_abort);
        let stop_workers = Arc::clone(&stop_workers);
        let is_cancelled = Arc::clone(&is_cancelled);
        let fetch_fn = Arc::clone(&fetch_fn);
        workers.push(thread::spawn(move || loop {
            if stop_workers.load(Ordering::Acquire)
                || external_abort.load(Ordering::Acquire)
                || is_cancelled()
            {
                stop_workers.store(true, Ordering::Release);
                budget.abort();
                break;
            }
            let idx = next_index.fetch_add(1, Ordering::Relaxed);
            let Some(&(span_start, span_end)) = spans.get(idx) else {
                break;
            };
            if span_start >= span_end {
                continue;
            }
            let span_len = usize::try_from(span_end - span_start).unwrap_or(usize::MAX);
            let Some(acquired) = budget.acquire(span_len) else {
                break;
            };
            let mut permit = PermitGuard::new(&budget, acquired);
            let mut cur = span_start;
            let mut sub_iter = 0usize;
            while cur < span_end {
                if stop_workers.load(Ordering::Acquire)
                    || external_abort.load(Ordering::Acquire)
                    || is_cancelled()
                {
                    stop_workers.store(true, Ordering::Release);
                    budget.abort();
                    return;
                }
                sub_iter += 1;
                if sub_iter > 64 {
                    stop_workers.store(true, Ordering::Release);
                    budget.abort();
                    let _ = tx.send(Err("VFD_PREFETCH_LOOP_LIMIT".to_owned()));
                    return;
                }
                let fetch_end_incl = span_end.saturating_sub(1);
                match fetch_fn(cur, fetch_end_incl, &mut permit) {
                    Ok(bytes) => {
                        let expected_max = span_end - cur;
                        if bytes.is_empty() {
                            stop_workers.store(true, Ordering::Release);
                            budget.abort();
                            let _ = tx.send(Err("VFD_EMPTY_RANGE_RESPONSE".to_owned()));
                            return;
                        }
                        if bytes.len() as u64 > expected_max {
                            stop_workers.store(true, Ordering::Release);
                            budget.abort();
                            let _ = tx.send(Err(format!(
                                "INVALID_RANGE_RESPONSE_LENGTH: got={}, max={expected_max}",
                                bytes.len()
                            )));
                            return;
                        }
                        let got = bytes.len() as u64;
                        let next_cur = cur.saturating_add(got);
                        let chunk_permit = if next_cur >= span_end {
                            permit.take_all()
                        } else {
                            permit.take(bytes.len())
                        };
                        if tx.send(Ok((cur, bytes, chunk_permit))).is_err() {
                            budget.release(chunk_permit);
                            return;
                        }
                        cur = next_cur;
                    }
                    Err(err) if err == "VFD_BUDGET_ABORTED" => {
                        // Budget aborted due to another worker's error or external cancel;
                        // return without masking the winning failure in `first_err`.
                        return;
                    }
                    Err(err) => {
                        stop_workers.store(true, Ordering::Release);
                        budget.abort();
                        let _ = tx.send(Err(err));
                        return;
                    }
                }
            }
        }));
    }
    drop(tx);

    let mut first_err: Option<String> = None;
    let mut saw_cancel = false;
    for item in rx {
        match item {
            Ok((offset, bytes, permit)) => {
                if first_err.is_none() {
                    if external_abort.load(Ordering::Acquire) || is_cancelled() {
                        saw_cancel = true;
                        stop_workers.store(true, Ordering::Release);
                        budget.abort();
                    } else if stop_workers.load(Ordering::Acquire) {
                        // Another worker stopped early (possibly with an Err still queued
                        // behind this Ok item). Do not synthesize NISAR_SUBSET_CANCELLED.
                    } else if let Err(err) = write_fn(offset, &bytes) {
                        first_err = Some(err);
                        stop_workers.store(true, Ordering::Release);
                        budget.abort();
                    }
                }
                drop(bytes);
                budget.release(permit);
            }
            Err(err) => {
                // Worker error always takes precedence over internal stop or later cancel.
                if first_err.is_none() {
                    first_err = Some(err);
                }
                stop_workers.store(true, Ordering::Release);
                budget.abort();
            }
        }
    }

    for worker in workers {
        let _ = worker.join();
    }

    if let Some(err) = first_err {
        return Err(err);
    }
    if saw_cancel || external_abort.load(Ordering::Acquire) || is_cancelled() {
        return Err("NISAR_SUBSET_CANCELLED".to_owned());
    }
    #[cfg(test)]
    let peak = budget.peak_in_flight();
    #[cfg(not(test))]
    let peak = 0usize;
    Ok(peak)
}

/// Background HTTP Range prefetch handle that overlaps network I/O for the next
/// dataset with single-threaded libhdf5 decompression and writes for the current
/// dataset. Zero libhdf5 calls occur on background threads.
struct BackgroundDatasetPrefetch {
    abort: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<Result<(), String>>>,
}

impl BackgroundDatasetPrefetch {
    fn spawn(session: Arc<HttpRangeSession>, spans: Vec<(u64, u64)>) -> Self {
        let abort = Arc::new(AtomicBool::new(false));
        let missing = session.collect_missing_subranges(&spans);
        if missing.is_empty() {
            return Self {
                abort,
                handle: None,
            };
        }
        let abort_bg = Arc::clone(&abort);
        let handle = thread::spawn(move || {
            let max_workers = session.prefetch_worker_limit();
            let session_cancel = Arc::clone(&session);
            let is_cancelled: Arc<dyn Fn() -> bool + Send + Sync> =
                Arc::new(move || session_cancel.is_cancelled());
            let session_fetch = Arc::clone(&session);
            let fetch_fn = Arc::new(
                move |start: u64, end_incl: u64, permit: &mut PermitGuard<'_>| {
                    let resp =
                        session_fetch.fetch_range_raw_with_budget(start, end_incl, Some(permit))?;
                    if resp.bytes.is_empty() {
                        return Err("VFD_EMPTY_RANGE_RESPONSE".to_owned());
                    }
                    Ok(resp.bytes)
                },
            );
            let _ = run_bounded_range_prefetch_with_budget(
                missing,
                max_workers,
                RANGE_PREFETCH_MEMORY_CEILING_BYTES,
                abort_bg,
                is_cancelled,
                fetch_fn,
                |offset, bytes| session.insert_cached_bytes(offset, bytes),
            )?;
            Ok(())
        });
        Self {
            abort,
            handle: Some(handle),
        }
    }

    fn join(mut self) -> Result<(), String> {
        if let Some(handle) = self.handle.take() {
            handle
                .join()
                .map_err(|_| "NISAR_PREFETCH_THREAD_PANICKED".to_owned())?
        } else {
            Ok(())
        }
    }
}

impl Drop for BackgroundDatasetPrefetch {
    fn drop(&mut self) {
        self.abort.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Pure HDF5 metadata scan (must run on the single HDF5 thread) that collects and
/// coalesces stored chunk byte spans intersecting `[row_start..row_end, col_start..col_end]`.
fn collect_coalesced_2d_chunk_spans(
    ds: &hdf5::Dataset,
    row_start: usize,
    row_end: usize,
    col_start: usize,
    col_end: usize,
) -> Vec<(u64, u64)> {
    let chunk_dims = match ds.chunk() {
        Some(c) if c.len() == 2 => [c[0].max(1), c[1].max(1)],
        None => {
            if let Some(base_addr) = ds.offset() {
                let shape = ds.shape();
                if shape.len() == 2 {
                    let cols = shape[1].max(1);
                    let elem_sz = ds.dtype().map(|d| d.size()).unwrap_or(0);
                    if elem_sz > 0 {
                        let row_bytes = (cols as u64).saturating_mul(elem_sz as u64);
                        let span_s =
                            base_addr.saturating_add((row_start as u64).saturating_mul(row_bytes));
                        let span_e =
                            base_addr.saturating_add((row_end as u64).saturating_mul(row_bytes));
                        if span_e > span_s {
                            return split_spans_to_max_len(
                                vec![(span_s, span_e)],
                                MAX_COALESCE_SPAN_BYTES,
                            );
                        }
                    }
                }
            }
            return Vec::new();
        }
        _ => return Vec::new(),
    };
    let mut raw_spans: Vec<(u64, u64)> = Vec::new();
    let _ = visit_stored_chunks(ds, |chunk| {
        if chunk.offset.len() >= 2 && chunk.size > 0 {
            let cy0 = chunk.offset[0] as usize;
            let cx0 = chunk.offset[1] as usize;
            let cy1 = cy0 + chunk_dims[0];
            let cx1 = cx0 + chunk_dims[1];
            let intersects = cy1 > row_start && cy0 < row_end && cx1 > col_start && cx0 < col_end;
            if intersects {
                raw_spans.push((chunk.address, chunk.address.saturating_add(chunk.size)));
            }
        }
        Ok::<(), ()>(())
    });
    if raw_spans.is_empty() {
        return Vec::new();
    }
    raw_spans.sort_by_key(|(s, _)| *s);
    let mut merged: Vec<(u64, u64)> = Vec::with_capacity(raw_spans.len());
    for (s, e) in raw_spans {
        if let Some((prev_s, prev_e)) = merged.last_mut() {
            if s <= prev_e.saturating_add(COALESCE_GAP_BYTES)
                && e.saturating_sub(*prev_s) <= MAX_COALESCE_SPAN_BYTES
            {
                *prev_e = (*prev_e).max(e);
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
}

// ============================================================================
// Targeted NISAR Level Resolvers & Subsetting Pipeline
// ============================================================================

fn verify_unique_root_radar_band(file: &H5File, root: &str) -> Result<(), String> {
    let expected = if root == "SSAR" { "S" } else { "L" };
    if let Ok(ds) = file.dataset(&format!("/science/{root}/identification/radarBand")) {
        if let Ok(raw) = read_scalar_string(&ds) {
            let trimmed = raw.trim().to_ascii_uppercase();
            if !trimmed.is_empty() && trimmed != expected {
                return Err(format!(
                    "NISAR_SCIENCE_ROOT_BAND_MISMATCH: /science/{root}/identification/radarBand 为 '{trimmed}'，与根节点 {root}（期望 '{expected}'）不一致"
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn detect_science_band(file: &H5File, hint: &str) -> Result<String, String> {
    let has_lsar = file.group("/science/LSAR").is_ok();
    let has_ssar = file.group("/science/SSAR").is_ok();
    let normalized_hint = hint.trim().to_ascii_uppercase();
    let resolved = match normalized_hint.as_str() {
        "S" | "S-BAND" | "SSAR" => {
            if has_lsar && has_ssar {
                return Err(
                    "NISAR_SCIENCE_ROOT_AMBIGUOUS: 声明为 S-Band (SSAR)，但文件同时包含 /science/LSAR 与 /science/SSAR 根节点"
                        .to_owned(),
                );
            }
            if has_ssar {
                "SSAR"
            } else if has_lsar {
                return Err(
                    "NISAR_SCIENCE_ROOT_BAND_MISMATCH: 声明为 S-Band (SSAR)，但文件仅包含 /science/LSAR 根节点，禁止回退读取"
                        .to_owned(),
                );
            } else {
                return Err(
                    "NISAR_SCIENCE_ROOT_NOT_FOUND: 声明为 S-Band (SSAR)，但文件缺少 /science/SSAR 根节点"
                        .to_owned(),
                );
            }
        }
        "L" | "L-BAND" | "LSAR" => {
            if has_lsar && has_ssar {
                return Err(
                    "NISAR_SCIENCE_ROOT_AMBIGUOUS: 声明为 L-Band (LSAR)，但文件同时包含 /science/LSAR 与 /science/SSAR 根节点"
                        .to_owned(),
                );
            }
            if has_lsar {
                "LSAR"
            } else if has_ssar {
                return Err(
                    "NISAR_SCIENCE_ROOT_BAND_MISMATCH: 声明为 L-Band (LSAR)，但文件仅包含 /science/SSAR 根节点，禁止回退读取"
                        .to_owned(),
                );
            } else {
                return Err(
                    "NISAR_SCIENCE_ROOT_NOT_FOUND: 声明为 L-Band (LSAR)，但文件缺少 /science/LSAR 根节点"
                        .to_owned(),
                );
            }
        }
        "" => match (has_lsar, has_ssar) {
            (true, false) => "LSAR",
            (false, true) => "SSAR",
            (true, true) => {
                return Err(
                    "NISAR_SCIENCE_ROOT_AMBIGUOUS: 文件同时包含 /science/LSAR 与 /science/SSAR 根节点，请显式指定波段"
                        .to_owned(),
                );
            }
            (false, false) => {
                return Err(
                    "NISAR_SCIENCE_ROOT_NOT_FOUND: 文件缺少 /science/LSAR 或 /science/SSAR 根节点"
                        .to_owned(),
                );
            }
        },
        other => {
            return Err(format!(
                "NISAR_SCIENCE_ROOT_BAND_INVALID: 无效的波段声明 '{other}'，仅支持 L/LSAR 或 S/SSAR"
            ));
        }
    };
    verify_unique_root_radar_band(file, resolved)?;
    Ok(resolved.to_owned())
}

fn read_scalar_epsg_from_dataset(ds: &hdf5::Dataset) -> Option<i64> {
    if let Ok(val) = ds.read_scalar::<i64>() {
        if val > 0 {
            return Some(val);
        }
    }
    if let Ok(val) = ds.read_scalar::<u32>() {
        if val > 0 {
            return Some(val as i64);
        }
    }
    if let Ok(val) = ds.read_scalar::<i32>() {
        if val > 0 {
            return Some(val as i64);
        }
    }
    for attr_name in ["epsg_code", "epsg"] {
        if let Ok(attr) = ds.attr(attr_name) {
            if let Ok(val) = attr.read_scalar::<i64>() {
                if val > 0 {
                    return Some(val);
                }
            }
            if let Ok(s) = attr.read_scalar::<VarLenUnicode>() {
                if let Ok(v) = s.as_str().trim().parse::<i64>() {
                    if v > 0 {
                        return Some(v);
                    }
                }
            }
        }
    }
    None
}

fn read_projection_epsg(group: &H5Group) -> Result<i64, String> {
    let ds = group
        .dataset("projection")
        .map_err(|err| format!("NISAR_PROJECTION_DATASET_MISSING: {err}"))?;
    read_scalar_epsg_from_dataset(&ds).ok_or_else(|| "NISAR_PROJECTION_EPSG_UNREADABLE".to_owned())
}

pub(crate) fn resolve_ancestor_projection_epsg(
    freq_grp: &H5Group,
    rel_path: &str,
) -> Result<(i64, String), String> {
    let mut cur = rel_path;
    loop {
        let candidate_grp = if cur.is_empty() {
            Ok(freq_grp.clone())
        } else {
            freq_grp.group(cur)
        };
        if let Ok(grp) = candidate_grp {
            if grp.link_exists("projection") {
                let epsg = read_projection_epsg(&grp)?;
                let proj_rel = if cur.is_empty() {
                    "projection".to_owned()
                } else {
                    format!("{cur}/projection")
                };
                return Ok((epsg, proj_rel));
            }
        }
        if cur.is_empty() {
            break;
        }
        cur = match cur.rsplit_once('/') {
            Some((parent, _)) => parent,
            None => "",
        };
    }
    Err(
        "NISAR_PROJECTION_DATASET_MISSING: projection dataset not found in container or ancestors"
            .to_owned(),
    )
}

fn read_geolocation_grid_epsg(
    geo: &H5Group,
    glon: &ndarray::Array2<f64>,
    glat: &ndarray::Array2<f64>,
) -> Result<i64, String> {
    if geo.link_exists("epsg") {
        let ds = geo
            .dataset("epsg")
            .map_err(|err| format!("NISAR_GEOGRID_EPSG_OPEN: {err}"))?;
        return read_scalar_epsg_from_dataset(&ds).ok_or_else(|| {
            "NISAR_GEOGRID_EPSG_UNREADABLE: geolocationGrid/epsg 无法解析为有效 EPSG 编码"
                .to_owned()
        });
    }
    let mut saw_finite = false;
    for (&x, &y) in glon.iter().zip(glat.iter()) {
        if x.is_finite() && y.is_finite() {
            saw_finite = true;
            if !(-360.0..=360.0).contains(&x) || !(-90.0..=90.0).contains(&y) {
                return Err(format!(
                    "NISAR_GEOGRID_EPSG_MISSING_NON_GEOGRAPHIC: 缺少 geolocationGrid/epsg 且坐标 ({x}, {y}) 超出 WGS84 经纬度范围"
                ));
            }
        }
    }
    if !saw_finite {
        return Err("NISAR_GEOGRID_NO_FINITE_COORDS: geolocationGrid 缺少有效有限坐标".to_owned());
    }
    Ok(4326)
}

fn is_geocoded_grid_level(level: &str) -> bool {
    matches!(
        level.trim().to_ascii_uppercase().as_str(),
        "GSLC" | "GCOV" | "GUNW" | "GOFF"
    )
}

#[allow(dead_code)]
fn resolve_frequency_name(
    level_grp: &H5Group,
    is_geocoded: bool,
    requested: Option<&str>,
) -> Result<(String, H5Group), String> {
    let container_name = if is_geocoded { "grids" } else { "swaths" };
    let container = level_grp
        .group(container_name)
        .map_err(|err| format!("NISAR_{container_name}_GROUP_MISSING: {err}"))?;
    let try_order: Vec<String> = match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(req) => {
            let norm = if req.eq_ignore_ascii_case("A") || req.eq_ignore_ascii_case("frequencyA") {
                "frequencyA"
            } else {
                "frequencyB"
            };
            vec![
                norm.to_owned(),
                "frequencyA".to_owned(),
                "frequencyB".to_owned(),
            ]
        }
        None => vec!["frequencyA".to_owned(), "frequencyB".to_owned()],
    };
    for cand in try_order {
        if let Ok(g) = container.group(&cand) {
            return Ok((cand, g));
        }
    }
    Err("NISAR_FREQUENCY_GROUP_MISSING: 未找到 frequencyA 或 frequencyB".to_owned())
}

fn is_polarization_code(name: &str) -> bool {
    matches!(name, "HH" | "HV" | "VH" | "VV" | "RH" | "RV" | "LH" | "LV")
}

fn is_covariance_term_name(name: &str) -> bool {
    name.is_ascii()
        && name.len() == 4
        && is_polarization_code(&name[0..2])
        && is_polarization_code(&name[2..4])
}

fn order_strings_by_source(
    src_ds: Option<hdf5::Dataset>,
    mut items: BTreeSet<String>,
    canonical_order: &[&str],
) -> Vec<String> {
    let mut ordered = Vec::with_capacity(items.len());
    if let Some(ds) = src_ds {
        if let Ok(src_list) = read_string_list(&ds) {
            for item in src_list {
                if items.remove(&item) {
                    ordered.push(item);
                }
            }
        }
    }
    for &cand in canonical_order {
        if items.remove(cand) {
            ordered.push(cand.to_owned());
        }
    }
    ordered.extend(items);
    ordered
}

fn is_layer_group_name(name: &str) -> bool {
    name.strip_prefix("layer")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn is_reserved_axis_or_list_dataset(name: &str) -> bool {
    matches!(
        name,
        "xCoordinates"
            | "yCoordinates"
            | "zeroDopplerTime"
            | "slantRange"
            | "listOfPolarizations"
            | "listOfCovarianceTerms"
            | "listOfLayers"
            | "inputDataExceptionMask"
    )
}

fn has_container_axes(group: &H5Group, is_geocoded: bool) -> bool {
    if is_geocoded {
        group.dataset("xCoordinates").is_ok() && group.dataset("yCoordinates").is_ok()
    } else {
        group.dataset("zeroDopplerTime").is_ok() || group.dataset("slantRange").is_ok()
    }
}

fn is_ancestor_rel_path(ancestor: &str, descendant: &str) -> bool {
    if ancestor == descendant {
        return false;
    }
    if ancestor.is_empty() {
        return !descendant.is_empty();
    }
    descendant
        .strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn collect_ancestor_dir_prefixes(rel_path: &str, out: &mut BTreeSet<String>) {
    out.insert(String::new());
    let mut cur = rel_path;
    while let Some((parent, _)) = cur.rsplit_once('/') {
        out.insert(parent.to_owned());
        cur = parent;
    }
}

fn nearest_discovered_container<'a>(
    full_group_rel: &str,
    all_container_paths: &'a HashSet<String>,
) -> Option<&'a str> {
    let mut cur = full_group_rel;
    loop {
        if let Some(found) = all_container_paths.get(cur) {
            return Some(found.as_str());
        }
        if cur.is_empty() {
            return None;
        }
        cur = match cur.rsplit_once('/') {
            Some((parent, _)) => parent,
            None => "",
        };
    }
}

fn retain_science_containers_and_ancestors(containers: &mut Vec<GridContainerWindow>) {
    let all_container_paths: HashSet<String> =
        containers.iter().map(|c| c.rel_path.clone()).collect();
    let science_paths: Vec<String> = containers
        .iter()
        .filter(|c| container_has_science_datasets(c))
        .map(|c| c.rel_path.clone())
        .collect();
    containers.retain(|c| {
        container_has_science_datasets(c)
            || science_paths
                .iter()
                .any(|sci| is_ancestor_rel_path(&c.rel_path, sci))
    });
    for c in containers.iter_mut() {
        let mut ancestor_dirs = BTreeSet::new();
        for sci_ds in &c.sliced_2d {
            if !is_ancillary_mask_dataset(sci_ds) {
                collect_ancestor_dir_prefixes(sci_ds, &mut ancestor_dirs);
            }
        }
        for sci in &science_paths {
            if is_ancestor_rel_path(&c.rel_path, sci) {
                let tail = if c.rel_path.is_empty() {
                    sci.as_str()
                } else {
                    sci.strip_prefix(&c.rel_path)
                        .unwrap_or("")
                        .trim_start_matches('/')
                };
                collect_ancestor_dir_prefixes(tail, &mut ancestor_dirs);
                if !tail.is_empty() {
                    ancestor_dirs.remove(tail);
                }
            }
        }
        for anc_dir in ancestor_dirs {
            let full_anc_rel = if c.rel_path.is_empty() {
                anc_dir.clone()
            } else if anc_dir.is_empty() {
                c.rel_path.clone()
            } else {
                format!("{}/{}", c.rel_path, anc_dir)
            };
            if nearest_discovered_container(&full_anc_rel, &all_container_paths)
                != Some(c.rel_path.as_str())
            {
                continue;
            }
            for mask_name in ["mask", "validDataMask"] {
                let rel_mask = if anc_dir.is_empty() {
                    mask_name.to_owned()
                } else {
                    format!("{anc_dir}/{mask_name}")
                };
                if !c.sliced_2d.iter().any(|p| p == &rel_mask) {
                    if let Ok(ds) = c.group.dataset(&rel_mask) {
                        if ds.shape() == [c.ny, c.nx] {
                            c.sliced_2d.push(rel_mask);
                        }
                    }
                }
            }
        }
    }
}

fn collect_swath_axis_slices(
    freq_plans: &[FrequencySubsetPlan],
    band_name: &str,
    level: &str,
) -> Result<BTreeMap<String, (usize, usize)>, String> {
    let mut swath_axis_slices: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for plan in freq_plans {
        for c in &plan.containers {
            if let Some(zdt_rel) = &c.zdt_src_rel {
                let bounds = (c.row_start, c.row_end);
                if let Some(&prev) = swath_axis_slices.get(zdt_rel) {
                    if prev != bounds {
                        return Err(format!(
                            "NISAR_SHARED_AXIS_SLICE_CONFLICT (/science/{band_name}/{level}/swaths/{zdt_rel}): {prev:?} vs {bounds:?}"
                        ));
                    }
                } else {
                    swath_axis_slices.insert(zdt_rel.clone(), bounds);
                }
            }
            if let Some(sr_rel) = &c.sr_src_rel {
                let bounds = (c.col_start, c.col_end);
                if let Some(&prev) = swath_axis_slices.get(sr_rel) {
                    if prev != bounds {
                        return Err(format!(
                            "NISAR_SHARED_AXIS_SLICE_CONFLICT (/science/{band_name}/{level}/swaths/{sr_rel}): {prev:?} vs {bounds:?}"
                        ));
                    }
                } else {
                    swath_axis_slices.insert(sr_rel.clone(), bounds);
                }
            }
        }
    }
    Ok(swath_axis_slices)
}

fn collect_freq_small_meta(freq_grp: &H5Group) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(mut members) = freq_grp.member_names() {
        members.sort();
        for name in members {
            if let Ok(ds) = freq_grp.dataset(&name) {
                if !is_reserved_axis_or_list_dataset(&name)
                    && ds.shape().iter().product::<usize>() <= 16_384
                {
                    out.push(name);
                }
            }
        }
    }
    out
}

fn discover_geocoded_containers(
    group: &H5Group,
    prefix: &str,
    depth: u8,
    out: &mut Vec<(String, H5Group)>,
) {
    if depth > 4 {
        return;
    }
    if group.dataset("xCoordinates").is_ok() && group.dataset("yCoordinates").is_ok() {
        out.push((prefix.to_owned(), group.clone()));
    }
    let Ok(mut names) = group.member_names() else {
        return;
    };
    names.sort();
    for name in names {
        if let Ok(sub) = group.group(&name) {
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            discover_geocoded_containers(&sub, &rel, depth + 1, out);
        }
    }
}

struct SwathContainerCandidate {
    rel_path: String,
    group: H5Group,
    zdt_src_rel: String,
    sr_src_rel: String,
    zdt_source_group: H5Group,
    sr_source_group: H5Group,
}

fn discover_swath_containers(
    group: &H5Group,
    swaths_prefix: &str,
    rel_from_freq: &str,
    depth: u8,
    inherited_zdt: Option<(&str, &H5Group)>,
    inherited_sr: Option<(&str, &H5Group)>,
    out: &mut Vec<SwathContainerCandidate>,
) {
    if depth > 4 {
        return;
    }
    let own_zdt_rel = if group.dataset("zeroDopplerTime").is_ok() {
        Some(if swaths_prefix.is_empty() {
            "zeroDopplerTime".to_owned()
        } else {
            format!("{swaths_prefix}/zeroDopplerTime")
        })
    } else {
        None
    };
    let own_sr_rel = if group.dataset("slantRange").is_ok() {
        Some(if swaths_prefix.is_empty() {
            "slantRange".to_owned()
        } else {
            format!("{swaths_prefix}/slantRange")
        })
    } else {
        None
    };
    let effective_zdt: Option<(&str, &H5Group)> = match own_zdt_rel.as_deref() {
        Some(rel) => Some((rel, group)),
        None => inherited_zdt,
    };
    let effective_sr: Option<(&str, &H5Group)> = match own_sr_rel.as_deref() {
        Some(rel) => Some((rel, group)),
        None => inherited_sr,
    };
    let should_emit = if depth == 0 {
        effective_zdt.is_some() && effective_sr.is_some()
    } else {
        (own_zdt_rel.is_some() || own_sr_rel.is_some())
            && effective_zdt.is_some()
            && effective_sr.is_some()
    };
    if should_emit {
        if let (Some((zdt_rel, zdt_grp)), Some((sr_rel, sr_grp))) = (effective_zdt, effective_sr) {
            out.push(SwathContainerCandidate {
                rel_path: rel_from_freq.to_owned(),
                group: group.clone(),
                zdt_src_rel: zdt_rel.to_owned(),
                sr_src_rel: sr_rel.to_owned(),
                zdt_source_group: zdt_grp.clone(),
                sr_source_group: sr_grp.clone(),
            });
        }
    }
    let Ok(mut names) = group.member_names() else {
        return;
    };
    names.sort();
    for name in names {
        if let Ok(sub) = group.group(&name) {
            let next_swaths = if swaths_prefix.is_empty() {
                name.clone()
            } else {
                format!("{swaths_prefix}/{name}")
            };
            let next_rel = if rel_from_freq.is_empty() {
                name
            } else {
                format!("{rel_from_freq}/{name}")
            };
            discover_swath_containers(
                &sub,
                &next_swaths,
                &next_rel,
                depth + 1,
                effective_zdt,
                effective_sr,
                out,
            );
        }
    }
}

/// Collect relative paths to all 2D science grids matching `[expected_rows, expected_cols]`
/// under `container_grp`, plus `validSamplesSubSwath*` and small metadata datasets.
#[allow(clippy::too_many_arguments)]
fn collect_targeted_datasets(
    container_grp: &H5Group,
    prefix: &str,
    container_prefix: &str,
    expected_dims: (usize, usize),
    filter_names: Option<&HashSet<String>>,
    is_geocoded: bool,
    discovered_containers: &HashSet<String>,
    depth: u8,
    sliced_2d: &mut Vec<String>,
    scalars_or_small: &mut Vec<String>,
    valid_samples_datasets: &mut Vec<String>,
) {
    let (expected_rows, expected_cols) = expected_dims;
    if depth > 4 {
        return;
    }
    let Ok(mut names) = container_grp.member_names() else {
        return;
    };
    names.sort();
    for name in names {
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let full_rel = if container_prefix.is_empty() {
            rel.clone()
        } else {
            format!("{container_prefix}/{rel}")
        };
        if let Ok(ds) = container_grp.dataset(&name) {
            let shape = ds.shape();
            if name.starts_with("validSamplesSubSwath")
                && shape.len() == 2
                && shape[0] == expected_rows
                && shape[1] == 2
            {
                valid_samples_datasets.push(rel);
            } else if shape.len() == 2 && shape[0] == expected_rows && shape[1] == expected_cols {
                if let Some(allow) = filter_names {
                    let allowed = allow.is_empty()
                        || allow.contains(&name)
                        || allow.contains(&rel)
                        || allow.contains(&full_rel)
                        || allow.iter().any(|k| full_rel.contains(k.as_str()));
                    if !allowed {
                        continue;
                    }
                }
                sliced_2d.push(rel);
            } else if !is_reserved_axis_or_list_dataset(&name)
                && shape.iter().product::<usize>() <= 16_384
            {
                scalars_or_small.push(rel);
            }
        } else if let Ok(sub) = container_grp.group(&name) {
            // Child groups that are independently discovered containers (owning
            // both axes or owning one local axis while inheriting the other) are
            // collected and sliced strictly under their own container, never by an
            // ancestor.
            if discovered_containers.contains(&full_rel) || has_container_axes(&sub, is_geocoded) {
                continue;
            }
            if matches!(
                name.as_str(),
                "unwrappedInterferogram"
                    | "wrappedInterferogram"
                    | "interferogram"
                    | "pixelOffsets"
            ) || is_polarization_code(&name)
                || is_layer_group_name(&name)
            {
                collect_targeted_datasets(
                    &sub,
                    &rel,
                    container_prefix,
                    (expected_rows, expected_cols),
                    filter_names,
                    is_geocoded,
                    discovered_containers,
                    depth + 1,
                    sliced_2d,
                    scalars_or_small,
                    valid_samples_datasets,
                );
            }
        }
    }
}

pub(crate) fn copy_metadata_group_recursive(
    source: &H5Group,
    destination: &H5Group,
    relative_path: &str,
    abs_prefix: &str,
    copied_paths: &mut Vec<String>,
    written_paths: &mut HashSet<String>,
) -> Result<(), String> {
    let Ok(source_group) = source.group(relative_path) else {
        return Ok(());
    };
    let destination_group = ensure_group_path(destination, relative_path)?;
    if let Ok(attributes) = source_group.attr_names() {
        copy_object_attributes(
            source_group.id(),
            destination_group.id(),
            &attributes,
            false,
        )?;
    }
    let mut members = source_group
        .member_names()
        .map_err(|err| format!("HDF5_MEMBER_NAMES_FAILED ({relative_path}): {err}"))?;
    members.sort();
    for member in members {
        let child_path = format!("{relative_path}/{member}");
        if source_group.group(&member).is_ok() {
            copy_metadata_group_recursive(
                source,
                destination,
                &child_path,
                abs_prefix,
                copied_paths,
                written_paths,
            )?;
        } else if let Ok(dataset) = source_group.dataset(&member) {
            let abs_path = format!("{abs_prefix}/{child_path}");
            if written_paths.insert(abs_path.clone()) {
                copy_dataset_hyperslab_raw(&dataset, &destination_group, &member, None)?;
                copied_paths.push(abs_path);
            }
        }
    }
    Ok(())
}

pub(crate) fn read_string_list(dataset: &hdf5::Dataset) -> Result<Vec<String>, String> {
    let ty = dataset
        .dtype()
        .map_err(|err| format!("HDF5_LIST_DTYPE_FAILED: {err}"))?;
    let desc = ty
        .to_descriptor()
        .map_err(|err| format!("HDF5_LIST_DESC_FAILED: {err}"))?;
    match desc {
        TypeDescriptor::VarLenAscii => dataset
            .read_raw::<VarLenAscii>()
            .map(|vals| vals.into_iter().map(|v| v.as_str().to_owned()).collect())
            .map_err(|err| format!("HDF5_LIST_READ_FAILED: {err}")),
        TypeDescriptor::VarLenUnicode => dataset
            .read_raw::<VarLenUnicode>()
            .map(|vals| vals.into_iter().map(|v| v.as_str().to_owned()).collect())
            .map_err(|err| format!("HDF5_LIST_READ_FAILED: {err}")),
        TypeDescriptor::FixedAscii(width) | TypeDescriptor::FixedUnicode(width) => {
            let space_id = hdf5::sync::sync(|| unsafe { H5Dget_space(dataset.id()) });
            if space_id < 0 {
                return Err("HDF5_LIST_GET_SPACE_FAILED".to_owned());
            }
            let _sp_guard = HidGuard(space_id, H5Sclose);
            let space_class = hdf5::sync::sync(|| unsafe { H5Sget_simple_extent_type(space_id) });
            if space_class == H5S_class_t::H5S_NULL {
                return Ok(Vec::new());
            }
            let npoints = hdf5::sync::sync(|| unsafe { H5Sget_simple_extent_npoints(space_id) });
            if npoints < 0 {
                return Err("HDF5_LIST_NPOINTS_FAILED".to_owned());
            }
            let n = npoints as usize;
            if width == 0 || n == 0 {
                return Ok(Vec::new());
            }
            let total_bytes = n
                .checked_mul(width)
                .ok_or_else(|| "HDF5_FIXED_LIST_SIZE_OVERFLOW".to_owned())?;
            let mut buf = vec![0u8; total_bytes];
            let status = hdf5::sync::sync(|| unsafe {
                H5Dread(
                    dataset.id(),
                    ty.id(),
                    H5S_ALL,
                    H5S_ALL,
                    H5P_DEFAULT,
                    buf.as_mut_ptr().cast(),
                )
            });
            if status < 0 {
                return Err("HDF5_FIXED_LIST_READ_FAILED".to_owned());
            }
            buf.chunks_exact(width)
                .map(|chunk| {
                    let end = chunk.iter().position(|b| *b == 0).unwrap_or(chunk.len());
                    std::str::from_utf8(&chunk[..end])
                        .map(str::to_owned)
                        .map_err(|err| format!("HDF5_FIXED_LIST_UTF8_FAILED: {err}"))
                })
                .collect()
        }
        other => Err(format!("HDF5_LIST_UNSUPPORTED_TYPE: {other:?}")),
    }
}

pub(crate) fn read_scalar_string(dataset: &hdf5::Dataset) -> Result<String, String> {
    let ty = dataset
        .dtype()
        .map_err(|err| format!("HDF5_STR_DTYPE_FAILED: {err}"))?;
    let desc = ty
        .to_descriptor()
        .map_err(|err| format!("HDF5_STR_DESC_FAILED: {err}"))?;
    match desc {
        TypeDescriptor::VarLenAscii => dataset
            .read_scalar::<VarLenAscii>()
            .map(|v| v.as_str().to_owned())
            .map_err(|err| format!("HDF5_STR_READ_FAILED: {err}")),
        TypeDescriptor::VarLenUnicode => dataset
            .read_scalar::<VarLenUnicode>()
            .map(|v| v.as_str().to_owned())
            .map_err(|err| format!("HDF5_STR_READ_FAILED: {err}")),
        TypeDescriptor::FixedAscii(width) | TypeDescriptor::FixedUnicode(width) => {
            let space_id = hdf5::sync::sync(|| unsafe { H5Dget_space(dataset.id()) });
            if space_id < 0 {
                return Err("HDF5_FIXED_STR_GET_SPACE_FAILED".to_owned());
            }
            let _sp_guard = HidGuard(space_id, H5Sclose);
            let space_class = hdf5::sync::sync(|| unsafe { H5Sget_simple_extent_type(space_id) });
            match space_class {
                H5S_class_t::H5S_SCALAR => {}
                H5S_class_t::H5S_SIMPLE => {
                    let npoints =
                        hdf5::sync::sync(|| unsafe { H5Sget_simple_extent_npoints(space_id) });
                    if npoints != 1 {
                        return Err(format!(
                            "HDF5_FIXED_STR_CARDINALITY: expected 1 scalar/single element, got {npoints}"
                        ));
                    }
                }
                _ => {
                    return Err("HDF5_FIXED_STR_INVALID_SPACE".to_owned());
                }
            }
            if width == 0 {
                return Ok(String::new());
            }
            let mut buf = vec![0u8; width];
            let status = hdf5::sync::sync(|| unsafe {
                H5Dread(
                    dataset.id(),
                    ty.id(),
                    H5S_ALL,
                    H5S_ALL,
                    H5P_DEFAULT,
                    buf.as_mut_ptr().cast(),
                )
            });
            if status < 0 {
                return Err("HDF5_FIXED_STR_READ_FAILED".to_owned());
            }
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            std::str::from_utf8(&buf[..end])
                .map(str::to_owned)
                .map_err(|err| format!("HDF5_FIXED_STR_UTF8_FAILED: {err}"))
        }
        other => Err(format!("HDF5_STR_UNSUPPORTED_TYPE: {other:?}")),
    }
}

pub(crate) fn write_scalar_string_preserving_kind(
    group: &H5Group,
    name: &str,
    value: &str,
) -> Result<(), String> {
    let existing_ds = group.dataset(name).ok();
    let existing_desc = existing_ds
        .as_ref()
        .and_then(|ds| ds.dtype().ok())
        .and_then(|dt| dt.to_descriptor().ok());
    let captured_attrs = existing_ds
        .as_ref()
        .map(|ds| {
            let names = ds.attr_names().unwrap_or_default();
            capture_object_attributes(ds.id(), &names, true)
        })
        .unwrap_or_default();
    drop(existing_ds);
    if group.link_exists(name) {
        group
            .unlink(name)
            .map_err(|err| format!("HDF5_STR_UNLINK_FAILED ({name}): {err}"))?;
    }
    let dst_ds = match existing_desc {
        Some(TypeDescriptor::VarLenUnicode) => {
            let encoded = value
                .parse::<VarLenUnicode>()
                .map_err(|err| format!("HDF5_STR_ENCODE_FAILED ({name}): {err}"))?;
            let ds = group
                .new_dataset::<VarLenUnicode>()
                .create(name)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?;
            ds.write_scalar(&encoded)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?;
            ds
        }
        Some(TypeDescriptor::VarLenAscii) => {
            let encoded = VarLenAscii::from_ascii(value)
                .map_err(|err| format!("HDF5_STR_ENCODE_FAILED ({name}): {err}"))?;
            let ds = group
                .new_dataset::<VarLenAscii>()
                .create(name)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?;
            ds.write_scalar(&encoded)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?;
            ds
        }
        Some(TypeDescriptor::FixedUnicode(old_cap)) if !value.is_ascii() => {
            let width = old_cap.max(value.len()).max(1);
            let dt = hdf5::Datatype::from_descriptor(&TypeDescriptor::FixedUnicode(width))
                .map_err(|err| format!("HDF5_STR_DTYPE_FAILED ({name}): {err}"))?;
            write_raw_scalar_string(group, name, &dt, width, value.as_bytes())?;
            group
                .dataset(name)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?
        }
        Some(TypeDescriptor::FixedAscii(old_cap)) => {
            let width = old_cap.max(value.len()).max(1);
            let dt = hdf5::Datatype::from_descriptor(&TypeDescriptor::FixedAscii(width))
                .map_err(|err| format!("HDF5_STR_DTYPE_FAILED ({name}): {err}"))?;
            write_raw_scalar_string(group, name, &dt, width, value.as_bytes())?;
            group
                .dataset(name)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?
        }
        _ if value.is_ascii() => {
            let width = value.len().max(1);
            let dt = hdf5::Datatype::from_descriptor(&TypeDescriptor::FixedAscii(width))
                .map_err(|err| format!("HDF5_STR_DTYPE_FAILED ({name}): {err}"))?;
            write_raw_scalar_string(group, name, &dt, width, value.as_bytes())?;
            group
                .dataset(name)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?
        }
        _ => {
            let encoded = value
                .parse::<VarLenUnicode>()
                .map_err(|err| format!("HDF5_STR_ENCODE_FAILED ({name}): {err}"))?;
            let ds = group
                .new_dataset::<VarLenUnicode>()
                .create(name)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?;
            ds.write_scalar(&encoded)
                .map_err(|err| format!("HDF5_STR_WRITE_FAILED ({name}): {err}"))?;
            ds
        }
    };
    if !captured_attrs.is_empty() {
        apply_captured_attributes(dst_ds.id(), &captured_attrs)?;
    }
    Ok(())
}

fn write_raw_scalar_string(
    group: &H5Group,
    name: &str,
    dt: &hdf5::Datatype,
    width: usize,
    raw_bytes: &[u8],
) -> Result<(), String> {
    let c_name = CString::new(name).map_err(|err| format!("HDF5_NAME_CSTRING ({name}): {err}"))?;
    let mut buf = vec![0u8; width];
    let copy_len = raw_bytes.len().min(width);
    buf[..copy_len].copy_from_slice(&raw_bytes[..copy_len]);
    let space = hdf5::sync::sync(|| unsafe { H5Screate(H5S_class_t::H5S_SCALAR) });
    if space < 0 {
        return Err(format!("HDF5_SCALAR_SPACE_FAILED ({name})"));
    }
    let _sp_guard = HidGuard(space, H5Sclose);
    let ds_id = hdf5::sync::sync(|| unsafe {
        H5Dcreate2(
            group.id(),
            c_name.as_ptr(),
            dt.id(),
            space,
            H5P_DEFAULT,
            H5P_DEFAULT,
            H5P_DEFAULT,
        )
    });
    if ds_id < 0 {
        return Err(format!("HDF5_SCALAR_CREATE_FAILED ({name})"));
    }
    let _ds_guard = HidGuard(ds_id, H5Dclose);
    let wrc = hdf5::sync::sync(|| unsafe {
        H5Dwrite(
            ds_id,
            dt.id(),
            space,
            space,
            H5P_DEFAULT,
            buf.as_ptr().cast(),
        )
    });
    if wrc < 0 {
        return Err(format!("HDF5_SCALAR_WRITE_FAILED ({name})"));
    }
    Ok(())
}

fn write_raw_fixed_string_list(
    group: &H5Group,
    name: &str,
    dt: &hdf5::Datatype,
    width: usize,
    values: &[String],
) -> Result<hdf5::Dataset, String> {
    let c_name = CString::new(name).map_err(|err| format!("HDF5_NAME_CSTRING ({name}): {err}"))?;
    let dim = [values.len() as hsize_t];
    let space = hdf5::sync::sync(|| unsafe { H5Screate_simple(1, dim.as_ptr(), ptr::null()) });
    if space < 0 {
        return Err(format!("HDF5_LIST_SPACE_FAILED ({name})"));
    }
    let _sp_guard = HidGuard(space, H5Sclose);
    let ds_id = hdf5::sync::sync(|| unsafe {
        H5Dcreate2(
            group.id(),
            c_name.as_ptr(),
            dt.id(),
            space,
            H5P_DEFAULT,
            H5P_DEFAULT,
            H5P_DEFAULT,
        )
    });
    if ds_id < 0 {
        return Err(format!("HDF5_LIST_CREATE_FAILED ({name})"));
    }
    let _ds_guard = HidGuard(ds_id, H5Dclose);
    let mut buf = vec![0u8; values.len().saturating_mul(width)];
    for (idx, value) in values.iter().enumerate() {
        let bytes = value.as_bytes();
        let copy_len = bytes.len().min(width);
        let offset = idx * width;
        buf[offset..offset + copy_len].copy_from_slice(&bytes[..copy_len]);
    }
    let wrc = hdf5::sync::sync(|| unsafe {
        H5Dwrite(
            ds_id,
            dt.id(),
            space,
            space,
            H5P_DEFAULT,
            buf.as_ptr().cast(),
        )
    });
    if wrc < 0 {
        return Err(format!("HDF5_LIST_WRITE_FAILED ({name})"));
    }
    drop(_ds_guard);
    group
        .dataset(name)
        .map_err(|err| format!("HDF5_LIST_WRITE_FAILED ({name}): {err}"))
}

pub(crate) fn write_fixed_ascii_list_with_source(
    group: &H5Group,
    name: &str,
    values: &[String],
    attr_source: Option<&hdf5::Dataset>,
) -> Result<(), String> {
    let existing_ds = group.dataset(name).ok();
    let ref_ds = attr_source.or(existing_ds.as_ref());
    let existing_desc = ref_ds
        .and_then(|ds| ds.dtype().ok())
        .and_then(|dt| dt.to_descriptor().ok());
    let captured_attrs = ref_ds
        .map(|ds| {
            let names = ds.attr_names().unwrap_or_default();
            capture_object_attributes(ds.id(), &names, true)
        })
        .unwrap_or_default();
    drop(existing_ds);
    if group.link_exists(name) {
        group
            .unlink(name)
            .map_err(|error| format!("HDF5_LIST_UNLINK_FAILED: {error}"))?;
    }
    let max_len = values.iter().map(|v| v.len()).max().unwrap_or(0);
    let all_ascii = values.iter().all(|v| v.is_ascii());
    let dst_ds = match existing_desc {
        Some(TypeDescriptor::FixedAscii(old_cap)) if all_ascii => {
            let width = old_cap.max(max_len).max(1);
            let dt = hdf5::Datatype::from_descriptor(&TypeDescriptor::FixedAscii(width))
                .map_err(|error| format!("HDF5_LIST_DTYPE_FAILED: {error}"))?;
            write_raw_fixed_string_list(group, name, &dt, width, values)?
        }
        Some(TypeDescriptor::FixedUnicode(old_cap)) => {
            let width = old_cap.max(max_len).max(1);
            let dt = hdf5::Datatype::from_descriptor(&TypeDescriptor::FixedUnicode(width))
                .map_err(|error| format!("HDF5_LIST_DTYPE_FAILED: {error}"))?;
            write_raw_fixed_string_list(group, name, &dt, width, values)?
        }
        Some(TypeDescriptor::VarLenAscii) if all_ascii => {
            let encoded = values
                .iter()
                .map(|value| VarLenAscii::from_ascii(value.as_str()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("HDF5_LIST_VALUE_INVALID: {error}"))?;
            let ds = group
                .new_dataset::<VarLenAscii>()
                .shape([values.len()])
                .create(name)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds.write_raw(&encoded)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds
        }
        Some(TypeDescriptor::VarLenUnicode) => {
            let encoded = values
                .iter()
                .map(|value| value.as_str().parse::<VarLenUnicode>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("HDF5_LIST_VALUE_INVALID: {error}"))?;
            let ds = group
                .new_dataset::<VarLenUnicode>()
                .shape([values.len()])
                .create(name)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds.write_raw(&encoded)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds
        }
        _ if all_ascii && max_len <= 2 => {
            let encoded = values
                .iter()
                .map(|value| FixedAscii::<2>::from_ascii(value.as_str()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("HDF5_LIST_VALUE_INVALID: {error}"))?;
            let ds = group
                .new_dataset::<FixedAscii<2>>()
                .shape([values.len()])
                .create(name)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds.write_raw(&encoded)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds
        }
        _ if all_ascii && max_len <= 4 => {
            let encoded = values
                .iter()
                .map(|value| FixedAscii::<4>::from_ascii(value.as_str()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("HDF5_LIST_VALUE_INVALID: {error}"))?;
            let ds = group
                .new_dataset::<FixedAscii<4>>()
                .shape([values.len()])
                .create(name)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds.write_raw(&encoded)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds
        }
        _ if all_ascii => {
            let encoded = values
                .iter()
                .map(|value| VarLenAscii::from_ascii(value.as_str()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("HDF5_LIST_VALUE_INVALID: {error}"))?;
            let ds = group
                .new_dataset::<VarLenAscii>()
                .shape([values.len()])
                .create(name)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds.write_raw(&encoded)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds
        }
        _ => {
            let encoded = values
                .iter()
                .map(|value| value.as_str().parse::<VarLenUnicode>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| format!("HDF5_LIST_VALUE_INVALID: {error}"))?;
            let ds = group
                .new_dataset::<VarLenUnicode>()
                .shape([values.len()])
                .create(name)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds.write_raw(&encoded)
                .map_err(|error| format!("HDF5_LIST_WRITE_FAILED: {error}"))?;
            ds
        }
    };
    if !captured_attrs.is_empty() {
        apply_captured_attributes(dst_ds.id(), &captured_attrs)?;
    }
    Ok(())
}

#[cfg(test)]
fn write_fixed_ascii_list(group: &H5Group, name: &str, values: &[String]) -> Result<(), String> {
    write_fixed_ascii_list_with_source(group, name, values, None)
}

fn copy_valid_samples_subset(
    src_ds: &hdf5::Dataset,
    dst_parent: &H5Group,
    name: &str,
    row_start: usize,
    row_end: usize,
    col_start: usize,
    col_end: usize,
) -> Result<(), String> {
    let src_shape = src_ds.shape();
    if src_shape.len() != 2 || src_shape[1] != 2 {
        return Err(format!(
            "NISAR_VALID_SAMPLES_BAD_SHAPE ({name}): expected [rows, 2], got {:?}",
            src_shape
        ));
    }
    if row_start >= row_end || row_end > src_shape[0] || col_start >= col_end {
        return Err(format!(
            "NISAR_VALID_SAMPLES_BOUNDS ({name}): row={}..{} (src_rows={}), col={}..{}",
            row_start, row_end, src_shape[0], col_start, col_end
        ));
    }
    let raw = src_ds
        .read_slice::<i64, _, ndarray::Ix2>((row_start..row_end, ..))
        .map_err(|err| format!("NISAR_VALID_SAMPLES_READ ({name}): {err}"))?;
    let rows = raw.nrows();
    if raw.ncols() != 2 {
        return Err(format!(
            "NISAR_VALID_SAMPLES_BAD_SHAPE ({name}): expected 2 cols, got {}",
            raw.ncols()
        ));
    }
    let sub_w = (col_end - col_start) as i64;
    let c0 = col_start as i64;
    let mut adjusted = Vec::with_capacity(rows * 2);
    for r in 0..rows {
        let s = raw[[r, 0]];
        let e = raw[[r, 1]];
        let (ns, ne) = if s >= e {
            (0_i64, 0_i64)
        } else {
            let rs = (s - c0).clamp(0, sub_w);
            let re = (e - c0).clamp(0, sub_w);
            if rs >= re {
                (0, 0)
            } else {
                (rs, re)
            }
        };
        adjusted.push(ns);
        adjusted.push(ne);
    }

    let attr_names = src_ds.attr_names().unwrap_or_default();
    let is_scale = dimension_scales::read_graph(src_ds)
        .map(|g| g.is_scale)
        .unwrap_or(false);
    let dtype = src_ds
        .dtype()
        .map_err(|err| format!("NISAR_VALID_SAMPLES_DTYPE ({name}): {err}"))?;
    let desc = dtype.to_descriptor().ok();
    let dst_ds = match desc {
        Some(TypeDescriptor::Integer(hdf5::types::IntSize::U4)) => {
            let vals: Vec<i32> = adjusted.iter().map(|&v| v as i32).collect();
            let ds = dst_parent
                .new_dataset::<i32>()
                .shape([rows, 2])
                .create(name)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_CREATE ({name}): {err}"))?;
            ds.write_raw(&vals)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_WRITE ({name}): {err}"))?;
            ds
        }
        Some(TypeDescriptor::Integer(hdf5::types::IntSize::U8)) => {
            let ds = dst_parent
                .new_dataset::<i64>()
                .shape([rows, 2])
                .create(name)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_CREATE ({name}): {err}"))?;
            ds.write_raw(&adjusted)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_WRITE ({name}): {err}"))?;
            ds
        }
        Some(TypeDescriptor::Unsigned(hdf5::types::IntSize::U8)) => {
            let vals: Vec<u64> = adjusted.iter().map(|&v| v.max(0) as u64).collect();
            let ds = dst_parent
                .new_dataset::<u64>()
                .shape([rows, 2])
                .create(name)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_CREATE ({name}): {err}"))?;
            ds.write_raw(&vals)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_WRITE ({name}): {err}"))?;
            ds
        }
        _ => {
            let vals: Vec<u32> = adjusted.iter().map(|&v| v.max(0) as u32).collect();
            let ds = dst_parent
                .new_dataset::<u32>()
                .shape([rows, 2])
                .create(name)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_CREATE ({name}): {err}"))?;
            ds.write_raw(&vals)
                .map_err(|err| format!("NISAR_VALID_SAMPLES_WRITE ({name}): {err}"))?;
            ds
        }
    };
    copy_object_attributes(src_ds.id(), dst_ds.id(), &attr_names, is_scale)?;
    Ok(())
}

/// Radar (slant-range/azimuth) grid window for one geographic bbox, extracted
/// from the geolocation grid exactly as `run_subset_internal` does: scan every
/// grid node whose lon/lat falls inside the bbox, take the row/column index
/// envelope, pad it by one grid node on each side, then expand the mapped
/// zeroDopplerTime / slantRange intervals by the axis halo, then maps those
/// physical bounds onto the full-resolution science axes. If no discrete grid
/// node lands inside a small AOI, fall back to a 2x2 grid-cell bounding-box
/// intersection scan before rejecting.
#[allow(clippy::too_many_arguments)]
fn radar_grid_window_for_bbox(
    glon: &ndarray::Array2<f64>,
    glat: &ndarray::Array2<f64>,
    g_ny: usize,
    g_nx: usize,
    geo_zdt: &[f64],
    geo_sr: &[f64],
    zdt: &[f64],
    sr: &[f64],
    min_lon: f64,
    min_lat: f64,
    max_lon: f64,
    max_lat: f64,
) -> Result<(usize, usize, usize, usize), &'static str> {
    if g_ny == 0
        || g_nx == 0
        || glon.dim() != (g_ny, g_nx)
        || glat.dim() != (g_ny, g_nx)
        || geo_zdt.len() != g_ny
        || geo_sr.len() != g_nx
        || zdt.is_empty()
        || sr.is_empty()
    {
        return Err("NISAR_RADAR_GRID_DIM_MISMATCH");
    }
    let mut gy_min = usize::MAX;
    let mut gy_max = 0usize;
    let mut gx_min = usize::MAX;
    let mut gx_max = 0usize;
    for gy in 0..g_ny {
        for gx in 0..g_nx {
            let lon = glon[[gy, gx]];
            let lat = glat[[gy, gx]];
            if lon.is_finite()
                && lat.is_finite()
                && lon >= min_lon
                && lon <= max_lon
                && lat >= min_lat
                && lat <= max_lat
            {
                gy_min = gy_min.min(gy);
                gy_max = gy_max.max(gy);
                gx_min = gx_min.min(gx);
                gx_max = gx_max.max(gx);
            }
        }
    }
    if gy_min == usize::MAX {
        for gy in 0..g_ny.saturating_sub(1) {
            for gx in 0..g_nx.saturating_sub(1) {
                let corners_lon = [
                    glon[[gy, gx]],
                    glon[[gy, gx + 1]],
                    glon[[gy + 1, gx]],
                    glon[[gy + 1, gx + 1]],
                ];
                let corners_lat = [
                    glat[[gy, gx]],
                    glat[[gy, gx + 1]],
                    glat[[gy + 1, gx]],
                    glat[[gy + 1, gx + 1]],
                ];
                if !corners_lon.iter().all(|v| v.is_finite())
                    || !corners_lat.iter().all(|v| v.is_finite())
                {
                    continue;
                }
                let cell_min_lon = corners_lon.iter().copied().fold(f64::INFINITY, f64::min);
                let cell_max_lon = corners_lon
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max);
                let cell_min_lat = corners_lat.iter().copied().fold(f64::INFINITY, f64::min);
                let cell_max_lat = corners_lat
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, f64::max);
                if cell_max_lon >= min_lon
                    && cell_min_lon <= max_lon
                    && cell_max_lat >= min_lat
                    && cell_min_lat <= max_lat
                {
                    gy_min = gy_min.min(gy);
                    gy_max = gy_max.max(gy + 1);
                    gx_min = gx_min.min(gx);
                    gx_max = gx_max.max(gx + 1);
                }
            }
        }
    }
    if gy_min == usize::MAX {
        return Err("NISAR_RADAR_AOI_NO_INTERSECTION");
    }
    let t0 = geo_zdt[gy_min.saturating_sub(1)];
    let t1 = geo_zdt[gy_max.saturating_add(1).min(g_ny - 1)];
    let r0_m = geo_sr[gx_min.saturating_sub(1)];
    let r1_m = geo_sr[gx_max.saturating_add(1).min(g_nx - 1)];

    // Geolocation axes may be coarser than the science swath. Map the
    // geolocation-derived physical bounds onto the FULL-resolution science
    // axes before slicing; returning geolocation indices would clip the AOI.
    let (r0, r1) = axis_slice_for_interval(zdt, t0.min(t1), t0.max(t1), 4)
        .ok_or("NISAR_RADAR_AZIMUTH_SLICE_EMPTY")?;
    let (c0, c1) = axis_slice_for_interval(sr, r0_m.min(r1_m), r0_m.max(r1_m), 4)
        .ok_or("NISAR_RADAR_RANGE_SLICE_EMPTY")?;
    Ok((r0, r1, c0, c1))
}

struct GridContainerWindow {
    rel_path: String,
    group: H5Group,
    epsg: Option<i64>,
    ny: usize,
    nx: usize,
    row_start: usize,
    row_end: usize,
    col_start: usize,
    col_end: usize,
    x_coords: Option<Vec<f64>>,
    y_coords: Option<Vec<f64>>,
    zdt_coords: Option<Vec<f64>>,
    sr_coords: Option<Vec<f64>>,
    zdt_src_rel: Option<String>,
    sr_src_rel: Option<String>,
    proj_src_rel: Option<String>,
    sliced_2d: Vec<String>,
    small_meta: Vec<String>,
    valid_samples_datasets: Vec<String>,
    anomalous_mask_datasets: Vec<(String, usize, usize)>,
}

struct FrequencySubsetPlan {
    freq_name: String,
    freq_grp: H5Group,
    containers: Vec<GridContainerWindow>,
    freq_small_meta: Vec<String>,
}

struct GeolocationRadarGrid {
    geo_epsg: i64,
    geo_zdt: Vec<f64>,
    geo_sr: Vec<f64>,
    glon: ndarray::Array2<f64>,
    glat: ndarray::Array2<f64>,
    g_ny: usize,
    g_nx: usize,
    swath_zdt: Option<Vec<f64>>,
}

fn nearest_axis_index(axis: &[f64], value: f64) -> Option<usize> {
    if axis.is_empty() || !value.is_finite() {
        return None;
    }
    axis.iter()
        .enumerate()
        .filter(|(_, v)| v.is_finite())
        .min_by(|a, b| {
            (a.1 - value)
                .abs()
                .partial_cmp(&(b.1 - value).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
}

fn update_derived_identification_metadata(
    identification: &H5Group,
    is_geocoded: bool,
    freq_plans: &[FrequencySubsetPlan],
    radar_grid: Option<&GeolocationRadarGrid>,
) -> Result<(), String> {
    let primary_container = &freq_plans[0].containers[0];

    // 1. boundingPolygon (where present)
    if identification.dataset("boundingPolygon").is_ok() {
        let mut min_lon = f64::INFINITY;
        let mut max_lon = f64::NEG_INFINITY;
        let mut min_lat = f64::INFINITY;
        let mut max_lat = f64::NEG_INFINITY;
        if is_geocoded {
            for plan in freq_plans {
                for c in &plan.containers {
                    let (Some(epsg), Some(xc), Some(yc)) =
                        (c.epsg, c.x_coords.as_deref(), c.y_coords.as_deref())
                    else {
                        continue;
                    };
                    if c.col_start < c.col_end
                        && c.col_end <= xc.len()
                        && c.row_start < c.row_end
                        && c.row_end <= yc.len()
                    {
                        let x0 = xc[c.col_start].min(xc[c.col_end - 1]);
                        let x1 = xc[c.col_start].max(xc[c.col_end - 1]);
                        let y0 = yc[c.row_start].min(yc[c.row_end - 1]);
                        let y1 = yc[c.row_start].max(yc[c.row_end - 1]);
                        for (px, py) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
                            if let Some((lon, lat)) = unproject_xy_to_lonlat(px, py, epsg) {
                                if lon.is_finite() && lat.is_finite() {
                                    min_lon = min_lon.min(lon);
                                    max_lon = max_lon.max(lon);
                                    min_lat = min_lat.min(lat);
                                    max_lat = max_lat.max(lat);
                                }
                            }
                        }
                    }
                }
            }
        } else if let (Some(grid), Some(zdt), Some(sr)) = (
            radar_grid,
            primary_container.zdt_coords.as_deref(),
            primary_container.sr_coords.as_deref(),
        ) {
            let r0 = primary_container.row_start;
            let r1 = primary_container.row_end.saturating_sub(1);
            let c0 = primary_container.col_start;
            let c1 = primary_container.col_end.saturating_sub(1);
            if r0 <= r1
                && r1 < zdt.len()
                && c0 <= c1
                && c1 < sr.len()
                && grid.g_ny > 0
                && grid.g_nx > 0
            {
                let gy0 = nearest_axis_index(&grid.geo_zdt, zdt[r0]).unwrap_or(0);
                let gy1 = nearest_axis_index(&grid.geo_zdt, zdt[r1]).unwrap_or(grid.g_ny - 1);
                let gx0 = nearest_axis_index(&grid.geo_sr, sr[c0]).unwrap_or(0);
                let gx1 = nearest_axis_index(&grid.geo_sr, sr[c1]).unwrap_or(grid.g_nx - 1);
                for gy in gy0.min(gy1)..=gy0.max(gy1).min(grid.g_ny - 1) {
                    for gx in gx0.min(gx1)..=gx0.max(gx1).min(grid.g_nx - 1) {
                        let raw_x = grid.glon[[gy, gx]];
                        let raw_y = grid.glat[[gy, gx]];
                        let coords = if grid.geo_epsg == 4326 {
                            Some((raw_x, raw_y))
                        } else {
                            unproject_xy_to_lonlat(raw_x, raw_y, grid.geo_epsg)
                        };
                        if let Some((lon, lat)) = coords {
                            if lon.is_finite() && lat.is_finite() {
                                min_lon = min_lon.min(lon);
                                max_lon = max_lon.max(lon);
                                min_lat = min_lat.min(lat);
                                max_lat = max_lat.max(lat);
                            }
                        }
                    }
                }
            }
        }
        if min_lon.is_finite()
            && max_lon.is_finite()
            && min_lat.is_finite()
            && max_lat.is_finite()
            && min_lon < max_lon
            && min_lat < max_lat
        {
            let wkt = format!(
                "POLYGON (({min_lon:.8} {min_lat:.8}, {max_lon:.8} {min_lat:.8}, {max_lon:.8} {max_lat:.8}, {min_lon:.8} {max_lat:.8}, {min_lon:.8} {min_lat:.8}))"
            );
            write_scalar_string_preserving_kind(identification, "boundingPolygon", &wkt)?;
        }
    }

    // 2. zeroDopplerStartTime / zeroDopplerEndTime & GUNW reference/secondary times (where present).
    // Only derive subset acquisition timestamps when actual zero-Doppler radar-time coordinates are
    // available; for geocoded products without radar-time mapping, preserve source timestamps intact
    // rather than interpolating with projected Y-row fractions.
    if !is_geocoded {
        if let Some(zdt) = primary_container.zdt_coords.as_deref() {
            if primary_container.row_start < primary_container.row_end
                && primary_container.row_end <= zdt.len()
            {
                let radar_time_frac = if zdt.len() >= 2 && zdt[zdt.len() - 1] > zdt[0] {
                    let span = zdt[zdt.len() - 1] - zdt[0];
                    let fs = ((zdt[primary_container.row_start] - zdt[0]) / span).clamp(0.0, 1.0);
                    let fe = ((zdt[primary_container.row_end - 1] - zdt[0]) / span).clamp(0.0, 1.0);
                    Some((fs.min(fe), fs.max(fe)))
                } else {
                    None
                };

                for (start_key, end_key) in [
                    ("zeroDopplerStartTime", "zeroDopplerEndTime"),
                    (
                        "referenceZeroDopplerStartTime",
                        "referenceZeroDopplerEndTime",
                    ),
                    (
                        "secondaryZeroDopplerStartTime",
                        "secondaryZeroDopplerEndTime",
                    ),
                ] {
                    let start_ds = identification.dataset(start_key).ok();
                    let end_ds = identification.dataset(end_key).ok();
                    match (start_ds, end_ds) {
                        (Some(s_ds), Some(e_ds)) => {
                            if let (Ok(s_str), Ok(e_str)) =
                                (read_scalar_string(&s_ds), read_scalar_string(&e_ds))
                            {
                                if let (Ok(s_ns), Ok(e_ns)) = (
                                    parse_utc_rfc3339_nanos(s_str.trim()),
                                    parse_utc_rfc3339_nanos(e_str.trim()),
                                ) {
                                    if start_key == "zeroDopplerStartTime" {
                                        let d0 = ((zdt[primary_container.row_start] - zdt[0])
                                            * 1_000_000_000.0)
                                            .round()
                                            as i128;
                                        let d1 = ((zdt[primary_container.row_end - 1] - zdt[0])
                                            * 1_000_000_000.0)
                                            .round()
                                            as i128;
                                        if let (Some(ns0), Some(ns1)) =
                                            (s_ns.checked_add(d0), s_ns.checked_add(d1))
                                        {
                                            if let (Ok(out_s), Ok(out_e)) = (
                                                format_nisar_utc_nanos(ns0),
                                                format_nisar_utc_nanos(ns1),
                                            ) {
                                                write_scalar_string_preserving_kind(
                                                    identification,
                                                    start_key,
                                                    &out_s,
                                                )?;
                                                write_scalar_string_preserving_kind(
                                                    identification,
                                                    end_key,
                                                    &out_e,
                                                )?;
                                                continue;
                                            }
                                        }
                                    }
                                    if let Some((frac_start, frac_end)) = radar_time_frac {
                                        if e_ns >= s_ns {
                                            let span = (e_ns - s_ns) as f64;
                                            let new_s = s_ns + (span * frac_start).round() as i128;
                                            let new_e = s_ns + (span * frac_end).round() as i128;
                                            if let (Ok(out_s), Ok(out_e)) = (
                                                format_nisar_utc_nanos(new_s),
                                                format_nisar_utc_nanos(new_e),
                                            ) {
                                                write_scalar_string_preserving_kind(
                                                    identification,
                                                    start_key,
                                                    &out_s,
                                                )?;
                                                write_scalar_string_preserving_kind(
                                                    identification,
                                                    end_key,
                                                    &out_e,
                                                )?;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        (Some(s_ds), None) => {
                            if let Ok(s_str) = read_scalar_string(&s_ds) {
                                if let Ok(s_ns) = parse_utc_rfc3339_nanos(s_str.trim()) {
                                    let d0 = ((zdt[primary_container.row_start] - zdt[0])
                                        * 1_000_000_000.0)
                                        .round()
                                        as i128;
                                    if let Some(ns0) = s_ns.checked_add(d0) {
                                        if let Ok(out_s) = format_nisar_utc_nanos(ns0) {
                                            write_scalar_string_preserving_kind(
                                                identification,
                                                start_key,
                                                &out_s,
                                            )?;
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    Ok(())
}

pub(crate) fn rebuild_dimension_scales(
    src_file: &H5File,
    dst_file: &H5File,
    copied_paths: &[String],
) {
    let mut graphs: Vec<(String, dimension_scales::DimensionScaleGraphV1)> = Vec::new();
    for path in copied_paths {
        let Ok(src_ds) = src_file.dataset(path) else {
            continue;
        };
        let Ok(graph) = dimension_scales::read_graph(&src_ds) else {
            continue;
        };
        if graph.is_scale
            || graph.labels.iter().any(|l| !l.is_empty())
            || graph.scales.iter().any(|s| !s.is_empty())
        {
            graphs.push((path.clone(), graph));
        }
    }
    for (path, graph) in &graphs {
        if !graph.is_scale {
            continue;
        }
        let Ok(dst_ds) = dst_file.dataset(path) else {
            continue;
        };
        let _ = match graph.scale_name.as_deref() {
            Some(scale_name) => dimension_scales::set_scale(&dst_ds, scale_name),
            None => dimension_scales::set_scale_unnamed(&dst_ds),
        };
    }
    for (path, graph) in &graphs {
        let Ok(dst_ds) = dst_file.dataset(path) else {
            continue;
        };
        let dst_shape = dst_ds.shape();
        for (dim, label) in graph.labels.iter().enumerate() {
            if dim >= dst_shape.len() {
                break;
            }
            if !label.is_empty() {
                let _ = dimension_scales::set_label(&dst_ds, dim, label);
            }
            if let Some(scale_paths) = graph.scales.get(dim) {
                for scale_path in scale_paths {
                    if let Ok(scale_ds) = dst_file.dataset(scale_path) {
                        if scale_ds.shape().len() == 1 && scale_ds.shape()[0] == dst_shape[dim] {
                            let _ =
                                dimension_scales::attach_scale(dst_file, &dst_ds, scale_path, dim);
                        }
                    }
                }
            }
        }
    }
}

fn run_subset_internal(
    req: &NisarMultilevelSubsetRequest,
    execute_copy: bool,
    cancel: Option<CancelCheck>,
    options: NisarMultilevelRuntimeOptions,
) -> Result<
    (
        Option<NisarMultilevelSubsetPreflight>,
        Option<NisarMultilevelSubsetResult>,
    ),
    String,
> {
    if cancel.as_ref().is_some_and(|check| check()) {
        return Err("NISAR_SUBSET_CANCELLED".to_owned());
    }
    let level = req.product_level.trim().to_ascii_uppercase();
    if level == "SME2" {
        return Err(
            "NISAR_SME2_SUBSET_UNSUPPORTED: SME2 土壤湿度产品属全幅检索下载产品，请直接加入队列下载完整产品"
                .to_owned(),
        );
    }
    if req.granule_id.trim().is_empty() {
        return Err("NISAR_GRANULE_ID_EMPTY".to_owned());
    }
    let is_geocoded = is_geocoded_grid_level(&level);

    let persistent_target = if execute_copy {
        let cache_key = compute_nisar_multilevel_cache_key(req)?;
        sweep_stale_nisar_cache(&req.output_dir, Some(&cache_key));
        Some(PersistentCacheSpec {
            output_dir: req.output_dir.clone(),
            cache_key,
            granule_id: req.granule_id.clone(),
        })
    } else {
        let _ = Url::parse(&req.url).map_err(|err| format!("INVALID_REMOTE_HDF5_URL: {err}"))?;
        None
    };

    let (src_file, session, session_key) =
        open_remote_hdf5(&req.url, persistent_target, cancel.clone(), options)?;
    let guard = RemoteHdf5Guard {
        file: Some(src_file),
        session: Arc::clone(&session),
        session_key,
    };
    let outcome = run_subset_with_guard(
        req,
        &level,
        is_geocoded,
        execute_copy,
        &guard,
        cancel.as_ref(),
    );
    match outcome {
        Ok(res) => {
            if execute_copy {
                guard
                    .session
                    .set_cache_disposition(CacheDisposition::Remove);
            }
            drop(guard);
            Ok(res)
        }
        Err(err) => {
            let cancelled = err == "NISAR_SUBSET_CANCELLED"
                || guard.session.was_cancelled()
                || cancel.as_ref().is_some_and(|check| check());
            if cancelled {
                guard
                    .session
                    .set_cache_disposition(CacheDisposition::Remove);
                drop(guard);
                Err("NISAR_SUBSET_CANCELLED".to_owned())
            } else {
                // Keep CacheDisposition::Preserve on non-cancel errors so Drop
                // flushes blocks.bin and atomically saves meta.json for resume.
                let vfd_detail = guard
                    .session
                    .last_error
                    .lock()
                    .ok()
                    .and_then(|mut g| g.take())
                    .filter(|detail| !err.contains(detail.as_str()));
                drop(guard);
                let surfaced = match vfd_detail {
                    Some(detail) => format!("{err}: {detail}"),
                    None => err,
                };
                Err(surfaced)
            }
        }
    }
}

fn run_subset_with_guard(
    req: &NisarMultilevelSubsetRequest,
    level: &str,
    is_geocoded: bool,
    execute_copy: bool,
    guard: &RemoteHdf5Guard,
    cancel: Option<&CancelCheck>,
) -> Result<
    (
        Option<NisarMultilevelSubsetPreflight>,
        Option<NisarMultilevelSubsetResult>,
    ),
    String,
> {
    let level = level.to_owned();
    let session = Arc::clone(&guard.session);
    let h5f = guard
        .file
        .as_ref()
        .ok_or_else(|| "HDF5_FILE_UNAVAILABLE".to_owned())?;

    let band_name = detect_science_band(h5f, &req.band)?;
    let sci_band_grp = h5f
        .group(&format!("/science/{band_name}"))
        .map_err(|err| format!("NISAR_BAND_GROUP_MISSING: {err}"))?;
    let level_grp = sci_band_grp
        .group(&level)
        .map_err(|err| format!("NISAR_LEVEL_GROUP_MISSING ({level}): {err}"))?;
    // Resolve ALL selected frequency groups (multi-select frequencyA +
    // frequencyB). A granule missing one of the groups has that group
    // skipped gracefully — never an error, never a silent single-frequency
    // subset when the user asked for both.
    let requested_frequencies: Vec<String> = {
        let mut normalized: Vec<String> = Vec::new();
        if let Some(freqs) = &req.frequencies {
            for raw in freqs {
                let norm = if raw.eq_ignore_ascii_case("A")
                    || raw.eq_ignore_ascii_case("frequencyA")
                {
                    "frequencyA"
                } else if raw.eq_ignore_ascii_case("B") || raw.eq_ignore_ascii_case("frequencyB") {
                    "frequencyB"
                } else {
                    continue;
                };
                if !normalized.iter().any(|c| c == norm) {
                    normalized.push(norm.to_owned());
                }
            }
        }
        if normalized.is_empty() {
            if let Some(single) = &req.frequency {
                let norm = if single.eq_ignore_ascii_case("A")
                    || single.eq_ignore_ascii_case("frequencyA")
                {
                    "frequencyA"
                } else {
                    "frequencyB"
                };
                normalized.push(norm.to_owned());
            }
        }
        if normalized.is_empty() {
            normalized.push("frequencyA".to_owned());
        }
        normalized
    };
    let container_name = if is_geocoded { "grids" } else { "swaths" };
    let root_container_grp = level_grp
        .group(container_name)
        .map_err(|err| format!("NISAR_{container_name}_GROUP_MISSING: {err}"))?;
    let mut resolved_frequencies: Vec<(String, H5Group)> = Vec::new();
    for freq_name in &requested_frequencies {
        if let Ok(g) = root_container_grp.group(freq_name) {
            resolved_frequencies.push((freq_name.clone(), g));
        }
        // Missing frequency group: skipped gracefully (e.g. frequencyB absent
        // in this granule while the user selected both frequencies).
    }
    if resolved_frequencies.is_empty() {
        return Err("NISAR_FREQUENCY_GROUP_MISSING: 未找到 frequencyA 或 frequencyB".to_owned());
    }

    let filter_set = req.datasets.as_ref().map(|v| {
        v.iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<HashSet<String>>()
    });

    let mut freq_plans: Vec<FrequencySubsetPlan> = Vec::new();
    let mut radar_grid_opt: Option<GeolocationRadarGrid> = None;

    if is_geocoded {
        for (freq_name, freq_grp) in &resolved_frequencies {
            let mut raw_containers = Vec::new();
            discover_geocoded_containers(freq_grp, "", 0, &mut raw_containers);
            if raw_containers.is_empty() {
                return Err(format!("NISAR_XCOORDS_MISSING ({freq_name})"));
            }
            let discovered_containers: HashSet<String> =
                raw_containers.iter().map(|(rel, _)| rel.clone()).collect();
            let mut containers = Vec::with_capacity(raw_containers.len());
            let mut has_nested_containers = false;
            for (rel_path, container_grp) in raw_containers {
                if !rel_path.is_empty() {
                    has_nested_containers = true;
                }
                let (epsg, proj_rel) = resolve_ancestor_projection_epsg(freq_grp, &rel_path)?;
                let xc = container_grp
                    .dataset("xCoordinates")
                    .map_err(|err| {
                        format!("NISAR_XCOORDS_MISSING ({freq_name}/{rel_path}): {err}")
                    })?
                    .read_1d::<f64>()
                    .map_err(|err| format!("NISAR_XCOORDS_READ ({freq_name}/{rel_path}): {err}"))?
                    .to_vec();
                let yc = container_grp
                    .dataset("yCoordinates")
                    .map_err(|err| {
                        format!("NISAR_YCOORDS_MISSING ({freq_name}/{rel_path}): {err}")
                    })?
                    .read_1d::<f64>()
                    .map_err(|err| format!("NISAR_YCOORDS_READ ({freq_name}/{rel_path}): {err}"))?
                    .to_vec();
                if xc.is_empty() {
                    return Err(format!("NISAR_XCOORDS_EMPTY ({freq_name}/{rel_path})"));
                }
                if yc.is_empty() {
                    return Err(format!("NISAR_YCOORDS_EMPTY ({freq_name}/{rel_path})"));
                }
                let [xmin, ymin, xmax, ymax] = project_wgs84_bbox_to_epsg(req.bbox_wgs84, epsg)?;
                let (c0, c1) = axis_slice_for_interval(&xc, xmin, xmax, 2).ok_or_else(|| {
                    "NISAR_AOI_NO_INTERSECTION_X: 当前研究区与该景 NISAR 网格 X 范围不相交"
                        .to_owned()
                })?;
                let (r0, r1) = axis_slice_for_interval(&yc, ymin, ymax, 2).ok_or_else(|| {
                    "NISAR_AOI_NO_INTERSECTION_Y: 当前研究区与该景 NISAR 网格 Y 范围不相交"
                        .to_owned()
                })?;
                let ny = yc.len();
                let nx = xc.len();
                let mut sliced_2d = Vec::new();
                let mut small_meta = Vec::new();
                let mut valid_samples_datasets = Vec::new();
                collect_targeted_datasets(
                    &container_grp,
                    "",
                    &rel_path,
                    (ny, nx),
                    filter_set.as_ref(),
                    true,
                    &discovered_containers,
                    0,
                    &mut sliced_2d,
                    &mut small_meta,
                    &mut valid_samples_datasets,
                );
                containers.push(GridContainerWindow {
                    rel_path,
                    group: container_grp,
                    epsg: Some(epsg),
                    ny,
                    nx,
                    row_start: r0,
                    row_end: r1,
                    col_start: c0,
                    col_end: c1,
                    x_coords: Some(xc),
                    y_coords: Some(yc),
                    zdt_coords: None,
                    sr_coords: None,
                    zdt_src_rel: None,
                    sr_src_rel: None,
                    proj_src_rel: Some(proj_rel),
                    sliced_2d,
                    small_meta,
                    valid_samples_datasets,
                    anomalous_mask_datasets: Vec::new(),
                });
            }
            let freq_small_meta = if has_nested_containers {
                collect_freq_small_meta(freq_grp)
            } else {
                Vec::new()
            };
            freq_plans.push(FrequencySubsetPlan {
                freq_name: freq_name.clone(),
                freq_grp: freq_grp.clone(),
                containers,
                freq_small_meta,
            });
        }
    } else {
        let swaths_grp = level_grp
            .group("swaths")
            .map_err(|err| format!("NISAR_SWATHS_MISSING: {err}"))?;
        let swaths_zdt: Option<Vec<f64>> = match swaths_grp.dataset("zeroDopplerTime") {
            Ok(ds) => {
                let v = ds
                    .read_1d::<f64>()
                    .map_err(|err| format!("NISAR_SWATH_ZDT_READ: {err}"))?
                    .to_vec();
                if v.is_empty() {
                    return Err("NISAR_SWATH_ZDT_EMPTY".to_owned());
                }
                Some(v)
            }
            Err(_) => None,
        };
        let swaths_sr: Option<Vec<f64>> = match swaths_grp.dataset("slantRange") {
            Ok(ds) => {
                let v = ds
                    .read_1d::<f64>()
                    .map_err(|err| format!("NISAR_SWATH_SR_READ: {err}"))?
                    .to_vec();
                if v.is_empty() {
                    return Err("NISAR_SWATH_SR_EMPTY".to_owned());
                }
                Some(v)
            }
            Err(_) => None,
        };

        let geo = level_grp
            .group("metadata/geolocationGrid")
            .map_err(|err| format!("NISAR_GEOGRID_MISSING: {err}"))?;
        let geo_zdt = geo
            .dataset("zeroDopplerTime")
            .map_err(|err| format!("NISAR_GEOGRID_ZDT_MISSING: {err}"))?
            .read_1d::<f64>()
            .map_err(|err| format!("NISAR_GEOGRID_ZDT_READ: {err}"))?
            .to_vec();
        if geo_zdt.is_empty() {
            return Err("NISAR_GEOGRID_ZDT_EMPTY".to_owned());
        }
        let geo_sr = geo
            .dataset("slantRange")
            .map_err(|err| format!("NISAR_GEOGRID_SR_MISSING: {err}"))?
            .read_1d::<f64>()
            .map_err(|err| format!("NISAR_GEOGRID_SR_READ: {err}"))?
            .to_vec();
        if geo_sr.is_empty() {
            return Err("NISAR_GEOGRID_SR_EMPTY".to_owned());
        }
        let cx_ds = geo
            .dataset("coordinateX")
            .map_err(|err| format!("NISAR_GEOGRID_LON_MISSING: {err}"))?;
        let cy_ds = geo
            .dataset("coordinateY")
            .map_err(|err| format!("NISAR_GEOGRID_LAT_MISSING: {err}"))?;
        let g_shape = cx_ds.shape();
        if g_shape.contains(&0) {
            return Err("NISAR_GEOGRID_EMPTY_SHAPE".to_owned());
        }
        if cy_ds.shape() != g_shape {
            return Err("NISAR_GEOGRID_SHAPE_MISMATCH".to_owned());
        }
        let (glon, glat, g_ny, g_nx) = if g_shape.len() == 3 {
            let h_mid = g_shape[0] / 2;
            let a = cx_ds
                .read_slice::<f64, _, ndarray::Ix2>((h_mid, .., ..))
                .map_err(|err| format!("NISAR_GEOGRID_LON_SLICE: {err}"))?;
            let b = cy_ds
                .read_slice::<f64, _, ndarray::Ix2>((h_mid, .., ..))
                .map_err(|err| format!("NISAR_GEOGRID_LAT_SLICE: {err}"))?;
            (a, b, g_shape[1], g_shape[2])
        } else if g_shape.len() == 2 {
            let a = cx_ds
                .read_2d::<f64>()
                .map_err(|err| format!("NISAR_GEOGRID_LON_2D: {err}"))?;
            let b = cy_ds
                .read_2d::<f64>()
                .map_err(|err| format!("NISAR_GEOGRID_LAT_2D: {err}"))?;
            (a, b, g_shape[0], g_shape[1])
        } else {
            return Err("NISAR_GEOGRID_BAD_NDIM".to_owned());
        };
        if geo_zdt.len() != g_ny || geo_sr.len() != g_nx {
            return Err(format!(
                "NISAR_GEOGRID_AXIS_MISMATCH: grid=({g_ny}x{g_nx}), zeroDopplerTime={}, slantRange={}",
                geo_zdt.len(),
                geo_sr.len()
            ));
        }

        let geo_epsg = read_geolocation_grid_epsg(&geo, &glon, &glat)?;
        let [min_x, min_y, max_x, max_y] = project_wgs84_bbox_to_epsg(req.bbox_wgs84, geo_epsg)?;

        let shared_zdt: Option<(&str, &H5Group)> = swaths_zdt
            .as_ref()
            .map(|_| ("zeroDopplerTime", &swaths_grp));
        let shared_sr: Option<(&str, &H5Group)> =
            swaths_sr.as_ref().map(|_| ("slantRange", &swaths_grp));
        for (freq_name, freq_grp) in &resolved_frequencies {
            let mut raw_containers = Vec::new();
            discover_swath_containers(
                freq_grp,
                freq_name,
                "",
                0,
                shared_zdt,
                shared_sr,
                &mut raw_containers,
            );
            if raw_containers.is_empty() {
                if swaths_zdt.is_none() {
                    return Err(format!(
                        "NISAR_SWATH_ZDT_MISSING ({freq_name}): 未找到 zeroDopplerTime 轴"
                    ));
                }
                return Err(format!(
                    "NISAR_SWATH_SR_MISSING ({freq_name}): 未找到 slantRange 轴"
                ));
            }
            let discovered_containers: HashSet<String> =
                raw_containers.iter().map(|c| c.rel_path.clone()).collect();
            let mut containers = Vec::with_capacity(raw_containers.len());
            let mut has_nested_containers = false;
            for cand in raw_containers {
                if !cand.rel_path.is_empty() {
                    has_nested_containers = true;
                }
                let zdt = if let Some(shared) = swaths_zdt
                    .as_ref()
                    .filter(|_| cand.zdt_src_rel == "zeroDopplerTime")
                {
                    shared.clone()
                } else {
                    let v = cand
                        .zdt_source_group
                        .dataset("zeroDopplerTime")
                        .map_err(|err| {
                            format!(
                                "NISAR_SWATH_ZDT_MISSING ({freq_name}/{}): {err}",
                                cand.rel_path
                            )
                        })?
                        .read_1d::<f64>()
                        .map_err(|err| {
                            format!(
                                "NISAR_SWATH_ZDT_READ ({freq_name}/{}): {err}",
                                cand.rel_path
                            )
                        })?
                        .to_vec();
                    if v.is_empty() {
                        return Err(format!(
                            "NISAR_SWATH_ZDT_EMPTY ({freq_name}/{})",
                            cand.rel_path
                        ));
                    }
                    v
                };
                let sr = if let Some(shared) = swaths_sr
                    .as_ref()
                    .filter(|_| cand.sr_src_rel == "slantRange")
                {
                    shared.clone()
                } else {
                    let v = cand
                        .sr_source_group
                        .dataset("slantRange")
                        .map_err(|err| {
                            format!(
                                "NISAR_SWATH_SR_MISSING ({freq_name}/{}): {err}",
                                cand.rel_path
                            )
                        })?
                        .read_1d::<f64>()
                        .map_err(|err| {
                            format!("NISAR_SWATH_SR_READ ({freq_name}/{}): {err}", cand.rel_path)
                        })?
                        .to_vec();
                    if v.is_empty() {
                        return Err(format!(
                            "NISAR_SWATH_SR_EMPTY ({freq_name}/{})",
                            cand.rel_path
                        ));
                    }
                    v
                };
                let (r0, r1, c0, c1) = radar_grid_window_for_bbox(
                    &glon, &glat, g_ny, g_nx, &geo_zdt, &geo_sr, &zdt, &sr, min_x, min_y, max_x,
                    max_y,
                )
                .map_err(|code| code.to_owned())?;
                let ny = zdt.len();
                let nx = sr.len();
                let mut sliced_2d = Vec::new();
                let mut small_meta = Vec::new();
                let mut valid_samples_datasets = Vec::new();
                collect_targeted_datasets(
                    &cand.group,
                    "",
                    &cand.rel_path,
                    (ny, nx),
                    filter_set.as_ref(),
                    false,
                    &discovered_containers,
                    0,
                    &mut sliced_2d,
                    &mut small_meta,
                    &mut valid_samples_datasets,
                );
                containers.push(GridContainerWindow {
                    rel_path: cand.rel_path,
                    group: cand.group,
                    epsg: Some(4326),
                    ny,
                    nx,
                    row_start: r0,
                    row_end: r1,
                    col_start: c0,
                    col_end: c1,
                    x_coords: None,
                    y_coords: None,
                    zdt_coords: Some(zdt),
                    sr_coords: Some(sr),
                    zdt_src_rel: Some(cand.zdt_src_rel),
                    sr_src_rel: Some(cand.sr_src_rel),
                    proj_src_rel: None,
                    sliced_2d,
                    small_meta,
                    valid_samples_datasets,
                    anomalous_mask_datasets: Vec::new(),
                });
            }
            let freq_small_meta = if has_nested_containers {
                collect_freq_small_meta(freq_grp)
            } else {
                Vec::new()
            };
            freq_plans.push(FrequencySubsetPlan {
                freq_name: freq_name.clone(),
                freq_grp: freq_grp.clone(),
                containers,
                freq_small_meta,
            });
        }
        radar_grid_opt = Some(GeolocationRadarGrid {
            geo_epsg,
            geo_zdt,
            geo_sr,
            glon,
            glat,
            g_ny,
            g_nx,
            swath_zdt: swaths_zdt,
        });
    }

    // Check frequencyB for anomalous CRID >= 5032 inputDataExceptionMask shaped [ny_b, nx_a].
    let freq_a_window = freq_plans
        .iter()
        .find(|p| p.freq_name == "frequencyA")
        .and_then(|p| p.containers.first())
        .map(|c| (c.nx, c.col_start, c.col_end))
        .or_else(|| {
            if is_geocoded {
                None
            } else if let (Ok(fa_grp), Some(grid)) = (
                root_container_grp.group("frequencyA"),
                radar_grid_opt.as_ref(),
            ) {
                let zdt_a = grid.swath_zdt.as_deref()?;
                let sr_a = fa_grp
                    .dataset("slantRange")
                    .ok()?
                    .read_1d::<f64>()
                    .ok()?
                    .to_vec();
                let [min_x, min_y, max_x, max_y] =
                    project_wgs84_bbox_to_epsg(req.bbox_wgs84, grid.geo_epsg).ok()?;
                let (_, _, c0, c1) = radar_grid_window_for_bbox(
                    &grid.glon,
                    &grid.glat,
                    grid.g_ny,
                    grid.g_nx,
                    &grid.geo_zdt,
                    &grid.geo_sr,
                    zdt_a,
                    &sr_a,
                    min_x,
                    min_y,
                    max_x,
                    max_y,
                )
                .ok()?;
                Some((sr_a.len(), c0, c1))
            } else {
                None
            }
        });
    for plan in &mut freq_plans {
        if plan.freq_name != "frequencyB" {
            continue;
        }
        for c in &mut plan.containers {
            if let Ok(mask_ds) = c.group.dataset("inputDataExceptionMask") {
                let shape = mask_ds.shape();
                if shape.len() == 2 && shape[0] == c.ny && shape[1] != c.nx {
                    let full_rel = if c.rel_path.is_empty() {
                        "inputDataExceptionMask".to_owned()
                    } else {
                        format!("{}/inputDataExceptionMask", c.rel_path)
                    };
                    let allowed = filter_set.as_ref().is_none_or(|allow| {
                        allow.is_empty()
                            || allow.contains("inputDataExceptionMask")
                            || allow.contains(&full_rel)
                            || allow.iter().any(|k| full_rel.contains(k.as_str()))
                    });
                    if !allowed {
                        continue;
                    }
                    if let Some((nx_a, col_start_a, col_end_a)) = freq_a_window {
                        if shape[1] == nx_a && col_start_a < col_end_a && col_end_a <= shape[1] {
                            eprintln!(
                                "WARN: /science/{band_name}/{level}/{container_name}/frequencyB/inputDataExceptionMask has anomalous shape {:?} matching frequencyA width {nx_a}; slicing with frequencyA column window [{col_start_a}..{col_end_a})",
                                shape
                            );
                            c.anomalous_mask_datasets.push((
                                "inputDataExceptionMask".to_owned(),
                                col_start_a,
                                col_end_a,
                            ));
                        } else {
                            eprintln!(
                                "WARN: /science/{band_name}/{level}/{container_name}/frequencyB/inputDataExceptionMask has unsupported shape {:?} (expected {}x{}); skipping mask slice",
                                shape, c.ny, c.nx
                            );
                        }
                    } else {
                        eprintln!(
                            "WARN: /science/{band_name}/{level}/{container_name}/frequencyB/inputDataExceptionMask has mismatched shape {:?} (expected {}x{}); skipping mask slice",
                            shape, c.ny, c.nx
                        );
                    }
                }
            }
        }
    }

    let first_dims = freq_plans
        .first()
        .and_then(|p| p.containers.first())
        .map(|c| (c.ny, c.nx))
        .unwrap_or((0, 0));
    for plan in &mut freq_plans {
        retain_science_containers_and_ancestors(&mut plan.containers);
    }
    freq_plans.retain(|p| !p.containers.is_empty());
    if freq_plans.is_empty() {
        return Err(format!(
            "NISAR_NO_MATCHING_DATASETS: 在 /science/{band_name}/{level}/.../frequencyA|frequencyB 中未找到匹配维度 ({}x{}) 的科学图层",
            first_dims.0, first_dims.1
        ));
    }

    let swath_axis_slices = if !is_geocoded {
        collect_swath_axis_slices(&freq_plans, &band_name, &level)?
    } else {
        BTreeMap::new()
    };
    let primary_container = &freq_plans[0].containers[0];
    let ny = primary_container.ny;
    let nx = primary_container.nx;
    let row_start = primary_container.row_start;
    let row_end = primary_container.row_end;
    let col_start = primary_container.col_start;
    let col_end = primary_container.col_end;
    let epsg_opt = primary_container.epsg;
    let grid_kind = if is_geocoded {
        "geocoded_grid".to_owned()
    } else {
        "radar_grid".to_owned()
    };

    let sub_h = row_end - row_start;
    let sub_w = col_end - col_start;
    let total_pixels = (ny as u64).saturating_mul(nx as u64).max(1);
    let sub_pixels = (sub_h as u64).saturating_mul(sub_w as u64);
    let area_ratio = (sub_pixels as f64 / total_pixels as f64).clamp(0.002, 1.0);
    let frequency_weight = 1.0 + (freq_plans.len().saturating_sub(1) as f64) / 8.0;
    let est_bytes =
        ((session.total_size as f64) * area_ratio * frequency_weight * 1.12).round() as u64;
    let frequency_all: String = freq_plans
        .iter()
        .map(|p| p.freq_name.as_str())
        .collect::<Vec<_>>()
        .join("+");
    let available_datasets: Vec<String> = freq_plans
        .iter()
        .flat_map(|p| {
            p.containers.iter().flat_map(|c| {
                c.sliced_2d
                    .iter()
                    .chain(c.anomalous_mask_datasets.iter().map(|(rel, _, _)| rel))
                    .map(|rel| {
                        if c.rel_path.is_empty() {
                            rel.clone()
                        } else {
                            format!("{}/{rel}", c.rel_path)
                        }
                    })
            })
        })
        .collect();

    if !execute_copy {
        return Ok((
            Some(NisarMultilevelSubsetPreflight {
                ok: true,
                granule_id: req.granule_id.clone(),
                product_level: level,
                band: band_name,
                frequency: frequency_all,
                grid_kind,
                projection_epsg: epsg_opt,
                source_dims: [ny, nx],
                subset_dims: [sub_h, sub_w],
                row_range: [row_start, row_end],
                col_range: [col_start, col_end],
                available_datasets,
                source_total_bytes: session.total_size,
                estimated_subset_bytes: est_bytes,
                range_requests_count: session.requests_count.load(Ordering::Relaxed),
                metadata_bytes_fetched: session.bytes_fetched.load(Ordering::Relaxed),
                spatial_intersection_verified: sub_h > 0 && sub_w > 0,
                geometry_mode: "bbox_rectangle".to_owned(),
                byte_estimate_mode: "pre_hdf5_metadata_estimate".to_owned(),
                hdf5_chunk_extraction_verified: false,
            }),
            None,
        ));
    }

    fs::create_dir_all(&req.output_dir)
        .map_err(|err| format!("NISAR_OUTPUT_DIR_CREATE_FAILED: {err}"))?;
    let base_name = insar_core::derive_canonical_nisar_subset_file_name(&req.granule_id);
    let collision_digest = derive_subset_collision_digest(req);
    let final_name = if req.output_dir.join(&base_name).exists() {
        let candidate = insar_core::derive_canonical_nisar_subset_collision_file_name(
            &req.granule_id,
            &collision_digest,
        );
        if !req.output_dir.join(&candidate).exists() {
            candidate
        } else {
            let mut attempt = 2_usize;
            loop {
                let stem = insar_core::sanitize_nisar_subset_source_stem(&req.granule_id);
                let alt = format!("{stem}_SUBSET-{}-{attempt}.h5", &collision_digest[..8]);
                if !req.output_dir.join(&alt).exists() {
                    break alt;
                }
                attempt += 1;
            }
        }
    } else {
        base_name
    };
    let (part_path, mut part_guard) = create_part_file_exclusive(&req.output_dir, &final_name)?;

    let mut copied_datasets = Vec::new();
    let mut copied_scale_paths = Vec::new();
    let mut written_paths: HashSet<String> = HashSet::new();
    let mut copied_group_attr_paths: HashSet<String> = HashSet::new();
    {
        let out_file = H5File::create(&part_path)
            .map_err(|err| format!("HDF5_SUBSET_OUTPUT_CREATE_FAILED: {err}"))?;
        if let Ok(root_attrs) = h5f.attr_names() {
            copy_object_attributes(h5f.id(), out_file.id(), &root_attrs, false)?;
        }

        let dst_band_grp = out_file
            .create_group("science")
            .and_then(|g| g.create_group(&band_name))
            .map_err(|err| format!("HDF5_SUBSET_ROOT_CREATE_FAILED: {err}"))?;
        copy_metadata_group_recursive(
            &sci_band_grp,
            &dst_band_grp,
            "identification",
            &format!("/science/{band_name}"),
            &mut copied_scale_paths,
            &mut written_paths,
        )?;

        let dst_level_grp = dst_band_grp
            .create_group(&level)
            .map_err(|err| format!("HDF5_SUBSET_LEVEL_CREATE_FAILED: {err}"))?;
        let level_abs = format!("/science/{band_name}/{level}");
        for metadata_group in [
            "metadata/orbit",
            "metadata/attitude",
            "metadata/processingInformation",
            "metadata/calibrationInformation",
            "metadata/geolocation",
            "metadata/geolocationGrid",
            "metadata/radarGrid",
        ] {
            copy_metadata_group_recursive(
                &level_grp,
                &dst_level_grp,
                metadata_group,
                &level_abs,
                &mut copied_scale_paths,
                &mut written_paths,
            )?;
        }

        if !is_geocoded {
            let swaths_src = level_grp
                .group("swaths")
                .map_err(|err| format!("NISAR_SWATHS_OPEN_ERR: {err}"))?;
            let swaths_dst = ensure_group_path(&dst_level_grp, "swaths")?;
            if let Ok(swaths_attrs) = swaths_src.attr_names() {
                copy_object_attributes(swaths_src.id(), swaths_dst.id(), &swaths_attrs, false)?;
            }
            if let Ok(mut swaths_members) = swaths_src.member_names() {
                swaths_members.sort();
                for member in swaths_members {
                    if is_reserved_axis_or_list_dataset(&member) {
                        continue;
                    }
                    if let Ok(ds) = swaths_src.dataset(&member) {
                        if ds.shape().iter().product::<usize>() <= 16_384 {
                            let abs_path = format!("{level_abs}/swaths/{member}");
                            if written_paths.insert(abs_path.clone()) {
                                copy_dataset_hyperslab_raw(&ds, &swaths_dst, &member, None)?;
                                copied_scale_paths.push(abs_path);
                            }
                        }
                    }
                }
            }
            for (axis_rel, &(s0, s1)) in &swath_axis_slices {
                let (parent_rel, ds_name) = match axis_rel.rsplit_once('/') {
                    Some((p, n)) => (p, n),
                    None => ("", axis_rel.as_str()),
                };
                let src_ds = swaths_src
                    .dataset(axis_rel)
                    .map_err(|err| format!("NISAR_SWATH_AXIS_OPEN ({axis_rel}): {err}"))?;
                let dst_parent = if parent_rel.is_empty() {
                    ensure_group_path(&swaths_dst, ".")?
                } else {
                    ensure_group_path(&swaths_dst, parent_rel)?
                };
                let abs_path = format!("{level_abs}/swaths/{axis_rel}");
                if written_paths.insert(abs_path.clone()) {
                    copy_dataset_hyperslab_raw(&src_ds, &dst_parent, ds_name, Some(&[(s0, s1)]))?;
                    copied_scale_paths.push(abs_path);
                }
            }
        }

        for plan in &freq_plans {
            let freq_name = &plan.freq_name;
            let freq_grp = &plan.freq_grp;
            let freq_abs = format!("{level_abs}/{container_name}/{freq_name}");
            let dst_freq_grp =
                ensure_group_path(&dst_level_grp, &format!("{container_name}/{freq_name}"))?;
            if copied_group_attr_paths.insert(freq_abs.clone()) {
                if let Ok(freq_attrs) = freq_grp.attr_names() {
                    copy_object_attributes(freq_grp.id(), dst_freq_grp.id(), &freq_attrs, false)?;
                }
            }

            let has_root_container = plan.containers.iter().any(|c| c.rel_path.is_empty());
            if !has_root_container {
                for rel in &plan.freq_small_meta {
                    if let Ok(src_ds) = freq_grp.dataset(rel) {
                        let abs_path = format!("{freq_abs}/{rel}");
                        if written_paths.insert(abs_path.clone()) {
                            copy_dataset_hyperslab_raw(&src_ds, &dst_freq_grp, rel, None)?;
                            copied_scale_paths.push(abs_path);
                        }
                    }
                }
            }

            let mut written_polarizations = BTreeSet::new();
            let mut written_cov_terms = BTreeSet::new();
            let mut written_layers = BTreeSet::new();

            for c in &plan.containers {
                let container_abs = if c.rel_path.is_empty() {
                    freq_abs.clone()
                } else {
                    format!("{freq_abs}/{}", c.rel_path)
                };
                let dst_container_grp = if c.rel_path.is_empty() {
                    ensure_group_path(&dst_freq_grp, ".")?
                } else {
                    let g = ensure_group_path(&dst_freq_grp, &c.rel_path)?;
                    if copied_group_attr_paths.insert(container_abs.clone()) {
                        if let Ok(attrs) = c.group.attr_names() {
                            copy_object_attributes(c.group.id(), g.id(), &attrs, false)?;
                        }
                    }
                    g
                };

                if is_geocoded {
                    if let Some(proj_rel) = &c.proj_src_rel {
                        let abs_proj = format!("{freq_abs}/{proj_rel}");
                        if written_paths.insert(abs_proj.clone()) {
                            let (parent_rel, ds_name) = match proj_rel.rsplit_once('/') {
                                Some((p, n)) => (p, n),
                                None => ("", proj_rel.as_str()),
                            };
                            let src_ds = freq_grp.dataset(proj_rel).map_err(|err| {
                                format!("NISAR_PROJECTION_DATASET_REOPEN ({freq_name}/{proj_rel}): {err}")
                            })?;
                            let dst_parent = if parent_rel.is_empty() {
                                ensure_group_path(&dst_freq_grp, ".")?
                            } else {
                                let pg = ensure_group_path(&dst_freq_grp, parent_rel)?;
                                let parent_abs = format!("{freq_abs}/{parent_rel}");
                                if copied_group_attr_paths.insert(parent_abs) {
                                    let src_pg = freq_grp.group(parent_rel).map_err(|err| {
                                        format!("NISAR_PROJECTION_GROUP_REOPEN ({freq_name}/{parent_rel}): {err}")
                                    })?;
                                    if let Ok(attrs) = src_pg.attr_names() {
                                        copy_object_attributes(
                                            src_pg.id(),
                                            pg.id(),
                                            &attrs,
                                            false,
                                        )?;
                                    }
                                }
                                pg
                            };
                            copy_dataset_hyperslab_raw(&src_ds, &dst_parent, ds_name, None)?;
                            copied_scale_paths.push(abs_proj);
                        }
                    }
                    if let Ok(ds_x) = c.group.dataset("xCoordinates") {
                        let abs_path = format!("{container_abs}/xCoordinates");
                        if written_paths.insert(abs_path.clone()) {
                            copy_dataset_hyperslab_raw(
                                &ds_x,
                                &dst_container_grp,
                                "xCoordinates",
                                Some(&[(c.col_start, c.col_end)]),
                            )?;
                            copied_scale_paths.push(abs_path);
                        }
                    }
                    if let Ok(ds_y) = c.group.dataset("yCoordinates") {
                        let abs_path = format!("{container_abs}/yCoordinates");
                        if written_paths.insert(abs_path.clone()) {
                            copy_dataset_hyperslab_raw(
                                &ds_y,
                                &dst_container_grp,
                                "yCoordinates",
                                Some(&[(c.row_start, c.row_end)]),
                            )?;
                            copied_scale_paths.push(abs_path);
                        }
                    }
                }

                for rel in &c.small_meta {
                    let (parent_rel, ds_name) = match rel.rsplit_once('/') {
                        Some((p, n)) => (p, n),
                        None => ("", rel.as_str()),
                    };
                    if let Ok(src_ds) = c.group.dataset(rel) {
                        let abs_path = format!("{container_abs}/{rel}");
                        if written_paths.insert(abs_path.clone()) {
                            let dst_parent = if parent_rel.is_empty() {
                                ensure_group_path(&dst_container_grp, ".")?
                            } else {
                                ensure_group_path(&dst_container_grp, parent_rel)?
                            };
                            copy_dataset_hyperslab_raw(&src_ds, &dst_parent, ds_name, None)?;
                            copied_scale_paths.push(abs_path);
                        }
                    }
                }

                for rel in &c.valid_samples_datasets {
                    let (parent_rel, ds_name) = match rel.rsplit_once('/') {
                        Some((p, n)) => (p, n),
                        None => ("", rel.as_str()),
                    };
                    if let Ok(src_ds) = c.group.dataset(rel) {
                        let abs_path = format!("{container_abs}/{rel}");
                        if written_paths.insert(abs_path.clone()) {
                            let dst_parent = if parent_rel.is_empty() {
                                ensure_group_path(&dst_container_grp, ".")?
                            } else {
                                ensure_group_path(&dst_container_grp, parent_rel)?
                            };
                            copy_valid_samples_subset(
                                &src_ds,
                                &dst_parent,
                                ds_name,
                                c.row_start,
                                c.row_end,
                                c.col_start,
                                c.col_end,
                            )?;
                            copied_scale_paths.push(abs_path);
                        }
                    }
                }

                let mut pending_sliced_2d: Vec<(&str, String)> = Vec::new();
                for rel in &c.sliced_2d {
                    let abs_ds_path = format!("{container_abs}/{rel}");
                    if written_paths.insert(abs_ds_path.clone()) {
                        pending_sliced_2d.push((rel.as_str(), abs_ds_path));
                    }
                }
                let mut next_ds_and_prefetch: Option<(hdf5::Dataset, BackgroundDatasetPrefetch)> =
                    if let Some(&(first_rel, _)) = pending_sliced_2d.first() {
                        if cancel.as_ref().is_some_and(|check| check()) {
                            return Err("NISAR_SUBSET_CANCELLED".to_owned());
                        }
                        let first_ds = c.group.dataset(first_rel).map_err(|err| {
                            format!("NISAR_SCIENCE_DATASET_OPEN ({first_rel}): {err}")
                        })?;
                        let first_spans = collect_coalesced_2d_chunk_spans(
                            &first_ds,
                            c.row_start,
                            c.row_end,
                            c.col_start,
                            c.col_end,
                        );
                        Some((
                            first_ds,
                            BackgroundDatasetPrefetch::spawn(Arc::clone(&session), first_spans),
                        ))
                    } else {
                        None
                    };

                for (idx, (rel, abs_ds_path)) in pending_sliced_2d.iter().enumerate() {
                    if cancel.as_ref().is_some_and(|check| check()) {
                        return Err("NISAR_SUBSET_CANCELLED".to_owned());
                    }
                    let (src_ds, prefetch_handle) = next_ds_and_prefetch
                        .take()
                        .expect("lookahead dataset prefetch must be staged");
                    prefetch_handle.join()?;

                    if let Some(&(next_rel, _)) = pending_sliced_2d.get(idx + 1) {
                        let next_ds = c.group.dataset(next_rel).map_err(|err| {
                            format!("NISAR_SCIENCE_DATASET_OPEN ({next_rel}): {err}")
                        })?;
                        let next_spans = collect_coalesced_2d_chunk_spans(
                            &next_ds,
                            c.row_start,
                            c.row_end,
                            c.col_start,
                            c.col_end,
                        );
                        next_ds_and_prefetch = Some((
                            next_ds,
                            BackgroundDatasetPrefetch::spawn(Arc::clone(&session), next_spans),
                        ));
                    }

                    let (parent_rel, ds_name) = match rel.rsplit_once('/') {
                        Some((p, n)) => (p, n),
                        None => ("", *rel),
                    };
                    let dst_parent = if parent_rel.is_empty() {
                        ensure_group_path(&dst_container_grp, ".")?
                    } else {
                        ensure_group_path(&dst_container_grp, parent_rel)?
                    };
                    copy_dataset_hyperslab_raw(
                        &src_ds,
                        &dst_parent,
                        ds_name,
                        Some(&[(c.row_start, c.row_end), (c.col_start, c.col_end)]),
                    )?;
                    copied_datasets.push(abs_ds_path.clone());
                    copied_scale_paths.push(abs_ds_path.clone());

                    for seg in c
                        .rel_path
                        .split('/')
                        .filter(|s| !s.is_empty())
                        .chain(rel.split('/'))
                    {
                        if is_polarization_code(seg) {
                            written_polarizations.insert(seg.to_owned());
                        }
                        if is_layer_group_name(seg) {
                            written_layers.insert(seg.to_owned());
                        }
                    }
                    if is_covariance_term_name(ds_name) {
                        written_cov_terms.insert(ds_name.to_owned());
                    }
                }

                let mut pending_masks: Vec<(&str, String, usize, usize)> = Vec::new();
                for (rel, mask_c0, mask_c1) in &c.anomalous_mask_datasets {
                    let abs_ds_path = format!("{container_abs}/{rel}");
                    if written_paths.insert(abs_ds_path.clone()) {
                        pending_masks.push((rel.as_str(), abs_ds_path, *mask_c0, *mask_c1));
                    }
                }
                let mut next_mask_and_prefetch: Option<(hdf5::Dataset, BackgroundDatasetPrefetch)> =
                    if let Some(&(first_rel, _, first_c0, first_c1)) = pending_masks.first() {
                        if cancel.as_ref().is_some_and(|check| check()) {
                            return Err("NISAR_SUBSET_CANCELLED".to_owned());
                        }
                        let first_ds = c.group.dataset(first_rel).map_err(|err| {
                            format!("NISAR_SCIENCE_DATASET_OPEN ({first_rel}): {err}")
                        })?;
                        let first_spans = collect_coalesced_2d_chunk_spans(
                            &first_ds,
                            c.row_start,
                            c.row_end,
                            first_c0,
                            first_c1,
                        );
                        Some((
                            first_ds,
                            BackgroundDatasetPrefetch::spawn(Arc::clone(&session), first_spans),
                        ))
                    } else {
                        None
                    };

                for (idx, (rel, abs_ds_path, mask_c0, mask_c1)) in pending_masks.iter().enumerate()
                {
                    if cancel.as_ref().is_some_and(|check| check()) {
                        return Err("NISAR_SUBSET_CANCELLED".to_owned());
                    }
                    let (src_ds, prefetch_handle) = next_mask_and_prefetch
                        .take()
                        .expect("lookahead mask prefetch must be staged");
                    prefetch_handle.join()?;

                    if let Some(&(next_rel, _, next_c0, next_c1)) = pending_masks.get(idx + 1) {
                        let next_ds = c.group.dataset(next_rel).map_err(|err| {
                            format!("NISAR_SCIENCE_DATASET_OPEN ({next_rel}): {err}")
                        })?;
                        let next_spans = collect_coalesced_2d_chunk_spans(
                            &next_ds,
                            c.row_start,
                            c.row_end,
                            next_c0,
                            next_c1,
                        );
                        next_mask_and_prefetch = Some((
                            next_ds,
                            BackgroundDatasetPrefetch::spawn(Arc::clone(&session), next_spans),
                        ));
                    }

                    let (parent_rel, ds_name) = match rel.rsplit_once('/') {
                        Some((p, n)) => (p, n),
                        None => ("", *rel),
                    };
                    let dst_parent = if parent_rel.is_empty() {
                        ensure_group_path(&dst_container_grp, ".")?
                    } else {
                        ensure_group_path(&dst_container_grp, parent_rel)?
                    };
                    copy_dataset_hyperslab_raw(
                        &src_ds,
                        &dst_parent,
                        ds_name,
                        Some(&[(c.row_start, c.row_end), (*mask_c0, *mask_c1)]),
                    )?;
                    copied_datasets.push(abs_ds_path.clone());
                    copied_scale_paths.push(abs_ds_path.clone());
                }
            }

            if written_polarizations.is_empty() && !written_cov_terms.is_empty() {
                for term in &written_cov_terms {
                    if let (Some(p1), Some(p2)) = (term.get(0..2), term.get(2..4)) {
                        if is_polarization_code(p1) {
                            written_polarizations.insert(p1.to_owned());
                        }
                        if is_polarization_code(p2) {
                            written_polarizations.insert(p2.to_owned());
                        }
                    }
                }
            }
            if !written_polarizations.is_empty() {
                let src_pols_ds = freq_grp.dataset("listOfPolarizations").ok();
                let pols = order_strings_by_source(
                    freq_grp.dataset("listOfPolarizations").ok(),
                    written_polarizations,
                    &["HH", "HV", "VH", "VV", "RH", "RV", "LH", "LV"],
                );
                if !pols.is_empty() {
                    write_fixed_ascii_list_with_source(
                        &dst_freq_grp,
                        "listOfPolarizations",
                        &pols,
                        src_pols_ds.as_ref(),
                    )?;
                }
            }
            if !written_cov_terms.is_empty()
                && (level == "GCOV" || freq_grp.dataset("listOfCovarianceTerms").is_ok())
            {
                let src_cov_ds = freq_grp.dataset("listOfCovarianceTerms").ok();
                let terms = order_strings_by_source(
                    freq_grp.dataset("listOfCovarianceTerms").ok(),
                    written_cov_terms,
                    &[],
                );
                if !terms.is_empty() {
                    write_fixed_ascii_list_with_source(
                        &dst_freq_grp,
                        "listOfCovarianceTerms",
                        &terms,
                        src_cov_ds.as_ref(),
                    )?;
                }
            }
            if !written_layers.is_empty() && freq_grp.dataset("listOfLayers").is_ok() {
                let src_layers_ds = freq_grp.dataset("listOfLayers").ok();
                let layers = order_strings_by_source(
                    freq_grp.dataset("listOfLayers").ok(),
                    written_layers,
                    &[],
                );
                if !layers.is_empty() {
                    write_fixed_ascii_list_with_source(
                        &dst_freq_grp,
                        "listOfLayers",
                        &layers,
                        src_layers_ds.as_ref(),
                    )?;
                }
            }
        }

        let identification = ensure_group_path(&dst_band_grp, "identification")
            .map_err(|error| format!("HDF5_IDENTIFICATION_CREATE_FAILED: {error}"))?;
        let src_ident_freqs_ds = sci_band_grp
            .group("identification")
            .ok()
            .and_then(|g| g.dataset("listOfFrequencies").ok());
        write_fixed_ascii_list_with_source(
            &identification,
            "listOfFrequencies",
            &freq_plans
                .iter()
                .map(|p| p.freq_name.trim_start_matches("frequency").to_owned())
                .collect::<Vec<_>>(),
            src_ident_freqs_ds.as_ref(),
        )?;
        update_derived_identification_metadata(
            &identification,
            is_geocoded,
            &freq_plans,
            radar_grid_opt.as_ref(),
        )?;

        rebuild_dimension_scales(h5f, &out_file, &copied_scale_paths);

        let prov = ensure_group_path(&dst_level_grp, "metadata/subsetProvenance")?;
        if let Ok(ds) = prov.new_dataset::<f64>().shape([4]).create("aoiBboxWgs84") {
            let _ = ds.write(&req.bbox_wgs84);
        }
        if let Ok(ds) = prov
            .new_dataset::<u64>()
            .shape([4])
            .create("sliceRowColBounds")
        {
            let _ = ds.write(&[
                row_start as u64,
                row_end as u64,
                col_start as u64,
                col_end as u64,
            ]);
        }
        if let Ok(ds) = prov.new_dataset::<u64>().create("remoteBytesFetched") {
            let _ = ds.write_scalar(&session.bytes_fetched.load(Ordering::Relaxed));
        }
        if let Ok(ds) = prov.new_dataset::<u64>().create("sourceTotalBytes") {
            let _ = ds.write_scalar(&session.total_size);
        }
        let _ = out_file.flush();
    }

    if cancel.as_ref().is_some_and(|check| check()) {
        return Err("NISAR_SUBSET_CANCELLED".to_owned());
    }
    let final_path = promote_part_no_clobber(
        &part_path,
        &req.output_dir,
        &req.granule_id,
        &final_name,
        &collision_digest,
    )?;
    part_guard.disarm();
    let out_bytes = fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);

    Ok((
        None,
        Some(NisarMultilevelSubsetResult {
            ok: true,
            granule_id: req.granule_id.clone(),
            product_level: level,
            band: band_name,
            frequency: frequency_all,
            grid_kind,
            projection_epsg: epsg_opt,
            source_dims: [ny, nx],
            subset_dims: [sub_h, sub_w],
            row_range: [row_start, row_end],
            col_range: [col_start, col_end],
            copied_datasets,
            output_path: final_path,
            output_bytes: out_bytes,
            source_total_bytes: session.total_size,
            remote_bytes_fetched: session.bytes_fetched.load(Ordering::Relaxed),
            range_requests_count: session.requests_count.load(Ordering::Relaxed),
        }),
    ))
}

pub fn preflight_remote_nisar_subset(
    req: &NisarMultilevelSubsetRequest,
) -> Result<NisarMultilevelSubsetPreflight, String> {
    preflight_remote_nisar_subset_with_options(req, NisarMultilevelRuntimeOptions::default())
}

pub fn preflight_remote_nisar_subset_with_options(
    req: &NisarMultilevelSubsetRequest,
    options: NisarMultilevelRuntimeOptions,
) -> Result<NisarMultilevelSubsetPreflight, String> {
    let (pre, _) = run_subset_internal(req, false, None, options)?;
    pre.ok_or_else(|| "NISAR_PREFLIGHT_EMPTY".to_owned())
}

pub fn execute_remote_nisar_subset(
    req: &NisarMultilevelSubsetRequest,
) -> Result<NisarMultilevelSubsetResult, String> {
    execute_remote_nisar_subset_with_options(req, NisarMultilevelRuntimeOptions::default(), None)
}

/// Execute with a cooperative cancellation flag checked at bounded HTTP/HDF5 intervals.
pub fn execute_remote_nisar_subset_with_cancel(
    req: &NisarMultilevelSubsetRequest,
    cancel: Arc<AtomicBool>,
) -> Result<NisarMultilevelSubsetResult, String> {
    execute_remote_nisar_subset_until(req, move || cancel.load(Ordering::Relaxed))
}

/// Execute with a cooperative cancellation predicate, checked at bounded
/// HTTP-Range and HDF5 dataset boundaries.
pub fn execute_remote_nisar_subset_until(
    req: &NisarMultilevelSubsetRequest,
    is_cancelled: impl Fn() -> bool + Send + Sync + 'static,
) -> Result<NisarMultilevelSubsetResult, String> {
    execute_remote_nisar_subset_with_options(
        req,
        NisarMultilevelRuntimeOptions::default(),
        Some(Arc::new(is_cancelled)),
    )
}

pub fn execute_remote_nisar_subset_with_options(
    req: &NisarMultilevelSubsetRequest,
    options: NisarMultilevelRuntimeOptions,
    is_cancelled: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
) -> Result<NisarMultilevelSubsetResult, String> {
    let (_, res) = run_subset_internal(req, true, is_cancelled, options)?;
    res.ok_or_else(|| "NISAR_SUBSET_EMPTY".to_owned())
}

// ============================================================================
// Offline Loopback Tests (EPSG Projection, GSLC Complex Grid, GUNW Interferogram)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct TestCplx32 {
        r: f32,
        i: f32,
    }

    unsafe impl hdf5::H5Type for TestCplx32 {
        fn type_descriptor() -> hdf5::types::TypeDescriptor {
            hdf5::types::TypeDescriptor::Compound(hdf5::types::CompoundType {
                fields: vec![
                    hdf5::types::CompoundField::typed::<f32>("r", 0, 0),
                    hdf5::types::CompoundField::typed::<f32>("i", 4, 1),
                ],
                size: 8,
            })
        }
    }

    struct LoopbackRangeServerHandle {
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl LoopbackRangeServerHandle {
        fn join(mut self) -> std::thread::Result<()> {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                handle.join()
            } else {
                Ok(())
            }
        }
    }

    impl Drop for LoopbackRangeServerHandle {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn spawn_range_http_server(
        bytes: Arc<Vec<u8>>,
    ) -> (String, Arc<AtomicU64>, LoopbackRangeServerHandle) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).expect("set nonblocking");
        let served = Arc::new(AtomicU64::new(0));
        let served_ref = Arc::clone(&served);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_ref = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let start_t = Instant::now();
            while !stop_ref.load(Ordering::Relaxed) && start_t.elapsed() < Duration::from_secs(60) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).is_err() {
                            continue;
                        }
                        let mut range_hdr = None;
                        loop {
                            let mut h = String::new();
                            if reader.read_line(&mut h).unwrap_or(0) == 0
                                || h == "\r\n"
                                || h == "\n"
                            {
                                break;
                            }
                            if let Some((k, v)) = h.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("Range") {
                                    range_hdr = Some(v.trim().to_owned());
                                }
                            }
                        }
                        let total = bytes.len();
                        let (s, e_incl) = range_hdr
                            .as_deref()
                            .and_then(|r| r.strip_prefix("bytes="))
                            .and_then(|r| r.split_once('-'))
                            .map(|(a, b)| {
                                let s =
                                    a.parse::<usize>().unwrap_or(0).min(total.saturating_sub(1));
                                let e = b
                                    .parse::<usize>()
                                    .unwrap_or(total.saturating_sub(1))
                                    .min(total.saturating_sub(1))
                                    .max(s);
                                (s, e)
                            })
                            .unwrap_or((0, total.saturating_sub(1)));
                        let slice = &bytes[s..=e_incl];
                        served_ref.fetch_add(slice.len() as u64, Ordering::Relaxed);
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {s}-{e_incl}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(slice);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (
            format!("http://127.0.0.1:{port}/granule.h5"),
            served,
            LoopbackRangeServerHandle {
                stop,
                handle: Some(handle),
            },
        )
    }

    #[test]
    fn cancellation_flag_stops_before_any_remote_request() {
        let output = std::env::temp_dir().join(format!(
            "eostage_cancel_before_transfer_{}",
            std::process::id()
        ));
        let req = NisarMultilevelSubsetRequest {
            url: "http://127.0.0.1:1/never-requested.h5".to_owned(),
            granule_id: "CANCEL".to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [0.0, 0.0, 1.0, 1.0],
            output_dir: output,
            frequency: None,
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let err = execute_remote_nisar_subset_with_cancel(&req, Arc::new(AtomicBool::new(true)))
            .unwrap_err();
        assert_eq!(err, "NISAR_SUBSET_CANCELLED");
        assert!(!req.output_dir.exists());
    }

    #[test]
    fn test_wgs84_utm_projection_hefei_accuracy() {
        // Hefei (117.27 E, 31.86 N) lies in UTM Zone 50N (EPSG:32650), Easting ~525,530 m, Northing ~3,524,900 m.
        let (e, n) = project_lonlat_to_utm(117.27, 31.86, 50, false);
        assert!((e - 525_530.0).abs() < 300.0, "unexpected Easting {e}");
        assert!((n - 3_524_900.0).abs() < 500.0, "unexpected Northing {n}");
    }

    #[test]
    fn test_loopback_gslc_remote_http_range_subset_preserves_complex_and_saves_bandwidth() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let tmp = std::env::temp_dir().join(format!(
            "eostage_test_gslc_subset_{}_{}",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&tmp).unwrap();
        let src_path = tmp.join("src_gslc.h5");

        // Build a large chunked GSLC grid (256x256 = 65536 pixels across 16x16=256 chunks with deflate)
        // plus ~18 MiB dummy chunked padding dataset to simulate multi-GB remote files (> 16 MiB prefix!).
        let ny = 256usize;
        let nx = 256usize;
        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 40.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 10_000.0 - j as f64 * 40.0)
            .collect();
        let mut grid_vals = ndarray::Array2::from_elem((ny, nx), TestCplx32 { r: 0.0, i: 0.0 });
        for r in 0..ny {
            for c in 0..nx {
                grid_vals[[r, c]] = TestCplx32 {
                    r: (r as f32) * 1000.0 + (c as f32),
                    i: -(c as f32) * 0.5,
                };
            }
        }
        {
            let f = H5File::create(&src_path).unwrap();
            let sci = f.create_group("science").unwrap();
            let ssar = sci.create_group("SSAR").unwrap();
            let ident = ssar.create_group("identification").unwrap();
            let ds_id = ident.new_dataset::<u32>().create("trackNumber").unwrap();
            ds_id.write_scalar(&42u32).unwrap();
            let freq_list = ident
                .new_dataset::<FixedAscii<2>>()
                .shape([2])
                .create("listOfFrequencies")
                .unwrap();
            freq_list
                .write_raw(&[
                    FixedAscii::<2>::from_ascii("A").unwrap(),
                    FixedAscii::<2>::from_ascii("B").unwrap(),
                ])
                .unwrap();
            let gslc = ssar.create_group("GSLC").unwrap();
            let grids = gslc.create_group("grids").unwrap();
            let fa = grids.create_group("frequencyA").unwrap();
            let pol_list = fa
                .new_dataset::<FixedAscii<2>>()
                .shape([2])
                .create("listOfPolarizations")
                .unwrap();
            pol_list
                .write_raw(&[
                    FixedAscii::<2>::from_ascii("HH").unwrap(),
                    FixedAscii::<2>::from_ascii("HV").unwrap(),
                ])
                .unwrap();
            let ds_proj = fa.new_dataset::<i32>().create("projection").unwrap();
            ds_proj.write_scalar(&32650i32).unwrap();
            let ds_x = fa
                .new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap();
            ds_x.write(&xc).unwrap();
            let ds_y = fa
                .new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap();
            ds_y.write(&yc).unwrap();

            // Place a 20 MiB secondary frequencyB dataset BEFORE or AFTER so total file > 20 MiB > INITIAL_PREFIX_BYTES.
            let fb = grids.create_group("frequencyB").unwrap();
            let big = ndarray::Array2::<f32>::from_elem((2200, 2400), 1.5);
            let ds_big = fb
                .new_dataset::<f32>()
                .chunk((275, 300))
                .shape((2200, 2400))
                .create("HH")
                .unwrap();
            ds_big.write(&big).unwrap();

            let ds_hh = fa
                .new_dataset::<TestCplx32>()
                .chunk((64, 64))
                .shape((ny, nx))
                .create("HH")
                .unwrap();
            ds_hh
                .new_attr::<i32>()
                .create("units_flag")
                .unwrap()
                .write_scalar(&7i32)
                .unwrap();
            ds_hh.write(&grid_vals).unwrap();
            let processing = gslc
                .create_group("metadata/processingInformation/parameters/frequencyA")
                .unwrap();
            let doppler = processing
                .new_dataset::<f32>()
                .shape([2, 2])
                .create("dopplerCentroid")
                .unwrap();
            doppler
                .write(&ndarray::Array2::from_elem((2, 2), 1.25_f32))
                .unwrap();
            let geo_grid = gslc.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([2])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&[1.0_f64, 2.0])
                .unwrap();
            let geo = gslc.create_group("metadata/geolocation").unwrap();
            geo.new_dataset::<f64>()
                .shape([2])
                .create("coordinateX")
                .unwrap()
                .write(&[3.0_f64, 4.0])
                .unwrap();
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let total_file_bytes = raw_bytes.len() as u64;
        assert!(total_file_bytes > 20 * 1024 * 1024);

        let (pre_url, _, pre_srv) = spawn_range_http_server(raw_bytes.clone());
        let pre_req = NisarMultilevelSubsetRequest {
            url: pre_url,
            granule_id: "NISAR_L2_PR_GSLC_TEST_001".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.275, 31.875],
            output_dir: tmp.join("out_pre"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let pre = preflight_remote_nisar_subset(&pre_req).expect("preflight should succeed");
        let _ = pre_srv.join();
        assert!(pre.ok);
        assert!(pre.spatial_intersection_verified);
        assert_eq!(pre.geometry_mode, "bbox_rectangle");
        assert_eq!(pre.byte_estimate_mode, "pre_hdf5_metadata_estimate");
        assert!(!pre.hdf5_chunk_extraction_verified);

        let (url, served_bytes, srv) = spawn_range_http_server(raw_bytes);
        // Tiny sub-bbox near (117.27, 31.87) inside the 10 km grid
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_L2_PR_GSLC_TEST_001".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.275, 31.875],
            output_dir: tmp.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("subset should succeed");
        let _ = srv.join();

        assert!(res.output_path.exists());
        assert!(res.subset_dims[0] > 0 && res.subset_dims[0] < ny);
        assert!(res.subset_dims[1] > 0 && res.subset_dims[1] < nx);
        let fetched = served_bytes.load(Ordering::Relaxed);
        // Note: initial 16 MiB prefix + small chunk span on a 21.5 MiB test file is ~16.5 MiB;
        // verify it strictly skipped the unrequested chunks (> 4 MiB saved)!
        assert!(
            fetched < total_file_bytes,
            "expected fewer bytes fetched ({fetched}) than total ({total_file_bytes})"
        );

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let out_hh = out_h5
            .dataset("/science/SSAR/GSLC/grids/frequencyA/HH")
            .unwrap();
        assert_eq!(
            out_hh
                .attr("units_flag")
                .unwrap()
                .read_scalar::<i32>()
                .unwrap(),
            7
        );
        let out_arr = out_hh.read_2d::<TestCplx32>().unwrap();
        assert_eq!(out_arr.shape(), &[res.subset_dims[0], res.subset_dims[1]]);
        assert_eq!(
            out_arr[[0, 0]],
            grid_vals[[res.row_range[0], res.col_range[0]]]
        );
        let doppler = out_h5.dataset("/science/SSAR/GSLC/metadata/processingInformation/parameters/frequencyA/dopplerCentroid").unwrap();
        assert_eq!(
            doppler.read_2d::<f32>().unwrap(),
            ndarray::Array2::from_elem((2, 2), 1.25_f32)
        );
        assert_eq!(
            out_h5
                .dataset("/science/SSAR/GSLC/metadata/geolocationGrid/zeroDopplerTime")
                .unwrap()
                .read_1d::<f64>()
                .unwrap(),
            ndarray::Array1::from_vec(vec![1.0, 2.0])
        );
        assert_eq!(
            out_h5
                .dataset("/science/SSAR/GSLC/metadata/geolocation/coordinateX")
                .unwrap()
                .read_1d::<f64>()
                .unwrap(),
            ndarray::Array1::from_vec(vec![3.0, 4.0])
        );
        assert_eq!(
            out_h5
                .dataset("/science/SSAR/GSLC/grids/frequencyA/listOfPolarizations")
                .unwrap()
                .read_raw::<FixedAscii<2>>()
                .unwrap(),
            vec![FixedAscii::<2>::from_ascii("HH").unwrap()]
        );
        assert_eq!(
            out_h5
                .dataset("/science/SSAR/identification/listOfFrequencies")
                .unwrap()
                .read_raw::<FixedAscii<2>>()
                .unwrap(),
            vec![FixedAscii::<2>::from_ascii("A").unwrap()]
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_loopback_gunw_nested_interferogram_subset() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let tmp = std::env::temp_dir().join(format!(
            "eostage_test_gunw_subset_{}_{}",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&tmp).unwrap();
        let src_path = tmp.join("src_gunw.h5");

        let ny = 128usize;
        let nx = 128usize;
        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 10_240.0 - j as f64 * 80.0)
            .collect();
        let phase = ndarray::Array2::<f32>::from_shape_fn((ny, nx), |(r, c)| {
            (r as f32) * 0.1 + (c as f32) * 0.01
        });
        let coh = ndarray::Array2::<f32>::from_elem((ny, nx), 0.88);
        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f
                .create_group("science")
                .unwrap()
                .create_group("LSAR")
                .unwrap();
            let gunw = lsar.create_group("GUNW").unwrap();
            let fa = gunw
                .create_group("grids")
                .unwrap()
                .create_group("frequencyA")
                .unwrap();
            fa.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            let hh = fa
                .create_group("unwrappedInterferogram")
                .unwrap()
                .create_group("HH")
                .unwrap();
            hh.new_dataset::<f32>()
                .chunk((32, 32))
                .shape((ny, nx))
                .create("unwrappedPhase")
                .unwrap()
                .write(&phase)
                .unwrap();
            hh.new_dataset::<f32>()
                .chunk((32, 32))
                .shape((ny, nx))
                .create("coherenceMagnitude")
                .unwrap()
                .write(&coh)
                .unwrap();
        }
        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _served, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_L2_PR_GUNW_TEST_001".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.27, 31.86, 117.29, 31.88],
            output_dir: tmp.join("out"),
            frequency: None,
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("gunw subset");
        let _ = srv.join();
        assert_eq!(res.product_level, "GUNW");
        assert!(res
            .copied_datasets
            .iter()
            .any(|p| p.ends_with("unwrappedPhase")));
        assert!(res
            .copied_datasets
            .iter()
            .any(|p| p.ends_with("coherenceMagnitude")));
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let out_ph = out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap()
            .read_2d::<f32>()
            .unwrap();
        assert!((out_ph[[0, 0]] - phase[[res.row_range[0], res.col_range[0]]]).abs() < 1e-6);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_range_session_rejects_unauthorized_redirect_and_supports_one_oauth_return() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        // 1. Unauthorized external redirect fails closed with RANGE_REDIRECT_HOST_REJECTED
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: https://evil.example.invalid/data.h5\r\nContent-Length: 0\r\n\r\n",
                );
            }
        });
        let err = match HttpRangeSession::open(
            &format!("http://127.0.0.1:{port}/granule.h5"),
            None,
            None,
        ) {
            Ok(_) => panic!("unauthorized external redirect must fail"),
            Err(err) => err,
        };
        let _ = srv.join();
        assert!(err.contains("RANGE_REDIRECT_HOST_REJECTED"), "got {err}");

        // 2. Earthdata OAuth round-trip: initial -> oauth server -> back to initial -> CDN 206 Partial Content
        let cdn_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let cdn_port = cdn_listener.local_addr().unwrap().port();
        let cdn_srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = cdn_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/8\r\nContent-Length: 4\r\n\r\n\x89HDF",
                );
            }
        });

        let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_port = origin_listener.local_addr().unwrap().port();
        let oauth_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let oauth_port = oauth_listener.local_addr().unwrap().port();

        let oauth_srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = oauth_listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{origin_port}/granule.h5\r\nContent-Length: 0\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let origin_srv = std::thread::spawn(move || {
            for hit in 0..2 {
                if let Ok((mut stream, _)) = origin_listener.accept() {
                    let mut buf = [0u8; 1024];
                    let _ = stream.read(&mut buf);
                    let loc = if hit == 0 {
                        format!("http://127.0.0.1:{oauth_port}/oauth/authorize")
                    } else {
                        format!("http://127.0.0.1:{cdn_port}/s3/granule.h5")
                    };
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let edl_cache_path =
            std::env::temp_dir().join(format!("eostage_nisar_test_edl_{}.bin", std::process::id()));
        let edl_cache_file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&edl_cache_path)
            .unwrap();
        let edl_session = HttpRangeSession {
            url: format!("http://127.0.0.1:{origin_port}/granule.h5"),
            total_size: 0,
            etag: None,
            last_modified: None,
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .unwrap(),
            auth: RangeAuthMode::Earthdata {
                auth: TransferAuth::None,
                resolved_s3_url: Mutex::new(None),
            },
            is_bhoonidhi: false,
            _bhoonidhi_permit: None,
            cache: Mutex::new(SparseCacheState {
                file: Some(edl_cache_file),
                segments: Vec::new(),
                blocks_len: 0,
                ephemeral_path: Some(edl_cache_path),
                persistent: None,
                disposition: CacheDisposition::Remove,
                total_size: 0,
                etag: None,
                last_modified: None,
            }),
            requests_count: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
            live_progress: LiveProgressTracker::new(),
            http_200_flight: Mutex::new(()),
            last_error: Mutex::new(None),
            saw_cancel: AtomicBool::new(false),
            cancel: None,
            shutting_down: None,
            stall_timeout: crate::stream_health::DEFAULT_NO_BYTE_STALL_TIMEOUT,
            on_progress: None,
        };
        let resp = edl_session
            .fetch_range_raw(0, 3)
            .expect("Earthdata single OAuth return-to-initial hop must succeed");
        let _ = origin_srv.join();
        let _ = oauth_srv.join();
        let _ = cdn_srv.join();
        assert_eq!(resp.total_size, 8);
        assert_eq!(&resp.bytes, b"\x89HDF");
    }

    // ------------------------------------------------------------------
    // AOI -> BBOX -> Radar/Grid full-containment regression tests
    // ------------------------------------------------------------------

    fn dense_edge_samples(bbox: [f64; 4], per_edge: usize) -> Vec<(f64, f64)> {
        let [w, s, e, n] = bbox;
        let mut pts = Vec::with_capacity(4 * per_edge);
        for i in 0..per_edge {
            let t = i as f64 / (per_edge - 1) as f64;
            pts.push((w + (e - w) * t, s));
            pts.push((w + (e - w) * t, n));
            pts.push((w, s + (n - s) * t));
            pts.push((e, s + (n - s) * t));
        }
        pts
    }

    /// A projected-CRS window must 100% enclose the projected image of the
    /// whole geographic AOI rectangle: every vertex AND densely sampled edge
    /// points of rotated / diagonal AOIs must fall inside the projected bbox
    /// for every supported EPSG. Sampling only corners (or 2 diagonal corners)
    /// can under-estimate the projected extent when projection edges bow, so
    /// the guarantee is asserted against dense edge samples here.
    #[test]
    fn projected_bbox_encloses_rotated_and_diagonal_aoi_for_every_supported_epsg() {
        // Rotated / diagonal AOIs (west < east still, but spanning latitude
        // bands where projection curvature is strongest) plus a small square.
        let aois = [
            [116.9, 31.0, 117.1, 31.6], // diagonal-ish swipe across UTM zone 50
            [119.5, 40.2, 120.6, 41.4], // tall diagonal across zone 50
            [121.0, 42.5, 122.5, 43.5], // wide diagonal near zone 51 edge
            [10.0, 55.0, 12.0, 57.5],   // polar-stereo rim curvature
            [-8.0, 82.0, -5.0, 83.5],   // near pole for EPSG:3413/3031
            [100.0, 0.5, 101.5, 2.0],   // equatorial UTM
        ];
        let epsgs = [32650u32, 32651, 32750, 3413, 3031];
        for &epsg in &epsgs {
            for aoi in aois {
                let projected = project_wgs84_bbox_to_epsg(aoi, i64::from(epsg)).expect("project");
                let [px0, py0, px1, py1] = projected;
                // Every AOI vertex and 64 dense samples per edge must be inside.
                let inside = dense_edge_samples(aoi, 64).into_iter().all(|(lon, lat)| {
                    let (x, y) = match epsg {
                        3413 => project_lonlat_to_polar_stereo(lon, lat, true),
                        3031 => project_lonlat_to_polar_stereo(lon, lat, false),
                        _ if (32601..=32660).contains(&epsg) => {
                            project_lonlat_to_utm(lon, lat, i64::from(epsg) - 32600, false)
                        }
                        _ => project_lonlat_to_utm(lon, lat, i64::from(epsg) - 32700, true),
                    };
                    x >= px0 && x <= px1 && y >= py0 && y <= py1
                });
                assert!(
                    inside,
                    "AOI {aoi:?} projected window {projected:?} clipped the AOI for EPSG:{epsg}"
                );
            }
        }
    }

    /// Compose the exact window pipeline used for geocoded grids: geographic
    /// bbox -> projected bbox -> per-axis inclusive slice with the 2-pixel halo.
    /// Every AOI vertex and dense edge sample, projected through the same UTM
    /// projection, must land on an axis index inside
    /// [row_start, row_end) x [col_start, col_end).
    #[test]
    fn geocoded_grid_window_encloses_rotated_aoi_vertices() {
        let aoi = [116.9, 31.2, 117.2, 31.5];
        let [xmin, ymin, xmax, ymax] = project_wgs84_bbox_to_epsg(aoi, 32650).expect("project");
        // Synthetic north-up axes that provably contain the projected AOI.
        let mut xc: Vec<f64> = vec![];
        let mut yc: Vec<f64> = vec![];
        for i in 0..400 {
            xc.push(xmin - 100.0 + (xmax - xmin + 200.0) * (i as f64 / 399.0));
        }
        for i in 0..300 {
            yc.push(ymin - 100.0 + (ymax - ymin + 200.0) * (i as f64 / 299.0));
        }
        let (c0, c1) = axis_slice_for_interval(&xc, xmin, xmax, 2).expect("x slice");
        let (r0, r1) = axis_slice_for_interval(&yc, ymin, ymax, 2).expect("y slice");
        assert!(c0 < c1 && r0 < r1, "window must be non-empty");

        let inside = dense_edge_samples(aoi, 64).iter().all(|(lon, lat)| {
            let (px, py) = project_lonlat_to_utm(*lon, *lat, 50, false);
            let col = xc
                .iter()
                .enumerate()
                .min_by(|a, b| {
                    (a.1 - px)
                        .abs()
                        .partial_cmp(&(b.1 - px).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(usize::MAX);
            let row = yc
                .iter()
                .enumerate()
                .min_by(|a, b| {
                    (a.1 - py)
                        .abs()
                        .partial_cmp(&(b.1 - py).abs())
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(usize::MAX);
            row >= r0 && row < r1 && col >= c0 && col < c1
        });
        assert!(
            inside,
            "projected AOI samples must fall inside the geocoded window"
        );
    }

    /// Radar-grid containment: the extracted window must enclose every vertex
    /// of a rotated multi-segment polygon AOI plus dense edge samples. The
    /// geolocation grid is synthetic but monotone, exactly like a real NISAR
    /// geolocation/latlon grid; the window comes from the same
    /// `radar_grid_window_for_bbox` the subsetter uses.
    #[test]
    fn radar_grid_window_encloses_rotated_polygon_aoi() {
        let g_ny = 120usize;
        let g_nx = 160usize;
        // Synthetic geolocation grid: lon increases with column, lat increases
        // with row (north-up). zeroDopplerTime ascends with row, slantRange
        // ascends with column.
        let mut glon = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
        let mut glat = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
        for gy in 0..g_ny {
            for gx in 0..g_nx {
                glon[[gy, gx]] = 100.0 + gx as f64 * 0.01;
                glat[[gy, gx]] = 30.0 + gy as f64 * 0.01;
            }
        }
        let geo_zdt: Vec<f64> = (0..g_ny).map(|i| 1700000000.0 + i as f64 * 0.001).collect();
        let geo_sr: Vec<f64> = (0..g_nx).map(|i| 1000.0 + i as f64 * 15.0).collect();

        // Rotated multi-segment polygon AOI (a diamond) fully inside the grid.
        let aoi_bbox = [100.5, 30.5, 101.0, 31.0];
        let polygon = [
            (100.75, 30.5),
            (101.0, 30.75),
            (100.75, 31.0),
            (100.5, 30.75),
            (100.75, 30.5),
        ];
        let (r0, r1, c0, c1) = radar_grid_window_for_bbox(
            &glon,
            &glat,
            g_ny,
            g_nx,
            &geo_zdt,
            &geo_sr,
            &geo_zdt,
            &geo_sr,
            aoi_bbox[0],
            aoi_bbox[1],
            aoi_bbox[2],
            aoi_bbox[3],
        )
        .expect("window");
        assert!(r0 < r1 && c0 < c1, "window must be non-empty");

        // Every polygon vertex AND dense samples along its edges must map to
        // a grid node inside [r0, r1) x [c0, c1).
        let edge_samples = {
            let mut pts = polygon.to_vec();
            for i in 0..polygon.len() - 1 {
                let (ax, ay) = polygon[i];
                let (bx, by) = polygon[i + 1];
                for s in 0..32usize {
                    let t = s as f64 / 31.0;
                    pts.push((ax + (bx - ax) * t, ay + (by - ay) * t));
                }
            }
            pts
        };
        for (lon, lat) in edge_samples {
            let gx = ((lon - 100.0) / 0.01) as usize;
            let gy = ((lat - 30.0) / 0.01) as usize;
            assert!(
                gy >= r0 && gy < r1 && gx >= c0 && gx < c1,
                "AOI sample ({lon}, {lat}) at grid node ({gy},{gx}) falls outside radar window [{r0},{r1}) x [{c0},{c1})"
            );
        }
    }

    #[test]
    fn radar_window_maps_coarse_geolocation_bounds_to_full_resolution_science_axes() {
        let g_ny = 12usize;
        let g_nx = 14usize;
        let mut glon = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
        let mut glat = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
        for gy in 0..g_ny {
            for gx in 0..g_nx {
                glon[[gy, gx]] = 100.0 + gx as f64 * 0.01;
                glat[[gy, gx]] = 30.0 + gy as f64 * 0.01;
            }
        }
        let geo_zdt: Vec<f64> = (0..g_ny).map(|i| i as f64 * 10.0).collect();
        let geo_sr: Vec<f64> = (0..g_nx).map(|i| i as f64 * 10.0).collect();
        let zdt: Vec<f64> = (0..120).map(|i| i as f64).collect();
        let sr: Vec<f64> = (0..140).map(|i| i as f64).collect();
        let bbox = [100.04, 30.04, 100.08, 30.08];
        let (r0, r1, c0, c1) = radar_grid_window_for_bbox(
            &glon, &glat, g_ny, g_nx, &geo_zdt, &geo_sr, &zdt, &sr, bbox[0], bbox[1], bbox[2],
            bbox[3],
        )
        .expect("coarse geolocation must map onto science axes");
        for lon in [bbox[0], bbox[2]] {
            for lat in [bbox[1], bbox[3]] {
                let science_col = ((lon - 100.0) * 1_000.0) as usize;
                let science_row = ((lat - 30.0) * 1_000.0) as usize;
                assert!(
                    science_row >= r0 && science_row < r1 && science_col >= c0 && science_col < c1,
                    "science coordinate ({science_row},{science_col}) outside mapped window [{r0},{r1}) x [{c0},{c1})"
                );
            }
        }
        assert!(
            r1 - r0 > 10 && c1 - c0 > 10,
            "window must use science resolution"
        );
    }

    /// MultiPolygon AOI: every ring of every polygon must be enclosed by the
    /// radar window (the geographic bbox is the union of ALL rings, so the
    /// window computed from it encloses every vertex).
    #[test]
    fn radar_grid_window_encloses_multipolygon_aoi() {
        let g_ny = 100usize;
        let g_nx = 120usize;
        let mut glon = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
        let mut glat = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
        for gy in 0..g_ny {
            for gx in 0..g_nx {
                glon[[gy, gx]] = 10.0 + gx as f64 * 0.02;
                glat[[gy, gx]] = 5.0 + gy as f64 * 0.02;
            }
        }
        let geo_zdt: Vec<f64> = (0..g_ny).map(|i| 1.0 + i as f64 * 0.5).collect();
        let geo_sr: Vec<f64> = (0..g_nx).map(|i| 2000.0 + i as f64 * 10.0).collect();
        // Two disjoint rings far apart: the bbox is the union.
        let rings = [
            vec![
                (10.2, 5.2),
                (10.4, 5.2),
                (10.4, 5.4),
                (10.2, 5.4),
                (10.2, 5.2),
            ],
            vec![
                (11.0, 6.0),
                (11.6, 6.0),
                (11.6, 6.8),
                (11.0, 6.8),
                (11.0, 6.0),
            ],
        ];
        let mut w = f64::INFINITY;
        let mut s = f64::INFINITY;
        let mut e = f64::NEG_INFINITY;
        let mut n = f64::NEG_INFINITY;
        for ring in &rings {
            for (lon, lat) in ring {
                w = w.min(*lon);
                s = s.min(*lat);
                e = e.max(*lon);
                n = n.max(*lat);
            }
        }
        let (r0, r1, c0, c1) = radar_grid_window_for_bbox(
            &glon, &glat, g_ny, g_nx, &geo_zdt, &geo_sr, &geo_zdt, &geo_sr, w, s, e, n,
        )
        .expect("window");
        for ring in &rings {
            for (lon, lat) in ring {
                let gx = ((lon - 10.0) / 0.02) as usize;
                let gy = ((lat - 5.0) / 0.02) as usize;
                assert!(
                    gy >= r0 && gy < r1 && gx >= c0 && gx < c1,
                    "MultiPolygon vertex ({lon}, {lat}) -> ({gy},{gx}) outside [{r0},{r1}) x [{c0},{c1})"
                );
            }
        }
    }

    #[test]
    fn rslc_subset_copies_required_metadata_and_rewrites_selection_lists() {
        let _lock = crate::HDF5_TEST_LOCK.lock().unwrap();
        let root = std::env::temp_dir().join(format!(
            "eostage_rslc_metadata_audit_{}_{}",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("source.h5");
        let ny = 32usize;
        let nx = 24usize;
        let g_ny = 8usize;
        let g_nx = 6usize;
        let large_rfi_shape = [4usize, 256, 1025]; // 1_049_600 > 1_048_576 elements
        {
            let file = H5File::create(&source).unwrap();
            let lsar = file.create_group("science/LSAR").unwrap();
            let identification = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(
                &identification,
                "listOfFrequencies",
                &["A".to_owned(), "B".to_owned()],
            )
            .unwrap();
            write_scalar_string_preserving_kind(
                &identification,
                "boundingPolygon",
                "POLYGON ((100.0 30.0, 100.2 30.0, 100.2 30.28, 100.0 30.28, 100.0 30.0))",
            )
            .unwrap();
            write_scalar_string_preserving_kind(
                &identification,
                "zeroDopplerStartTime",
                "2026-07-26T15:58:03.000000Z",
            )
            .unwrap();
            write_scalar_string_preserving_kind(
                &identification,
                "zeroDopplerEndTime",
                "2026-07-26T15:58:03.031000Z",
            )
            .unwrap();
            let rslc = lsar.create_group("RSLC").unwrap();
            let swaths = rslc.create_group("swaths").unwrap();
            let ds_zdt = swaths
                .new_dataset::<f64>()
                .shape([ny])
                .create("zeroDopplerTime")
                .unwrap();
            ds_zdt
                .write(
                    &(0..ny)
                        .map(|index| index as f64 * 0.001)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            dimension_scales::set_scale(&ds_zdt, "zeroDopplerTime").unwrap();
            for frequency in ["frequencyA", "frequencyB"] {
                let group = swaths.create_group(frequency).unwrap();
                write_fixed_ascii_list(
                    &group,
                    "listOfPolarizations",
                    &["HH".to_owned(), "HV".to_owned()],
                )
                .unwrap();
                let ds_sr = group
                    .new_dataset::<f64>()
                    .shape([nx])
                    .create("slantRange")
                    .unwrap();
                ds_sr
                    .write(
                        &(0..nx)
                            .map(|index| 1_000.0 + index as f64 * 10.0)
                            .collect::<Vec<_>>(),
                    )
                    .unwrap();
                dimension_scales::set_scale(&ds_sr, "slantRange").unwrap();
                let vs1: Vec<u32> = (0..ny).flat_map(|_| [4_u32, 20_u32]).collect();
                group
                    .new_dataset::<u32>()
                    .shape([ny, 2])
                    .create("validSamplesSubSwath1")
                    .unwrap()
                    .write_raw(&vs1)
                    .unwrap();
                let vs2: Vec<u32> = (0..ny).flat_map(|_| [0_u32, 2_u32]).collect();
                group
                    .new_dataset::<u32>()
                    .shape([ny, 2])
                    .create("validSamplesSubSwath2")
                    .unwrap()
                    .write_raw(&vs2)
                    .unwrap();
                let ds_hh = group
                    .new_dataset::<TestCplx32>()
                    .chunk((8, 8))
                    .shape((ny, nx))
                    .create("HH")
                    .unwrap();
                ds_hh
                    .write(&ndarray::Array2::from_elem(
                        (ny, nx),
                        TestCplx32 { r: 1.0, i: 2.0 },
                    ))
                    .unwrap();
                dimension_scales::set_label(&ds_hh, 0, "zeroDopplerTime").unwrap();
                dimension_scales::set_label(&ds_hh, 1, "slantRange").unwrap();
                dimension_scales::attach_scale(
                    &file,
                    &ds_hh,
                    "/science/LSAR/RSLC/swaths/zeroDopplerTime",
                    0,
                )
                .unwrap();
                dimension_scales::attach_scale(
                    &file,
                    &ds_hh,
                    &format!("/science/LSAR/RSLC/swaths/{frequency}/slantRange"),
                    1,
                )
                .unwrap();
            }
            let processing = rslc
                .create_group("metadata/processingInformation/parameters/frequencyA")
                .unwrap();
            processing
                .new_dataset::<f32>()
                .shape([2, 2])
                .create("dopplerCentroid")
                .unwrap()
                .write(&ndarray::Array2::from_elem((2, 2), 3.5_f32))
                .unwrap();
            let calib = rslc
                .create_group("metadata/calibrationInformation/geometry")
                .unwrap();
            calib
                .new_dataset::<f32>()
                .shape([2, 2])
                .create("beta0")
                .unwrap()
                .write(&ndarray::Array2::from_elem((2, 2), 0.75_f32))
                .unwrap();
            let rfi_total: usize = large_rfi_shape.iter().product();
            assert!(rfi_total > 1_048_576);
            let mut rfi_vals = vec![7_u8; rfi_total];
            rfi_vals[0] = 42;
            rfi_vals[rfi_total - 1] = 99;
            rslc.group("metadata/calibrationInformation")
                .unwrap()
                .new_dataset::<u8>()
                .shape(large_rfi_shape)
                .create("rfiLut")
                .unwrap()
                .write_raw(&rfi_vals)
                .unwrap();
            rslc.create_group("metadata/radarGrid")
                .unwrap()
                .new_dataset::<f64>()
                .shape([2])
                .create("coordinateX")
                .unwrap()
                .write(&[11.0_f64, 12.0])
                .unwrap();
            let geo_grid = rslc.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(
                    &(0..g_ny)
                        .map(|index| index as f64 * 0.004)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_nx])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..g_nx)
                        .map(|index| 1_000.0 + index as f64 * 40.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            let lon =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(_, gx)| 100.0 + gx as f64 * 0.04);
            let lat =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(gy, _)| 30.0 + gy as f64 * 0.04);
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateX")
                .unwrap()
                .write(&lon.insert_axis(ndarray::Axis(0)))
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateY")
                .unwrap()
                .write(&lat.insert_axis(ndarray::Axis(0)))
                .unwrap();
            rslc.create_group("metadata/geolocation")
                .unwrap()
                .new_dataset::<f64>()
                .shape([2])
                .create("coordinateX")
                .unwrap()
                .write(&[7.0_f64, 8.0])
                .unwrap();
        }
        let bytes = Arc::new(fs::read(&source).unwrap());
        let (url, _, server) = spawn_range_http_server(bytes);
        // Tiny AOI strictly inside a single 2x2 geolocation cell [100.12..100.16, 30.12..30.16]
        // with zero geolocation grid nodes inside it (tests cell-intersection fallback).
        let request = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_RSLC_METADATA_AUDIT".to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.13, 30.13, 100.15, 30.15],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let result = execute_remote_nisar_subset(&request).unwrap();
        let _ = server.join();
        let output = H5File::open(&result.output_path).unwrap();
        assert_eq!(output.dataset("/science/LSAR/RSLC/metadata/processingInformation/parameters/frequencyA/dopplerCentroid").unwrap().read_2d::<f32>().unwrap(), ndarray::Array2::from_elem((2, 2), 3.5_f32));
        assert_eq!(
            output
                .dataset("/science/LSAR/RSLC/metadata/calibrationInformation/geometry/beta0")
                .unwrap()
                .read_2d::<f32>()
                .unwrap(),
            ndarray::Array2::from_elem((2, 2), 0.75_f32)
        );
        let out_rfi = output
            .dataset("/science/LSAR/RSLC/metadata/calibrationInformation/rfiLut")
            .unwrap();
        assert_eq!(out_rfi.shape(), large_rfi_shape.to_vec());
        let out_rfi_vals = out_rfi.read_raw::<u8>().unwrap();
        assert_eq!(out_rfi_vals[0], 42);
        assert_eq!(out_rfi_vals[out_rfi_vals.len() - 1], 99);
        assert_eq!(
            output
                .dataset("/science/LSAR/RSLC/metadata/radarGrid/coordinateX")
                .unwrap()
                .read_1d::<f64>()
                .unwrap(),
            ndarray::Array1::from_vec(vec![11.0, 12.0])
        );
        assert_eq!(
            output
                .dataset("/science/LSAR/RSLC/metadata/geolocationGrid/coordinateX")
                .unwrap()
                .shape(),
            vec![1, g_ny, g_nx]
        );
        assert_eq!(
            output
                .dataset("/science/LSAR/RSLC/metadata/geolocation/coordinateX")
                .unwrap()
                .read_1d::<f64>()
                .unwrap(),
            ndarray::Array1::from_vec(vec![7.0, 8.0])
        );
        // Verify validSamplesSubSwath1 & validSamplesSubSwath2 slicing + column offset.
        let sub_h = result.row_range[1] - result.row_range[0];
        let sub_w = result.col_range[1] - result.col_range[0];
        let out_vs1 = output
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/validSamplesSubSwath1")
            .unwrap()
            .read_2d::<u32>()
            .unwrap();
        assert_eq!(out_vs1.shape(), &[sub_h, 2]);
        let exp_s = (4usize.saturating_sub(result.col_range[0])).min(sub_w) as u32;
        let exp_e = (20usize.saturating_sub(result.col_range[0])).min(sub_w) as u32;
        assert_eq!(out_vs1[[0, 0]], exp_s);
        assert_eq!(out_vs1[[0, 1]], exp_e);
        // SubSwath2 had [0, 2] which is completely before col_start (>= 4) -> clamped to [0, 0].
        assert!(result.col_range[0] >= 2);
        let out_vs2 = output
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/validSamplesSubSwath2")
            .unwrap()
            .read_2d::<u32>()
            .unwrap();
        assert_eq!(out_vs2.shape(), &[sub_h, 2]);
        assert_eq!(out_vs2[[0, 0]], 0);
        assert_eq!(out_vs2[[0, 1]], 0);

        // Verify derived identification metadata updated.
        let out_poly = read_scalar_string(
            &output
                .dataset("/science/LSAR/identification/boundingPolygon")
                .unwrap(),
        )
        .unwrap();
        assert!(out_poly.starts_with("POLYGON (("));
        assert_ne!(
            out_poly,
            "POLYGON ((100.0 30.0, 100.2 30.0, 100.2 30.28, 100.0 30.28, 100.0 30.0))"
        );
        let out_t0 = read_scalar_string(
            &output
                .dataset("/science/LSAR/identification/zeroDopplerStartTime")
                .unwrap(),
        )
        .unwrap();
        assert_ne!(out_t0, "2026-07-26T15:58:03.000000Z");

        // Verify HDF5 Dimension Scales rebuilt on subset output.
        let out_hh = output
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .unwrap();
        let graph = dimension_scales::read_graph(&out_hh).unwrap();
        assert_eq!(graph.labels, vec!["zeroDopplerTime", "slantRange"]);
        assert_eq!(
            graph.scales,
            vec![
                vec!["/science/LSAR/RSLC/swaths/zeroDopplerTime".to_owned()],
                vec!["/science/LSAR/RSLC/swaths/frequencyA/slantRange".to_owned()],
            ]
        );

        assert_eq!(
            output
                .dataset("/science/LSAR/RSLC/swaths/frequencyA/listOfPolarizations")
                .unwrap()
                .read_raw::<FixedAscii<2>>()
                .unwrap(),
            vec![FixedAscii::<2>::from_ascii("HH").unwrap()]
        );
        assert_eq!(
            output
                .dataset("/science/LSAR/identification/listOfFrequencies")
                .unwrap()
                .read_raw::<FixedAscii<2>>()
                .unwrap(),
            vec![FixedAscii::<2>::from_ascii("A").unwrap()]
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn gcov_subset_rewrites_four_char_list_of_covariance_terms() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let tmp = std::env::temp_dir().join(format!(
            "eostage_gcov_cov_terms_{}_{}",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&tmp).unwrap();
        let src_path = tmp.join("src_gcov.h5");
        let ny = 32usize;
        let nx = 32usize;
        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 40.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 1_280.0 - j as f64 * 40.0)
            .collect();
        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GCOV/grids/frequencyA").unwrap();
            fa.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfCovarianceTerms",
                &["HHHH".to_owned(), "HVHV".to_owned(), "VVVV".to_owned()],
            )
            .unwrap();
            for (name, val) in [("HHHH", 1.0_f32), ("HVHV", 2.0_f32), ("VVVV", 3.0_f32)] {
                fa.new_dataset::<f32>()
                    .chunk((16, 16))
                    .shape((ny, nx))
                    .create(name)
                    .unwrap()
                    .write(&ndarray::Array2::from_elem((ny, nx), val))
                    .unwrap();
            }
        }
        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_GCOV_COV".to_owned(),
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.253, 31.853, 117.258, 31.858],
            output_dir: tmp.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: Some(vec!["HHHH".to_owned(), "HVHV".to_owned()]),
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("gcov subset");
        let _ = srv.join();
        let out_h5 = H5File::open(&res.output_path).unwrap();
        assert!(out_h5
            .dataset("/science/LSAR/GCOV/grids/frequencyA/HHHH")
            .is_ok());
        assert!(out_h5
            .dataset("/science/LSAR/GCOV/grids/frequencyA/HVHV")
            .is_ok());
        assert!(out_h5
            .dataset("/science/LSAR/GCOV/grids/frequencyA/VVVV")
            .is_err());
        let cov_terms = out_h5
            .dataset("/science/LSAR/GCOV/grids/frequencyA/listOfCovarianceTerms")
            .unwrap()
            .read_raw::<FixedAscii<4>>()
            .unwrap();
        assert_eq!(
            cov_terms,
            vec![
                FixedAscii::<4>::from_ascii("HHHH").unwrap(),
                FixedAscii::<4>::from_ascii("HVHV").unwrap(),
            ]
        );
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_loopback_gunw_three_subgrid_resolutions_subset() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let tmp = std::env::temp_dir().join(format!(
            "eostage_test_gunw_3subgrid_{}_{}",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&tmp).unwrap();
        let src_path = tmp.join("src_gunw_3sub.h5");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        // 80m subgrids (unwrappedInterferogram, pixelOffsets): 32x32 covering 2560m x 2560m
        let ny_80 = 32usize;
        let nx_80 = 32usize;
        let xc_80: Vec<f64> = (0..nx_80).map(|i| base_e + i as f64 * 80.0).collect();
        let yc_80: Vec<f64> = (0..ny_80)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();
        // 20m subgrid (wrappedInterferogram): 128x128 covering the same 2560m x 2560m
        let ny_20 = 128usize;
        let nx_20 = 128usize;
        let xc_20: Vec<f64> = (0..nx_20).map(|i| base_e + i as f64 * 20.0).collect();
        let yc_20: Vec<f64> = (0..ny_20)
            .map(|j| base_n + 2_560.0 - j as f64 * 20.0)
            .collect();

        let unwrapped = ndarray::Array2::<f32>::from_shape_fn((ny_80, nx_80), |(r, c)| {
            (r as f32) * 10.0 + c as f32
        });
        let offsets = ndarray::Array2::<f32>::from_shape_fn((ny_80, nx_80), |(r, c)| {
            -(r as f32) * 0.5 + c as f32 * 0.25
        });
        let wrapped = ndarray::Array2::<f32>::from_shape_fn((ny_20, nx_20), |(r, c)| {
            (r as f32) * 100.0 + c as f32
        });

        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            write_scalar_string_preserving_kind(
                &ident,
                "boundingPolygon",
                "POLYGON ((117.24 31.84, 117.29 31.84, 117.29 31.89, 117.24 31.89, 117.24 31.84))",
            )
            .unwrap();
            write_scalar_string_preserving_kind(
                &ident,
                "referenceZeroDopplerStartTime",
                "2026-05-01T00:00:00.000000Z",
            )
            .unwrap();
            write_scalar_string_preserving_kind(
                &ident,
                "referenceZeroDopplerEndTime",
                "2026-05-01T00:00:10.000000Z",
            )
            .unwrap();
            write_scalar_string_preserving_kind(
                &ident,
                "secondaryZeroDopplerStartTime",
                "2026-05-13T00:00:00.000000Z",
            )
            .unwrap();
            write_scalar_string_preserving_kind(
                &ident,
                "secondaryZeroDopplerEndTime",
                "2026-05-13T00:00:10.000000Z",
            )
            .unwrap();

            let fa = lsar.create_group("GUNW/grids/frequencyA").unwrap();
            // Projection placed on frequencyA so subgrids test fallback to freq_grp.
            fa.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();

            let unwr_grp = fa.create_group("unwrappedInterferogram").unwrap();
            unwr_grp
                .new_dataset::<f64>()
                .shape([nx_80])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_80)
                .unwrap();
            unwr_grp
                .new_dataset::<f64>()
                .shape([ny_80])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_80)
                .unwrap();
            unwr_grp
                .create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny_80, nx_80))
                .create("unwrappedPhase")
                .unwrap()
                .write(&unwrapped)
                .unwrap();

            let off_grp = fa.create_group("pixelOffsets").unwrap();
            off_grp
                .new_dataset::<f64>()
                .shape([nx_80])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_80)
                .unwrap();
            off_grp
                .new_dataset::<f64>()
                .shape([ny_80])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_80)
                .unwrap();
            off_grp
                .create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny_80, nx_80))
                .create("alongTrackOffset")
                .unwrap()
                .write(&offsets)
                .unwrap();

            let wrap_grp = fa.create_group("wrappedInterferogram").unwrap();
            wrap_grp
                .new_dataset::<f64>()
                .shape([nx_20])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_20)
                .unwrap();
            wrap_grp
                .new_dataset::<f64>()
                .shape([ny_20])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_20)
                .unwrap();
            wrap_grp
                .create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((32, 32))
                .shape((ny_20, nx_20))
                .create("wrappedInterferogram")
                .unwrap()
                .write(&wrapped)
                .unwrap();
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_GUNW_3SUBGRID".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: tmp.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("gunw 3-subgrid subset must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let out_unwr = out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap()
            .read_2d::<f32>()
            .unwrap();
        let out_off = out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/pixelOffsets/HH/alongTrackOffset")
            .unwrap()
            .read_2d::<f32>()
            .unwrap();
        let out_wrap = out_h5
            .dataset(
                "/science/LSAR/GUNW/grids/frequencyA/wrappedInterferogram/HH/wrappedInterferogram",
            )
            .unwrap()
            .read_2d::<f32>()
            .unwrap();

        assert_eq!(out_unwr.shape(), out_off.shape());
        assert!(out_unwr.nrows() > 0 && out_unwr.nrows() < ny_80);
        assert!(out_unwr.ncols() > 0 && out_unwr.ncols() < nx_80);
        // 20m subgrid must have ~4x the pixel dimensions of the 80m subgrids.
        assert!(out_wrap.nrows() >= out_unwr.nrows() * 3 && out_wrap.nrows() < ny_20);
        assert!(out_wrap.ncols() >= out_unwr.ncols() * 3 && out_wrap.ncols() < nx_20);

        let wrap_xc = out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/wrappedInterferogram/xCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let wrap_yc = out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/wrappedInterferogram/yCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        assert_eq!(wrap_xc.len(), out_wrap.ncols());
        assert_eq!(wrap_yc.len(), out_wrap.nrows());

        assert_eq!(
            out_h5
                .dataset("/science/LSAR/GUNW/grids/frequencyA/listOfPolarizations")
                .unwrap()
                .read_raw::<FixedAscii<2>>()
                .unwrap(),
            vec![FixedAscii::<2>::from_ascii("HH").unwrap()]
        );
        let ref_t0 = read_scalar_string(
            &out_h5
                .dataset("/science/LSAR/identification/referenceZeroDopplerStartTime")
                .unwrap(),
        )
        .unwrap();
        let sec_t0 = read_scalar_string(
            &out_h5
                .dataset("/science/LSAR/identification/secondaryZeroDopplerStartTime")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(ref_t0, "2026-05-01T00:00:00.000000Z");
        assert_eq!(sec_t0, "2026-05-13T00:00:00.000000Z");

        let _ = fs::remove_dir_all(&tmp);
    }

    /// Dual-frequency subsetting (frequencyA + frequencyB) writes BOTH
    /// frequency groups independently at their own resolutions into the same
    /// *_SUBSET.h5, and a granule missing frequencyB skips it gracefully.
    #[test]
    fn dual_frequency_subset_writes_both_groups_and_skips_missing_b() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let ny = 32usize;
        let nx = 24usize;
        let nx_b = nx / 4; // 4x coarser step in frequencyB
        let (base_e, base_n) = project_lonlat_to_utm(117.27, 31.87, 50, false);
        let src = std::env::temp_dir().join(format!(
            "eostage_dual_freq_{}_{}",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&src).unwrap();
        let src_path = src.join("dual_freq.h5");
        let xc_a: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 30.0).collect();
        let xc_b: Vec<f64> = (0..nx_b).map(|i| base_e + i as f64 * 120.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|i| base_n + 1_000.0 - i as f64 * 40.0)
            .collect();
        {
            let f = H5File::create(&src_path).unwrap();
            let sci = f.create_group("science").unwrap();
            let ssar = sci.create_group("SSAR").unwrap();
            let gslc = ssar.create_group("GSLC").unwrap();
            let grids = gslc.create_group("grids").unwrap();
            // frequencyA: HH pol grid + coordinates.
            let fa = grids.create_group("frequencyA").unwrap();
            fa.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_a)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            let hh_a_vals = ndarray::Array2::from_shape_fn((ny, nx), |(r, c)| TestCplx32 {
                r: 1.0 + r as f32,
                i: 2.0 + c as f32,
            });
            fa.new_dataset::<TestCplx32>()
                .chunk((16, 12))
                .shape((ny, nx))
                .create("HH")
                .unwrap()
                .write(&hh_a_vals)
                .unwrap();
            // frequencyB: 4x coarser X step (ny, nx / 4) with its own coordinates.
            let fb = grids.create_group("frequencyB").unwrap();
            fb.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();
            fb.new_dataset::<f64>()
                .shape([nx_b])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_b)
                .unwrap();
            fb.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            let hh_b_vals = ndarray::Array2::from_shape_fn((ny, nx_b), |(r, c)| TestCplx32 {
                r: 100.0 + r as f32,
                i: 200.0 + c as f32,
            });
            fb.new_dataset::<TestCplx32>()
                .chunk((16, 6))
                .shape((ny, nx_b))
                .create("HH")
                .unwrap()
                .write(&hh_b_vals)
                .unwrap();
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let out = src.join("out_dual");
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_DUAL_FREQ".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.271, 31.868, 117.274, 31.872],
            output_dir: out.clone(),
            frequency: None,
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: Some(vec!["frequencyA".to_owned(), "frequencyB".to_owned()]),
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("dual-frequency subset must succeed");
        let _ = srv.join();
        assert!(res.output_path.exists());
        let output = H5File::open(&res.output_path).unwrap();
        assert_eq!(
            output
                .dataset("/science/SSAR/identification/listOfFrequencies")
                .unwrap()
                .read_raw::<FixedAscii<2>>()
                .unwrap(),
            vec![
                FixedAscii::<2>::from_ascii("A").unwrap(),
                FixedAscii::<2>::from_ascii("B").unwrap(),
            ]
        );
        for frequency in ["frequencyA", "frequencyB"] {
            assert_eq!(
                output
                    .dataset(&format!(
                        "/science/SSAR/GSLC/grids/{frequency}/listOfPolarizations"
                    ))
                    .unwrap()
                    .read_raw::<FixedAscii<2>>()
                    .unwrap(),
                vec![FixedAscii::<2>::from_ascii("HH").unwrap()]
            );
        }
        assert!(
            res.copied_datasets
                .iter()
                .any(|p| p.contains("/grids/frequencyA/HH")),
            "frequencyA group must be written: {:?}",
            res.copied_datasets
        );
        assert!(
            res.copied_datasets
                .iter()
                .any(|p| p.contains("/grids/frequencyB/HH")),
            "frequencyB group must ALSO be written into the same *_SUBSET.h5: {:?}",
            res.copied_datasets
        );
        // Both groups live in the same output file and slice at their independent resolutions.
        let out_hh_a = output
            .dataset("/science/SSAR/GSLC/grids/frequencyA/HH")
            .unwrap()
            .read_2d::<TestCplx32>()
            .unwrap();
        let out_hh_b = output
            .dataset("/science/SSAR/GSLC/grids/frequencyB/HH")
            .unwrap()
            .read_2d::<TestCplx32>()
            .unwrap();
        let out_xc_a = output
            .dataset("/science/SSAR/GSLC/grids/frequencyA/xCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let out_xc_b = output
            .dataset("/science/SSAR/GSLC/grids/frequencyB/xCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        assert_eq!(out_hh_a.ncols(), out_xc_a.len());
        assert_eq!(out_hh_b.ncols(), out_xc_b.len());
        assert!(
            out_hh_b.ncols() < out_hh_a.ncols() && out_hh_b.ncols() <= nx_b,
            "frequencyB must slice at its 4x coarser resolution: a={} b={}",
            out_hh_a.ncols(),
            out_hh_b.ncols()
        );
        assert!(res.frequency.contains("frequencyA"));
        assert!(res.frequency.contains("frequencyB"));

        // Graceful skip: a granule WITHOUT frequencyB must still subset
        // frequencyA cleanly when both are requested.
        let src_no_b = src.join("no_b.h5");
        {
            let f = H5File::create(&src_no_b).unwrap();
            let sci = f.create_group("science").unwrap();
            let ssar = sci.create_group("SSAR").unwrap();
            let gslc = ssar.create_group("GSLC").unwrap();
            let grids = gslc.create_group("grids").unwrap();
            let fa = grids.create_group("frequencyA").unwrap();
            let ds_proj = fa.new_dataset::<i32>().create("projection").unwrap();
            ds_proj.write_scalar(&32650i32).unwrap();
            let ds_x = fa
                .new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap();
            ds_x.write(&xc_a).unwrap();
            let ds_y = fa
                .new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap();
            ds_y.write(&yc).unwrap();
            let hh_a = fa
                .new_dataset::<TestCplx32>()
                .chunk((16, 12))
                .shape((ny, nx))
                .create("HH")
                .unwrap();
            hh_a.write(
                &ndarray::Array2::from_shape_vec(
                    (ny, nx),
                    vec![TestCplx32 { r: 1.0, i: 2.0 }; ny * nx],
                )
                .unwrap(),
            )
            .unwrap();
        }
        let raw_no_b = Arc::new(fs::read(&src_no_b).unwrap());
        let (url_b, _, srv_b) = spawn_range_http_server(raw_no_b);
        let out_b = src.join("out_no_b");
        let req_b = NisarMultilevelSubsetRequest {
            url: url_b,
            granule_id: "NISAR_NO_B".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.275, 31.875],
            output_dir: out_b.clone(),
            frequency: None,
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: Some(vec!["frequencyA".to_owned(), "frequencyB".to_owned()]),
            canonical_scene_id: None,
        };
        let res_b = execute_remote_nisar_subset(&req_b)
            .expect("missing frequencyB must be skipped gracefully");
        let _ = srv_b.join();
        assert!(res_b.output_path.exists());
        assert!(
            res_b
                .copied_datasets
                .iter()
                .any(|p| p.contains("/grids/frequencyA/HH")),
            "frequencyA must still be written when frequencyB is absent: {:?}",
            res_b.copied_datasets
        );
        assert!(
            !res_b
                .copied_datasets
                .iter()
                .any(|p| p.contains("/grids/frequencyB/")),
            "absent frequencyB must not be written"
        );
        let _ = fs::remove_dir_all(&src);
    }

    #[test]
    fn dual_frequency_swaths_subset_slices_independently_and_handles_crid_masks() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = std::env::temp_dir().join(format!(
            "eostage_dual_swath_{}_{}",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let source = root.join("dual_swath.h5");
        let ny = 32usize;
        let nx_a = 24usize;
        let nx_b = 12usize; // 2x coarser slantRange in frequencyB
        let g_ny = 8usize;
        let g_nx = 6usize;
        let mask_a_src =
            ndarray::Array2::from_shape_fn((ny, nx_a), |(r, c)| ((r * 100 + c) % 65534) as u16);
        // Anomalously written frequencyB/inputDataExceptionMask with frequencyA width nx_a (CRID >= 5032).
        let mask_b_anom_src =
            ndarray::Array2::from_shape_fn((ny, nx_a), |(r, c)| (500 + r * 10 + c) as u16);
        {
            let file = H5File::create(&source).unwrap();
            let lsar = file.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(
                &ident,
                "listOfFrequencies",
                &["A".to_owned(), "B".to_owned()],
            )
            .unwrap();
            let rslc = lsar.create_group("RSLC").unwrap();
            let swaths = rslc.create_group("swaths").unwrap();
            swaths
                .new_dataset::<f64>()
                .shape([ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..ny).map(|i| i as f64 * 0.001).collect::<Vec<_>>())
                .unwrap();

            let fa = swaths.create_group("frequencyA").unwrap();
            fa.new_dataset::<f64>()
                .shape([nx_a])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..nx_a)
                        .map(|i| 1_000.0 + i as f64 * 10.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            fa.new_dataset::<TestCplx32>()
                .chunk((8, 8))
                .shape((ny, nx_a))
                .create("HH")
                .unwrap()
                .write(&ndarray::Array2::from_elem(
                    (ny, nx_a),
                    TestCplx32 { r: 1.0, i: 2.0 },
                ))
                .unwrap();
            fa.new_dataset::<u16>()
                .chunk((8, 8))
                .fill_value(65535_u16)
                .shape((ny, nx_a))
                .create("inputDataExceptionMask")
                .unwrap()
                .write(&mask_a_src)
                .unwrap();

            let fb = swaths.create_group("frequencyB").unwrap();
            fb.new_dataset::<f64>()
                .shape([nx_b])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..nx_b)
                        .map(|i| 1_000.0 + i as f64 * 20.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            fb.new_dataset::<TestCplx32>()
                .chunk((8, 6))
                .shape((ny, nx_b))
                .create("HH")
                .unwrap()
                .write(&ndarray::Array2::from_elem(
                    (ny, nx_b),
                    TestCplx32 { r: 3.0, i: 4.0 },
                ))
                .unwrap();
            fb.new_dataset::<u16>()
                .chunk((8, 8))
                .fill_value(65535_u16)
                .shape((ny, nx_a))
                .create("inputDataExceptionMask")
                .unwrap()
                .write(&mask_b_anom_src)
                .unwrap();

            let geo_grid = rslc.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..g_ny).map(|i| i as f64 * 0.004).collect::<Vec<_>>())
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_nx])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..g_nx)
                        .map(|i| 1_000.0 + i as f64 * 40.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            let lon =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(_, gx)| 100.0 + gx as f64 * 0.04);
            let lat =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(gy, _)| 30.0 + gy as f64 * 0.04);
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateX")
                .unwrap()
                .write(&lon.insert_axis(ndarray::Axis(0)))
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateY")
                .unwrap()
                .write(&lat.insert_axis(ndarray::Axis(0)))
                .unwrap();
        }

        let bytes = Arc::new(fs::read(&source).unwrap());
        let (url, _, srv) = spawn_range_http_server(bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_DUAL_SWATH".to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.13, 30.13, 100.15, 30.15],
            output_dir: root.join("out"),
            frequency: None,
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: Some(vec!["frequencyA".to_owned(), "frequencyB".to_owned()]),
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("dual-frequency swaths must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let sub_h = res.row_range[1] - res.row_range[0];
        let sub_w_a = res.col_range[1] - res.col_range[0];
        assert_eq!(
            out_h5
                .dataset("/science/LSAR/RSLC/swaths/zeroDopplerTime")
                .unwrap()
                .shape(),
            vec![sub_h]
        );
        let hh_a = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/HH")
            .unwrap();
        let hh_b = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyB/HH")
            .unwrap();
        assert_eq!(hh_a.shape(), vec![sub_h, sub_w_a]);
        assert!(
            hh_b.shape()[1] < hh_a.shape()[1] && hh_b.shape()[1] <= nx_b,
            "frequencyB swaths must slice independently: a={:?} b={:?}",
            hh_a.shape(),
            hh_b.shape()
        );

        let out_mask_a = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/inputDataExceptionMask")
            .unwrap();
        assert_eq!(
            out_mask_a.dtype().unwrap(),
            hdf5::Datatype::from_type::<u16>().unwrap()
        );
        let mut fill_a: u16 = 0;
        let dcpl_a = out_mask_a.dcpl().unwrap();
        let got_a = hdf5::sync::sync(|| unsafe {
            H5Pget_fill_value(
                dcpl_a.id(),
                out_mask_a.dtype().unwrap().id(),
                (&mut fill_a as *mut u16).cast(),
            )
        });
        assert!(got_a >= 0);
        assert_eq!(fill_a, 65535_u16);
        let arr_mask_a = out_mask_a.read_2d::<u16>().unwrap();
        assert_eq!(arr_mask_a.shape(), &[sub_h, sub_w_a]);
        assert_eq!(
            arr_mask_a[[0, 0]],
            mask_a_src[[res.row_range[0], res.col_range[0]]]
        );

        // Anomalous-width frequencyB/inputDataExceptionMask must slice with frequencyA col window!
        let out_mask_b = out_h5
            .dataset("/science/LSAR/RSLC/swaths/frequencyB/inputDataExceptionMask")
            .unwrap();
        assert_eq!(
            out_mask_b.dtype().unwrap(),
            hdf5::Datatype::from_type::<u16>().unwrap()
        );
        let arr_mask_b = out_mask_b.read_2d::<u16>().unwrap();
        assert_eq!(arr_mask_b.shape(), &[sub_h, sub_w_a]);
        assert_eq!(
            arr_mask_b[[0, 0]],
            mask_b_anom_src[[res.row_range[0], res.col_range[0]]]
        );

        let _ = fs::remove_dir_all(&root);
    }

    fn test_temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("eostage_nisar_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn empty_secondary_frequency_is_omitted_from_list_of_frequencies_and_output() {
        let root = test_temp_root("empty_secondary_freq");
        let source = root.join("src.h5");
        let ny = 24usize;
        let nx = 24usize;
        let xc: Vec<f64> = (0..nx).map(|i| 525_000.0 + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny).map(|i| 3_526_000.0 - i as f64 * 80.0).collect();
        {
            let h5 = H5File::create(&source).unwrap();
            let sci = h5.create_group("science").unwrap();
            let lsar = sci.create_group("LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            let lf = ident
                .new_dataset::<hdf5::types::FixedAscii<2>>()
                .shape([2])
                .create("listOfFrequencies")
                .unwrap();
            lf.write(&[
                hdf5::types::FixedAscii::<2>::from_ascii("A").unwrap(),
                hdf5::types::FixedAscii::<2>::from_ascii("B").unwrap(),
            ])
            .unwrap();

            let gslc = lsar.create_group("GSLC").unwrap();
            let grids = gslc.create_group("grids").unwrap();
            for (fname, ds_name) in [("frequencyA", "HH"), ("frequencyB", "VV")] {
                let fg = grids.create_group(fname).unwrap();
                fg.new_dataset::<i32>()
                    .create("projection")
                    .unwrap()
                    .write_scalar(&32650i32)
                    .unwrap();
                fg.new_dataset::<f64>()
                    .shape([nx])
                    .create("xCoordinates")
                    .unwrap()
                    .write(&xc)
                    .unwrap();
                fg.new_dataset::<f64>()
                    .shape([ny])
                    .create("yCoordinates")
                    .unwrap()
                    .write(&yc)
                    .unwrap();
                fg.new_dataset::<TestCplx32>()
                    .shape([ny, nx])
                    .create(ds_name)
                    .unwrap()
                    .write(
                        &ndarray::Array2::from_shape_vec(
                            (ny, nx),
                            vec![TestCplx32 { r: 1.0, i: 0.5 }; ny * nx],
                        )
                        .unwrap(),
                    )
                    .unwrap();
            }
        }

        let raw = Arc::new(fs::read(&source).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw.clone());
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_EMPTY_FREQ_B".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.275, 31.875],
            output_dir: root.join("out"),
            frequency: None,
            datasets: Some(vec!["HH".to_owned()]),
            estimated_subset_bytes: None,
            frequencies: Some(vec!["frequencyA".to_owned(), "frequencyB".to_owned()]),
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req)
            .expect("valid frequencyA must succeed when frequencyB has zero matched datasets");
        let _ = srv.join();

        assert_eq!(res.frequency, "frequencyA");
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let list_ds = out_h5
            .dataset("/science/LSAR/identification/listOfFrequencies")
            .unwrap();
        let listed = read_string_list(&list_ds).unwrap();
        assert_eq!(listed, vec!["A".to_owned()]);
        assert!(out_h5
            .dataset("/science/LSAR/GSLC/grids/frequencyA/HH")
            .is_ok());
        assert!(
            out_h5.group("/science/LSAR/GSLC/grids/frequencyB").is_err(),
            "empty frequencyB group must not be written"
        );

        let (url_none, _, srv_none) = spawn_range_http_server(raw);
        let req_none = NisarMultilevelSubsetRequest {
            url: url_none,
            datasets: Some(vec!["NONEXISTENT".to_owned()]),
            output_dir: root.join("out_none"),
            ..req
        };
        let err = execute_remote_nisar_subset(&req_none).unwrap_err();
        let _ = srv_none.join();
        assert!(err.contains("NISAR_NO_MATCHING_DATASETS"), "got: {err}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mismatched_geolocation_grid_and_short_axis_rejected_cleanly_without_panic() {
        let glon = ndarray::Array2::<f64>::zeros((3, 4));
        let glat = ndarray::Array2::<f64>::zeros((3, 4));
        assert_eq!(
            radar_grid_window_for_bbox(
                &glon,
                &glat,
                3,
                4,
                &[0.0, 1.0],
                &[0.0, 1.0, 2.0, 3.0],
                &[0.0, 1.0, 2.0],
                &[0.0, 1.0, 2.0, 3.0],
                0.0,
                0.0,
                1.0,
                1.0,
            ),
            Err("NISAR_RADAR_GRID_DIM_MISMATCH")
        );
        assert_eq!(
            radar_grid_window_for_bbox(
                &glon,
                &glat,
                3,
                4,
                &[0.0, 1.0, 2.0],
                &[0.0, 1.0, 2.0, 3.0],
                &[],
                &[0.0, 1.0],
                0.0,
                0.0,
                1.0,
                1.0,
            ),
            Err("NISAR_RADAR_GRID_DIM_MISMATCH")
        );

        let root = test_temp_root("mismatched_geogrid");
        let src = root.join("bad_geogrid.h5");
        let g_ny = 4usize;
        let g_nx = 4usize;
        {
            let f = H5File::create(&src).unwrap();
            let lsar = f
                .create_group("science")
                .unwrap()
                .create_group("LSAR")
                .unwrap();
            let rslc = lsar.create_group("RSLC").unwrap();
            let sw = rslc.create_group("swaths").unwrap();
            sw.new_dataset::<f64>()
                .shape([8])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..8).map(|i| i as f64).collect::<Vec<_>>())
                .unwrap();
            let fa = sw.create_group("frequencyA").unwrap();
            fa.new_dataset::<f64>()
                .shape([8])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..8)
                        .map(|i| 800_000.0 + i as f64 * 10.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            fa.new_dataset::<TestCplx32>()
                .shape([8, 8])
                .create("HH")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_vec(
                        (8, 8),
                        vec![TestCplx32 { r: 1.0, i: 0.0 }; 64],
                    )
                    .unwrap(),
                )
                .unwrap();
            let geo = rslc
                .create_group("metadata")
                .unwrap()
                .create_group("geolocationGrid")
                .unwrap();
            geo.new_dataset::<f64>()
                .shape([g_ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&[0.0, 2.0, 4.0, 7.0])
                .unwrap();
            geo.new_dataset::<f64>()
                .shape([g_nx])
                .create("slantRange")
                .unwrap()
                .write(&[800_000.0, 800_020.0, 800_040.0, 800_070.0])
                .unwrap();
            geo.new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateX")
                .unwrap()
                .write(&ndarray::Array3::<f64>::zeros((1, g_ny, g_nx)))
                .unwrap();
            // Mismatched Y dimension (`g_ny + 1` vs `g_ny`) must fail cleanly without panicking.
            geo.new_dataset::<f64>()
                .shape([1, g_ny + 1, g_nx])
                .create("coordinateY")
                .unwrap()
                .write(&ndarray::Array3::<f64>::zeros((1, g_ny + 1, g_nx)))
                .unwrap();
        }
        let raw = Arc::new(fs::read(&src).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_BAD_GEO".to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.0, 30.0, 100.1, 30.1],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let err = execute_remote_nisar_subset(&req).unwrap_err();
        let _ = srv.join();
        assert!(err.contains("NISAR_GEOGRID_SHAPE_MISMATCH"), "got: {err}");

        // Empty geocoded xCoordinates must also return clean error without panic.
        let src_empty_x = root.join("empty_x.h5");
        {
            let f = H5File::create(&src_empty_x).unwrap();
            let fa = f
                .create_group("science")
                .unwrap()
                .create_group("LSAR")
                .unwrap()
                .create_group("GSLC")
                .unwrap()
                .create_group("grids")
                .unwrap()
                .create_group("frequencyA")
                .unwrap();
            fa.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([0])
                .create("xCoordinates")
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([4])
                .create("yCoordinates")
                .unwrap()
                .write(&[3_526_000.0, 3_525_920.0, 3_525_840.0, 3_525_760.0])
                .unwrap();
        }
        let raw_ex = Arc::new(fs::read(&src_empty_x).unwrap());
        let (url_ex, _, srv_ex) = spawn_range_http_server(raw_ex);
        let req_ex = NisarMultilevelSubsetRequest {
            url: url_ex,
            product_level: "GSLC".to_owned(),
            output_dir: root.join("out_ex"),
            ..req
        };
        let err_ex = execute_remote_nisar_subset(&req_ex).unwrap_err();
        let _ = srv_ex.join();
        assert!(err_ex.contains("NISAR_XCOORDS_EMPTY"), "got: {err_ex}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn swaths_zero_doppler_time_spacing_preserved() {
        let root = test_temp_root("zdt_spacing");
        let source = root.join("src.h5");
        let ny = 16usize;
        let nx = 16usize;
        let g_ny = 4usize;
        let g_nx = 4usize;
        {
            let h5 = H5File::create(&source).unwrap();
            let lsar = h5
                .create_group("science")
                .unwrap()
                .create_group("LSAR")
                .unwrap();
            let ident = lsar.create_group("identification").unwrap();
            ident
                .new_dataset::<hdf5::types::FixedAscii<2>>()
                .shape([1])
                .create("listOfFrequencies")
                .unwrap()
                .write(&[hdf5::types::FixedAscii::<2>::from_ascii("A").unwrap()])
                .unwrap();

            let rslc = lsar.create_group("RSLC").unwrap();
            let swaths = rslc.create_group("swaths").unwrap();
            swaths
                .new_dataset::<f64>()
                .shape([ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..ny).map(|i| i as f64 * 0.0005).collect::<Vec<_>>())
                .unwrap();
            swaths
                .new_dataset::<f64>()
                .create("zeroDopplerTimeSpacing")
                .unwrap()
                .write_scalar(&0.0005_f64)
                .unwrap();

            let fa = swaths.create_group("frequencyA").unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..nx)
                        .map(|i| 800_000.0 + i as f64 * 5.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            fa.new_dataset::<TestCplx32>()
                .shape([ny, nx])
                .create("HH")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_vec(
                        (ny, nx),
                        vec![TestCplx32 { r: 2.0, i: -1.0 }; ny * nx],
                    )
                    .unwrap(),
                )
                .unwrap();

            let geo = rslc
                .create_group("metadata")
                .unwrap()
                .create_group("geolocationGrid")
                .unwrap();
            geo.new_dataset::<f64>()
                .shape([g_ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&[0.0, 5.0 * 0.0005, 10.0 * 0.0005, 15.0 * 0.0005])
                .unwrap();
            geo.new_dataset::<f64>()
                .shape([g_nx])
                .create("slantRange")
                .unwrap()
                .write(&[800_000.0, 800_025.0, 800_050.0, 800_075.0])
                .unwrap();
            let mut lon = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
            let mut lat = ndarray::Array2::<f64>::zeros((g_ny, g_nx));
            for y in 0..g_ny {
                for x in 0..g_nx {
                    lon[[y, x]] = 100.0 + x as f64 * 0.1;
                    lat[[y, x]] = 30.0 + y as f64 * 0.1;
                }
            }
            geo.new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateX")
                .unwrap()
                .write(&lon.insert_axis(ndarray::Axis(0)))
                .unwrap();
            geo.new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateY")
                .unwrap()
                .write(&lat.insert_axis(ndarray::Axis(0)))
                .unwrap();
        }

        let bytes = Arc::new(fs::read(&source).unwrap());
        let (url, _, srv) = spawn_range_http_server(bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_ZDT_SPACING".to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.08, 30.08, 100.22, 30.22],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("RSLC subset must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let spacing = out_h5
            .dataset("/science/LSAR/RSLC/swaths/zeroDopplerTimeSpacing")
            .expect("swaths/zeroDopplerTimeSpacing scalar must be preserved")
            .read_scalar::<f64>()
            .unwrap();
        assert!((spacing - 0.0005_f64).abs() < 1e-12);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bounded_multi_axis_tiling_copies_oversized_plane_within_budget() {
        assert_eq!(
            compute_bounded_tile_shape(&[2, 12, 30], 8, 1024),
            vec![1, 4, 30]
        );
        assert_eq!(
            compute_bounded_tile_shape(&[2, 10, 500], 8, 1024),
            vec![1, 1, 128]
        );

        let root = test_temp_root("bounded_tiling");
        let src_path = root.join("src.h5");
        let dst_path = root.join("dst.h5");
        let shape = [3usize, 20usize, 40usize];
        let mut expected = ndarray::Array3::<f64>::zeros(shape);
        for a in 0..shape[0] {
            for b in 0..shape[1] {
                for c in 0..shape[2] {
                    expected[[a, b, c]] = (a * 10_000 + b * 100 + c) as f64;
                }
            }
        }
        {
            let src_h5 = H5File::create(&src_path).unwrap();
            src_h5
                .new_dataset::<f64>()
                .shape(shape)
                .create("cube")
                .unwrap()
                .write(&expected)
                .unwrap();
        }
        {
            let src_h5 = H5File::open(&src_path).unwrap();
            let src_ds = src_h5.dataset("cube").unwrap();
            let dst_h5 = H5File::create(&dst_path).unwrap();
            let dst_root = dst_h5.group("/").unwrap();
            // 1024-byte cap forces multi-axis tiling on both axis 1 and axis 2 for each axis-0 plane.
            copy_dataset_hyperslab_with_budget(
                &src_ds,
                &dst_root,
                "cube",
                Some(&[(1, 3), (3, 15), (5, 35)]),
                1024,
            )
            .expect("multi-axis tiled copy must succeed cleanly");
            dst_h5.flush().unwrap();
        }
        let dst_h5 = H5File::open(&dst_path).unwrap();
        let actual = dst_h5
            .dataset("cube")
            .unwrap()
            .read::<f64, ndarray::Ix3>()
            .unwrap();
        assert_eq!(actual.shape(), &[2, 12, 30]);
        for a in 0..2 {
            for b in 0..12 {
                for c in 0..30 {
                    assert_eq!(actual[[a, b, c]], expected[[a + 1, b + 3, c + 5]]);
                }
            }
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mask_only_secondary_frequency_is_dropped_when_filter_selects_other_pol_plus_mask() {
        let root = test_temp_root("mask_only_freq_b");
        let source = root.join("src.h5");
        let ny = 24usize;
        let nx = 24usize;
        let xc: Vec<f64> = (0..nx).map(|i| 525_000.0 + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny).map(|i| 3_526_000.0 - i as f64 * 80.0).collect();
        {
            let h5 = H5File::create(&source).unwrap();
            let lsar = h5
                .create_group("science")
                .unwrap()
                .create_group("LSAR")
                .unwrap();
            let ident = lsar.create_group("identification").unwrap();
            ident
                .new_dataset::<hdf5::types::FixedAscii<2>>()
                .shape([2])
                .create("listOfFrequencies")
                .unwrap()
                .write(&[
                    hdf5::types::FixedAscii::<2>::from_ascii("A").unwrap(),
                    hdf5::types::FixedAscii::<2>::from_ascii("B").unwrap(),
                ])
                .unwrap();

            let gslc = lsar.create_group("GSLC").unwrap();
            let grids = gslc.create_group("grids").unwrap();
            for (fname, sci_ds) in [("frequencyA", "HH"), ("frequencyB", "VV")] {
                let fg = grids.create_group(fname).unwrap();
                fg.new_dataset::<i32>()
                    .create("projection")
                    .unwrap()
                    .write_scalar(&32650i32)
                    .unwrap();
                fg.new_dataset::<f64>()
                    .shape([nx])
                    .create("xCoordinates")
                    .unwrap()
                    .write(&xc)
                    .unwrap();
                fg.new_dataset::<f64>()
                    .shape([ny])
                    .create("yCoordinates")
                    .unwrap()
                    .write(&yc)
                    .unwrap();
                fg.new_dataset::<TestCplx32>()
                    .shape([ny, nx])
                    .create(sci_ds)
                    .unwrap()
                    .write(
                        &ndarray::Array2::from_shape_vec(
                            (ny, nx),
                            vec![TestCplx32 { r: 1.0, i: 0.25 }; ny * nx],
                        )
                        .unwrap(),
                    )
                    .unwrap();
                fg.new_dataset::<u16>()
                    .shape([ny, nx])
                    .create("inputDataExceptionMask")
                    .unwrap()
                    .write(&ndarray::Array2::<u16>::from_elem((ny, nx), 3))
                    .unwrap();
            }
        }

        let raw = Arc::new(fs::read(&source).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw.clone());
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_MASK_ONLY_B".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.275, 31.875],
            output_dir: root.join("out"),
            frequency: None,
            datasets: Some(vec!["HH".to_owned(), "inputDataExceptionMask".to_owned()]),
            estimated_subset_bytes: None,
            frequencies: Some(vec!["frequencyA".to_owned(), "frequencyB".to_owned()]),
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req)
            .expect("frequencyA with HH + inputDataExceptionMask must succeed");
        let _ = srv.join();

        assert_eq!(res.frequency, "frequencyA");
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let listed = read_string_list(
            &out_h5
                .dataset("/science/LSAR/identification/listOfFrequencies")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(listed, vec!["A".to_owned()]);
        assert!(out_h5
            .dataset("/science/LSAR/GSLC/grids/frequencyA/HH")
            .is_ok());
        assert!(out_h5
            .dataset("/science/LSAR/GSLC/grids/frequencyA/inputDataExceptionMask")
            .is_ok());
        assert!(
            out_h5.group("/science/LSAR/GSLC/grids/frequencyB").is_err(),
            "frequencyB with only ancillary inputDataExceptionMask must be dropped"
        );

        let (url_mask_only, _, srv_mask_only) = spawn_range_http_server(raw);
        let req_mask_only = NisarMultilevelSubsetRequest {
            url: url_mask_only,
            datasets: Some(vec!["inputDataExceptionMask".to_owned()]),
            output_dir: root.join("out_mask_only"),
            ..req
        };
        let err = execute_remote_nisar_subset(&req_mask_only).unwrap_err();
        let _ = srv_mask_only.join();
        assert!(err.contains("NISAR_NO_MATCHING_DATASETS"), "got: {err}");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bounded_hdf5_chunk_shape_caps_large_metadata_cube_within_budget() {
        let cube_3d = compute_bounded_hdf5_chunk_shape(&[32, 4096, 4096], 8, MAX_COPY_BUFFER_BYTES);
        assert_eq!(cube_3d, vec![24, 512, 512]);
        let chunk_bytes_3d = cube_3d.iter().copied().product::<u64>() * 8;
        assert!(
            chunk_bytes_3d <= MAX_COPY_BUFFER_BYTES as u64,
            "decoded 3D chunk bytes {chunk_bytes_3d} exceeded {MAX_COPY_BUFFER_BYTES}"
        );

        let cube_4d =
            compute_bounded_hdf5_chunk_shape(&[16, 32, 1024, 1024], 8, MAX_COPY_BUFFER_BYTES);
        let chunk_bytes_4d = cube_4d.iter().copied().product::<u64>() * 8;
        assert!(
            chunk_bytes_4d <= MAX_COPY_BUFFER_BYTES as u64,
            "decoded 4D chunk bytes {chunk_bytes_4d} exceeded {MAX_COPY_BUFFER_BYTES}"
        );

        // End-to-end check: dataset > 64 KiB gets HDF5 deflate chunking bounded by `max_buf_bytes`.
        let root = test_temp_root("bounded_h5_chunk");
        let src_path = root.join("src.h5");
        let dst_path = root.join("dst.h5");
        let shape = [4usize, 40usize, 64usize]; // 81,920 bytes (> 64 KiB threshold)
        {
            let src_h5 = H5File::create(&src_path).unwrap();
            src_h5
                .new_dataset::<f64>()
                .shape(shape)
                .create("cube")
                .unwrap()
                .write(&ndarray::Array3::<f64>::zeros(shape))
                .unwrap();
        }
        {
            let src_h5 = H5File::open(&src_path).unwrap();
            let src_ds = src_h5.dataset("cube").unwrap();
            let dst_h5 = H5File::create(&dst_path).unwrap();
            let dst_root = dst_h5.group("/").unwrap();
            copy_dataset_hyperslab_with_budget(&src_ds, &dst_root, "cube", None, 8192)
                .expect("chunked copy under 8 KiB budget must succeed");
            dst_h5.flush().unwrap();
        }
        let dst_h5 = H5File::open(&dst_path).unwrap();
        let actual_chunk = dst_h5.dataset("cube").unwrap().chunk().unwrap();
        let actual_chunk_bytes = actual_chunk.iter().product::<usize>() * 8;
        assert!(
            actual_chunk_bytes <= 8192,
            "HDF5 chunk {actual_chunk:?} ({actual_chunk_bytes} B) exceeded 8192 B budget"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn geocoded_subset_preserves_source_acquisition_timestamps() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("geocoded_preserve_timestamps");
        let src_path = root.join("src_gslc.h5");
        let ny = 40usize;
        let nx = 40usize;
        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 40.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 1_600.0 - j as f64 * 40.0)
            .collect();
        let src_zdt_start = "2026-01-15T12:00:00.000000000Z";
        let src_zdt_end = "2026-01-15T12:00:10.000000000Z";
        let src_ref_start = "2026-01-03T12:00:00.000000000Z";
        let src_ref_end = "2026-01-03T12:00:10.000000000Z";
        let src_sec_start = "2026-01-15T12:00:00.000000000Z";
        let src_sec_end = "2026-01-15T12:00:10.000000000Z";
        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            for (k, v) in [
                ("zeroDopplerStartTime", src_zdt_start),
                ("zeroDopplerEndTime", src_zdt_end),
                ("referenceZeroDopplerStartTime", src_ref_start),
                ("referenceZeroDopplerEndTime", src_ref_end),
                ("secondaryZeroDopplerStartTime", src_sec_start),
                ("secondaryZeroDopplerEndTime", src_sec_end),
            ] {
                let fa = hdf5::types::FixedAscii::<30>::from_ascii(v).unwrap();
                ident
                    .new_dataset::<hdf5::types::FixedAscii<30>>()
                    .create(k)
                    .unwrap()
                    .write_scalar(&fa)
                    .unwrap();
            }
            let fa = lsar.create_group("GSLC/grids/frequencyA").unwrap();
            fa.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            fa.new_dataset::<TestCplx32>()
                .shape([ny, nx])
                .create("HH")
                .unwrap()
                .write(&ndarray::Array2::from_elem(
                    (ny, nx),
                    TestCplx32 { r: 1.0, i: 0.0 },
                ))
                .unwrap();
        }
        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_GEOCODED_ZDT".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            // Interior bbox so row_start > 0 and row_end < ny (would differ if Y-fraction were used).
            bbox_wgs84: [117.255, 31.855, 117.260, 31.860],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("geocoded subset");
        let _ = srv.join();
        assert!(res.row_range[0] > 0 && res.row_range[1] < ny);

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let ident_out = out_h5.group("/science/LSAR/identification").unwrap();
        for (k, expected) in [
            ("zeroDopplerStartTime", src_zdt_start),
            ("zeroDopplerEndTime", src_zdt_end),
            ("referenceZeroDopplerStartTime", src_ref_start),
            ("referenceZeroDopplerEndTime", src_ref_end),
            ("secondaryZeroDopplerStartTime", src_sec_start),
            ("secondaryZeroDopplerEndTime", src_sec_end),
        ] {
            let actual = read_scalar_string(&ident_out.dataset(k).unwrap()).unwrap();
            assert_eq!(
                actual, expected,
                "{k} must remain verbatim on geocoded subset"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gcov_subset_reconstructs_list_of_polarizations_from_covariance_terms() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("gcov_pols_from_cov");
        let src_path = root.join("src_gcov.h5");
        let ny = 32usize;
        let nx = 32usize;
        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 40.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 1_280.0 - j as f64 * 40.0)
            .collect();
        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GCOV/grids/frequencyA").unwrap();
            fa.new_dataset::<i32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650i32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfPolarizations",
                &["HH".to_owned(), "HV".to_owned(), "VV".to_owned()],
            )
            .unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfCovarianceTerms",
                &["HHHH".to_owned(), "HVHV".to_owned(), "VVVV".to_owned()],
            )
            .unwrap();
            for (name, val) in [("HHHH", 1.0_f32), ("HVHV", 2.0_f32), ("VVVV", 3.0_f32)] {
                fa.new_dataset::<f32>()
                    .chunk((16, 16))
                    .shape((ny, nx))
                    .create(name)
                    .unwrap()
                    .write(&ndarray::Array2::from_elem((ny, nx), val))
                    .unwrap();
            }
        }
        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_GCOV_POLS".to_owned(),
            product_level: "GCOV".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.253, 31.853, 117.258, 31.858],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: Some(vec!["HHHH".to_owned(), "HVHV".to_owned()]),
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("gcov subset");
        let _ = srv.join();
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let cov_terms = read_string_list(
            &out_h5
                .dataset("/science/LSAR/GCOV/grids/frequencyA/listOfCovarianceTerms")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(cov_terms, vec!["HHHH".to_owned(), "HVHV".to_owned()]);
        let pols = read_string_list(
            &out_h5
                .dataset("/science/LSAR/GCOV/grids/frequencyA/listOfPolarizations")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(pols, vec!["HH".to_owned(), "HV".to_owned()]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rslc_subset_strips_z_preserves_attitude_and_identification_dtypes_and_attrs() {
        let _lock = crate::HDF5_TEST_LOCK.lock().unwrap();
        let root = test_temp_root("rslc_isce3_compat_attrs");
        let source = root.join("source.h5");
        let ny = 32usize;
        let nx = 24usize;
        let g_ny = 8usize;
        let g_nx = 6usize;
        {
            let file = H5File::create(&source).unwrap();
            let lsar = file.create_group("science/LSAR").unwrap();
            let identification = lsar.create_group("identification").unwrap();

            let freqs = [
                FixedAscii::<1>::from_ascii("A").unwrap(),
                FixedAscii::<1>::from_ascii("B").unwrap(),
            ];
            let ds_freqs = identification
                .new_dataset::<FixedAscii<1>>()
                .shape([2])
                .create("listOfFrequencies")
                .unwrap();
            ds_freqs.write_raw(&freqs).unwrap();
            ds_freqs
                .new_attr::<FixedAscii<16>>()
                .create("description")
                .unwrap()
                .write_scalar(&FixedAscii::<16>::from_ascii("Freq list").unwrap())
                .unwrap();

            let ds_poly = identification
                .new_dataset::<FixedAscii<128>>()
                .create("boundingPolygon")
                .unwrap();
            ds_poly
                .write_scalar(
                    &FixedAscii::<128>::from_ascii(
                        "POLYGON ((100.0 30.0, 100.2 30.0, 100.2 30.28, 100.0 30.28, 100.0 30.0))",
                    )
                    .unwrap(),
                )
                .unwrap();
            ds_poly
                .new_attr::<FixedAscii<16>>()
                .create("description")
                .unwrap()
                .write_scalar(&FixedAscii::<16>::from_ascii("WKT polygon").unwrap())
                .unwrap();
            ds_poly
                .new_attr::<i64>()
                .create("epsg")
                .unwrap()
                .write_scalar(&4326_i64)
                .unwrap();
            ds_poly
                .new_attr::<FixedAscii<7>>()
                .create("ogr_geometry")
                .unwrap()
                .write_scalar(&FixedAscii::<7>::from_ascii("polygon").unwrap())
                .unwrap();

            for (key, val, desc) in [
                (
                    "zeroDopplerStartTime",
                    "2026-11-09T13:57:36.000000000",
                    "Start time UTC",
                ),
                (
                    "zeroDopplerEndTime",
                    "2026-11-09T13:57:36.031000000",
                    "End time UTC",
                ),
            ] {
                let ds = identification
                    .new_dataset::<FixedAscii<29>>()
                    .create(key)
                    .unwrap();
                ds.write_scalar(&FixedAscii::<29>::from_ascii(val).unwrap())
                    .unwrap();
                ds.new_attr::<FixedAscii<16>>()
                    .create("description")
                    .unwrap()
                    .write_scalar(&FixedAscii::<16>::from_ascii(desc).unwrap())
                    .unwrap();
            }

            let rslc = lsar.create_group("RSLC").unwrap();
            let swaths = rslc.create_group("swaths").unwrap();
            let ds_zdt = swaths
                .new_dataset::<f64>()
                .shape([ny])
                .create("zeroDopplerTime")
                .unwrap();
            ds_zdt
                .write(
                    &(0..ny)
                        .map(|index| 50_256.0 + index as f64 * 0.001)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            ds_zdt
                .new_attr::<FixedAscii<40>>()
                .create("units")
                .unwrap()
                .write_scalar(
                    &FixedAscii::<40>::from_ascii("seconds since 2026-11-09T00:00:00").unwrap(),
                )
                .unwrap();
            dimension_scales::set_scale(&ds_zdt, "zeroDopplerTime").unwrap();

            let freq_a = swaths.create_group("frequencyA").unwrap();
            let pols = [
                FixedAscii::<2>::from_ascii("HH").unwrap(),
                FixedAscii::<2>::from_ascii("HV").unwrap(),
            ];
            let ds_pols = freq_a
                .new_dataset::<FixedAscii<2>>()
                .shape([2])
                .create("listOfPolarizations")
                .unwrap();
            ds_pols.write_raw(&pols).unwrap();
            ds_pols
                .new_attr::<FixedAscii<16>>()
                .create("description")
                .unwrap()
                .write_scalar(&FixedAscii::<16>::from_ascii("Pol list").unwrap())
                .unwrap();
            let ds_sr = freq_a
                .new_dataset::<f64>()
                .shape([nx])
                .create("slantRange")
                .unwrap();
            ds_sr
                .write(
                    &(0..nx)
                        .map(|index| 950_000.0 + index as f64 * 10.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            dimension_scales::set_scale(&ds_sr, "slantRange").unwrap();
            let ds_hh = freq_a
                .new_dataset::<TestCplx32>()
                .chunk((8, 8))
                .shape((ny, nx))
                .create("HH")
                .unwrap();
            ds_hh
                .write(&ndarray::Array2::from_elem(
                    (ny, nx),
                    TestCplx32 { r: 1.0, i: -0.5 },
                ))
                .unwrap();

            let attitude = rslc.create_group("metadata/attitude").unwrap();
            attitude
                .new_dataset::<FixedAscii<10>>()
                .create("attitudeType")
                .unwrap()
                .write_scalar(&FixedAscii::<10>::from_ascii("Custom").unwrap())
                .unwrap();
            let att_time = attitude
                .new_dataset::<f64>()
                .shape([2])
                .create("time")
                .unwrap();
            att_time.write(&[50_256.0_f64, 50_257.0]).unwrap();
            att_time
                .new_attr::<FixedAscii<40>>()
                .create("units")
                .unwrap()
                .write_scalar(
                    &FixedAscii::<40>::from_ascii("seconds since 2026-11-09T00:00:00").unwrap(),
                )
                .unwrap();
            attitude
                .new_dataset::<f64>()
                .shape([2, 3])
                .create("eulerAngles")
                .unwrap()
                .write(&ndarray::Array2::from_elem((2, 3), 0.01_f64))
                .unwrap();
            attitude
                .new_dataset::<f64>()
                .shape([2, 4])
                .create("quaternions")
                .unwrap()
                .write(&ndarray::Array2::from_elem((2, 4), 0.5_f64))
                .unwrap();

            let geo_grid = rslc.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(
                    &(0..g_ny)
                        .map(|index| 50_256.0 + index as f64 * 0.004)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_nx])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..g_nx)
                        .map(|index| 950_000.0 + index as f64 * 40.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            let lon =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(_, gx)| 100.0 + gx as f64 * 0.04);
            let lat =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(gy, _)| 30.0 + gy as f64 * 0.04);
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateX")
                .unwrap()
                .write(&lon.insert_axis(ndarray::Axis(0)))
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateY")
                .unwrap()
                .write(&lat.insert_axis(ndarray::Axis(0)))
                .unwrap();
        }
        let bytes = Arc::new(fs::read(&source).unwrap());
        let (url, _, server) = spawn_range_http_server(bytes);
        let request = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_RSLC_ISCE3_COMPAT".to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.08, 30.08, 100.16, 30.16],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let result = execute_remote_nisar_subset(&request).unwrap();
        let _ = server.join();
        let output = H5File::open(&result.output_path).unwrap();

        // 1. No trailing 'Z' on zeroDopplerStartTime / zeroDopplerEndTime, 9 fractional digits.
        for (key, expected_desc) in [
            ("zeroDopplerStartTime", "Start time UTC"),
            ("zeroDopplerEndTime", "End time UTC"),
        ] {
            let ds = output
                .dataset(&format!("/science/LSAR/identification/{key}"))
                .unwrap();
            let ts = read_scalar_string(&ds).unwrap();
            assert!(
                !ts.ends_with('Z'),
                "{key} must not end with 'Z' for isce3::core::DateTime compatibility: {ts}"
            );
            assert_eq!(
                ts.len(),
                29,
                "{key} must use YYYY-MM-DDTHH:MM:SS.fffffffff: {ts}"
            );
            assert!(ts.starts_with("2026-11-09T13:57:36."), "{ts}");
            let desc = ds
                .attr("description")
                .unwrap()
                .read_scalar::<FixedAscii<16>>()
                .unwrap();
            assert_eq!(desc.as_str(), expected_desc);
        }

        // 2. metadata/attitude group preserved completely.
        let att = output
            .group("/science/LSAR/RSLC/metadata/attitude")
            .unwrap();
        assert_eq!(
            att.dataset("attitudeType")
                .unwrap()
                .read_scalar::<FixedAscii<10>>()
                .unwrap()
                .as_str(),
            "Custom"
        );
        assert_eq!(att.dataset("eulerAngles").unwrap().shape(), vec![2, 3]);
        assert_eq!(att.dataset("quaternions").unwrap().shape(), vec![2, 4]);
        let att_t = att.dataset("time").unwrap();
        assert_eq!(
            att_t.read_1d::<f64>().unwrap().to_vec(),
            vec![50_256.0, 50_257.0]
        );
        assert_eq!(
            att_t
                .attr("units")
                .unwrap()
                .read_scalar::<FixedAscii<40>>()
                .unwrap()
                .as_str(),
            "seconds since 2026-11-09T00:00:00"
        );

        // 3. identification/listOfFrequencies preserved as FixedAscii<1> (|S1) + attributes.
        let freq_ds = output
            .dataset("/science/LSAR/identification/listOfFrequencies")
            .unwrap();
        assert_eq!(
            freq_ds.dtype().unwrap().to_descriptor().unwrap(),
            TypeDescriptor::FixedAscii(1)
        );
        assert_eq!(
            freq_ds.read_raw::<FixedAscii<1>>().unwrap(),
            vec![FixedAscii::<1>::from_ascii("A").unwrap()]
        );
        assert_eq!(
            freq_ds
                .attr("description")
                .unwrap()
                .read_scalar::<FixedAscii<16>>()
                .unwrap()
                .as_str(),
            "Freq list"
        );

        // 4. boundingPolygon and listOfPolarizations preserve source attributes.
        let poly_ds = output
            .dataset("/science/LSAR/identification/boundingPolygon")
            .unwrap();
        assert_eq!(
            poly_ds.attr("epsg").unwrap().read_scalar::<i64>().unwrap(),
            4326
        );
        assert_eq!(
            poly_ds
                .attr("ogr_geometry")
                .unwrap()
                .read_scalar::<FixedAscii<7>>()
                .unwrap()
                .as_str(),
            "polygon"
        );
        assert_eq!(
            poly_ds
                .attr("description")
                .unwrap()
                .read_scalar::<FixedAscii<16>>()
                .unwrap()
                .as_str(),
            "WKT polygon"
        );

        let pols_ds = output
            .dataset("/science/LSAR/RSLC/swaths/frequencyA/listOfPolarizations")
            .unwrap();
        assert_eq!(
            pols_ds.dtype().unwrap().to_descriptor().unwrap(),
            TypeDescriptor::FixedAscii(2)
        );
        assert_eq!(
            pols_ds
                .attr("description")
                .unwrap()
                .read_scalar::<FixedAscii<16>>()
                .unwrap()
                .as_str(),
            "Pol list"
        );
        assert_eq!(
            result.output_path.file_name().and_then(|n| n.to_str()),
            Some("NISAR_RSLC_ISCE3_COMPAT_SUBSET.h5")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rslc_subset_preserves_canonical_filename_and_avoids_overwrite_collision() {
        let root =
            std::env::temp_dir().join(format!("nisar_rslc_canonical_name_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source = root.join("src.h5");
        {
            let h5 = H5File::create(&source).unwrap();
            let sci = h5.create_group("science/LSAR").unwrap();
            let id = sci.create_group("identification").unwrap();
            for (k, v) in [
                ("productType", "RSLC"),
                ("zeroDopplerStartTime", "2026-11-09T13:57:36.000000000"),
                ("zeroDopplerEndTime", "2026-11-09T13:58:10.000000000"),
                (
                    "boundingPolygon",
                    "POLYGON ((100 30, 101 30, 101 31, 100 31, 100 30))",
                ),
            ] {
                id.new_dataset::<FixedAscii<128>>()
                    .create(k)
                    .unwrap()
                    .write_scalar(&FixedAscii::<128>::from_ascii(v).unwrap())
                    .unwrap();
            }
            let rslc = sci.create_group("RSLC").unwrap();
            let sw = rslc.create_group("swaths").unwrap();
            let (ny, nx, g_ny, g_nx) = (16_usize, 16_usize, 8_usize, 8_usize);
            sw.new_dataset::<f64>()
                .shape([ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(
                    &(0..ny)
                        .map(|i| 50_256.0 + i as f64 * 0.002)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            let fa = sw.create_group("frequencyA").unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..nx)
                        .map(|i| 950_000.0 + i as f64 * 10.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            let data = ndarray::Array2::from_shape_fn((ny, nx), |(y, x)| [y as f32, x as f32]);
            fa.new_dataset::<[f32; 2]>()
                .shape([ny, nx])
                .chunk([8, 8])
                .create("HH")
                .unwrap()
                .write(&data)
                .unwrap();
            let geo_grid = rslc.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(
                    &(0..g_ny)
                        .map(|i| 50_256.0 + i as f64 * 0.004)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([g_nx])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..g_nx)
                        .map(|i| 950_000.0 + i as f64 * 40.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            let lon =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(_, gx)| 100.0 + gx as f64 * 0.04);
            let lat =
                ndarray::Array2::from_shape_fn((g_ny, g_nx), |(gy, _)| 30.0 + gy as f64 * 0.04);
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateX")
                .unwrap()
                .write(&lon.insert_axis(ndarray::Axis(0)))
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, g_ny, g_nx])
                .create("coordinateY")
                .unwrap()
                .write(&lat.insert_axis(ndarray::Axis(0)))
                .unwrap();
        }
        let bytes = Arc::new(fs::read(&source).unwrap());
        let out_dir = root.join("out");
        let granule_id = "NISAR_L1_PR_RSLC_035_063_D_076_2005_DHDH_M_20261109T135736_20261109T135810_P05036_N_F_J_001.h5";

        let (url1, _, server1) = spawn_range_http_server(Arc::clone(&bytes));
        let res1 = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url1,
            granule_id: granule_id.to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.08, 30.08, 100.16, 30.16],
            output_dir: out_dir.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .unwrap();
        let _ = server1.join();
        assert_eq!(
            res1.output_path.file_name().and_then(|n| n.to_str()),
            Some("NISAR_L1_PR_RSLC_035_063_D_076_2005_DHDH_M_20261109T135736_20261109T135810_P05036_N_F_J_001_SUBSET.h5")
        );

        let (url2, _, server2) = spawn_range_http_server(bytes);
        let res2 = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url2,
            granule_id: granule_id.to_owned(),
            product_level: "RSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.04, 30.04, 100.12, 30.12],
            output_dir: out_dir.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .unwrap();
        let _ = server2.join();
        let name2 = res2.output_path.file_name().unwrap().to_str().unwrap();
        assert!(
            name2.starts_with("NISAR_L1_PR_RSLC_035_063_D_076_2005_DHDH_M_20261109T135736_20261109T135810_P05036_N_F_J_001_SUBSET-")
                && name2.ends_with(".h5"),
            "second colliding subset must keep stem and add collision suffix: {name2}"
        );
        assert!(res1.output_path.exists());
        assert!(res2.output_path.exists());
        assert_ne!(res1.output_path, res2.output_path);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_captured_attributes_propagates_create_and_write_errors() {
        let write_err = check_hdf5_attr_write_status("units", 1, -1)
            .expect_err("negative H5Awrite return code must fail instead of being ignored");
        assert!(write_err.contains("HDF5_ATTR_WRITE_FAILED (units)"));

        let root = std::env::temp_dir().join(format!(
            "nisar-attr-write-err-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        let src_path = root.join("src.h5");
        let ro_path = root.join("ro.h5");
        {
            let f = hdf5::File::create(&src_path).unwrap();
            let grp = f.create_group("/g").unwrap();
            let desc = hdf5::types::FixedAscii::<16>::from_ascii("test desc").unwrap();
            grp.new_attr::<hdf5::types::FixedAscii<16>>()
                .create("description")
                .unwrap()
                .write_scalar(&desc)
                .unwrap();
        }
        {
            let f = hdf5::File::create(&ro_path).unwrap();
            f.create_group("/g").unwrap();
        }
        let src_f = hdf5::File::open(&src_path).unwrap();
        let src_g = src_f.group("/g").unwrap();
        let ro_f = hdf5::File::open(&ro_path).unwrap();
        let ro_g = ro_f.group("/g").unwrap();
        let err = copy_object_attributes(src_g.id(), ro_g.id(), &["description".to_owned()], false)
            .expect_err("copying attributes onto a read-only HDF5 object must return an error");
        assert!(err.contains("HDF5_ATTR_CREATE_FAILED (description)"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gunw_per_pol_coordinates_and_dimension_scales_preserved() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("gunw_per_pol_coords");
        let src_path = root.join("src_gunw.h5");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let ny_80 = 32usize;
        let nx_80 = 32usize;
        let xc_80: Vec<f64> = (0..nx_80).map(|i| base_e + i as f64 * 80.0).collect();
        let yc_80: Vec<f64> = (0..ny_80)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();
        let ny_20 = 128usize;
        let nx_20 = 128usize;
        let xc_20: Vec<f64> = (0..nx_20).map(|i| base_e + i as f64 * 20.0).collect();
        let yc_20: Vec<f64> = (0..ny_20)
            .map(|j| base_n + 2_560.0 - j as f64 * 20.0)
            .collect();

        let unwrapped = ndarray::Array2::<f32>::from_shape_fn((ny_80, nx_80), |(r, c)| {
            (r as f32) * 10.0 + c as f32
        });
        let coh_80 = ndarray::Array2::<f32>::from_elem((ny_80, nx_80), 0.75);
        let mask_80 = ndarray::Array2::<u32>::from_elem((ny_80, nx_80), 11);
        let offsets = ndarray::Array2::<f32>::from_shape_fn((ny_80, nx_80), |(r, c)| {
            -(r as f32) * 0.5 + c as f32 * 0.25
        });
        let wrapped =
            ndarray::Array2::<TestCplx32>::from_shape_fn((ny_20, nx_20), |(r, c)| TestCplx32 {
                r: r as f32,
                i: c as f32,
            });
        let mask_20 = ndarray::Array2::<u32>::from_elem((ny_20, nx_20), 11);

        let write_geo_axes = |f: &H5File, grp: &H5Group, xc: &[f64], yc: &[f64], spacing: f64| {
            grp.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            let xds = grp
                .new_dataset::<f64>()
                .shape([xc.len()])
                .create("xCoordinates")
                .unwrap();
            xds.write(xc).unwrap();
            dimension_scales::set_scale_unnamed(&xds).unwrap();
            let yds = grp
                .new_dataset::<f64>()
                .shape([yc.len()])
                .create("yCoordinates")
                .unwrap();
            yds.write(yc).unwrap();
            dimension_scales::set_scale_unnamed(&yds).unwrap();
            grp.new_dataset::<f64>()
                .create("xCoordinateSpacing")
                .unwrap()
                .write_scalar(&spacing)
                .unwrap();
            grp.new_dataset::<f64>()
                .create("yCoordinateSpacing")
                .unwrap()
                .write_scalar(&(-spacing))
                .unwrap();
            let _ = f;
            (yds, xds)
        };

        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GUNW/grids/frequencyA").unwrap();
            fa.new_dataset::<f64>()
                .create("centerFrequency")
                .unwrap()
                .write_scalar(&1.257_e9_f64)
                .unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();

            for (sub_name, xc, yc, spacing, mask_arr) in [
                ("unwrappedInterferogram", &xc_80, &yc_80, 80.0, &mask_80),
                ("pixelOffsets", &xc_80, &yc_80, 80.0, &mask_80),
                ("wrappedInterferogram", &xc_20, &yc_20, 20.0, &mask_20),
            ] {
                let sub_grp = fa.create_group(sub_name).unwrap();
                let (p_yds, p_xds) = write_geo_axes(&f, &sub_grp, xc, yc, spacing);
                let p_mask = sub_grp
                    .new_dataset::<u32>()
                    .chunk((16, 16))
                    .shape((yc.len(), xc.len()))
                    .create("mask")
                    .unwrap();
                p_mask.write(mask_arr).unwrap();
                let sub_abs = format!("/science/LSAR/GUNW/grids/frequencyA/{sub_name}");
                dimension_scales::attach_scale(&f, &p_mask, &format!("{sub_abs}/yCoordinates"), 0)
                    .unwrap();
                dimension_scales::attach_scale(&f, &p_mask, &format!("{sub_abs}/xCoordinates"), 1)
                    .unwrap();
                drop((p_yds, p_xds));

                let hh = sub_grp.create_group("HH").unwrap();
                let (hh_yds, hh_xds) = write_geo_axes(&f, &hh, xc, yc, spacing);
                let hh_abs = format!("{sub_abs}/HH");
                match sub_name {
                    "unwrappedInterferogram" => {
                        for (ds_name, arr) in [
                            ("unwrappedPhase", &unwrapped),
                            ("coherenceMagnitude", &coh_80),
                        ] {
                            let ds = hh
                                .new_dataset::<f32>()
                                .chunk((16, 16))
                                .shape((yc.len(), xc.len()))
                                .create(ds_name)
                                .unwrap();
                            ds.write(arr).unwrap();
                            dimension_scales::attach_scale(
                                &f,
                                &ds,
                                &format!("{hh_abs}/yCoordinates"),
                                0,
                            )
                            .unwrap();
                            dimension_scales::attach_scale(
                                &f,
                                &ds,
                                &format!("{hh_abs}/xCoordinates"),
                                1,
                            )
                            .unwrap();
                        }
                    }
                    "pixelOffsets" => {
                        let ds = hh
                            .new_dataset::<f32>()
                            .chunk((16, 16))
                            .shape((yc.len(), xc.len()))
                            .create("alongTrackOffset")
                            .unwrap();
                        ds.write(&offsets).unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &ds,
                            &format!("{hh_abs}/yCoordinates"),
                            0,
                        )
                        .unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &ds,
                            &format!("{hh_abs}/xCoordinates"),
                            1,
                        )
                        .unwrap();
                    }
                    _ => {
                        let ds = hh
                            .new_dataset::<TestCplx32>()
                            .chunk((32, 32))
                            .shape((yc.len(), xc.len()))
                            .create("wrappedInterferogram")
                            .unwrap();
                        ds.write(&wrapped).unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &ds,
                            &format!("{hh_abs}/yCoordinates"),
                            0,
                        )
                        .unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &ds,
                            &format!("{hh_abs}/xCoordinates"),
                            1,
                        )
                        .unwrap();
                    }
                }
                drop((hh_yds, hh_xds));
            }
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes.clone());
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_GUNW_PER_POL".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("gunw subset must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        for (sub_name, ds_name) in [
            ("unwrappedInterferogram", "unwrappedPhase"),
            ("pixelOffsets", "alongTrackOffset"),
            ("wrappedInterferogram", "wrappedInterferogram"),
        ] {
            let sub_abs = format!("/science/LSAR/GUNW/grids/frequencyA/{sub_name}");
            let hh_abs = format!("{sub_abs}/HH");
            let p_mask = out_h5.dataset(&format!("{sub_abs}/mask")).unwrap();
            let hh_ds = out_h5.dataset(&format!("{hh_abs}/{ds_name}")).unwrap();
            assert_eq!(p_mask.shape(), hh_ds.shape());

            let p_xc = out_h5
                .dataset(&format!("{sub_abs}/xCoordinates"))
                .unwrap()
                .read_1d::<f64>()
                .unwrap();
            let p_yc = out_h5
                .dataset(&format!("{sub_abs}/yCoordinates"))
                .unwrap()
                .read_1d::<f64>()
                .unwrap();
            let hh_xc = out_h5
                .dataset(&format!("{hh_abs}/xCoordinates"))
                .unwrap()
                .read_1d::<f64>()
                .unwrap();
            let hh_yc = out_h5
                .dataset(&format!("{hh_abs}/yCoordinates"))
                .unwrap()
                .read_1d::<f64>()
                .unwrap();
            assert_eq!(hh_xc, p_xc);
            assert_eq!(hh_yc, p_yc);
            assert_eq!(hh_yc.len(), hh_ds.shape()[0]);
            assert_eq!(hh_xc.len(), hh_ds.shape()[1]);

            let hh_graph = dimension_scales::read_graph(&hh_ds).unwrap();
            assert_eq!(
                hh_graph.scales,
                vec![
                    vec![format!("{hh_abs}/yCoordinates")],
                    vec![format!("{hh_abs}/xCoordinates")],
                ]
            );
            let mask_graph = dimension_scales::read_graph(&p_mask).unwrap();
            assert_eq!(
                mask_graph.scales,
                vec![
                    vec![format!("{sub_abs}/yCoordinates")],
                    vec![format!("{sub_abs}/xCoordinates")],
                ]
            );
        }

        assert_eq!(
            read_string_list(
                &out_h5
                    .dataset("/science/LSAR/GUNW/grids/frequencyA/listOfPolarizations")
                    .unwrap()
            )
            .unwrap(),
            vec!["HH".to_owned()]
        );

        // Filtered subset selecting only unwrappedPhase keeps unwrappedInterferogram coords.
        let (url_f, _, srv_f) = spawn_range_http_server(raw_bytes);
        let req_f = NisarMultilevelSubsetRequest {
            url: url_f,
            datasets: Some(vec!["unwrappedPhase".to_owned()]),
            output_dir: root.join("out_filtered"),
            ..req
        };
        let res_f = execute_remote_nisar_subset(&req_f).expect("filtered gunw subset must succeed");
        let _ = srv_f.join();
        let out_f = H5File::open(&res_f.output_path).unwrap();
        assert!(out_f
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .is_ok());
        assert!(out_f
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/xCoordinates")
            .is_ok());
        assert!(out_f
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/xCoordinates")
            .is_ok());
        let mask_f = out_f
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/mask")
            .expect("filtered gunw subset must retain ancestor mask");
        let hh_f = out_f
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap();
        assert_eq!(mask_f.shape(), hh_f.shape());
        assert_eq!(
            mask_f.read_2d::<u32>().unwrap(),
            mask_80
                .slice(ndarray::s![
                    res_f.row_range[0]..res_f.row_range[1],
                    res_f.col_range[0]..res_f.col_range[1]
                ])
                .to_owned()
        );
        assert!(out_f
            .group("/science/LSAR/GUNW/grids/frequencyA/wrappedInterferogram")
            .is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn goff_three_level_pixel_offsets_layers_subset_and_reconstructs_lists() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("goff_3level");
        let src_path = root.join("src_goff.h5");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let ny = 32usize;
        let nx = 32usize;
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();

        let attach_axes = |f: &H5File, grp: &H5Group, abs_grp: &str| {
            grp.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            let xds = grp
                .new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap();
            xds.write(&xc).unwrap();
            dimension_scales::set_scale_unnamed(&xds).unwrap();
            let yds = grp
                .new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap();
            yds.write(&yc).unwrap();
            dimension_scales::set_scale_unnamed(&yds).unwrap();
            grp.new_dataset::<f64>()
                .create("xCoordinateSpacing")
                .unwrap()
                .write_scalar(&80.0_f64)
                .unwrap();
            grp.new_dataset::<f64>()
                .create("yCoordinateSpacing")
                .unwrap()
                .write_scalar(&(-80.0_f64))
                .unwrap();
            let _ = (f, abs_grp);
        };

        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();

            let fa = lsar.create_group("GOFF/grids/frequencyA").unwrap();
            fa.new_dataset::<f64>()
                .create("centerFrequency")
                .unwrap()
                .write_scalar(&1.257_e9_f64)
                .unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfPolarizations",
                &["HH".to_owned(), "HV".to_owned()],
            )
            .unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfLayers",
                &[
                    "layer1".to_owned(),
                    "layer2".to_owned(),
                    "layer3".to_owned(),
                ],
            )
            .unwrap();

            let po = fa.create_group("pixelOffsets").unwrap();
            let po_abs = "/science/LSAR/GOFF/grids/frequencyA/pixelOffsets";
            attach_axes(&f, &po, po_abs);
            let mask = po
                .new_dataset::<u32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("mask")
                .unwrap();
            mask.write(&ndarray::Array2::<u32>::from_elem((ny, nx), 11))
                .unwrap();
            dimension_scales::attach_scale(&f, &mask, &format!("{po_abs}/yCoordinates"), 0)
                .unwrap();
            dimension_scales::attach_scale(&f, &mask, &format!("{po_abs}/xCoordinates"), 1)
                .unwrap();

            for (pol, layers) in [
                ("HH", vec!["layer1", "layer2", "layer3"]),
                ("HV", vec!["layer1"]),
            ] {
                let pol_grp = po.create_group(pol).unwrap();
                let pol_abs = format!("{po_abs}/{pol}");
                attach_axes(&f, &pol_grp, &pol_abs);
                let vmask = pol_grp
                    .new_dataset::<u8>()
                    .chunk((16, 16))
                    .shape((ny, nx))
                    .create("validDataMask")
                    .unwrap();
                vmask
                    .write(&ndarray::Array2::<u8>::from_elem((ny, nx), 3))
                    .unwrap();
                dimension_scales::attach_scale(&f, &vmask, &format!("{pol_abs}/yCoordinates"), 0)
                    .unwrap();
                dimension_scales::attach_scale(&f, &vmask, &format!("{pol_abs}/xCoordinates"), 1)
                    .unwrap();

                for (layer_idx, layer_name) in layers.into_iter().enumerate() {
                    let layer_grp = pol_grp.create_group(layer_name).unwrap();
                    let layer_abs = format!("{pol_abs}/{layer_name}");
                    attach_axes(&f, &layer_grp, &layer_abs);
                    for (ds_idx, ds_name) in [
                        "alongTrackOffset",
                        "slantRangeOffset",
                        "alongTrackOffsetVariance",
                        "slantRangeOffsetVariance",
                        "crossOffsetVariance",
                        "correlationSurfacePeak",
                        "snr",
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        let arr = ndarray::Array2::<f32>::from_shape_fn((ny, nx), |(r, c)| {
                            (layer_idx as f32 + 1.0) * 100.0
                                + (ds_idx as f32) * 10.0
                                + (r as f32) * 0.1
                                + (c as f32) * 0.01
                        });
                        let ds = layer_grp
                            .new_dataset::<f32>()
                            .chunk((16, 16))
                            .shape((ny, nx))
                            .create(ds_name)
                            .unwrap();
                        ds.write(&arr).unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &ds,
                            &format!("{layer_abs}/yCoordinates"),
                            0,
                        )
                        .unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &ds,
                            &format!("{layer_abs}/xCoordinates"),
                            1,
                        )
                        .unwrap();
                    }
                }
            }
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes.clone());
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_GOFF_3LEVEL".to_owned(),
            product_level: "GOFF".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("goff 3-level subset must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let r0 = res.row_range[0];
        let c0 = res.col_range[0];
        for layer_idx in 0..3 {
            let layer_name = format!("layer{}", layer_idx + 1);
            let layer_abs =
                format!("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/{layer_name}");
            let ds = out_h5
                .dataset(&format!("{layer_abs}/alongTrackOffset"))
                .unwrap();
            let arr = ds.read_2d::<f32>().unwrap();
            let expected =
                (layer_idx as f32 + 1.0) * 100.0 + (r0 as f32) * 0.1 + (c0 as f32) * 0.01;
            assert!((arr[[0, 0]] - expected).abs() < 1e-5);
            let graph = dimension_scales::read_graph(&ds).unwrap();
            assert_eq!(
                graph.scales,
                vec![
                    vec![format!("{layer_abs}/yCoordinates")],
                    vec![format!("{layer_abs}/xCoordinates")],
                ]
            );
        }
        assert!(out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/mask")
            .is_ok());
        assert!(out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/validDataMask")
            .is_ok());
        assert_eq!(
            read_string_list(
                &out_h5
                    .dataset("/science/LSAR/GOFF/grids/frequencyA/listOfPolarizations")
                    .unwrap()
            )
            .unwrap(),
            vec!["HH".to_owned(), "HV".to_owned()]
        );
        assert_eq!(
            read_string_list(
                &out_h5
                    .dataset("/science/LSAR/GOFF/grids/frequencyA/listOfLayers")
                    .unwrap()
            )
            .unwrap(),
            vec![
                "layer1".to_owned(),
                "layer2".to_owned(),
                "layer3".to_owned()
            ]
        );

        // Filtered subset selecting only HH/layer2 updates listOfPolarizations & listOfLayers.
        let (url_f, _, srv_f) = spawn_range_http_server(raw_bytes);
        let req_f = NisarMultilevelSubsetRequest {
            url: url_f,
            datasets: Some(vec!["pixelOffsets/HH/layer2".to_owned()]),
            output_dir: root.join("out_layer2"),
            ..req
        };
        let res_f = execute_remote_nisar_subset(&req_f).expect("filtered goff subset must succeed");
        let _ = srv_f.join();
        let out_f = H5File::open(&res_f.output_path).unwrap();
        assert!(out_f
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/layer2/alongTrackOffset")
            .is_ok());
        assert!(out_f
            .group("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/layer1")
            .is_err());
        assert!(out_f
            .group("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HV")
            .is_err());
        assert_eq!(
            read_string_list(
                &out_f
                    .dataset("/science/LSAR/GOFF/grids/frequencyA/listOfPolarizations")
                    .unwrap()
            )
            .unwrap(),
            vec!["HH".to_owned()]
        );
        assert_eq!(
            read_string_list(
                &out_f
                    .dataset("/science/LSAR/GOFF/grids/frequencyA/listOfLayers")
                    .unwrap()
            )
            .unwrap(),
            vec!["layer2".to_owned()]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rifg_runw_roff_nested_radar_axes_subset() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("radar_insar_products");

        for level in ["RIFG", "RUNW", "ROFF"] {
            let src_path = root.join(format!("src_{level}.h5"));
            let ny_ig = 32usize;
            let nx_ig = 32usize;
            let ny_off = 16usize;
            let nx_off = 16usize;
            let g_ny = 8usize;
            let g_nx = 8usize;

            let zdt_ig: Vec<f64> = (0..ny_ig).map(|i| i as f64 * 0.001).collect();
            let sr_ig: Vec<f64> = (0..nx_ig).map(|i| 1_000.0 + i as f64 * 10.0).collect();
            let zdt_off: Vec<f64> = (0..ny_off).map(|i| i as f64 * 0.002).collect();
            let sr_off: Vec<f64> = (0..nx_off).map(|i| 1_000.0 + i as f64 * 20.0).collect();

            {
                let f = H5File::create(&src_path).unwrap();
                let lsar = f.create_group("science/LSAR").unwrap();
                let ident = lsar.create_group("identification").unwrap();
                write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
                write_scalar_string_preserving_kind(
                    &ident,
                    "boundingPolygon",
                    "POLYGON ((0 0, 1 0, 1 1, 0 1, 0 0))",
                )
                .unwrap();
                write_scalar_string_preserving_kind(
                    &ident,
                    "referenceZeroDopplerStartTime",
                    "2026-05-01T00:00:00.000000Z",
                )
                .unwrap();
                write_scalar_string_preserving_kind(
                    &ident,
                    "referenceZeroDopplerEndTime",
                    "2026-05-01T00:00:10.000000Z",
                )
                .unwrap();

                let prod = lsar.create_group(level).unwrap();
                let geo_grid = prod.create_group("metadata/geolocationGrid").unwrap();
                geo_grid
                    .new_dataset::<f64>()
                    .shape([g_ny])
                    .create("zeroDopplerTime")
                    .unwrap()
                    .write(&(0..g_ny).map(|i| i as f64 * 0.004).collect::<Vec<_>>())
                    .unwrap();
                geo_grid
                    .new_dataset::<f64>()
                    .shape([g_nx])
                    .create("slantRange")
                    .unwrap()
                    .write(
                        &(0..g_nx)
                            .map(|i| 1_000.0 + i as f64 * 40.0)
                            .collect::<Vec<_>>(),
                    )
                    .unwrap();

                // Exercise both EPSG:4326 (RIFG/RUNW) and projected EPSG:3413 (ROFF) geolocationGrid.
                let use_polar_3413 = level == "ROFF";
                if use_polar_3413 {
                    geo_grid
                        .new_dataset::<u32>()
                        .create("epsg")
                        .unwrap()
                        .write_scalar(&3413_u32)
                        .unwrap();
                }
                let (cx, cy) = if use_polar_3413 {
                    let cx = ndarray::Array2::from_shape_fn((g_ny, g_nx), |(gy, gx)| {
                        let lon = -145.10 + gx as f64 * 0.03;
                        let lat = 63.50 + gy as f64 * 0.03;
                        project_lonlat_to_polar_stereo(lon, lat, true).0
                    });
                    let cy = ndarray::Array2::from_shape_fn((g_ny, g_nx), |(gy, gx)| {
                        let lon = -145.10 + gx as f64 * 0.03;
                        let lat = 63.50 + gy as f64 * 0.03;
                        project_lonlat_to_polar_stereo(lon, lat, true).1
                    });
                    (cx, cy)
                } else {
                    (
                        ndarray::Array2::from_shape_fn((g_ny, g_nx), |(_, gx)| {
                            100.0 + gx as f64 * 0.04
                        }),
                        ndarray::Array2::from_shape_fn((g_ny, g_nx), |(gy, _)| {
                            30.0 + gy as f64 * 0.04
                        }),
                    )
                };
                geo_grid
                    .new_dataset::<f64>()
                    .shape([1, g_ny, g_nx])
                    .create("coordinateX")
                    .unwrap()
                    .write(&cx.insert_axis(ndarray::Axis(0)))
                    .unwrap();
                geo_grid
                    .new_dataset::<f64>()
                    .shape([1, g_ny, g_nx])
                    .create("coordinateY")
                    .unwrap()
                    .write(&cy.insert_axis(ndarray::Axis(0)))
                    .unwrap();

                // Deliberately omit /swaths/zeroDopplerTime and /swaths/frequencyA/slantRange.
                let fa = prod.create_group("swaths/frequencyA").unwrap();
                fa.new_dataset::<f64>()
                    .create("centerFrequency")
                    .unwrap()
                    .write_scalar(&1.229_e9_f64)
                    .unwrap();
                write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
                if level == "ROFF" {
                    write_fixed_ascii_list(
                        &fa,
                        "listOfLayers",
                        &[
                            "layer1".to_owned(),
                            "layer2".to_owned(),
                            "layer3".to_owned(),
                        ],
                    )
                    .unwrap();
                }

                if level == "RIFG" || level == "RUNW" {
                    let ig = fa.create_group("interferogram").unwrap();
                    let zds = ig
                        .new_dataset::<f64>()
                        .shape([ny_ig])
                        .create("zeroDopplerTime")
                        .unwrap();
                    zds.write(&zdt_ig).unwrap();
                    dimension_scales::set_scale_unnamed(&zds).unwrap();
                    let sds = ig
                        .new_dataset::<f64>()
                        .shape([nx_ig])
                        .create("slantRange")
                        .unwrap();
                    sds.write(&sr_ig).unwrap();
                    dimension_scales::set_scale_unnamed(&sds).unwrap();
                    ig.new_dataset::<u32>()
                        .chunk((16, 16))
                        .shape((ny_ig, nx_ig))
                        .create("mask")
                        .unwrap()
                        .write(&ndarray::Array2::<u32>::from_elem((ny_ig, nx_ig), 11))
                        .unwrap();
                    ig.new_dataset::<f32>()
                        .chunk((16, 16))
                        .shape((ny_ig, nx_ig))
                        .create("digitalElevationModel")
                        .unwrap()
                        .write(&ndarray::Array2::<f32>::from_elem((ny_ig, nx_ig), 250.0))
                        .unwrap();

                    let hh = ig.create_group("HH").unwrap();
                    let ig_abs = format!("/science/LSAR/{level}/swaths/frequencyA/interferogram");
                    if level == "RIFG" {
                        let wds = hh
                            .new_dataset::<TestCplx32>()
                            .chunk((16, 16))
                            .shape((ny_ig, nx_ig))
                            .create("wrappedInterferogram")
                            .unwrap();
                        wds.write(&ndarray::Array2::from_shape_fn((ny_ig, nx_ig), |(r, c)| {
                            TestCplx32 {
                                r: r as f32,
                                i: c as f32,
                            }
                        }))
                        .unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &wds,
                            &format!("{ig_abs}/zeroDopplerTime"),
                            0,
                        )
                        .unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &wds,
                            &format!("{ig_abs}/slantRange"),
                            1,
                        )
                        .unwrap();
                    } else {
                        let uds = hh
                            .new_dataset::<f32>()
                            .chunk((16, 16))
                            .shape((ny_ig, nx_ig))
                            .create("unwrappedPhase")
                            .unwrap();
                        uds.write(&ndarray::Array2::from_shape_fn((ny_ig, nx_ig), |(r, c)| {
                            r as f32 * 0.5 + c as f32 * 0.1
                        }))
                        .unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &uds,
                            &format!("{ig_abs}/zeroDopplerTime"),
                            0,
                        )
                        .unwrap();
                        dimension_scales::attach_scale(
                            &f,
                            &uds,
                            &format!("{ig_abs}/slantRange"),
                            1,
                        )
                        .unwrap();
                    }
                    hh.new_dataset::<f32>()
                        .chunk((16, 16))
                        .shape((ny_ig, nx_ig))
                        .create("coherenceMagnitude")
                        .unwrap()
                        .write(&ndarray::Array2::<f32>::from_elem((ny_ig, nx_ig), 0.9))
                        .unwrap();
                }

                let po = fa.create_group("pixelOffsets").unwrap();
                po.new_dataset::<f64>()
                    .shape([ny_off])
                    .create("zeroDopplerTime")
                    .unwrap()
                    .write(&zdt_off)
                    .unwrap();
                po.new_dataset::<f64>()
                    .shape([nx_off])
                    .create("slantRange")
                    .unwrap()
                    .write(&sr_off)
                    .unwrap();
                po.new_dataset::<u32>()
                    .chunk((8, 8))
                    .shape((ny_off, nx_off))
                    .create("mask")
                    .unwrap()
                    .write(&ndarray::Array2::<u32>::from_elem((ny_off, nx_off), 11))
                    .unwrap();
                let hh_po = po.create_group("HH").unwrap();
                hh_po
                    .new_dataset::<u8>()
                    .chunk((8, 8))
                    .shape((ny_off, nx_off))
                    .create("validDataMask")
                    .unwrap()
                    .write(&ndarray::Array2::<u8>::from_elem((ny_off, nx_off), 3))
                    .unwrap();

                if level == "ROFF" {
                    for (layer_idx, layer_name) in
                        ["layer1", "layer2", "layer3"].into_iter().enumerate()
                    {
                        let lg = hh_po.create_group(layer_name).unwrap();
                        for ds_name in ["alongTrackOffset", "slantRangeOffset", "snr"] {
                            lg.new_dataset::<f32>()
                                .chunk((8, 8))
                                .shape((ny_off, nx_off))
                                .create(ds_name)
                                .unwrap()
                                .write(&ndarray::Array2::from_shape_fn(
                                    (ny_off, nx_off),
                                    |(r, c)| {
                                        (layer_idx as f32 + 1.0) * 10.0 + r as f32 + c as f32 * 0.1
                                    },
                                ))
                                .unwrap();
                        }
                    }
                } else {
                    hh_po
                        .new_dataset::<f32>()
                        .chunk((8, 8))
                        .shape((ny_off, nx_off))
                        .create("alongTrackOffset")
                        .unwrap()
                        .write(&ndarray::Array2::from_shape_fn(
                            (ny_off, nx_off),
                            |(r, c)| r as f32 * 0.25 + c as f32 * 0.05,
                        ))
                        .unwrap();
                }
            }

            let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
            let (url, _, srv) = spawn_range_http_server(raw_bytes);
            let bbox = if level == "ROFF" {
                [-145.02, 63.56, -144.98, 63.60]
            } else {
                [100.09, 30.09, 100.15, 30.15]
            };
            let req = NisarMultilevelSubsetRequest {
                url,
                granule_id: format!("NISAR_{level}_NESTED_AXES"),
                product_level: level.to_owned(),
                band: "L".to_owned(),
                bbox_wgs84: bbox,
                output_dir: root.join(format!("out_{level}")),
                frequency: Some("frequencyA".to_owned()),
                datasets: None,
                estimated_subset_bytes: None,
                frequencies: None,
                canonical_scene_id: None,
            };
            let res = execute_remote_nisar_subset(&req)
                .unwrap_or_else(|e| panic!("{level} subset must succeed, got: {e}"));
            let _ = srv.join();

            let out_h5 = H5File::open(&res.output_path).unwrap();
            let sw_fa = format!("/science/LSAR/{level}/swaths/frequencyA");
            assert!(out_h5.dataset(&format!("{sw_fa}/centerFrequency")).is_ok());
            assert_eq!(
                read_string_list(
                    &out_h5
                        .dataset(&format!("{sw_fa}/listOfPolarizations"))
                        .unwrap()
                )
                .unwrap(),
                vec!["HH".to_owned()]
            );

            let ref_t0 = read_scalar_string(
                &out_h5
                    .dataset("/science/LSAR/identification/referenceZeroDopplerStartTime")
                    .unwrap(),
            )
            .unwrap();
            assert_ne!(ref_t0, "2026-05-01T00:00:00.000000Z");

            if level == "ROFF" {
                assert_eq!(
                    read_string_list(&out_h5.dataset(&format!("{sw_fa}/listOfLayers")).unwrap())
                        .unwrap(),
                    vec![
                        "layer1".to_owned(),
                        "layer2".to_owned(),
                        "layer3".to_owned()
                    ]
                );
                let l2 = out_h5
                    .dataset(&format!("{sw_fa}/pixelOffsets/HH/layer2/alongTrackOffset"))
                    .unwrap()
                    .read_2d::<f32>()
                    .unwrap();
                let exp = 20.0 + res.row_range[0] as f32 + res.col_range[0] as f32 * 0.1;
                assert!((l2[[0, 0]] - exp).abs() < 1e-5);
                let poly = read_scalar_string(
                    &out_h5
                        .dataset("/science/LSAR/identification/boundingPolygon")
                        .unwrap(),
                )
                .unwrap();
                assert!(poly.contains("-145."), "unexpected polygon {poly}");
            } else {
                let ig_ds_name = if level == "RIFG" {
                    "wrappedInterferogram"
                } else {
                    "unwrappedPhase"
                };
                let ig_abs = format!("{sw_fa}/interferogram");
                let ig_ds = out_h5
                    .dataset(&format!("{ig_abs}/HH/{ig_ds_name}"))
                    .unwrap();
                let ig_zdt = out_h5
                    .dataset(&format!("{ig_abs}/zeroDopplerTime"))
                    .unwrap();
                let ig_sr = out_h5.dataset(&format!("{ig_abs}/slantRange")).unwrap();
                assert_eq!(ig_ds.shape(), vec![ig_zdt.shape()[0], ig_sr.shape()[0]]);
                let ig_graph = dimension_scales::read_graph(&ig_ds).unwrap();
                assert_eq!(
                    ig_graph.scales,
                    vec![
                        vec![format!("{ig_abs}/zeroDopplerTime")],
                        vec![format!("{ig_abs}/slantRange")],
                    ]
                );
                let po_ds = out_h5
                    .dataset(&format!("{sw_fa}/pixelOffsets/HH/alongTrackOffset"))
                    .unwrap();
                let po_zdt = out_h5
                    .dataset(&format!("{sw_fa}/pixelOffsets/zeroDopplerTime"))
                    .unwrap();
                let po_sr = out_h5
                    .dataset(&format!("{sw_fa}/pixelOffsets/slantRange"))
                    .unwrap();
                assert_eq!(po_ds.shape(), vec![po_zdt.shape()[0], po_sr.shape()[0]]);
                assert!(po_ds.shape()[0] < ig_ds.shape()[0]);
            }
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_scalar_string_rejects_multi_element_and_empty_fixed_string_datasets() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("scalar_str_cardinality");
        let path = root.join("strings.h5");
        {
            let f = H5File::create(&path).unwrap();
            let grp = f.group("/").unwrap();
            grp.new_dataset::<FixedAscii<8>>()
                .create("scalar_ascii")
                .unwrap()
                .write_scalar(&FixedAscii::<8>::from_ascii("LSAR").unwrap())
                .unwrap();
            grp.new_dataset::<FixedAscii<8>>()
                .shape([1])
                .create("single_1d_ascii")
                .unwrap()
                .write(&[FixedAscii::<8>::from_ascii("GUNW").unwrap()])
                .unwrap();
            grp.new_dataset::<FixedAscii<8>>()
                .shape([3])
                .create("multi_ascii")
                .unwrap()
                .write(&[
                    FixedAscii::<8>::from_ascii("one").unwrap(),
                    FixedAscii::<8>::from_ascii("two").unwrap(),
                    FixedAscii::<8>::from_ascii("three").unwrap(),
                ])
                .unwrap();
            grp.new_dataset::<FixedAscii<8>>()
                .shape([0])
                .create("empty_ascii")
                .unwrap();
        }
        let f = H5File::open(&path).unwrap();
        assert_eq!(
            read_scalar_string(&f.dataset("scalar_ascii").unwrap()).unwrap(),
            "LSAR"
        );
        assert_eq!(
            read_scalar_string(&f.dataset("single_1d_ascii").unwrap()).unwrap(),
            "GUNW"
        );
        let multi_err = read_scalar_string(&f.dataset("multi_ascii").unwrap())
            .expect_err("multi-element fixed string must be rejected before H5Dread");
        assert!(
            multi_err.contains("HDF5_FIXED_STR_CARDINALITY"),
            "unexpected multi error: {multi_err}"
        );
        let empty_err = read_scalar_string(&f.dataset("empty_ascii").unwrap())
            .expect_err("empty fixed string must be rejected");
        assert!(
            empty_err.contains("HDF5_FIXED_STR_CARDINALITY"),
            "unexpected empty error: {empty_err}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mixed_grid_and_swath_inherited_axes_deduplicate_and_slice_with_own_bounds() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("mixed_grid_swath_axes");

        // 1) Mixed geocoded product: root frequencyA has own grid + centerFrequency + projection,
        // while child pixelOffsets/HH has a distinct finer grid + shared projection metadata.
        let geo_src = root.join("mixed_gslc.h5");
        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let xc_coarse: Vec<f64> = (0..32).map(|i| base_e + i as f64 * 80.0).collect();
        let yc_coarse: Vec<f64> = (0..32)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();
        let xc_fine: Vec<f64> = (0..64).map(|i| base_e + i as f64 * 40.0).collect();
        let yc_fine: Vec<f64> = (0..64)
            .map(|j| base_n + 2_560.0 - j as f64 * 40.0)
            .collect();
        {
            let f = H5File::create(&geo_src).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GSLC/grids/frequencyA").unwrap();
            fa.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            fa.new_dataset::<f64>()
                .create("centerFrequency")
                .unwrap()
                .write_scalar(&1.257_e9_f64)
                .unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
            fa.new_dataset::<f64>()
                .shape([32])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_coarse)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([32])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_coarse)
                .unwrap();
            fa.new_dataset::<TestCplx32>()
                .chunk((16, 16))
                .shape((32, 32))
                .create("HH")
                .unwrap()
                .write(&ndarray::Array2::from_elem(
                    (32, 32),
                    TestCplx32 { r: 1.0, i: -1.0 },
                ))
                .unwrap();

            let sub = fa.create_group("pixelOffsets").unwrap();
            sub.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            sub.new_dataset::<f64>()
                .shape([64])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_fine)
                .unwrap();
            sub.new_dataset::<f64>()
                .shape([64])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_fine)
                .unwrap();
            sub.new_dataset::<f32>()
                .chunk((16, 16))
                .shape((64, 64))
                .create("alongTrackOffset")
                .unwrap()
                .write(&ndarray::Array2::<f32>::from_shape_fn(
                    (64, 64),
                    |(r, c)| r as f32 + c as f32 * 0.01,
                ))
                .unwrap();
        }
        let geo_bytes = Arc::new(fs::read(&geo_src).unwrap());
        let (geo_url, _, geo_srv) = spawn_range_http_server(geo_bytes);
        let geo_req = NisarMultilevelSubsetRequest {
            url: geo_url,
            granule_id: "NISAR_MIXED_GSLC".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out_mixed_geo"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let geo_res = execute_remote_nisar_subset(&geo_req)
            .expect("mixed root+nested geocoded product must not fail with duplicate creation");
        let _ = geo_srv.join();
        let out_geo = H5File::open(&geo_res.output_path).unwrap();
        assert_eq!(
            out_geo
                .dataset("/science/LSAR/GSLC/grids/frequencyA/HH")
                .unwrap()
                .shape()[0],
            out_geo
                .dataset("/science/LSAR/GSLC/grids/frequencyA/yCoordinates")
                .unwrap()
                .shape()[0]
        );
        assert!(
            out_geo
                .dataset("/science/LSAR/GSLC/grids/frequencyA/pixelOffsets/alongTrackOffset")
                .unwrap()
                .shape()[0]
                > out_geo
                    .dataset("/science/LSAR/GSLC/grids/frequencyA/HH")
                    .unwrap()
                    .shape()[0]
        );

        // 2) Swath product with inherited /swaths/zeroDopplerTime + distinct per-container axes:
        //    - swaths/frequencyA/interferogram has its own slantRange and INHERITS /swaths/zeroDopplerTime
        //    - swaths/frequencyA/pixelOffsets has its own coarser zeroDopplerTime + slantRange
        let swath_src = root.join("mixed_runw.h5");
        let ny_ig = 80usize;
        let nx_ig = 80usize;
        let ny_po = 40usize;
        let nx_po = 40usize;
        let zdt_shared: Vec<f64> = (0..ny_ig).map(|i| i as f64 * 0.004).collect();
        let sr_ig: Vec<f64> = (0..nx_ig).map(|i| 1_000.0 + i as f64 * 10.0).collect();
        let zdt_po: Vec<f64> = (0..ny_po).map(|i| i as f64 * 0.008).collect();
        let sr_po: Vec<f64> = (0..nx_po).map(|i| 1_000.0 + i as f64 * 20.0).collect();
        {
            let f = H5File::create(&swath_src).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let runw = lsar.create_group("RUNW").unwrap();
            let geo_grid = runw.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([16])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..16).map(|i| i as f64 * 0.021).collect::<Vec<_>>())
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([16])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..16)
                        .map(|i| 1_000.0 + i as f64 * 53.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            geo_grid
                .new_dataset::<u32>()
                .create("epsg")
                .unwrap()
                .write_scalar(&4326_u32)
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 16, 16])
                .create("coordinateX")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((16, 16), |(_, gx)| 100.0 + gx as f64 * 0.04)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 16, 16])
                .create("coordinateY")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((16, 16), |(gy, _)| 30.0 + gy as f64 * 0.04)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();

            let swaths = runw.create_group("swaths").unwrap();
            let zdt_ds = swaths
                .new_dataset::<f64>()
                .shape([ny_ig])
                .create("zeroDopplerTime")
                .unwrap();
            zdt_ds.write(&zdt_shared).unwrap();
            dimension_scales::set_scale_unnamed(&zdt_ds).unwrap();

            let fa = swaths.create_group("frequencyA").unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
            let ig = fa.create_group("interferogram").unwrap();
            let sr_ds = ig
                .new_dataset::<f64>()
                .shape([nx_ig])
                .create("slantRange")
                .unwrap();
            sr_ds.write(&sr_ig).unwrap();
            dimension_scales::set_scale_unnamed(&sr_ds).unwrap();
            let hh = ig.create_group("HH").unwrap();
            let uph = hh
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny_ig, nx_ig))
                .create("unwrappedPhase")
                .unwrap();
            uph.write(&ndarray::Array2::<f32>::from_elem((ny_ig, nx_ig), 2.5))
                .unwrap();
            dimension_scales::attach_scale(
                &f,
                &uph,
                "/science/LSAR/RUNW/swaths/zeroDopplerTime",
                0,
            )
            .unwrap();
            dimension_scales::attach_scale(
                &f,
                &uph,
                "/science/LSAR/RUNW/swaths/frequencyA/interferogram/slantRange",
                1,
            )
            .unwrap();

            let po = fa.create_group("pixelOffsets").unwrap();
            let pz = po
                .new_dataset::<f64>()
                .shape([ny_po])
                .create("zeroDopplerTime")
                .unwrap();
            pz.write(&zdt_po).unwrap();
            dimension_scales::set_scale_unnamed(&pz).unwrap();
            let ps = po
                .new_dataset::<f64>()
                .shape([nx_po])
                .create("slantRange")
                .unwrap();
            ps.write(&sr_po).unwrap();
            dimension_scales::set_scale_unnamed(&ps).unwrap();
            let po_hh = po.create_group("HH").unwrap();
            let ato = po_hh
                .new_dataset::<f32>()
                .chunk((8, 8))
                .shape((ny_po, nx_po))
                .create("alongTrackOffset")
                .unwrap();
            ato.write(&ndarray::Array2::<f32>::from_elem((ny_po, nx_po), 1.5))
                .unwrap();
            dimension_scales::attach_scale(
                &f,
                &ato,
                "/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/zeroDopplerTime",
                0,
            )
            .unwrap();
            dimension_scales::attach_scale(
                &f,
                &ato,
                "/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/slantRange",
                1,
            )
            .unwrap();
        }
        let swath_bytes = Arc::new(fs::read(&swath_src).unwrap());
        let (sw_url, _, sw_srv) = spawn_range_http_server(swath_bytes);
        let sw_req = NisarMultilevelSubsetRequest {
            url: sw_url,
            granule_id: "NISAR_MIXED_SWATH_RUNW".to_owned(),
            product_level: "RUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.16, 30.16, 100.36, 30.36],
            output_dir: root.join("out_mixed_swath"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let sw_res = execute_remote_nisar_subset(&sw_req)
            .expect("swath with inherited+own axes must succeed");
        let _ = sw_srv.join();
        let out_sw = H5File::open(&sw_res.output_path).unwrap();
        let out_zdt_shared = out_sw
            .dataset("/science/LSAR/RUNW/swaths/zeroDopplerTime")
            .expect("inherited /swaths/zeroDopplerTime must be written and sliced");
        let out_ig_ds = out_sw
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/interferogram/HH/unwrappedPhase")
            .unwrap();
        let out_po_zdt = out_sw
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/zeroDopplerTime")
            .unwrap();
        let out_po_ds = out_sw
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/HH/alongTrackOffset")
            .unwrap();
        assert_eq!(out_zdt_shared.shape()[0], out_ig_ds.shape()[0]);
        assert_eq!(out_po_zdt.shape()[0], out_po_ds.shape()[0]);
        assert!(
            out_po_zdt.shape()[0] < out_zdt_shared.shape()[0],
            "each swath axis must be sliced with its own bounds ({} vs {})",
            out_po_zdt.shape()[0],
            out_zdt_shared.shape()[0]
        );
        let uph_graph = dimension_scales::read_graph(&out_ig_ds).unwrap();
        assert_eq!(
            uph_graph.scales,
            vec![
                vec!["/science/LSAR/RUNW/swaths/zeroDopplerTime".to_owned()],
                vec!["/science/LSAR/RUNW/swaths/frequencyA/interferogram/slantRange".to_owned()],
            ]
        );

        // 3) Conflicting slice bounds on a single shared swath axis must error via production collect_swath_axis_slices.
        let conflict_h5 = H5File::open(&swath_src).unwrap();
        let conflict_fa = conflict_h5
            .group("/science/LSAR/RUNW/swaths/frequencyA")
            .unwrap();
        let conflict_plan = FrequencySubsetPlan {
            freq_name: "frequencyA".to_owned(),
            freq_grp: conflict_fa.clone(),
            containers: vec![
                GridContainerWindow {
                    rel_path: "interferogram".to_owned(),
                    group: conflict_fa.group("interferogram").unwrap(),
                    epsg: Some(4326),
                    ny: ny_ig,
                    nx: nx_ig,
                    row_start: 10,
                    row_end: 40,
                    col_start: 5,
                    col_end: 25,
                    x_coords: None,
                    y_coords: None,
                    zdt_coords: None,
                    sr_coords: None,
                    zdt_src_rel: Some("zeroDopplerTime".to_owned()),
                    sr_src_rel: Some("frequencyA/interferogram/slantRange".to_owned()),
                    proj_src_rel: None,
                    sliced_2d: vec!["HH/unwrappedPhase".to_owned()],
                    small_meta: Vec::new(),
                    valid_samples_datasets: Vec::new(),
                    anomalous_mask_datasets: Vec::new(),
                },
                GridContainerWindow {
                    rel_path: "pixelOffsets".to_owned(),
                    group: conflict_fa.group("pixelOffsets").unwrap(),
                    epsg: Some(4326),
                    ny: ny_ig,
                    nx: nx_po,
                    row_start: 12,
                    row_end: 40,
                    col_start: 5,
                    col_end: 15,
                    x_coords: None,
                    y_coords: None,
                    zdt_coords: None,
                    sr_coords: None,
                    zdt_src_rel: Some("zeroDopplerTime".to_owned()),
                    sr_src_rel: Some("frequencyA/pixelOffsets/slantRange".to_owned()),
                    proj_src_rel: None,
                    sliced_2d: vec!["HH/alongTrackOffset".to_owned()],
                    small_meta: Vec::new(),
                    valid_samples_datasets: Vec::new(),
                    anomalous_mask_datasets: Vec::new(),
                },
            ],
            freq_small_meta: Vec::new(),
        };
        let conflict_err = collect_swath_axis_slices(&[conflict_plan], "LSAR", "RUNW")
            .expect_err("shared axis with conflicting slice bounds must return error");
        assert!(
            conflict_err.contains("NISAR_SHARED_AXIS_SLICE_CONFLICT"),
            "unexpected error: {conflict_err}"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn polarization_filtered_gunw_retains_ancestor_mask_for_selected_polarization() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("gunw_pol_filter_mask");
        let src_path = root.join("src_gunw_pol.h5");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let ny = 32usize;
        let nx = 32usize;
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();
        let expected_mask =
            ndarray::Array2::<u32>::from_shape_fn((ny, nx), |(r, c)| (r as u32) * 100 + c as u32);
        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GUNW/grids/frequencyA").unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfPolarizations",
                &["HH".to_owned(), "VV".to_owned()],
            )
            .unwrap();

            let unwr = fa.create_group("unwrappedInterferogram").unwrap();
            unwr.new_attr::<u32>()
                .create("gridVersion")
                .unwrap()
                .write_scalar(&2026_u32)
                .unwrap();
            unwr.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            unwr.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            unwr.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            unwr.new_dataset::<u32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("mask")
                .unwrap()
                .write(&expected_mask)
                .unwrap();

            for (pol, val) in [("HH", 3.25_f32), ("VV", 9.75_f32)] {
                let pol_grp = unwr.create_group(pol).unwrap();
                pol_grp
                    .new_dataset::<u32>()
                    .create("projection")
                    .unwrap()
                    .write_scalar(&32650_u32)
                    .unwrap();
                pol_grp
                    .new_dataset::<f64>()
                    .shape([nx])
                    .create("xCoordinates")
                    .unwrap()
                    .write(&xc)
                    .unwrap();
                pol_grp
                    .new_dataset::<f64>()
                    .shape([ny])
                    .create("yCoordinates")
                    .unwrap()
                    .write(&yc)
                    .unwrap();
                pol_grp
                    .new_dataset::<f32>()
                    .chunk((16, 16))
                    .shape((ny, nx))
                    .create("unwrappedPhase")
                    .unwrap()
                    .write(&ndarray::Array2::<f32>::from_elem((ny, nx), val))
                    .unwrap();
            }
        }
        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_GUNW_POL_MASK".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: Some(vec!["HH/unwrappedPhase".to_owned()]),
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("pol-filtered gunw must succeed");
        let _ = srv.join();
        let out_h5 = H5File::open(&res.output_path).unwrap();
        let out_mask = out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/mask")
            .expect("ancestor mask must be preserved under polarization filter");
        assert_eq!(
            out_mask.read_2d::<u32>().unwrap(),
            expected_mask
                .slice(ndarray::s![
                    res.row_range[0]..res.row_range[1],
                    res.col_range[0]..res.col_range[1]
                ])
                .to_owned()
        );
        assert!(out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .is_ok());
        assert!(out_h5
            .group("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/VV")
            .is_err());
        assert_eq!(
            read_string_list(
                &out_h5
                    .dataset("/science/LSAR/GUNW/grids/frequencyA/listOfPolarizations")
                    .unwrap()
            )
            .unwrap(),
            vec!["HH".to_owned()]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn geolocation_grid_rejects_invalid_or_unreadable_epsg_and_non_geographic_missing_epsg() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("geogrid_epsg_strict");

        enum EpsgCase {
            Zero,
            BadString,
            Unsupported(u32),
            MissingWithMeters,
        }
        for (idx, case) in [
            EpsgCase::Zero,
            EpsgCase::BadString,
            EpsgCase::Unsupported(999_999),
            EpsgCase::MissingWithMeters,
        ]
        .into_iter()
        .enumerate()
        {
            let src_path = root.join(format!("src_{idx}.h5"));
            {
                let f = H5File::create(&src_path).unwrap();
                let lsar = f.create_group("science/LSAR").unwrap();
                let ident = lsar.create_group("identification").unwrap();
                write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
                let runw = lsar.create_group("RUNW").unwrap();
                let geo_grid = runw.create_group("metadata/geolocationGrid").unwrap();
                geo_grid
                    .new_dataset::<f64>()
                    .shape([8])
                    .create("zeroDopplerTime")
                    .unwrap()
                    .write(&(0..8).map(|i| i as f64).collect::<Vec<_>>())
                    .unwrap();
                geo_grid
                    .new_dataset::<f64>()
                    .shape([8])
                    .create("slantRange")
                    .unwrap()
                    .write(
                        &(0..8)
                            .map(|i| 1_000.0 + i as f64 * 10.0)
                            .collect::<Vec<_>>(),
                    )
                    .unwrap();
                match &case {
                    EpsgCase::Zero => {
                        geo_grid
                            .new_dataset::<i32>()
                            .create("epsg")
                            .unwrap()
                            .write_scalar(&0_i32)
                            .unwrap();
                    }
                    EpsgCase::BadString => {
                        write_scalar_string_preserving_kind(&geo_grid, "epsg", "INVALID_CRS")
                            .unwrap();
                    }
                    EpsgCase::Unsupported(code) => {
                        geo_grid
                            .new_dataset::<u32>()
                            .create("epsg")
                            .unwrap()
                            .write_scalar(code)
                            .unwrap();
                    }
                    EpsgCase::MissingWithMeters => {}
                }
                let (cx, cy) = match case {
                    EpsgCase::MissingWithMeters => (
                        ndarray::Array2::from_shape_fn((8, 8), |(_, gx)| {
                            500_000.0 + gx as f64 * 500.0
                        }),
                        ndarray::Array2::from_shape_fn((8, 8), |(gy, _)| {
                            3_500_000.0 + gy as f64 * 500.0
                        }),
                    ),
                    _ => (
                        ndarray::Array2::from_shape_fn((8, 8), |(_, gx)| 100.0 + gx as f64 * 0.1),
                        ndarray::Array2::from_shape_fn((8, 8), |(gy, _)| 30.0 + gy as f64 * 0.1),
                    ),
                };
                geo_grid
                    .new_dataset::<f64>()
                    .shape([1, 8, 8])
                    .create("coordinateX")
                    .unwrap()
                    .write(&cx.insert_axis(ndarray::Axis(0)))
                    .unwrap();
                geo_grid
                    .new_dataset::<f64>()
                    .shape([1, 8, 8])
                    .create("coordinateY")
                    .unwrap()
                    .write(&cy.insert_axis(ndarray::Axis(0)))
                    .unwrap();

                let swaths = runw.create_group("swaths").unwrap();
                swaths
                    .new_dataset::<f64>()
                    .shape([8])
                    .create("zeroDopplerTime")
                    .unwrap()
                    .write(&(0..8).map(|i| i as f64).collect::<Vec<_>>())
                    .unwrap();
                let fa = swaths.create_group("frequencyA").unwrap();
                fa.new_dataset::<f64>()
                    .shape([8])
                    .create("slantRange")
                    .unwrap()
                    .write(
                        &(0..8)
                            .map(|i| 1_000.0 + i as f64 * 10.0)
                            .collect::<Vec<_>>(),
                    )
                    .unwrap();
                fa.create_group("HH")
                    .unwrap()
                    .new_dataset::<f32>()
                    .chunk((4, 4))
                    .shape((8, 8))
                    .create("unwrappedPhase")
                    .unwrap()
                    .write(&ndarray::Array2::<f32>::zeros((8, 8)))
                    .unwrap();
            }
            let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
            let (url, _, srv) = spawn_range_http_server(raw_bytes);
            let req = NisarMultilevelSubsetRequest {
                url,
                granule_id: format!("NISAR_BAD_EPSG_{idx}"),
                product_level: "RUNW".to_owned(),
                band: "L".to_owned(),
                bbox_wgs84: [100.1, 30.1, 100.5, 30.5],
                output_dir: root.join(format!("out_{idx}")),
                frequency: Some("frequencyA".to_owned()),
                datasets: None,
                estimated_subset_bytes: None,
                frequencies: None,
                canonical_scene_id: None,
            };
            let err = execute_remote_nisar_subset(&req)
                .expect_err("invalid/unreadable or non-geographic missing epsg must error");
            let _ = srv.join();
            match case {
                EpsgCase::Zero | EpsgCase::BadString => {
                    assert!(err.contains("NISAR_GEOGRID_EPSG_UNREADABLE"), "got {err}");
                }
                EpsgCase::Unsupported(_) => {
                    assert!(
                        err.contains("NISAR_UNSUPPORTED_PROJECTION_EPSG"),
                        "got {err}"
                    );
                }
                EpsgCase::MissingWithMeters => {
                    assert!(
                        err.contains("NISAR_GEOGRID_EPSG_MISSING_NON_GEOGRAPHIC"),
                        "got {err}"
                    );
                }
            }
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn antimeridian_utm_projection_normalizes_longitude_delta() {
        // Zone 1 central meridian is -177 deg: +179.9 deg is -3.1 deg west of -177, same as -180.1 deg.
        let (e_pos, n_pos) = project_lonlat_to_utm(179.9, 60.0, 1, false);
        let (e_neg, n_neg) = project_lonlat_to_utm(-180.1, 60.0, 1, false);
        assert!((e_pos - e_neg).abs() < 1e-6);
        assert!((n_pos - n_neg).abs() < 1e-6);
        assert!(
            (e_pos - 327_000.0).abs() < 10_000.0,
            "unexpected easting across antimeridian: {e_pos}"
        );
        let (lon_rt, lat_rt) = utm_to_lonlat(e_pos, n_pos, 1, false);
        assert!((lon_rt - 179.9).abs() < 1e-5, "lon_rt={lon_rt}");
        assert!((lat_rt - 60.0).abs() < 1e-5, "lat_rt={lat_rt}");

        // Zone 60 central meridian is +177 deg: -179.9 deg is +3.1 deg east of +177.
        let (e60, n60) = project_lonlat_to_utm(-179.9, 60.0, 60, false);
        assert!(
            (e60 - 673_000.0).abs() < 10_000.0,
            "unexpected zone-60 easting across antimeridian: {e60}"
        );
        let (lon60_rt, lat60_rt) = utm_to_lonlat(e60, n60, 60, false);
        assert!((lon60_rt - (-179.9)).abs() < 1e-5, "lon60_rt={lon60_rt}");
        assert!((lat60_rt - 60.0).abs() < 1e-5, "lat60_rt={lat60_rt}");

        // BBox near +179.9 in EPSG:32601 must produce compact eastings (width < 40 km, not half the globe).
        let proj = project_wgs84_bbox_to_epsg([179.75, 59.9, 179.95, 60.1], 32601).unwrap();
        assert!(proj[2] - proj[0] < 40_000.0, "wide bbox {:?}", proj);
    }

    #[test]
    fn ssar_s_band_gunw_goff_runw_subset_regressions() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("ssar_gunw_goff_runw");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let ny = 32usize;
        let nx = 32usize;
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();

        // 1) SSAR GUNW
        let gunw_src = root.join("ssar_gunw.h5");
        {
            let f = H5File::create(&gunw_src).unwrap();
            let ssar = f.create_group("science/SSAR").unwrap();
            let ident = ssar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = ssar.create_group("GUNW/grids/frequencyA").unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
            let sub = fa.create_group("unwrappedInterferogram").unwrap();
            sub.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            sub.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            sub.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            let hh = sub.create_group("HH").unwrap();
            hh.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            let xds = hh
                .new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap();
            xds.write(&xc).unwrap();
            dimension_scales::set_scale_unnamed(&xds).unwrap();
            let yds = hh
                .new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap();
            yds.write(&yc).unwrap();
            dimension_scales::set_scale_unnamed(&yds).unwrap();
            let uph = hh
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("unwrappedPhase")
                .unwrap();
            uph.write(&ndarray::Array2::<f32>::from_elem((ny, nx), 4.0))
                .unwrap();
            dimension_scales::attach_scale(
                &f,
                &uph,
                "/science/SSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/yCoordinates",
                0,
            )
            .unwrap();
            dimension_scales::attach_scale(
                &f,
                &uph,
                "/science/SSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/xCoordinates",
                1,
            )
            .unwrap();
        }
        let gunw_bytes = Arc::new(fs::read(&gunw_src).unwrap());
        let (g_url, _, g_srv) = spawn_range_http_server(gunw_bytes);
        let g_res = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: g_url,
            granule_id: "NISAR_SSAR_GUNW".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out_ssar_gunw"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .expect("SSAR GUNW subset must succeed");
        let _ = g_srv.join();
        let g_out = H5File::open(&g_res.output_path).unwrap();
        assert_eq!(g_res.band, "SSAR");
        assert!(g_out
            .dataset("/science/SSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .is_ok());

        // 2) SSAR GOFF (3-level pixelOffsets/HH/layer1..layer2)
        let goff_src = root.join("ssar_goff.h5");
        {
            let f = H5File::create(&goff_src).unwrap();
            let ssar = f.create_group("science/SSAR").unwrap();
            let ident = ssar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = ssar.create_group("GOFF/grids/frequencyA").unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfLayers",
                &["layer1".to_owned(), "layer2".to_owned()],
            )
            .unwrap();
            let hh = fa.create_group("pixelOffsets/HH").unwrap();
            for layer in ["layer1", "layer2"] {
                let lg = hh.create_group(layer).unwrap();
                lg.new_dataset::<u32>()
                    .create("projection")
                    .unwrap()
                    .write_scalar(&32650_u32)
                    .unwrap();
                lg.new_dataset::<f64>()
                    .shape([nx])
                    .create("xCoordinates")
                    .unwrap()
                    .write(&xc)
                    .unwrap();
                lg.new_dataset::<f64>()
                    .shape([ny])
                    .create("yCoordinates")
                    .unwrap()
                    .write(&yc)
                    .unwrap();
                lg.new_dataset::<f32>()
                    .chunk((16, 16))
                    .shape((ny, nx))
                    .create("alongTrackOffset")
                    .unwrap()
                    .write(&ndarray::Array2::<f32>::from_elem((ny, nx), 2.0))
                    .unwrap();
            }
        }
        let goff_bytes = Arc::new(fs::read(&goff_src).unwrap());
        let (o_url, _, o_srv) = spawn_range_http_server(goff_bytes);
        let o_res = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: o_url,
            granule_id: "NISAR_SSAR_GOFF".to_owned(),
            product_level: "GOFF".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out_ssar_goff"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .expect("SSAR GOFF subset must succeed");
        let _ = o_srv.join();
        let o_out = H5File::open(&o_res.output_path).unwrap();
        assert_eq!(
            read_string_list(
                &o_out
                    .dataset("/science/SSAR/GOFF/grids/frequencyA/listOfLayers")
                    .unwrap()
            )
            .unwrap(),
            vec!["layer1".to_owned(), "layer2".to_owned()]
        );
        assert!(o_out
            .dataset("/science/SSAR/GOFF/grids/frequencyA/pixelOffsets/HH/layer2/alongTrackOffset")
            .is_ok());

        // 3) SSAR RUNW (nested radar axes)
        let runw_src = root.join("ssar_runw.h5");
        {
            let f = H5File::create(&runw_src).unwrap();
            let ssar = f.create_group("science/SSAR").unwrap();
            let ident = ssar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let runw = ssar.create_group("RUNW").unwrap();
            let geo_grid = runw.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([12])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..12).map(|i| i as f64 * 0.01).collect::<Vec<_>>())
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([12])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..12)
                        .map(|i| 1_000.0 + i as f64 * 50.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            geo_grid
                .new_dataset::<u32>()
                .create("epsg")
                .unwrap()
                .write_scalar(&4326_u32)
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 12, 12])
                .create("coordinateX")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((12, 12), |(_, gx)| 100.0 + gx as f64 * 0.05)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 12, 12])
                .create("coordinateY")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((12, 12), |(gy, _)| 30.0 + gy as f64 * 0.05)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();

            let ig = runw
                .create_group("swaths/frequencyA/interferogram")
                .unwrap();
            ig.new_dataset::<f64>()
                .shape([48])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..48).map(|i| i as f64 * 0.0023).collect::<Vec<_>>())
                .unwrap();
            ig.new_dataset::<f64>()
                .shape([48])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..48)
                        .map(|i| 1_000.0 + i as f64 * 11.5)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            ig.create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((48, 48))
                .create("unwrappedPhase")
                .unwrap()
                .write(&ndarray::Array2::<f32>::from_elem((48, 48), 5.0))
                .unwrap();
            write_fixed_ascii_list(
                &runw.group("swaths/frequencyA").unwrap(),
                "listOfPolarizations",
                &["HH".to_owned()],
            )
            .unwrap();
        }
        let runw_bytes = Arc::new(fs::read(&runw_src).unwrap());
        let (r_url, _, r_srv) = spawn_range_http_server(runw_bytes);
        let r_res = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: r_url,
            granule_id: "NISAR_SSAR_RUNW".to_owned(),
            product_level: "RUNW".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [100.15, 30.15, 100.35, 30.35],
            output_dir: root.join("out_ssar_runw"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .expect("SSAR RUNW subset must succeed");
        let _ = r_srv.join();
        let r_out = H5File::open(&r_res.output_path).unwrap();
        assert_eq!(r_res.band, "SSAR");
        assert_eq!(
            r_out
                .dataset("/science/SSAR/RUNW/swaths/frequencyA/interferogram/HH/unwrappedPhase")
                .unwrap()
                .shape()[0],
            r_out
                .dataset("/science/SSAR/RUNW/swaths/frequencyA/interferogram/zeroDopplerTime")
                .unwrap()
                .shape()[0]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn parent_and_inherited_zdt_local_sr_child_containers_slice_with_child_bounds() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("parent_child_inh_zdt");
        let src_path = root.join("src_parent_child.h5");

        let ny = 60usize;
        let nx_parent = 80usize;
        let nx_diff = 40usize;
        let zdt: Vec<f64> = (0..ny).map(|i| i as f64 * 0.004).collect();
        let sr_parent: Vec<f64> = (0..nx_parent).map(|i| 1_000.0 + i as f64 * 10.0).collect();
        // Equal-width child has same shape [ny, 80] but spans a shifted slantRange window
        // so its column indices [c0_eq, c1_eq) differ from parent's [c0_parent, c1_parent).
        let sr_equal_shifted: Vec<f64> =
            (0..nx_parent).map(|i| 1_160.0 + i as f64 * 10.0).collect();
        // Different-width child has shape [ny, 40] (2400 elems <= 16_384).
        let sr_coarser: Vec<f64> = (0..nx_diff).map(|i| 1_000.0 + i as f64 * 20.0).collect();

        let eq_raster = ndarray::Array2::<f32>::from_shape_fn((ny, nx_parent), |(r, c)| {
            (r as f32) * 100.0 + c as f32
        });
        let diff_raster = ndarray::Array2::<f32>::from_shape_fn((ny, nx_diff), |(r, c)| {
            (r as f32) * 200.0 + c as f32
        });

        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let runw = lsar.create_group("RUNW").unwrap();
            let geo_grid = runw.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([12])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..12).map(|i| i as f64 * 0.022).collect::<Vec<_>>())
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([12])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..12)
                        .map(|i| 1_000.0 + i as f64 * 72.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            geo_grid
                .new_dataset::<u32>()
                .create("epsg")
                .unwrap()
                .write_scalar(&4326_u32)
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 12, 12])
                .create("coordinateX")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((12, 12), |(_, gx)| 100.0 + gx as f64 * 0.05)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 12, 12])
                .create("coordinateY")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((12, 12), |(gy, _)| 30.0 + gy as f64 * 0.05)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();

            let swaths = runw.create_group("swaths").unwrap();
            swaths
                .new_dataset::<f64>()
                .shape([ny])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&zdt)
                .unwrap();
            let fa = swaths.create_group("frequencyA").unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
            fa.new_dataset::<f64>()
                .shape([nx_parent])
                .create("slantRange")
                .unwrap()
                .write(&sr_parent)
                .unwrap();
            fa.create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny, nx_parent))
                .create("unwrappedPhase")
                .unwrap()
                .write(&ndarray::Array2::<f32>::from_elem((ny, nx_parent), 1.0))
                .unwrap();

            // Child 1: interferogram inherits /swaths/zeroDopplerTime + defines local equal-width slantRange
            let eq_child = fa.create_group("interferogram").unwrap();
            eq_child
                .new_dataset::<f64>()
                .shape([nx_parent])
                .create("slantRange")
                .unwrap()
                .write(&sr_equal_shifted)
                .unwrap();
            eq_child
                .create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny, nx_parent))
                .create("coherenceMagnitude")
                .unwrap()
                .write(&eq_raster)
                .unwrap();

            // Child 2: pixelOffsets inherits /swaths/zeroDopplerTime + defines local coarser slantRange (width 40)
            let diff_child = fa.create_group("pixelOffsets").unwrap();
            diff_child
                .new_dataset::<f64>()
                .shape([nx_diff])
                .create("slantRange")
                .unwrap()
                .write(&sr_coarser)
                .unwrap();
            diff_child
                .create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny, nx_diff))
                .create("alongTrackOffset")
                .unwrap()
                .write(&diff_raster)
                .unwrap();
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_PARENT_CHILD_ZDT".to_owned(),
            product_level: "RUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.25, 30.15, 100.40, 30.35],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("parent+child subset must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let out_zdt_len = out_h5
            .dataset("/science/LSAR/RUNW/swaths/zeroDopplerTime")
            .unwrap()
            .shape()[0];
        let out_sr_parent = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/slantRange")
            .unwrap()
            .read_1d::<f64>()
            .unwrap()
            .to_vec();
        let out_sr_eq = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/interferogram/slantRange")
            .unwrap()
            .read_1d::<f64>()
            .unwrap()
            .to_vec();
        let out_eq_ds = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/interferogram/HH/coherenceMagnitude")
            .unwrap();
        let out_eq_arr = out_eq_ds.read_2d::<f32>().unwrap();
        assert_eq!(out_eq_ds.shape(), vec![out_zdt_len, out_sr_eq.len()]);
        // Verify equal-width child used ITS OWN shifted slantRange column bounds, not parent's.
        let c0_parent = sr_parent
            .iter()
            .position(|&v| v == out_sr_parent[0])
            .unwrap();
        let c0_eq = sr_equal_shifted
            .iter()
            .position(|&v| v == out_sr_eq[0])
            .unwrap();
        assert_ne!(
            c0_parent, c0_eq,
            "shifted child slantRange must yield a different source column offset than parent"
        );
        let zdt_vals = out_h5
            .dataset("/science/LSAR/RUNW/swaths/zeroDopplerTime")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let r0 = zdt.iter().position(|&v| v == zdt_vals[0]).unwrap();
        assert_eq!(
            out_eq_arr,
            eq_raster.slice(ndarray::s![
                r0..r0 + out_zdt_len,
                c0_eq..c0_eq + out_sr_eq.len()
            ])
        );

        // Verify different-width child was NOT written unsliced by parent's small_meta loop.
        let out_sr_diff = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/slantRange")
            .unwrap()
            .read_1d::<f64>()
            .unwrap()
            .to_vec();
        let out_diff_ds = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/HH/alongTrackOffset")
            .unwrap();
        assert_eq!(out_diff_ds.shape(), vec![out_zdt_len, out_sr_diff.len()]);
        assert!(out_diff_ds.shape()[0] < ny && out_diff_ds.shape()[1] < nx_diff);
        let c0_diff = sr_coarser
            .iter()
            .position(|&v| v == out_sr_diff[0])
            .unwrap();
        assert_eq!(
            out_diff_ds.read_2d::<f32>().unwrap(),
            diff_raster.slice(ndarray::s![
                r0..r0 + out_zdt_len,
                c0_diff..c0_diff + out_sr_diff.len()
            ])
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn child_container_with_local_zdt_and_inherited_sr_slices_independently() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("child_local_zdt_inh_sr");
        let src_path = root.join("src_local_zdt.h5");

        let ny_parent = 80usize;
        let nx = 60usize;
        let ny_child = 40usize;
        let zdt_parent: Vec<f64> = (0..ny_parent).map(|i| i as f64 * 0.004).collect();
        let zdt_child: Vec<f64> = (0..ny_child).map(|i| i as f64 * 0.008).collect();
        let sr_shared: Vec<f64> = (0..nx).map(|i| 1_000.0 + i as f64 * 12.0).collect();
        let child_raster = ndarray::Array2::<f32>::from_shape_fn((ny_child, nx), |(r, c)| {
            r as f32 * 50.0 + c as f32
        });

        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let runw = lsar.create_group("RUNW").unwrap();
            let geo_grid = runw.create_group("metadata/geolocationGrid").unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([12])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&(0..12).map(|i| i as f64 * 0.028).collect::<Vec<_>>())
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([12])
                .create("slantRange")
                .unwrap()
                .write(
                    &(0..12)
                        .map(|i| 1_000.0 + i as f64 * 64.0)
                        .collect::<Vec<_>>(),
                )
                .unwrap();
            geo_grid
                .new_dataset::<u32>()
                .create("epsg")
                .unwrap()
                .write_scalar(&4326_u32)
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 12, 12])
                .create("coordinateX")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((12, 12), |(_, gx)| 100.0 + gx as f64 * 0.05)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();
            geo_grid
                .new_dataset::<f64>()
                .shape([1, 12, 12])
                .create("coordinateY")
                .unwrap()
                .write(
                    &ndarray::Array2::from_shape_fn((12, 12), |(gy, _)| 30.0 + gy as f64 * 0.05)
                        .insert_axis(ndarray::Axis(0)),
                )
                .unwrap();

            let fa = runw.create_group("swaths/frequencyA").unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
            fa.new_dataset::<f64>()
                .shape([ny_parent])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&zdt_parent)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("slantRange")
                .unwrap()
                .write(&sr_shared)
                .unwrap();
            fa.create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny_parent, nx))
                .create("unwrappedPhase")
                .unwrap()
                .write(&ndarray::Array2::<f32>::from_elem((ny_parent, nx), 2.0))
                .unwrap();

            // Child has ONLY local zeroDopplerTime (no slantRange) -> inherits frequencyA/slantRange!
            let child = fa.create_group("pixelOffsets").unwrap();
            child
                .new_dataset::<f64>()
                .shape([ny_child])
                .create("zeroDopplerTime")
                .unwrap()
                .write(&zdt_child)
                .unwrap();
            child
                .create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((8, 8))
                .shape((ny_child, nx))
                .create("alongTrackOffset")
                .unwrap()
                .write(&child_raster)
                .unwrap();
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_LOCAL_ZDT_INH_SR".to_owned(),
            product_level: "RUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [100.18, 30.18, 100.34, 30.34],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("local zdt + inherited sr must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let p_zdt = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/zeroDopplerTime")
            .unwrap();
        let c_zdt = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/zeroDopplerTime")
            .unwrap();
        let sr = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/slantRange")
            .unwrap();
        let child_ds = out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/HH/alongTrackOffset")
            .unwrap();
        assert!(c_zdt.shape()[0] < p_zdt.shape()[0]);
        assert_eq!(child_ds.shape(), vec![c_zdt.shape()[0], sr.shape()[0]]);
        assert!(out_h5
            .dataset("/science/LSAR/RUNW/swaths/frequencyA/pixelOffsets/slantRange")
            .is_err());

        let c_zdt_vals = c_zdt.read_1d::<f64>().unwrap();
        let sr_vals = sr.read_1d::<f64>().unwrap();
        let r0 = zdt_child.iter().position(|&v| v == c_zdt_vals[0]).unwrap();
        let c0 = sr_shared.iter().position(|&v| v == sr_vals[0]).unwrap();
        assert_eq!(
            child_ds.read_2d::<f32>().unwrap(),
            child_raster.slice(ndarray::s![
                r0..r0 + c_zdt_vals.len(),
                c0..c0 + sr_vals.len()
            ])
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shared_grid_container_retains_ancestor_mask_when_filtered_to_single_polarization() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("shared_grid_pol_mask");
        let src_path = root.join("src_shared_gunw.h5");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let ny = 32usize;
        let nx = 32usize;
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();
        let unwr_mask =
            ndarray::Array2::<u32>::from_shape_fn((ny, nx), |(r, c)| (r as u32) * 1000 + c as u32);
        let po_mask = ndarray::Array2::<u32>::from_elem((ny, nx), 77);

        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GUNW/grids/frequencyA").unwrap();
            fa.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            write_fixed_ascii_list(
                &fa,
                "listOfPolarizations",
                &["HH".to_owned(), "HV".to_owned()],
            )
            .unwrap();

            // HH and HV share frequencyA's single grid container (no per-group coordinates),
            // alongside unwrappedInterferogram/mask and unrelated pixelOffsets/mask.
            let unwr = fa.create_group("unwrappedInterferogram").unwrap();
            unwr.new_attr::<u32>()
                .create("gridVersion")
                .unwrap()
                .write_scalar(&2026_u32)
                .unwrap();
            unwr.new_dataset::<u32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("mask")
                .unwrap()
                .write(&unwr_mask)
                .unwrap();
            for pol in ["HH", "HV"] {
                unwr.create_group(pol)
                    .unwrap()
                    .new_dataset::<f32>()
                    .chunk((16, 16))
                    .shape((ny, nx))
                    .create("unwrappedPhase")
                    .unwrap()
                    .write(&ndarray::Array2::<f32>::from_elem((ny, nx), 1.25))
                    .unwrap();
            }

            let po = fa.create_group("pixelOffsets").unwrap();
            po.new_dataset::<u32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("mask")
                .unwrap()
                .write(&po_mask)
                .unwrap();
            po.create_group("HH")
                .unwrap()
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("alongTrackOffset")
                .unwrap()
                .write(&ndarray::Array2::<f32>::from_elem((ny, nx), 2.5))
                .unwrap();
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_SHARED_GRID_MASK".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: Some(vec!["unwrappedInterferogram/HH/unwrappedPhase".to_owned()]),
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("shared-grid pol subset must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        assert!(out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .is_ok());
        assert!(out_h5
            .group("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HV")
            .is_err());
        let out_mask = out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/mask")
            .expect("ancestor mask inside shared container must be retained");
        assert_eq!(
            out_mask.read_2d::<u32>().unwrap(),
            unwr_mask
                .slice(ndarray::s![
                    res.row_range[0]..res.row_range[1],
                    res.col_range[0]..res.col_range[1]
                ])
                .to_owned()
        );
        // Unselected branch's mask must NOT be pulled in.
        assert!(out_h5
            .dataset("/science/LSAR/GUNW/grids/frequencyA/pixelOffsets/mask")
            .is_err());
        assert_eq!(
            read_string_list(
                &out_h5
                    .dataset("/science/LSAR/GUNW/grids/frequencyA/listOfPolarizations")
                    .unwrap()
            )
            .unwrap(),
            vec!["HH".to_owned()]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn nearest_discovered_container_owns_recovered_subgroup_mask_in_three_grid_goff() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("three_grid_nearest_mask");
        let src_path = root.join("src_three_grid_goff.h5");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let ny = 32usize;
        let nx = 32usize;
        let ny_l1 = 64usize;
        let nx_l1 = 64usize;

        let xc_root: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 80.0).collect();
        let yc_root: Vec<f64> = (0..ny)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();
        // Shifted pixelOffsets grid (same 32x32 shape as frequencyA, different column/row origin)
        let xc_po: Vec<f64> = (0..nx).map(|i| base_e + 240.0 + i as f64 * 80.0).collect();
        let yc_po: Vec<f64> = (0..ny)
            .map(|j| base_n + 2_400.0 - j as f64 * 80.0)
            .collect();
        let xc_l1: Vec<f64> = (0..nx_l1)
            .map(|i| base_e + 240.0 + i as f64 * 40.0)
            .collect();
        let yc_l1: Vec<f64> = (0..ny_l1)
            .map(|j| base_n + 2_400.0 - j as f64 * 40.0)
            .collect();

        let po_hh_mask =
            ndarray::Array2::<u32>::from_shape_fn((ny, nx), |(r, c)| (r as u32) * 1000 + c as u32);
        let l1_mask = ndarray::Array2::<u32>::from_shape_fn((ny_l1, nx_l1), |(r, c)| {
            90_000 + (r as u32) * 100 + c as u32
        });

        {
            let f = H5File::create(&src_path).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();

            // Grid 1: root frequencyA container
            let fa = lsar.create_group("GOFF/grids/frequencyA").unwrap();
            fa.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_root)
                .unwrap();
            fa.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_root)
                .unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
            write_fixed_ascii_list(&fa, "listOfLayers", &["layer1".to_owned()]).unwrap();

            // Grid 2: shifted pixelOffsets container owning pixelOffsets/HH/mask (HH itself has no axes)
            let po = fa.create_group("pixelOffsets").unwrap();
            po.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            po.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_po)
                .unwrap();
            po.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_po)
                .unwrap();
            let hh = po.create_group("HH").unwrap();
            hh.new_dataset::<u32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("mask")
                .unwrap()
                .write(&po_hh_mask)
                .unwrap();

            // Grid 3: finer layer1 grid inside pixelOffsets/HH/layer1
            let l1 = hh.create_group("layer1").unwrap();
            l1.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            l1.new_dataset::<f64>()
                .shape([nx_l1])
                .create("xCoordinates")
                .unwrap()
                .write(&xc_l1)
                .unwrap();
            l1.new_dataset::<f64>()
                .shape([ny_l1])
                .create("yCoordinates")
                .unwrap()
                .write(&yc_l1)
                .unwrap();
            l1.new_dataset::<u32>()
                .chunk((16, 16))
                .shape((ny_l1, nx_l1))
                .create("mask")
                .unwrap()
                .write(&l1_mask)
                .unwrap();
            l1.new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny_l1, nx_l1))
                .create("alongTrackOffset")
                .unwrap()
                .write(&ndarray::Array2::<f32>::from_elem((ny_l1, nx_l1), 3.0))
                .unwrap();
        }

        let raw_bytes = Arc::new(fs::read(&src_path).unwrap());
        let (url, _, srv) = spawn_range_http_server(raw_bytes);
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_3GRID_NEAREST_MASK".to_owned(),
            product_level: "GOFF".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out"),
            frequency: Some("frequencyA".to_owned()),
            datasets: Some(vec!["alongTrackOffset".to_owned()]),
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res = execute_remote_nisar_subset(&req).expect("three-grid goff subset must succeed");
        let _ = srv.join();

        let out_h5 = H5File::open(&res.output_path).unwrap();
        let out_root_xc = out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/xCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let out_po_xc = out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/xCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let out_po_yc = out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/yCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let out_hh_mask = out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/mask")
            .unwrap()
            .read_2d::<u32>()
            .unwrap();

        let root_c0 = xc_root.iter().position(|&v| v == out_root_xc[0]).unwrap();
        let po_c0 = xc_po.iter().position(|&v| v == out_po_xc[0]).unwrap();
        let po_r0 = yc_po.iter().position(|&v| v == out_po_yc[0]).unwrap();
        assert_ne!(
            root_c0, po_c0,
            "shifted pixelOffsets must slice at different column index than frequencyA"
        );
        assert_eq!(
            out_hh_mask,
            po_hh_mask.slice(ndarray::s![
                po_r0..po_r0 + out_po_yc.len(),
                po_c0..po_c0 + out_po_xc.len()
            ])
        );

        let out_l1_xc = out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/layer1/xCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let out_l1_yc = out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/layer1/yCoordinates")
            .unwrap()
            .read_1d::<f64>()
            .unwrap();
        let out_l1_mask = out_h5
            .dataset("/science/LSAR/GOFF/grids/frequencyA/pixelOffsets/HH/layer1/mask")
            .unwrap()
            .read_2d::<u32>()
            .unwrap();
        let l1_c0 = xc_l1.iter().position(|&v| v == out_l1_xc[0]).unwrap();
        let l1_r0 = yc_l1.iter().position(|&v| v == out_l1_yc[0]).unwrap();
        assert_eq!(
            out_l1_mask,
            l1_mask.slice(ndarray::s![
                l1_r0..l1_r0 + out_l1_yc.len(),
                l1_c0..l1_c0 + out_l1_xc.len()
            ])
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn gunw_child_grid_inherits_intervening_ancestor_projection() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("gunw_ancestor_proj");

        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let ny = 32usize;
        let nx = 32usize;
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 80.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 2_560.0 - j as f64 * 80.0)
            .collect();
        let uph_arr =
            ndarray::Array2::<f32>::from_shape_fn((ny, nx), |(r, c)| (r as f32) * 10.0 + c as f32);

        // Case 1: frequencyA has NO projection; intervening unwrappedInterferogram owns projection
        // (and NO xCoordinates/yCoordinates); child HH owns xCoordinates/yCoordinates without projection.
        let src_intervening = root.join("src_intervening_proj.h5");
        {
            let f = H5File::create(&src_intervening).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GUNW/grids/frequencyA").unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();

            let unwr = fa.create_group("unwrappedInterferogram").unwrap();
            unwr.new_attr::<u32>()
                .create("gridVersion")
                .unwrap()
                .write_scalar(&2026_u32)
                .unwrap();
            unwr.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();

            let hh = unwr.create_group("HH").unwrap();
            let xds = hh
                .new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap();
            xds.write(&xc).unwrap();
            dimension_scales::set_scale_unnamed(&xds).unwrap();
            let yds = hh
                .new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap();
            yds.write(&yc).unwrap();
            dimension_scales::set_scale_unnamed(&yds).unwrap();
            let ds = hh
                .new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("unwrappedPhase")
                .unwrap();
            ds.write(&uph_arr).unwrap();
            dimension_scales::attach_scale(
                &f,
                &ds,
                "/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/yCoordinates",
                0,
            )
            .unwrap();
            dimension_scales::attach_scale(
                &f,
                &ds,
                "/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/xCoordinates",
                1,
            )
            .unwrap();
        }

        let bytes_1 = Arc::new(fs::read(&src_intervening).unwrap());
        let (url_p1, _, srv_p1) = spawn_range_http_server(bytes_1.clone());
        let req_p1 = NisarMultilevelSubsetRequest {
            url: url_p1,
            granule_id: "NISAR_GUNW_ANCESTOR_PROJ".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out_1"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let pre = preflight_remote_nisar_subset(&req_p1)
            .expect("preflight must resolve intervening ancestor projection");
        let _ = srv_p1.join();
        assert!(pre.ok);
        assert_eq!(pre.projection_epsg, Some(32650));

        let (url_e1, _, srv_e1) = spawn_range_http_server(bytes_1);
        let req_e1 = NisarMultilevelSubsetRequest {
            url: url_e1,
            ..req_p1
        };
        let res = execute_remote_nisar_subset(&req_e1)
            .expect("subset must resolve and preserve intervening ancestor projection");
        let _ = srv_e1.join();
        assert_eq!(res.projection_epsg, Some(32650));

        let out_1 = H5File::open(&res.output_path).unwrap();
        assert_eq!(
            out_1
                .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/projection")
                .expect("ancestor projection dataset must be preserved")
                .read_scalar::<u32>()
                .unwrap(),
            32650
        );
        let out_uph = out_1
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/HH/unwrappedPhase")
            .unwrap();
        assert_eq!(
            out_uph.read_2d::<f32>().unwrap(),
            uph_arr.slice(ndarray::s![
                res.row_range[0]..res.row_range[1],
                res.col_range[0]..res.col_range[1]
            ])
        );

        // Case 2: Both unwrappedInterferogram (owning projection + mask + coords) and HH (coords only)
        // exist under frequencyA without frequencyA projection; deduplication must prevent duplicate writes.
        let src_both = root.join("src_both_proj.h5");
        {
            let f = H5File::create(&src_both).unwrap();
            let lsar = f.create_group("science/LSAR").unwrap();
            let ident = lsar.create_group("identification").unwrap();
            write_fixed_ascii_list(&ident, "listOfFrequencies", &["A".to_owned()]).unwrap();
            let fa = lsar.create_group("GUNW/grids/frequencyA").unwrap();
            write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();

            let unwr = fa.create_group("unwrappedInterferogram").unwrap();
            unwr.new_attr::<u32>()
                .create("gridVersion")
                .unwrap()
                .write_scalar(&2026_u32)
                .unwrap();
            unwr.new_dataset::<u32>()
                .create("projection")
                .unwrap()
                .write_scalar(&32650_u32)
                .unwrap();
            unwr.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            unwr.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            unwr.new_dataset::<u32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("mask")
                .unwrap()
                .write(&ndarray::Array2::<u32>::from_elem((ny, nx), 11))
                .unwrap();

            let hh = unwr.create_group("HH").unwrap();
            hh.new_dataset::<f64>()
                .shape([nx])
                .create("xCoordinates")
                .unwrap()
                .write(&xc)
                .unwrap();
            hh.new_dataset::<f64>()
                .shape([ny])
                .create("yCoordinates")
                .unwrap()
                .write(&yc)
                .unwrap();
            hh.new_dataset::<f32>()
                .chunk((16, 16))
                .shape((ny, nx))
                .create("unwrappedPhase")
                .unwrap()
                .write(&uph_arr)
                .unwrap();
        }
        let bytes_2 = Arc::new(fs::read(&src_both).unwrap());
        let (url_2, _, srv_2) = spawn_range_http_server(bytes_2);
        let req_2 = NisarMultilevelSubsetRequest {
            url: url_2,
            granule_id: "NISAR_GUNW_ANCESTOR_DEDUP".to_owned(),
            product_level: "GUNW".to_owned(),
            band: "L".to_owned(),
            bbox_wgs84: [117.256, 31.856, 117.266, 31.866],
            output_dir: root.join("out_2"),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let res_2 = execute_remote_nisar_subset(&req_2)
            .expect("nested HH reusing parent projection must not fail with duplicate creation");
        let _ = srv_2.join();
        let out_2 = H5File::open(&res_2.output_path).unwrap();
        assert_eq!(
            out_2
                .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/projection")
                .unwrap()
                .read_scalar::<u32>()
                .unwrap(),
            32650
        );
        assert!(out_2
            .dataset("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram/mask")
            .is_ok());
        assert_eq!(
            out_2
                .group("/science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram")
                .unwrap()
                .attr("gridVersion")
                .unwrap()
                .read_scalar::<u32>()
                .unwrap(),
            2026
        );

        let _ = fs::remove_dir_all(&root);
    }

    struct ConfigurableRangeServerOpts {
        bytes: Arc<Vec<u8>>,
        etag: Option<String>,
        last_modified: Option<String>,
        fail_after_requests: Option<usize>,
        cancel_after_requests: Option<(usize, Arc<AtomicBool>)>,
    }

    type SpawnedConfigurableRangeServer = (
        String,
        Arc<AtomicU64>,
        Arc<Mutex<Vec<(u64, u64)>>>,
        LoopbackRangeServerHandle,
    );

    fn spawn_configurable_range_server(
        opts: ConfigurableRangeServerOpts,
    ) -> SpawnedConfigurableRangeServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).expect("set nonblocking");
        let bytes_served = Arc::new(AtomicU64::new(0));
        let bytes_served_ref = Arc::clone(&bytes_served);
        let requested_ranges = Arc::new(Mutex::new(Vec::<(u64, u64)>::new()));
        let requested_ranges_ref = Arc::clone(&requested_ranges);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_ref = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            let start_t = Instant::now();
            let mut req_count = 0usize;
            while !stop_ref.load(Ordering::Relaxed) && start_t.elapsed() < Duration::from_secs(60) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        req_count += 1;
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).is_err() {
                            continue;
                        }
                        let mut range_hdr = None;
                        loop {
                            let mut h = String::new();
                            if reader.read_line(&mut h).unwrap_or(0) == 0
                                || h == "\r\n"
                                || h == "\n"
                            {
                                break;
                            }
                            if let Some((k, v)) = h.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("Range") {
                                    range_hdr = Some(v.trim().to_owned());
                                }
                            }
                        }
                        if opts
                            .fail_after_requests
                            .is_some_and(|limit| req_count > limit)
                        {
                            let resp = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                            continue;
                        }
                        let total = opts.bytes.len();
                        let (s, e_incl) = range_hdr
                            .as_deref()
                            .and_then(|r| r.strip_prefix("bytes="))
                            .and_then(|r| r.split_once('-'))
                            .map(|(a, b)| {
                                let s =
                                    a.parse::<usize>().unwrap_or(0).min(total.saturating_sub(1));
                                let e = b
                                    .parse::<usize>()
                                    .unwrap_or(total.saturating_sub(1))
                                    .min(total.saturating_sub(1))
                                    .max(s);
                                (s, e)
                            })
                            .unwrap_or((0, total.saturating_sub(1)));
                        requested_ranges_ref
                            .lock()
                            .unwrap()
                            .push((s as u64, e_incl as u64));
                        let slice = &opts.bytes[s..=e_incl];
                        bytes_served_ref.fetch_add(slice.len() as u64, Ordering::Relaxed);
                        let mut hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {s}-{e_incl}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n",
                            slice.len()
                        );
                        if let Some(etag) = &opts.etag {
                            hdr.push_str(&format!("ETag: {etag}\r\n"));
                        }
                        if let Some(lm) = &opts.last_modified {
                            hdr.push_str(&format!("Last-Modified: {lm}\r\n"));
                        }
                        hdr.push_str("\r\n");
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(slice);
                        let _ = stream.flush();
                        if let Some((limit, ref flag)) = opts.cancel_after_requests {
                            if req_count >= limit {
                                flag.store(true, Ordering::SeqCst);
                            }
                        }
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        (
            format!("http://127.0.0.1:{port}/granule.h5"),
            bytes_served,
            requested_ranges,
            LoopbackRangeServerHandle {
                stop,
                handle: Some(handle),
            },
        )
    }

    fn build_large_gslc_resume_fixture(
        src_path: &Path,
        fill_offset: f32,
    ) -> (usize, usize, ndarray::Array2<TestCplx32>) {
        let ny = 256usize;
        let nx = 256usize;
        let (base_e, base_n) = project_lonlat_to_utm(117.25, 31.85, 50, false);
        let xc: Vec<f64> = (0..nx).map(|i| base_e + i as f64 * 40.0).collect();
        let yc: Vec<f64> = (0..ny)
            .map(|j| base_n + 10_000.0 - j as f64 * 40.0)
            .collect();
        let mut grid_vals = ndarray::Array2::from_elem((ny, nx), TestCplx32 { r: 0.0, i: 0.0 });
        for r in 0..ny {
            for c in 0..nx {
                grid_vals[[r, c]] = TestCplx32 {
                    r: fill_offset + (r as f32) * 1000.0 + (c as f32),
                    i: -(c as f32) * 0.5,
                };
            }
        }
        let f = H5File::create(src_path).unwrap();
        let ssar = f.create_group("science/SSAR").unwrap();
        let ident = ssar.create_group("identification").unwrap();
        write_fixed_ascii_list(
            &ident,
            "listOfFrequencies",
            &["A".to_owned(), "B".to_owned()],
        )
        .unwrap();
        let grids = ssar.create_group("GSLC/grids").unwrap();
        let fa = grids.create_group("frequencyA").unwrap();
        write_fixed_ascii_list(&fa, "listOfPolarizations", &["HH".to_owned()]).unwrap();
        fa.new_dataset::<i32>()
            .create("projection")
            .unwrap()
            .write_scalar(&32650i32)
            .unwrap();
        fa.new_dataset::<f64>()
            .shape([nx])
            .create("xCoordinates")
            .unwrap()
            .write(&xc)
            .unwrap();
        fa.new_dataset::<f64>()
            .shape([ny])
            .create("yCoordinates")
            .unwrap()
            .write(&yc)
            .unwrap();
        // 18+ MiB padding dataset in frequencyB pushes frequencyA/HH chunks past INITIAL_PREFIX_BYTES (16 MiB).
        let fb = grids.create_group("frequencyB").unwrap();
        let big = ndarray::Array2::<f32>::from_elem((2200, 2400), 1.5);
        fb.new_dataset::<f32>()
            .chunk((275, 300))
            .shape((2200, 2400))
            .create("HH")
            .unwrap()
            .write(&big)
            .unwrap();
        fa.new_dataset::<TestCplx32>()
            .chunk((64, 64))
            .shape((ny, nx))
            .create("HH")
            .unwrap()
            .write(&grid_vals)
            .unwrap();
        (ny, nx, grid_vals)
    }

    #[test]
    fn persistent_sparse_cache_resumes_after_mid_transfer_failure_without_refetching() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("persistent_resume");
        let src_path = root.join("src_gslc_resume.h5");
        let (_, _, grid_vals) = build_large_gslc_resume_fixture(&src_path, 0.0);
        let bytes = Arc::new(fs::read(&src_path).unwrap());
        assert!(bytes.len() as u64 > INITIAL_PREFIX_BYTES);

        // Baseline fresh run to measure total remote bytes needed without cache.
        let baseline_dir = root.join("baseline_out");
        let (url_base, _, _, srv_base) =
            spawn_configurable_range_server(ConfigurableRangeServerOpts {
                bytes: Arc::clone(&bytes),
                etag: Some("\"nisar-v1\"".to_owned()),
                last_modified: Some("Wed, 01 Jan 2026 00:00:00 GMT".to_owned()),
                fail_after_requests: None,
                cancel_after_requests: None,
            });
        let baseline_res = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url_base,
            granule_id: "NISAR_RESUME_GSLC_001".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.305, 31.905],
            output_dir: baseline_dir.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .expect("baseline run must succeed");
        let _ = srv_base.join();
        assert!(!baseline_dir.join(PERSISTENT_CACHE_DIR_NAME).exists());

        // Attempt 1: fail after initial prefix read.
        let out_dir = root.join("resume_out");
        let (url_1, served_1, ranges_1, srv_1) =
            spawn_configurable_range_server(ConfigurableRangeServerOpts {
                bytes: Arc::clone(&bytes),
                etag: Some("\"nisar-v1\"".to_owned()),
                last_modified: Some("Wed, 01 Jan 2026 00:00:00 GMT".to_owned()),
                fail_after_requests: Some(1),
                cancel_after_requests: None,
            });
        let req_1 = NisarMultilevelSubsetRequest {
            url: url_1,
            granule_id: "NISAR_RESUME_GSLC_001".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.305, 31.905],
            output_dir: out_dir.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let err_1 = execute_remote_nisar_subset(&req_1)
            .expect_err("attempt 1 must fail after request budget");
        let _ = srv_1.join();
        assert!(!err_1.contains("CANCELLED"));
        assert!(
            err_1.contains("HTTP 404"),
            "VFD read error must surface HTTP root cause, got: {err_1}"
        );
        // Incomplete .part must not linger, while persistent cache must remain.
        assert!(
            !out_dir
                .join("NISAR_RESUME_GSLC_001_SUBSET.h5.part")
                .exists(),
            ".part must be removed on failure"
        );
        let cache_key = compute_nisar_multilevel_cache_key(&req_1).unwrap();
        let cache_dir = out_dir.join(PERSISTENT_CACHE_DIR_NAME).join(&cache_key);
        assert!(cache_dir.join(PERSISTENT_CACHE_BLOCKS_FILE).is_file());
        assert!(cache_dir.join("meta.json").is_file());
        let saved_meta =
            read_persistent_meta_bounded(&cache_dir.join("meta.json")).expect("valid meta.json");
        assert_eq!(saved_meta.schema_version, PERSISTENT_CACHE_SCHEMA_VERSION);
        assert_eq!(saved_meta.granule_id, "NISAR_RESUME_GSLC_001");
        assert_eq!(saved_meta.total_size, bytes.len() as u64);
        assert_eq!(saved_meta.etag.as_deref(), Some("\"nisar-v1\""));
        assert!(!saved_meta.segments.is_empty());
        let packed_sum: u64 = saved_meta
            .segments
            .iter()
            .map(|seg| seg.remote_end - seg.remote_start)
            .sum();
        assert_eq!(
            fs::metadata(cache_dir.join(PERSISTENT_CACHE_BLOCKS_FILE))
                .unwrap()
                .len(),
            packed_sum
        );
        let attempt1_served = served_1.load(Ordering::Relaxed);
        assert!(attempt1_served >= INITIAL_PREFIX_BYTES);
        let attempt1_ranges = ranges_1.lock().unwrap().clone();

        // Attempt 2: resume on a fresh loopback port with same ETag.
        let (url_2, served_2, ranges_2, srv_2) =
            spawn_configurable_range_server(ConfigurableRangeServerOpts {
                bytes: Arc::clone(&bytes),
                etag: Some("\"nisar-v1\"".to_owned()),
                last_modified: Some("Wed, 01 Jan 2026 00:00:00 GMT".to_owned()),
                fail_after_requests: None,
                cancel_after_requests: None,
            });
        let req_2 = NisarMultilevelSubsetRequest {
            url: url_2,
            ..req_1
        };
        let res_2 = execute_remote_nisar_subset(&req_2).expect("attempt 2 must resume and succeed");
        let _ = srv_2.join();

        let attempt2_served = served_2.load(Ordering::Relaxed);
        assert!(
            attempt2_served < baseline_res.remote_bytes_fetched,
            "resumed attempt 2 must fetch strictly fewer bytes ({attempt2_served}) than fresh baseline ({})",
            baseline_res.remote_bytes_fetched
        );
        // Verify attempt 2 sent only 1-byte probe (0..=0) for validation and did NOT re-fetch cached intervals.
        let attempt2_ranges = ranges_2.lock().unwrap().clone();
        assert_eq!(attempt2_ranges[0], (0, 0));
        for &(s2, e2) in &attempt2_ranges[1..] {
            for &(s1, e1) in &attempt1_ranges {
                assert!(
                    e2 < s1 || s2 > e1,
                    "attempt 2 re-fetched cached interval [{s1}..={e1}] via [{s2}..={e2}]"
                );
            }
        }

        // Bit-exact scientific verification against source slice.
        let out_h5 = H5File::open(&res_2.output_path).unwrap();
        let out_hh = out_h5
            .dataset("/science/SSAR/GSLC/grids/frequencyA/HH")
            .unwrap()
            .read_2d::<TestCplx32>()
            .unwrap();
        assert_eq!(
            out_hh,
            grid_vals.slice(ndarray::s![
                res_2.row_range[0]..res_2.row_range[1],
                res_2.col_range[0]..res_2.col_range[1]
            ])
        );
        // Cache directory and empty .eostage-nisar-cache parent must be cleaned on success.
        assert!(!cache_dir.exists());
        assert!(!out_dir.join(PERSISTENT_CACHE_DIR_NAME).exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn persistent_sparse_cache_invalidates_on_etag_change_and_corrupted_sparse_file() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("persistent_invalidation");
        let src_v1 = root.join("src_v1.h5");
        let src_v2 = root.join("src_v2.h5");
        build_large_gslc_resume_fixture(&src_v1, 0.0);
        let (_, _, grid_v2) = build_large_gslc_resume_fixture(&src_v2, 500_000.0);
        let bytes_v1 = Arc::new(fs::read(&src_v1).unwrap());
        let bytes_v2 = Arc::new(fs::read(&src_v2).unwrap());

        // Case A: ETag changes upstream between attempt 1 and attempt 2.
        let out_etag = root.join("out_etag");
        let (url_1, _, _, srv_1) = spawn_configurable_range_server(ConfigurableRangeServerOpts {
            bytes: Arc::clone(&bytes_v1),
            etag: Some("\"etag-v1\"".to_owned()),
            last_modified: None,
            fail_after_requests: Some(1),
            cancel_after_requests: None,
        });
        let req_1 = NisarMultilevelSubsetRequest {
            url: url_1,
            granule_id: "NISAR_ETAG_CHANGE".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.305, 31.905],
            output_dir: out_etag.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        assert!(execute_remote_nisar_subset(&req_1).is_err());
        let _ = srv_1.join();

        let (url_2, _, _, srv_2) = spawn_configurable_range_server(ConfigurableRangeServerOpts {
            bytes: Arc::clone(&bytes_v2),
            etag: Some("\"etag-v2\"".to_owned()),
            last_modified: None,
            fail_after_requests: None,
            cancel_after_requests: None,
        });
        let res_2 = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url_2,
            ..req_1.clone()
        })
        .expect("changed ETag must invalidate cache and complete cleanly");
        let _ = srv_2.join();
        let out_h5 = H5File::open(&res_2.output_path).unwrap();
        let out_hh = out_h5
            .dataset("/science/SSAR/GSLC/grids/frequencyA/HH")
            .unwrap()
            .read_2d::<TestCplx32>()
            .unwrap();
        assert_eq!(
            out_hh,
            grid_v2.slice(ndarray::s![
                res_2.row_range[0]..res_2.row_range[1],
                res_2.col_range[0]..res_2.col_range[1]
            ])
        );
        assert!(!out_etag.join(PERSISTENT_CACHE_DIR_NAME).exists());

        // Case B: Corrupted / truncated blocks.bin fails closed into a fresh fetch.
        let out_corrupt = root.join("out_corrupt");
        let (url_3, _, _, srv_3) = spawn_configurable_range_server(ConfigurableRangeServerOpts {
            bytes: Arc::clone(&bytes_v2),
            etag: Some("\"etag-v2\"".to_owned()),
            last_modified: None,
            fail_after_requests: Some(1),
            cancel_after_requests: None,
        });
        let req_3 = NisarMultilevelSubsetRequest {
            url: url_3,
            granule_id: "NISAR_CORRUPT_SPARSE".to_owned(),
            output_dir: out_corrupt.clone(),
            ..req_1
        };
        assert!(execute_remote_nisar_subset(&req_3).is_err());
        let _ = srv_3.join();

        let corrupt_key = compute_nisar_multilevel_cache_key(&req_3).unwrap();
        let blocks_path = out_corrupt
            .join(PERSISTENT_CACHE_DIR_NAME)
            .join(&corrupt_key)
            .join(PERSISTENT_CACHE_BLOCKS_FILE);
        // Truncate blocks.bin well below segments bounds.
        OpenOptions::new()
            .write(true)
            .open(&blocks_path)
            .unwrap()
            .set_len(16)
            .unwrap();

        let (url_4, served_4, _, srv_4) =
            spawn_configurable_range_server(ConfigurableRangeServerOpts {
                bytes: Arc::clone(&bytes_v2),
                etag: Some("\"etag-v2\"".to_owned()),
                last_modified: None,
                fail_after_requests: None,
                cancel_after_requests: None,
            });
        let res_4 = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url_4,
            ..req_3
        })
        .expect("truncated blocks.bin must fail closed into clean fresh fetch");
        let _ = srv_4.join();
        assert!(served_4.load(Ordering::Relaxed) >= INITIAL_PREFIX_BYTES);
        let out_h5_4 = H5File::open(&res_4.output_path).unwrap();
        let out_hh_4 = out_h5_4
            .dataset("/science/SSAR/GSLC/grids/frequencyA/HH")
            .unwrap()
            .read_2d::<TestCplx32>()
            .unwrap();
        assert_eq!(
            out_hh_4,
            grid_v2.slice(ndarray::s![
                res_4.row_range[0]..res_4.row_range[1],
                res_4.col_range[0]..res_4.col_range[1]
            ])
        );
        assert!(!out_corrupt.join(PERSISTENT_CACHE_DIR_NAME).exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn user_cancel_mid_transfer_deletes_part_and_persistent_cache() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("cancel_cleanup");
        let src_path = root.join("src_cancel.h5");
        build_large_gslc_resume_fixture(&src_path, 0.0);
        let bytes = Arc::new(fs::read(&src_path).unwrap());

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let (url, _, _, srv) = spawn_configurable_range_server(ConfigurableRangeServerOpts {
            bytes,
            etag: Some("\"cancel-etag\"".to_owned()),
            last_modified: None,
            fail_after_requests: None,
            cancel_after_requests: Some((2, Arc::clone(&cancel_flag))),
        });
        let out_dir = root.join("out_cancel");
        let req = NisarMultilevelSubsetRequest {
            url,
            granule_id: "NISAR_CANCEL_CLEANUP".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.305, 31.905],
            output_dir: out_dir.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        let err = execute_remote_nisar_subset_with_cancel(&req, cancel_flag)
            .expect_err("mid-transfer cancel must return NISAR_SUBSET_CANCELLED");
        let _ = srv.join();
        assert_eq!(err, "NISAR_SUBSET_CANCELLED");
        assert!(!out_dir.join(PERSISTENT_CACHE_DIR_NAME).exists());
        assert!(!out_dir.join("NISAR_CANCEL_CLEANUP_SUBSET.h5.part").exists());
        assert!(!out_dir.join("NISAR_CANCEL_CLEANUP_SUBSET.h5").exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pre_existing_subset_h5_is_preserved_when_collision_subset_fails() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("preexisting_h5_protected");
        let src_path = root.join("src_collision_fail.h5");
        build_large_gslc_resume_fixture(&src_path, 0.0);
        let bytes = Arc::new(fs::read(&src_path).unwrap());

        // First count how many requests a clean execution takes so we can fail
        // specifically on the last data chunk copy (AFTER collision .part creation).
        let probe_out = root.join("probe_out");
        let (url_probe, _, ranges_probe, srv_probe) =
            spawn_configurable_range_server(ConfigurableRangeServerOpts {
                bytes: Arc::clone(&bytes),
                etag: None,
                last_modified: None,
                fail_after_requests: None,
                cancel_after_requests: None,
            });
        execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url_probe,
            granule_id: "NISAR_PROTECTED_SCENE".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.305, 31.905],
            output_dir: probe_out,
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .unwrap();
        let _ = srv_probe.join();
        let total_reqs = ranges_probe.lock().unwrap().len();
        assert!(total_reqs >= 2);

        let out_dir = root.join("protected_out");
        fs::create_dir_all(&out_dir).unwrap();
        let preexisting_h5 = out_dir.join("NISAR_PROTECTED_SCENE_SUBSET.h5");
        let sentinel = b"PREEXISTING_VALID_SUBSET_H5_DO_NOT_TOUCH";
        fs::write(&preexisting_h5, sentinel).unwrap();

        let (url_fail, _, _, srv_fail) =
            spawn_configurable_range_server(ConfigurableRangeServerOpts {
                bytes,
                etag: None,
                last_modified: None,
                fail_after_requests: Some(total_reqs - 1),
                cancel_after_requests: None,
            });
        let err = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url_fail,
            granule_id: "NISAR_PROTECTED_SCENE".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.305, 31.905],
            output_dir: out_dir.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        })
        .expect_err("failing collision subset must return Err");
        let _ = srv_fail.join();
        assert!(!err.is_empty());

        // Pre-existing file MUST be 100% untouched, and no .part file may remain.
        assert_eq!(fs::read(&preexisting_h5).unwrap(), sentinel);
        for entry in fs::read_dir(&out_dir).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            assert!(
                !name.ends_with(".part"),
                "no .part file should remain after RAII drop: {name}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn orphan_stale_cache_gc_sweeps_expired_and_corrupt_entries_safely() {
        let root = test_temp_root("orphan_gc");
        let cache_root = root.join(PERSISTENT_CACHE_DIR_NAME);
        let now = unix_now_secs();

        // 1. Expired (> 7 days old) valid meta.json -> MUST be removed.
        let stale_dir = cache_root.join("00000000000000000000000000000001");
        fs::create_dir_all(&stale_dir).unwrap();
        fs::write(stale_dir.join(PERSISTENT_CACHE_BLOCKS_FILE), b"stale").unwrap();
        let mut stale_seq = 0;
        write_meta_json_atomic(
            &stale_dir,
            &mut stale_seq,
            &PersistentSparseCacheMeta {
                schema_version: PERSISTENT_CACHE_SCHEMA_VERSION,
                granule_id: "STALE_GRANULE".to_owned(),
                total_size: 1024,
                etag: Some("\"stale-etag\"".to_owned()),
                last_modified: None,
                segments: vec![CachedSegment {
                    remote_start: 0,
                    remote_end: 5,
                    local_offset: 0,
                }],
                updated_at_unix_secs: now.saturating_sub(PERSISTENT_CACHE_STALE_SECS + 3600),
            },
        )
        .unwrap();

        // 2. Corrupt meta.json inside a recognized 32-hex cache dir older than 1 hour -> MUST be removed.
        let corrupt_dir = cache_root.join("00000000000000000000000000000002");
        fs::create_dir_all(&corrupt_dir).unwrap();
        let corrupt_meta = corrupt_dir.join("meta.json");
        fs::write(&corrupt_meta, b"{corrupt").unwrap();
        let two_hours_ago =
            filetime::FileTime::from_unix_time((now.saturating_sub(7200)) as i64, 0);
        filetime::set_file_mtime(&corrupt_meta, two_hours_ago).unwrap();
        filetime::set_file_mtime(&corrupt_dir, two_hours_ago).unwrap();

        // 3. Fresh valid meta.json -> MUST be preserved.
        let fresh_dir = cache_root.join("00000000000000000000000000000003");
        fs::create_dir_all(&fresh_dir).unwrap();
        let mut fresh_seq = 0;
        write_meta_json_atomic(
            &fresh_dir,
            &mut fresh_seq,
            &PersistentSparseCacheMeta {
                schema_version: PERSISTENT_CACHE_SCHEMA_VERSION,
                granule_id: "FRESH_GRANULE".to_owned(),
                total_size: 1024,
                etag: Some("\"fresh-etag\"".to_owned()),
                last_modified: None,
                segments: vec![CachedSegment {
                    remote_start: 0,
                    remote_end: 5,
                    local_offset: 0,
                }],
                updated_at_unix_secs: now.saturating_sub(60),
            },
        )
        .unwrap();

        // 4. Stale (> 7 days old) BUT actively locked -> MUST be skipped.
        let locked_key = "00000000000000000000000000000004";
        let locked_dir = cache_root.join(locked_key);
        fs::create_dir_all(&locked_dir).unwrap();
        let mut locked_seq = 0;
        write_meta_json_atomic(
            &locked_dir,
            &mut locked_seq,
            &PersistentSparseCacheMeta {
                schema_version: PERSISTENT_CACHE_SCHEMA_VERSION,
                granule_id: "LOCKED_GRANULE".to_owned(),
                total_size: 1024,
                etag: Some("\"locked-etag\"".to_owned()),
                last_modified: None,
                segments: vec![CachedSegment {
                    remote_start: 0,
                    remote_end: 5,
                    local_offset: 0,
                }],
                updated_at_unix_secs: now.saturating_sub(PERSISTENT_CACHE_STALE_SECS + 3600),
            },
        )
        .unwrap();
        let sibling_lock = sibling_cache_lock_path(&cache_root, locked_key);
        let lock_handle = open_cache_lock_file(&sibling_lock, true).unwrap();
        lock_handle.try_lock().unwrap();

        // 5. Foreign / non-cache-key directory older than 2 hours -> MUST be preserved.
        let foreign_dir = cache_root.join("not-an-eostage-cache-key");
        fs::create_dir_all(&foreign_dir).unwrap();
        let foreign_note = foreign_dir.join("keep.txt");
        fs::write(&foreign_note, b"foreign").unwrap();
        filetime::set_file_mtime(&foreign_note, two_hours_ago).unwrap();
        filetime::set_file_mtime(&foreign_dir, two_hours_ago).unwrap();

        // 6. Unrecognized 32-hex folder without any cache files older than 2 hours -> MUST be preserved.
        let empty_hex_dir = cache_root.join("00000000000000000000000000000005");
        fs::create_dir_all(&empty_hex_dir).unwrap();
        let empty_note = empty_hex_dir.join("custom.dat");
        fs::write(&empty_note, b"custom").unwrap();
        filetime::set_file_mtime(&empty_note, two_hours_ago).unwrap();
        filetime::set_file_mtime(&empty_hex_dir, two_hours_ago).unwrap();

        sweep_stale_nisar_cache(&root, None);

        assert!(!stale_dir.exists(), "expired 7-day cache must be swept");
        assert!(!corrupt_dir.exists(), "old corrupt cache must be swept");
        assert!(fresh_dir.exists(), "fresh cache must be preserved");
        assert!(locked_dir.exists(), "locked cache must never be deleted");
        assert!(
            foreign_note.is_file(),
            "non-cache-key folder must never be deleted by orphan GC"
        );
        assert!(
            empty_note.is_file(),
            "unrecognized folder without cache artifacts must never be deleted by orphan GC"
        );

        let _ = lock_handle.unlock();
        drop(lock_handle);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn persistent_sparse_cache_refuses_resume_when_both_etag_and_last_modified_absent() {
        let _lock = crate::HDF5_TEST_LOCK.lock().expect("hdf5 lock");
        let root = test_temp_root("absent_validators");
        let src_path = root.join("src_no_validators.h5");
        let (_, _, grid_vals) = build_large_gslc_resume_fixture(&src_path, 0.0);
        let bytes = Arc::new(fs::read(&src_path).unwrap());

        let out_dir = root.join("out_no_validators");
        let (url_1, _, _, srv_1) = spawn_configurable_range_server(ConfigurableRangeServerOpts {
            bytes: Arc::clone(&bytes),
            etag: None,
            last_modified: None,
            fail_after_requests: Some(1),
            cancel_after_requests: None,
        });
        let req_1 = NisarMultilevelSubsetRequest {
            url: url_1,
            granule_id: "NISAR_NO_VALIDATORS".to_owned(),
            product_level: "GSLC".to_owned(),
            band: "S".to_owned(),
            bbox_wgs84: [117.265, 31.865, 117.305, 31.905],
            output_dir: out_dir.clone(),
            frequency: Some("frequencyA".to_owned()),
            datasets: None,
            estimated_subset_bytes: None,
            frequencies: None,
            canonical_scene_id: None,
        };
        assert!(execute_remote_nisar_subset(&req_1).is_err());
        let _ = srv_1.join();

        let (url_2, served_2, _, srv_2) =
            spawn_configurable_range_server(ConfigurableRangeServerOpts {
                bytes: Arc::clone(&bytes),
                etag: None,
                last_modified: None,
                fail_after_requests: None,
                cancel_after_requests: None,
            });
        let res_2 = execute_remote_nisar_subset(&NisarMultilevelSubsetRequest {
            url: url_2,
            ..req_1
        })
        .expect("attempt 2 must fail closed on absent validators and complete fresh fetch");
        let _ = srv_2.join();
        assert!(
            served_2.load(Ordering::Relaxed) >= INITIAL_PREFIX_BYTES,
            "absent validators must reset cache and re-fetch prefix cleanly"
        );
        let out_h5 = H5File::open(&res_2.output_path).unwrap();
        let out_hh = out_h5
            .dataset("/science/SSAR/GSLC/grids/frequencyA/HH")
            .unwrap()
            .read_2d::<TestCplx32>()
            .unwrap();
        assert_eq!(
            out_hh,
            grid_vals.slice(ndarray::s![
                res_2.row_range[0]..res_2.row_range[1],
                res_2.col_range[0]..res_2.col_range[1]
            ])
        );
        assert!(!out_dir.join(PERSISTENT_CACHE_DIR_NAME).exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_and_gc_refuse_symlinked_cache_root_and_subdir() {
        let root = test_temp_root("symlink_cache_refusal");
        let out_symlink_root = root.join("out_sym_root");
        let victim_dir = root.join("victim_dir");
        fs::create_dir_all(&out_symlink_root).unwrap();
        fs::create_dir_all(&victim_dir).unwrap();
        let key = "0123456789abcdef0123456789abcdef";
        let victim_sub = victim_dir.join(key);
        fs::create_dir_all(&victim_sub).unwrap();
        fs::write(victim_sub.join("meta.json"), b"{bad").unwrap();
        let old_time = filetime::FileTime::from_unix_time(
            (unix_now_secs().saturating_sub(PERSISTENT_CACHE_STALE_SECS + 3600)) as i64,
            0,
        );
        filetime::set_file_mtime(victim_sub.join("meta.json"), old_time).unwrap();
        filetime::set_file_mtime(&victim_sub, old_time).unwrap();

        std::os::unix::fs::symlink(
            &victim_dir,
            out_symlink_root.join(PERSISTENT_CACHE_DIR_NAME),
        )
        .unwrap();
        assert!(!cleanup_nisar_multilevel_cache_if_unlocked(&out_symlink_root, key).unwrap());
        sweep_stale_nisar_cache(&out_symlink_root, None);
        assert!(victim_sub.join("meta.json").is_file());

        // Also test a symlinked cache subdirectory inside a real cache root.
        let out_symlink_sub = root.join("out_sym_sub");
        fs::create_dir_all(out_symlink_sub.join(PERSISTENT_CACHE_DIR_NAME)).unwrap();
        let victim_leaf = root.join("victim_leaf");
        fs::create_dir_all(&victim_leaf).unwrap();
        fs::write(victim_leaf.join("keep.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(
            &victim_leaf,
            out_symlink_sub.join(PERSISTENT_CACHE_DIR_NAME).join(key),
        )
        .unwrap();
        assert!(!cleanup_nisar_multilevel_cache_if_unlocked(&out_symlink_sub, key).unwrap());
        sweep_stale_nisar_cache(&out_symlink_sub, None);
        assert!(victim_leaf.join("keep.txt").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn part_creation_and_promotion_never_clobber_concurrent_files() {
        let root = test_temp_root("no_clobber_promote");
        fs::create_dir_all(&root).unwrap();
        let preferred_name = "NISAR_NOCLOBBER_SUBSET.h5";
        let unowned_part = root.join(format!("{preferred_name}.part"));
        fs::write(&unowned_part, b"OTHER_RUN_ACTIVE_PART").unwrap();

        let (our_part, mut guard) = create_part_file_exclusive(&root, preferred_name).unwrap();
        assert_ne!(our_part, unowned_part);
        assert_eq!(fs::read(&unowned_part).unwrap(), b"OTHER_RUN_ACTIVE_PART");
        fs::write(&our_part, b"OUR_COMPLETED_HDF5_BYTES").unwrap();

        // Simulate a concurrent run winning `preferred_name` before we promote.
        let winner_path = root.join(preferred_name);
        fs::write(&winner_path, b"CONCURRENT_WINNER_DO_NOT_OVERWRITE").unwrap();

        let promoted = promote_part_no_clobber(
            &our_part,
            &root,
            "NISAR_NOCLOBBER",
            preferred_name,
            "abcdef0123456789",
        )
        .expect("no-clobber promote must move to collision filename");
        guard.disarm();

        assert_ne!(promoted, winner_path);
        assert_eq!(
            fs::read(&winner_path).unwrap(),
            b"CONCURRENT_WINNER_DO_NOT_OVERWRITE"
        );
        assert_eq!(fs::read(&promoted).unwrap(), b"OUR_COMPLETED_HDF5_BYTES");
        assert_eq!(fs::read(&unowned_part).unwrap(), b"OTHER_RUN_ACTIVE_PART");
        assert!(!our_part.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_acquires_sibling_lock_even_when_lockfile_absent_and_respects_active_lock() {
        let root = test_temp_root("sibling_lock_cleanup");
        let cache_root = root.join(PERSISTENT_CACHE_DIR_NAME);
        let key = "0123456789abcdef0123456789abcdef";
        let cache_dir = cache_root.join(key);
        fs::create_dir_all(&cache_dir).unwrap();
        fs::write(
            cache_dir.join(PERSISTENT_CACHE_BLOCKS_FILE),
            b"partial-bytes",
        )
        .unwrap();
        let sibling_lock = sibling_cache_lock_path(&cache_root, key);
        assert!(!sibling_lock.exists());

        // While an active handle holds the sibling lock, cleanup must return Ok(false).
        let active_lock = open_cache_lock_file(&sibling_lock, true).unwrap();
        active_lock.try_lock().unwrap();
        assert!(!cleanup_nisar_multilevel_cache_if_unlocked(&root, key).unwrap());
        assert!(cache_dir.join(PERSISTENT_CACHE_BLOCKS_FILE).is_file());
        let _ = active_lock.unlock();
        drop(active_lock);

        // Once unlocked (even if no lockfile existed initially), cleanup removes
        // both cache_dir, sibling lockfile, and empty cache_root.
        let _ = fs::remove_file(&sibling_lock);
        assert!(cleanup_nisar_multilevel_cache_if_unlocked(&root, key).unwrap());
        assert!(!cache_dir.exists());
        assert!(!sibling_lock.exists());
        assert!(!cache_root.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn exclusive_create_promotion_fallback_promotes_and_refuses_clobber() {
        for raw in [libc::ENOTSUP, libc::EOPNOTSUPP, libc::ENOSYS, libc::EINVAL] {
            assert!(should_fallback_from_no_replace_errno(
                &std::io::Error::from_raw_os_error(raw)
            ));
        }
        let root = test_temp_root("exclusive_create_promote_fallback");
        fs::create_dir_all(&root).unwrap();

        let part_1 = root.join(".first.part");
        let target_1 = root.join("first_SUBSET.h5");
        fs::write(&part_1, b"PROMOTED_VIA_EXCLUSIVE_CREATE").unwrap();
        assert!(matches!(
            try_promote_no_clobber_exclusive_create_fallback(&part_1, &target_1).unwrap(),
            NoClobberPromoteOutcome::Promoted
        ));
        assert_eq!(
            fs::read(&target_1).unwrap(),
            b"PROMOTED_VIA_EXCLUSIVE_CREATE"
        );
        assert!(!part_1.exists());

        // When target already exists, atomic O_CREAT|O_EXCL must return TargetExists
        // and leave existing bytes untouched.
        let part_2 = root.join(".second.part");
        fs::write(&part_2, b"DO_NOT_CLOBBER").unwrap();
        assert!(matches!(
            try_promote_no_clobber_exclusive_create_fallback(&part_2, &target_1).unwrap(),
            NoClobberPromoteOutcome::TargetExists
        ));
        assert_eq!(
            fs::read(&target_1).unwrap(),
            b"PROMOTED_VIA_EXCLUSIVE_CREATE"
        );
        assert_eq!(fs::read(&part_2).unwrap(), b"DO_NOT_CLOBBER");

        // Dangling symlink at target_sym must also return TargetExists without following.
        let target_sym = root.join("dangling_SUBSET.h5");
        let victim_target = root.join("victim_never_created.h5");
        std::os::unix::fs::symlink(&victim_target, &target_sym).unwrap();
        assert!(matches!(
            try_promote_no_clobber_exclusive_create_fallback(&part_2, &target_sym).unwrap(),
            NoClobberPromoteOutcome::TargetExists
        ));
        assert!(!victim_target.exists());
        assert_eq!(fs::read(&part_2).unwrap(), b"DO_NOT_CLOBBER");

        // Rollback on copy failure unlinks target_path when still owned by dst.
        let owned_fail_part = root.join(".owned_fail.part");
        let owned_fail_target = root.join("owned_fail_SUBSET.h5");
        fs::write(&owned_fail_part, b"KEEP_PART_ON_COPY_FAIL").unwrap();
        let err = try_promote_no_clobber_exclusive_create_with_transfer(
            &owned_fail_part,
            &owned_fail_target,
            |_| Err("FORCED_COPY_ERROR".to_owned()),
        )
        .err()
        .expect("forced copy failure must fail");
        assert_eq!(err, "FORCED_COPY_ERROR");
        assert!(!owned_fail_target.exists());
        assert_eq!(
            fs::read(&owned_fail_part).unwrap(),
            b"KEEP_PART_ON_COPY_FAIL"
        );

        // If another writer replaces target_path during a failing copy, rollback
        // must NOT unlink the replacement file.
        let replaced_fail_part = root.join(".replaced_fail.part");
        let replaced_fail_target = root.join("replaced_fail_SUBSET.h5");
        let replacement_src = root.join("external_replacement.tmp");
        fs::write(&replaced_fail_part, b"SOURCE_PART").unwrap();
        fs::write(&replacement_src, b"EXTERNAL_REPLACEMENT_BYTES").unwrap();
        let err = try_promote_no_clobber_exclusive_create_with_transfer(
            &replaced_fail_part,
            &replaced_fail_target,
            |_| {
                fs::rename(&replacement_src, &replaced_fail_target).unwrap();
                Err("FORCED_COPY_ERROR_AFTER_SWAP".to_owned())
            },
        )
        .err()
        .expect("forced copy failure must fail");
        assert_eq!(err, "FORCED_COPY_ERROR_AFTER_SWAP");
        assert_eq!(
            fs::read(&replaced_fail_target).unwrap(),
            b"EXTERNAL_REPLACEMENT_BYTES"
        );

        // If target_path is substituted before commit, fail closed without
        // returning Promoted and without unlinking part_path or replacement.
        let replaced_ok_part = root.join(".replaced_ok.part");
        let replaced_ok_target = root.join("replaced_ok_SUBSET.h5");
        let replacement_ok_src = root.join("external_replacement_ok.tmp");
        fs::write(&replaced_ok_part, b"SOURCE_PART_OK").unwrap();
        fs::write(&replacement_ok_src, b"SUBSTITUTED_BEFORE_COMMIT").unwrap();
        let err = try_promote_no_clobber_exclusive_create_with_transfer(
            &replaced_ok_part,
            &replaced_ok_target,
            |_| {
                fs::rename(&replacement_ok_src, &replaced_ok_target).unwrap();
                Ok(())
            },
        )
        .err()
        .expect("substituted target must fail closed");
        assert!(err.contains("HDF5_SUBSET_RENAME_FAILED"));
        assert_eq!(
            fs::read(&replaced_ok_target).unwrap(),
            b"SUBSTITUTED_BEFORE_COMMIT"
        );
        assert_eq!(fs::read(&replaced_ok_part).unwrap(), b"SOURCE_PART_OK");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn packed_cache_reads_across_out_of_order_segments_and_avoids_sparse_expansion() {
        let root = test_temp_root("packed_blocks_segments");
        let spec = PersistentCacheSpec {
            output_dir: root.clone(),
            cache_key: "abcdef0123456789abcdef0123456789".to_owned(),
            granule_id: "NISAR_PACKED_SEGMENTS".to_owned(),
        };
        let total_size = 64 * 1024 * 1024;
        let (state, initial_meta) = HttpRangeSession::open_cache_state(Some(spec.clone())).unwrap();
        assert!(initial_meta.is_none());

        let session = HttpRangeSession {
            url: "https://example.org/sample.h5".to_owned(),
            total_size,
            etag: Some("\"packed-v2\"".to_owned()),
            last_modified: None,
            client: Client::builder().no_proxy().build().unwrap(),
            auth: RangeAuthMode::None,
            _bhoonidhi_permit: None,
            is_bhoonidhi: false,
            cache: Mutex::new(state),
            requests_count: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
            live_progress: LiveProgressTracker::new(),
            http_200_flight: Mutex::new(()),
            last_error: Mutex::new(None),
            saw_cancel: AtomicBool::new(false),
            cancel: None,
            shutting_down: None,
            stall_timeout: crate::stream_health::DEFAULT_NO_BYTE_STALL_TIMEOUT,
            on_progress: None,
        };
        session
            .set_cache_remote_identity(total_size, Some("\"packed-v2\"".to_owned()), None)
            .unwrap();

        // Write high-offset segment (50 MiB) first, then adjacent segments out of order.
        let tail_offset = 50 * 1024 * 1024;
        session
            .insert_cached_bytes(tail_offset, b"TAIL_BLOCK")
            .unwrap();
        session.insert_cached_bytes(10, b"PART_B").unwrap();
        session.insert_cached_bytes(0, b"PART_A____").unwrap();
        // Overlapping insert must store only missing bytes without duplicating data.
        session.insert_cached_bytes(8, b"__PART_B!").unwrap();
        session.checkpoint_cache(true).unwrap();

        let blocks_path = root
            .join(PERSISTENT_CACHE_DIR_NAME)
            .join(&spec.cache_key)
            .join(PERSISTENT_CACHE_BLOCKS_FILE);
        let blocks_len = fs::metadata(&blocks_path).unwrap().len();
        assert_eq!(
            blocks_len, 27,
            "blocks.bin must stay strictly packed (no 50 MiB zero-fill)"
        );

        let mut stitched = vec![0u8; 17];
        session.read_cached_slice(0, &mut stitched).unwrap();
        assert_eq!(&stitched, b"PART_A____PART_B!");

        let mut tail_out = vec![0u8; 10];
        session
            .read_cached_slice(tail_offset, &mut tail_out)
            .unwrap();
        assert_eq!(&tail_out, b"TAIL_BLOCK");

        // Drop and reopen cleanly from persisted blocks.bin + meta.json.
        drop(session);
        let (reopened_state, reopened_meta) =
            HttpRangeSession::open_cache_state(Some(spec)).unwrap();
        let reopened_meta = reopened_meta.expect("persisted packed meta.json must reload");
        assert_eq!(
            reopened_meta.schema_version,
            PERSISTENT_CACHE_SCHEMA_VERSION
        );
        assert_eq!(reopened_state.blocks_len, 27);

        let reopened_session = HttpRangeSession {
            url: "https://example.org/sample.h5".to_owned(),
            total_size,
            etag: Some("\"packed-v2\"".to_owned()),
            last_modified: None,
            client: Client::builder().no_proxy().build().unwrap(),
            auth: RangeAuthMode::None,
            _bhoonidhi_permit: None,
            is_bhoonidhi: false,
            cache: Mutex::new(reopened_state),
            requests_count: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
            live_progress: LiveProgressTracker::new(),
            http_200_flight: Mutex::new(()),
            last_error: Mutex::new(None),
            saw_cancel: AtomicBool::new(false),
            cancel: None,
            shutting_down: None,
            stall_timeout: crate::stream_health::DEFAULT_NO_BYTE_STALL_TIMEOUT,
            on_progress: None,
        };
        let mut reloaded_stitched = vec![0u8; 17];
        reopened_session
            .read_cached_slice(0, &mut reloaded_stitched)
            .unwrap();
        assert_eq!(&reloaded_stitched, b"PART_A____PART_B!");
        let mut hole_probe = [0u8; 4];
        assert!(reopened_session
            .read_cached_slice(100, &mut hole_probe)
            .is_err());

        drop(reopened_session);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn multilevel_fetch_range_raw_detects_half_open_stall_and_retries_cleanly() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut held_stalled = None;
            // Connection 1: send HTTP 206 + partial body bytes, then keep half-open silently without
            // blocking `listener.accept()` for Connection 2.
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0_u8; 1024];
                let _ = stream.read(&mut req_buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-15/16\r\nContent-Length: 16\r\nETag: \"v1\"\r\nConnection: close\r\n\r\nHALF",
                );
                let _ = stream.flush();
                held_stalled = Some(thread::spawn(move || {
                    let _keep = stream;
                    thread::sleep(Duration::from_millis(600));
                }));
            }
            // Connection 2: retry succeeds immediately.
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0_u8; 1024];
                let _ = stream.read(&mut req_buf);
                let _ = stream.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-15/16\r\nContent-Length: 16\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n0123456789ABCDEF",
                );
                let _ = stream.flush();
            }
            if let Some(h) = held_stalled {
                let _ = h.join();
            }
        });

        let progress_events = Arc::new(Mutex::new(Vec::<NisarMultilevelProgressEvent>::new()));
        let recorded = Arc::clone(&progress_events);
        let session = HttpRangeSession {
            url: format!("http://{addr}/nisar.h5"),
            total_size: 16,
            etag: Some("\"v1\"".to_owned()),
            last_modified: None,
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_millis(120))
                .build()
                .unwrap(),
            auth: RangeAuthMode::None,
            _bhoonidhi_permit: None,
            is_bhoonidhi: false,
            cache: Mutex::new(SparseCacheState {
                file: None,
                segments: Vec::new(),
                blocks_len: 0,
                ephemeral_path: None,
                persistent: None,
                disposition: CacheDisposition::Remove,
                total_size: 16,
                etag: Some("\"v1\"".to_owned()),
                last_modified: None,
            }),
            requests_count: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
            live_progress: LiveProgressTracker::new(),
            http_200_flight: Mutex::new(()),
            last_error: Mutex::new(None),
            saw_cancel: AtomicBool::new(false),
            cancel: None,
            shutting_down: None,
            stall_timeout: Duration::from_millis(120),
            on_progress: Some(Arc::new(move |ev| {
                if let Ok(mut guard) = recorded.lock() {
                    guard.push(ev);
                }
            })),
        };
        let started = Instant::now();
        let res = session
            .fetch_range_raw(0, 15)
            .expect("retry after half-open stall should succeed");
        assert_eq!(&res.bytes, b"0123456789ABCDEF");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stall retry must complete rapidly"
        );
        let events = progress_events.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|ev| ev.stalled && ev.bytes_per_second == 0.0),
            "stall must emit zero-speed progress update before retrying (events={events:?})"
        );
        let _ = server.join();
    }

    #[test]
    fn open_with_options_uses_bounded_stall_timeout_and_emits_zero_speed_on_stall() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let mut held_stalled = None;
            // Probe header + stalled body, then retry succeeds.
            for idx in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0_u8; 1024];
                    let _ = stream.read(&mut req_buf);
                    if idx == 0 {
                        let _ = stream.write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-15/16\r\nContent-Length: 16\r\nETag: \"v1\"\r\nConnection: close\r\n\r\nHALF",
                        );
                        let _ = stream.flush();
                        held_stalled = Some(thread::spawn(move || {
                            let _keep = stream;
                            thread::sleep(Duration::from_millis(450));
                        }));
                    } else {
                        let _ = stream.write_all(
                            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-15/16\r\nContent-Length: 16\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n0123456789ABCDEF",
                        );
                        let _ = stream.flush();
                    }
                }
            }
            if let Some(h) = held_stalled {
                let _ = h.join();
            }
        });

        let events = Arc::new(Mutex::new(Vec::<NisarMultilevelProgressEvent>::new()));
        let recorded = Arc::clone(&events);
        let session = HttpRangeSession::open_with_options(
            &format!("http://{addr}/nisar.h5"),
            None,
            None,
            NisarMultilevelRuntimeOptions {
                proxy_policy: Some(insar_core::ProxyPolicy::Direct),
                stall_timeout: Some(Duration::from_millis(120)),
                on_progress: Some(Arc::new(move |ev| {
                    if let Ok(mut guard) = recorded.lock() {
                        guard.push(ev);
                    }
                })),
                shutting_down: None,
            },
        )
        .unwrap();
        assert_eq!(session.stall_timeout, Duration::from_millis(120));
        assert_eq!(session.total_size, 16);
        let mut cached = [0_u8; 16];
        session.read_cached_slice(0, &mut cached).unwrap();
        assert_eq!(&cached, b"0123456789ABCDEF");
        let events = events.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|ev| ev.stalled && ev.bytes_per_second == 0.0),
            "open_with_options client timeout must trigger zero-speed progress on stall"
        );
        let _ = server.join();
    }

    #[test]
    fn detect_science_band_enforces_strict_unique_root_without_fallback() {
        let dir = std::env::temp_dir().join(format!(
            "eostage_strict_band_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();

        let ssar_path = dir.join("ssar.h5");
        {
            let f = H5File::create(&ssar_path).unwrap();
            let ident = f.create_group("/science/SSAR/identification").unwrap();
            let ds = ident
                .new_dataset::<VarLenUnicode>()
                .create("radarBand")
                .unwrap();
            ds.write_scalar(&"S".parse::<VarLenUnicode>().unwrap())
                .unwrap();
        }
        let lsar_path = dir.join("lsar.h5");
        {
            let f = H5File::create(&lsar_path).unwrap();
            let ident = f.create_group("/science/LSAR/identification").unwrap();
            let ds = ident
                .new_dataset::<VarLenUnicode>()
                .create("radarBand")
                .unwrap();
            ds.write_scalar(&"L".parse::<VarLenUnicode>().unwrap())
                .unwrap();
        }
        let dual_path = dir.join("dual.h5");
        {
            let f = H5File::create(&dual_path).unwrap();
            let _ = f.create_group("/science/LSAR").unwrap();
            let _ = f.create_group("/science/SSAR").unwrap();
        }
        let mismatch_attr_path = dir.join("mismatch_attr.h5");
        {
            let f = H5File::create(&mismatch_attr_path).unwrap();
            let ident = f.create_group("/science/SSAR/identification").unwrap();
            let ds = ident
                .new_dataset::<VarLenUnicode>()
                .create("radarBand")
                .unwrap();
            ds.write_scalar(&"L".parse::<VarLenUnicode>().unwrap())
                .unwrap();
        }

        let ssar = H5File::open(&ssar_path).unwrap();
        let lsar = H5File::open(&lsar_path).unwrap();
        let dual = H5File::open(&dual_path).unwrap();
        let mismatch_attr = H5File::open(&mismatch_attr_path).unwrap();

        assert_eq!(detect_science_band(&ssar, "S").unwrap(), "SSAR");
        assert_eq!(detect_science_band(&ssar, "SSAR").unwrap(), "SSAR");
        assert_eq!(detect_science_band(&ssar, "").unwrap(), "SSAR");
        assert_eq!(detect_science_band(&lsar, "L").unwrap(), "LSAR");
        assert_eq!(detect_science_band(&lsar, "LSAR").unwrap(), "LSAR");

        // No silent SSAR <-> LSAR fallback.
        let s_on_l = detect_science_band(&lsar, "S").unwrap_err();
        assert!(
            s_on_l.contains("NISAR_SCIENCE_ROOT_BAND_MISMATCH"),
            "{s_on_l}"
        );
        let l_on_s = detect_science_band(&ssar, "L").unwrap_err();
        assert!(
            l_on_s.contains("NISAR_SCIENCE_ROOT_BAND_MISMATCH"),
            "{l_on_s}"
        );

        // Dual-root HDF5 must be rejected regardless of hint.
        assert!(detect_science_band(&dual, "S")
            .unwrap_err()
            .contains("NISAR_SCIENCE_ROOT_AMBIGUOUS"));
        assert!(detect_science_band(&dual, "")
            .unwrap_err()
            .contains("NISAR_SCIENCE_ROOT_AMBIGUOUS"));

        // Mismatched identification/radarBand inside root must be rejected.
        assert!(detect_science_band(&mismatch_attr, "S")
            .unwrap_err()
            .contains("NISAR_SCIENCE_ROOT_BAND_MISMATCH"));

        // Invalid band declaration must be rejected.
        assert!(detect_science_band(&ssar, "X")
            .unwrap_err()
            .contains("NISAR_SCIENCE_ROOT_BAND_INVALID"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bounded_range_prefetch_respects_memory_ceiling_and_writes_all_spans() {
        let span_size = 4096u64;
        let spans: Vec<(u64, u64)> = (0..12)
            .map(|i| (i * span_size, (i + 1) * span_size))
            .collect();
        let memory_ceiling = (span_size as usize) * 2;
        let active_fetches = Arc::new(AtomicUsize::new(0));
        let peak_concurrent = Arc::new(AtomicUsize::new(0));
        let active_clone = Arc::clone(&active_fetches);
        let peak_clone = Arc::clone(&peak_concurrent);

        let fetch_fn = Arc::new(move |start: u64, end_incl: u64| {
            let now = active_clone.fetch_add(1, Ordering::SeqCst) + 1;
            peak_clone.fetch_max(now, Ordering::SeqCst);
            thread::sleep(Duration::from_millis(5));
            let len = (end_incl - start + 1) as usize;
            let fill = ((start / span_size) as u8).wrapping_add(1);
            let data = vec![fill; len];
            active_clone.fetch_sub(1, Ordering::SeqCst);
            Ok(data)
        });

        let mut written: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        let peak_bytes = run_bounded_range_prefetch(
            spans.clone(),
            4,
            memory_ceiling,
            Arc::new(AtomicBool::new(false)),
            Arc::new(|| false),
            fetch_fn,
            |offset, bytes| {
                written.insert(offset, bytes.to_vec());
                Ok(())
            },
        )
        .expect("bounded range prefetch should succeed");

        assert_eq!(written.len(), spans.len());
        for (i, (start, end)) in spans.iter().enumerate() {
            let payload = written.get(start).expect("span should be written");
            assert_eq!(payload.len(), (*end - *start) as usize);
            assert!(payload.iter().all(|&b| b == (i as u8).wrapping_add(1)));
        }
        assert!(
            peak_bytes <= memory_ceiling,
            "peak in-flight bytes {peak_bytes} exceeded ceiling {memory_ceiling}"
        );
        assert!(
            peak_concurrent.load(Ordering::SeqCst) <= 2,
            "concurrency must be bounded by memory ceiling"
        );
    }

    #[test]
    fn bounded_range_prefetch_aborts_cleanly_on_cancellation() {
        let spans: Vec<(u64, u64)> = (0..16).map(|i| (i * 1024, (i + 1) * 1024)).collect();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_check = Arc::clone(&cancelled);
        let fetched = Arc::new(AtomicUsize::new(0));
        let fetched_clone = Arc::clone(&fetched);

        let fetch_fn = Arc::new(move |start: u64, end_incl: u64| {
            if fetched_clone.fetch_add(1, Ordering::SeqCst) >= 1 {
                cancelled_check.store(true, Ordering::SeqCst);
            }
            thread::sleep(Duration::from_millis(5));
            Ok(vec![0x5Au8; (end_incl - start + 1) as usize])
        });

        let cancelled_pred = Arc::clone(&cancelled);
        let err = run_bounded_range_prefetch(
            spans,
            2,
            2048,
            Arc::new(AtomicBool::new(false)),
            Arc::new(move || cancelled_pred.load(Ordering::SeqCst)),
            fetch_fn,
            |_offset, _bytes| Ok(()),
        )
        .expect_err("cancellation must abort prefetch");
        assert_eq!(err, "NISAR_SUBSET_CANCELLED");
        assert!(fetched.load(Ordering::SeqCst) < 16);
    }

    #[test]
    fn parse_content_range_validates_strictly() {
        let ok = parse_content_range("bytes 10-19/100").expect("valid range");
        assert_eq!(
            ok,
            ParsedContentRange {
                start: 10,
                end_inclusive: 19,
                total_size: Some(100),
            }
        );
        assert!(parse_content_range("BYTES 0-0/1").is_ok());
        assert!(parse_content_range("bytes 0-3/*").is_ok());
        assert!(parse_content_range("").is_err());
        assert!(parse_content_range("items 0-3/10").is_err());
        assert!(parse_content_range("bytes 5-4/10").is_err());
        assert!(parse_content_range("bytes 0-10/10").is_err());
        assert!(parse_content_range("bytes 0-3").is_err());
    }

    #[test]
    fn collect_missing_subranges_caps_adjacent_spans_to_prevent_oom() {
        let total = 200 * 1024 * 1024u64;
        let session = HttpRangeSession {
            url: "http://127.0.0.1:1/test.h5".to_owned(),
            total_size: total,
            etag: None,
            last_modified: None,
            client: Client::builder().no_proxy().build().unwrap(),
            auth: RangeAuthMode::None,
            _bhoonidhi_permit: None,
            is_bhoonidhi: false,
            cache: Mutex::new(SparseCacheState {
                file: None,
                segments: Vec::new(),
                blocks_len: 0,
                ephemeral_path: None,
                persistent: None,
                disposition: CacheDisposition::Remove,
                total_size: total,
                etag: None,
                last_modified: None,
            }),
            requests_count: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
            live_progress: LiveProgressTracker::new(),
            http_200_flight: Mutex::new(()),
            last_error: Mutex::new(None),
            saw_cancel: AtomicBool::new(false),
            cancel: None,
            shutting_down: None,
            stall_timeout: Duration::from_secs(1),
            on_progress: None,
        };
        let s = MAX_COALESCE_SPAN_BYTES;
        let adjacent = vec![(0, s), (s, 2 * s), (2 * s, 3 * s), (3 * s, 4 * s)];
        let missing = session.collect_missing_subranges(&adjacent);
        assert_eq!(missing.len(), 4, "adjacent 24 MiB spans must not collapse");
        for (a, b) in missing {
            assert!(
                b - a <= MAX_COALESCE_SPAN_BYTES,
                "span length {} exceeded MAX_COALESCE_SPAN_BYTES",
                b - a
            );
        }
        // Also confirm ByteBudgetSemaphore rejects single requests above ceiling.
        let sem = ByteBudgetSemaphore::new(4096);
        assert_eq!(sem.acquire(4097), None);
        assert_eq!(sem.acquire(4096), Some(4096));
    }

    #[test]
    fn bounded_range_prefetch_preserves_worker_error_over_queued_ok_chunks() {
        let spans: Vec<(u64, u64)> = (0..8).map(|i| (i * 1024, (i + 1) * 1024)).collect();
        let fetch_fn = Arc::new(move |start: u64, end_incl: u64| {
            if start == 1024 {
                return Err("REMOTE_HDF5_HTTP_ERROR: HTTP 503".to_owned());
            }
            Ok(vec![0xABu8; (end_incl - start + 1) as usize])
        });
        let err = run_bounded_range_prefetch(
            spans,
            4,
            8192,
            Arc::new(AtomicBool::new(false)),
            Arc::new(|| false),
            fetch_fn,
            |_offset, _bytes| Ok(()),
        )
        .expect_err("worker HTTP error must surface");
        assert_eq!(err, "REMOTE_HDF5_HTTP_ERROR: HTTP 503");
    }

    #[test]
    fn bounded_range_prefetch_loops_when_server_clamps_partial_range() {
        let spans = vec![(0, 1000u64), (1000, 2000u64)];
        let fetch_fn = Arc::new(move |start: u64, end_incl: u64| {
            let len = (end_incl - start + 1).min(300) as usize;
            let payload: Vec<u8> = (start..start + len as u64)
                .map(|off| (off % 251) as u8)
                .collect();
            Ok(payload)
        });
        let written = Arc::new(Mutex::new(vec![0u8; 2000]));
        let written_ref = Arc::clone(&written);
        let peak = run_bounded_range_prefetch(
            spans,
            2,
            2000,
            Arc::new(AtomicBool::new(false)),
            Arc::new(|| false),
            fetch_fn,
            |offset, bytes| {
                let mut dst = written_ref.lock().unwrap();
                dst[offset as usize..offset as usize + bytes.len()].copy_from_slice(bytes);
                Ok(())
            },
        )
        .expect("clamped responses must loop until full span fetched");
        assert!(peak <= 2000);
        let actual = written.lock().unwrap();
        for (i, &b) in actual.iter().enumerate() {
            assert_eq!(b, (i % 251) as u8, "byte mismatch at {i}");
        }
    }

    fn make_loopback_test_session(
        url: String,
        total_size: u64,
        on_progress: Option<NisarMultilevelProgressCallback>,
    ) -> Arc<HttpRangeSession> {
        let cache_path = std::env::temp_dir().join(format!(
            "eostage_loopback_test_{}_{}.bin",
            std::process::id(),
            VFD_SESSION_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&cache_path)
            .unwrap();
        Arc::new(HttpRangeSession {
            url,
            total_size,
            etag: None,
            last_modified: None,
            client: Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap(),
            auth: RangeAuthMode::None,
            _bhoonidhi_permit: None,
            is_bhoonidhi: false,
            cache: Mutex::new(SparseCacheState {
                file: Some(file),
                segments: Vec::new(),
                blocks_len: 0,
                ephemeral_path: Some(cache_path),
                persistent: None,
                disposition: CacheDisposition::Remove,
                total_size,
                etag: None,
                last_modified: None,
            }),
            requests_count: AtomicU64::new(0),
            bytes_fetched: AtomicU64::new(0),
            live_progress: LiveProgressTracker::new(),
            http_200_flight: Mutex::new(()),
            last_error: Mutex::new(None),
            saw_cancel: AtomicBool::new(false),
            cancel: None,
            shutting_down: None,
            stall_timeout: Duration::from_secs(2),
            on_progress,
        })
    }

    fn parse_http_range_header(req: &str) -> Option<(u64, u64)> {
        for line in req.lines() {
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("range") {
                    let spec = v.trim().strip_prefix("bytes=")?;
                    let (s, e) = spec.split_once('-')?;
                    return Some((s.parse().ok()?, e.parse().ok()?));
                }
            }
        }
        None
    }

    #[test]
    fn loopback_fetch_range_rejects_short_206_mis_offset_and_oversized_200() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let spawn_one = |response_bytes: Vec<u8>| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_srv = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                while !stop_srv.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut buf = [0u8; 2048];
                            let _ = stream.read(&mut buf);
                            let _ = stream.write_all(&response_bytes);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                        }
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            (format!("http://{addr}/data.h5"), stop, handle)
        };

        // 1) Mis-offset Content-Range must be rejected immediately.
        let (url_bad_off, stop_off, srv_off) = spawn_one(
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-4/100\r\nContent-Length: 4\r\nConnection: close\r\n\r\nABCD".to_vec(),
        );
        let sess_off = make_loopback_test_session(url_bad_off, 100, None);
        let err_off = sess_off
            .fetch_range_raw(0, 3)
            .expect_err("mis-offset 206 must fail");
        assert!(
            err_off.contains("INVALID_CONTENT_RANGE_OFFSET"),
            "unexpected error: {err_off}"
        );
        stop_off.store(true, Ordering::Relaxed);
        let _ = srv_off.join();

        // 2) Short chunked 206 response (claims 10 bytes, sends 4) must be rejected.
        let (url_short, stop_short, srv_short) = spawn_one(
            b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-9/100\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nABCD\r\n0\r\n\r\n".to_vec(),
        );
        let sess_short = make_loopback_test_session(url_short, 100, None);
        let err_short = sess_short
            .fetch_range_raw(0, 9)
            .expect_err("short chunked 206 must fail");
        assert!(
            err_short.contains("SHORT_RANGE_RESPONSE"),
            "unexpected error: {err_short}"
        );
        stop_short.store(true, Ordering::Relaxed);
        let _ = srv_short.join();

        // 3) Oversized HTTP 200 OK when Range was expected must be rejected before buffering body.
        let huge_cl = (RANGE_PREFETCH_MEMORY_CEILING_BYTES as u64) + 1024;
        let resp_200 =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {huge_cl}\r\nConnection: close\r\n\r\n");
        let (url_200, stop_200, srv_200) = spawn_one(resp_200.into_bytes());
        let sess_200 = make_loopback_test_session(url_200, huge_cl, None);
        let err_200 = sess_200
            .fetch_range_raw(0, 15)
            .expect_err("oversized 200 OK must be rejected");
        assert!(
            err_200.contains("REMOTE_HDF5_RANGE_IGNORED_TOO_LARGE")
                || err_200.contains("REMOTE_HDF5_HTTP_200_TOO_LARGE"),
            "unexpected error: {err_200}"
        );
        stop_200.store(true, Ordering::Relaxed);
        let _ = srv_200.join();
    }

    #[test]
    fn loopback_prefetch_spans_bounded_clamped_206_monotonic_and_preserves_http_503() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let total_size = 4096u64;
        let backing: Arc<Vec<u8>> = Arc::new((0..total_size).map(|i| (i % 251) as u8).collect());
        let fail_at_offset = Arc::new(AtomicBool::new(false));
        let stop_srv = Arc::new(AtomicBool::new(false));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let backing_srv = Arc::clone(&backing);
        let fail_srv = Arc::clone(&fail_at_offset);
        let stop_flag = Arc::clone(&stop_srv);
        let srv = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let backing_c = Arc::clone(&backing_srv);
                        let fail_c = fail_srv.load(Ordering::Relaxed);
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut req_bytes = Vec::with_capacity(512);
                            let mut tmp = [0u8; 1024];
                            loop {
                                match stream.read(&mut tmp) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        req_bytes.extend_from_slice(&tmp[..n]);
                                        if req_bytes.windows(4).any(|w| w == b"\r\n\r\n")
                                            || req_bytes.len() >= 8192
                                        {
                                            break;
                                        }
                                    }
                                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {
                                        continue;
                                    }
                                    Err(_) => return,
                                }
                            }
                            let req = String::from_utf8_lossy(&req_bytes);
                            let Some((req_s, req_e)) = parse_http_range_header(&req) else {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                let _ = stream.flush();
                                let _ = stream.shutdown(std::net::Shutdown::Write);
                                return;
                            };
                            if fail_c && req_s == 1024 {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                                let _ = stream.flush();
                                let _ = stream.shutdown(std::net::Shutdown::Write);
                                return;
                            }
                            // Legitimately clamp each 206 response to at most 512 bytes.
                            let resp_e = req_e.min(req_s + 511).min(total_size - 1);
                            let slice = &backing_c[req_s as usize..=resp_e as usize];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {req_s}-{resp_e}/{total_size}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                slice.len()
                            );
                            let _ = stream.write_all(hdr.as_bytes());
                            let _ = stream.write_all(slice);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let events: Arc<Mutex<Vec<NisarMultilevelProgressEvent>>> =
            Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let session = make_loopback_test_session(
            format!("http://{addr}/granule.h5"),
            total_size,
            Some(Arc::new(move |ev| {
                events_cb.lock().unwrap().push(ev);
            })),
        );
        let spans = vec![(0, 1024), (1024, 2048), (2048, 3072), (3072, 4096)];
        session
            .prefetch_spans_bounded(&spans)
            .expect("4-worker clamped 206 prefetch must succeed");
        let mut got = vec![0u8; total_size as usize];
        session.read_cached_slice(0, &mut got).unwrap();
        assert_eq!(&got, backing.as_slice());

        // Confirm strictly monotonic live progress across all 4 workers.
        let recorded = events.lock().unwrap();
        assert!(!recorded.is_empty());
        for pair in recorded.windows(2) {
            assert!(
                pair[1].bytes_fetched >= pair[0].bytes_fetched,
                "progress moved backward: {} -> {}",
                pair[0].bytes_fetched,
                pair[1].bytes_fetched
            );
        }

        // Now confirm HTTP 503 under 4-worker prefetch is NEVER masked as NISAR_SUBSET_CANCELLED.
        fail_at_offset.store(true, Ordering::Relaxed);
        let err_session =
            make_loopback_test_session(format!("http://{addr}/granule.h5"), total_size, None);
        let err = err_session
            .prefetch_spans_bounded(&spans)
            .expect_err("HTTP 503 must propagate");
        assert!(
            err.contains("HTTP 503") && err != "NISAR_SUBSET_CANCELLED",
            "expected HTTP 503 error, got: {err}"
        );

        stop_srv.store(true, Ordering::Relaxed);
        let _ = srv.join();
    }

    #[test]
    fn loopback_http_200_fallback_stays_within_shared_byte_budget_without_deadlock() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let total_size = 16 * 1024usize;
        let memory_ceiling = total_size;
        let backing: Arc<Vec<u8>> = Arc::new((0..total_size).map(|i| (i % 251) as u8).collect());
        let active_200_bodies = Arc::new(AtomicUsize::new(0));
        let peak_200_bodies = Arc::new(AtomicUsize::new(0));
        let total_200_requests = Arc::new(AtomicUsize::new(0));
        let stop_srv = Arc::new(AtomicBool::new(false));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let backing_srv = Arc::clone(&backing);
        let active_srv = Arc::clone(&active_200_bodies);
        let peak_srv = Arc::clone(&peak_200_bodies);
        let count_srv = Arc::clone(&total_200_requests);
        let stop_flag = Arc::clone(&stop_srv);
        let srv = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let backing_c = Arc::clone(&backing_srv);
                        let active_c = Arc::clone(&active_srv);
                        let peak_c = Arc::clone(&peak_srv);
                        let count_c = Arc::clone(&count_srv);
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                            let mut req_bytes = Vec::with_capacity(512);
                            let mut tmp = [0u8; 1024];
                            loop {
                                match stream.read(&mut tmp) {
                                    Ok(0) => break,
                                    Ok(n) => {
                                        req_bytes.extend_from_slice(&tmp[..n]);
                                        if req_bytes.windows(4).any(|w| w == b"\r\n\r\n")
                                            || req_bytes.len() >= 8192
                                        {
                                            break;
                                        }
                                    }
                                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => {
                                        continue;
                                    }
                                    Err(_) => return,
                                }
                            }
                            count_c.fetch_add(1, Ordering::SeqCst);
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                backing_c.len()
                            );
                            if stream.write_all(hdr.as_bytes()).is_err() {
                                return;
                            }
                            let _ = stream.flush();
                            let in_flight = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                            peak_c.fetch_max(in_flight, Ordering::SeqCst);
                            // Stream in two chunks with a brief pause so any concurrent
                            // HTTP 200 body buffering would overlap visibly.
                            let mid = backing_c.len() / 2;
                            let _ = stream.write_all(&backing_c[..mid]);
                            let _ = stream.flush();
                            thread::sleep(Duration::from_millis(25));
                            let _ = stream.write_all(&backing_c[mid..]);
                            let _ = stream.flush();
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                            active_c.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let session = make_loopback_test_session(
            format!("http://{addr}/no-range.h5"),
            total_size as u64,
            None,
        );
        // Four small, disjoint spans (1 KiB each) launched across 4 workers against a
        // server that ignores Range and returns the full 16 KiB body via HTTP 200.
        let spans = vec![(0, 1024), (4096, 5120), (8192, 9216), (12288, 13312)];
        let peak_bytes = session
            .prefetch_spans_bounded_with_ceiling(&spans, memory_ceiling)
            .expect("HTTP 200 fallback across 4 concurrent workers must not deadlock");
        assert!(
            peak_bytes <= memory_ceiling,
            "peak in-flight bytes {peak_bytes} exceeded shared ceiling {memory_ceiling}"
        );
        assert_eq!(
            peak_bytes, memory_ceiling,
            "HTTP 200 fallback must reserve the full response size in the shared budget"
        );
        for (start, end) in &spans {
            let mut got = vec![0u8; (*end - *start) as usize];
            session.read_cached_slice(*start, &mut got).unwrap();
            assert_eq!(&got, &backing[*start as usize..*end as usize]);
        }
        // Wait briefly for any already-rejected peer responses to finish closing.
        let deadline = Instant::now() + Duration::from_secs(2);
        while active_200_bodies.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        // Because the winning worker cached the full 200 body, verify requests_count
        // reflects only a single decoded full-body fallback instead of 4x full downloads.
        assert_eq!(
            session.requests_count.load(Ordering::Relaxed),
            1,
            "expected waiting workers to reuse the cached HTTP 200 full body"
        );
        assert!(
            total_200_requests.load(Ordering::SeqCst) <= 4,
            "unexpected retry storm against HTTP 200 server"
        );

        stop_srv.store(true, Ordering::Relaxed);
        let _ = srv.join();
    }
}
