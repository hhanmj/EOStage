use super::runtime::NativeGisRuntime;
use super::{NativeGisError, NativeGisErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
#[cfg(unix)]
use std::ffi::OsStr;
use std::ffi::{CStr, CString};
use std::fs;
use std::os::raw::{c_char, c_int, c_short, c_uint, c_void};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

type Dataset = *mut c_void;
type RasterBand = *mut c_void;
type Driver = *mut c_void;
type ColorTable = *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct GdalColorEntry {
    c1: c_short,
    c2: c_short,
    c3: c_short,
    c4: c_short,
}

static STAGING_NONCE: AtomicU64 = AtomicU64::new(0);

pub const GLOBAL_PEAK_MEMORY_BUDGET_BYTES: u64 = 512 * 1024 * 1024;
pub const SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES: u64 = 256 * 1024 * 1024;
static GLOBAL_MEMORY_RESERVED_BYTES: AtomicU64 = AtomicU64::new(0);

/// RAII process-wide peak memory reservation shared across GDAL `/vsimem/` mosaics and
/// in-memory MBTiles builds so aggregate transient memory remains strictly bounded.
#[derive(Debug)]
pub struct GlobalMemoryBudgetReservation {
    reserved: u64,
}

impl GlobalMemoryBudgetReservation {
    pub fn try_reserve(bytes: u64, per_op_cap: u64) -> Result<Self, NativeGisError> {
        let clamped_cap = per_op_cap.min(GLOBAL_PEAK_MEMORY_BUDGET_BYTES);
        if bytes > clamped_cap {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!(
                    "单次任务峰值内存预算 ({} MiB) 超过安全上限 ({} MiB)",
                    bytes / (1024 * 1024),
                    clamped_cap / (1024 * 1024)
                ),
            ));
        }
        let mut cur = GLOBAL_MEMORY_RESERVED_BYTES.load(Ordering::Acquire);
        loop {
            let Some(next) = cur.checked_add(bytes) else {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "全局内存预算溢出",
                ));
            };
            if next > GLOBAL_PEAK_MEMORY_BUDGET_BYTES {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!(
                        "并发任务总内存预算超过全局安全上限 ({} MiB)，请稍后重试或缩小导出范围",
                        GLOBAL_PEAK_MEMORY_BUDGET_BYTES / (1024 * 1024)
                    ),
                ));
            }
            match GLOBAL_MEMORY_RESERVED_BYTES.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(Self { reserved: bytes }),
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn try_grow(&mut self, additional: u64, per_op_cap: u64) -> Result<(), NativeGisError> {
        if additional == 0 {
            return Ok(());
        }
        let clamped_cap = per_op_cap.min(GLOBAL_PEAK_MEMORY_BUDGET_BYTES);
        if self
            .reserved
            .checked_add(additional)
            .is_none_or(|total| total > clamped_cap)
        {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!(
                    "单次任务峰值内存超过安全上限 ({} MiB)",
                    clamped_cap / (1024 * 1024)
                ),
            ));
        }
        let mut cur = GLOBAL_MEMORY_RESERVED_BYTES.load(Ordering::Acquire);
        loop {
            let Some(next) = cur.checked_add(additional) else {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "全局内存预算溢出",
                ));
            };
            if next > GLOBAL_PEAK_MEMORY_BUDGET_BYTES {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!(
                        "并发任务总内存预算超过全局安全上限 ({} MiB)",
                        GLOBAL_PEAK_MEMORY_BUDGET_BYTES / (1024 * 1024)
                    ),
                ));
            }
            match GLOBAL_MEMORY_RESERVED_BYTES.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    self.reserved += additional;
                    return Ok(());
                }
                Err(actual) => cur = actual,
            }
        }
    }

    pub fn reserve_additional(
        &mut self,
        add_bytes: u64,
        per_op_cap: u64,
    ) -> Result<(), NativeGisError> {
        self.try_grow(add_bytes, per_op_cap)
    }

    pub fn release_partial(&mut self, bytes: u64) {
        let dec = bytes.min(self.reserved);
        if dec > 0 {
            self.reserved -= dec;
            GLOBAL_MEMORY_RESERVED_BYTES.fetch_sub(dec, Ordering::AcqRel);
        }
    }

    pub fn current_global_reserved_bytes() -> u64 {
        GLOBAL_MEMORY_RESERVED_BYTES.load(Ordering::Acquire)
    }

    pub fn reserved_bytes(&self) -> u64 {
        self.reserved
    }
}

impl Drop for GlobalMemoryBudgetReservation {
    fn drop(&mut self) {
        if self.reserved > 0 {
            GLOBAL_MEMORY_RESERVED_BYTES.fetch_sub(self.reserved, Ordering::AcqRel);
        }
    }
}

pub(crate) enum BoundedReadError {
    Budget(NativeGisError),
    OverLimit,
    Io(std::io::Error),
    Alloc,
}

impl BoundedReadError {
    fn into_native_error(self, max_bytes: u64) -> NativeGisError {
        match self {
            Self::Budget(e) => e,
            Self::OverLimit => error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("文件体积超出安全上限 ({max_bytes} 字节)"),
            ),
            Self::Io(e) => error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("读取数据失败: {e}"),
            ),
            Self::Alloc => error(
                NativeGisErrorCode::DemReprojectionFailed,
                "读取数据内存分配失败",
            ),
        }
    }
}

fn sync_reservation_to_capacity(
    reservation: &mut GlobalMemoryBudgetReservation,
    cap: usize,
    per_op_cap: u64,
) -> Result<(), NativeGisError> {
    let target = cap as u64;
    let cur = reservation.reserved_bytes();
    if cur > target {
        reservation.release_partial(cur - target);
        Ok(())
    } else if cur < target {
        reservation.try_grow(target - cur, per_op_cap)
    } else {
        Ok(())
    }
}

fn compact_vec_within_budget(
    data: Vec<u8>,
    reservation: &mut GlobalMemoryBudgetReservation,
    per_op_cap: u64,
) -> Vec<u8> {
    if data.capacity() <= data.len() {
        return data;
    }
    if data.is_empty() {
        drop(data);
        let empty = Vec::new();
        let _ = sync_reservation_to_capacity(reservation, 0, per_op_cap);
        return empty;
    }
    let exact_len = data.len();
    if reservation.try_grow(exact_len as u64, per_op_cap).is_err() {
        return data;
    }
    let mut compact = Vec::new();
    if compact.try_reserve_exact(exact_len).is_err() {
        let _ = sync_reservation_to_capacity(reservation, data.capacity(), per_op_cap);
        return data;
    }
    compact.extend_from_slice(&data);
    drop(data);
    let _ = sync_reservation_to_capacity(reservation, compact.capacity(), per_op_cap);
    compact
}

pub(crate) fn read_bounded_vec_with_budget<R: std::io::Read>(
    mut reader: R,
    initial_hint: u64,
    max_bytes: u64,
    per_op_cap: u64,
) -> Result<(Vec<u8>, GlobalMemoryBudgetReservation), BoundedReadError> {
    let clamped_cap = per_op_cap.min(GLOBAL_PEAK_MEMORY_BUDGET_BYTES);
    let effective_max = max_bytes.min(clamped_cap);
    let mut reservation = GlobalMemoryBudgetReservation::try_reserve(0, per_op_cap)
        .map_err(BoundedReadError::Budget)?;
    let mut data = Vec::new();
    if initial_hint > 0 && initial_hint <= effective_max {
        reservation
            .try_grow(initial_hint, per_op_cap)
            .map_err(BoundedReadError::Budget)?;
        data.try_reserve_exact(initial_hint as usize)
            .map_err(|_| BoundedReadError::Alloc)?;
        sync_reservation_to_capacity(&mut reservation, data.capacity(), per_op_cap)
            .map_err(BoundedReadError::Budget)?;
    }
    let mut chunk = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(BoundedReadError::Io)?;
        if n == 0 {
            break;
        }
        let next_len = data
            .len()
            .checked_add(n)
            .ok_or(BoundedReadError::OverLimit)?;
        if (next_len as u64) > max_bytes {
            return Err(BoundedReadError::OverLimit);
        }
        if (next_len as u64) > effective_max {
            let need = (next_len as u64).saturating_sub(reservation.reserved_bytes());
            reservation
                .try_grow(need, per_op_cap)
                .map_err(BoundedReadError::Budget)?;
            return Err(BoundedReadError::OverLimit);
        }
        if next_len > data.capacity() {
            let desired_cap = data
                .capacity()
                .saturating_mul(2)
                .max(next_len)
                .min(effective_max as usize);
            // Reserve the full new buffer alongside the live old buffer before reallocating/copying
            // so transient `old_cap + new_cap` peak usage never exceeds the shared memory budget.
            let target_cap = if reservation.try_grow(desired_cap as u64, per_op_cap).is_ok() {
                desired_cap
            } else {
                reservation
                    .try_grow(next_len as u64, per_op_cap)
                    .map_err(BoundedReadError::Budget)?;
                next_len
            };
            let mut new_data = Vec::new();
            new_data
                .try_reserve_exact(target_cap)
                .map_err(|_| BoundedReadError::Alloc)?;
            new_data.extend_from_slice(&data);
            drop(data);
            data = new_data;
            sync_reservation_to_capacity(&mut reservation, data.capacity(), per_op_cap)
                .map_err(BoundedReadError::Budget)?;
        }
        data.extend_from_slice(&chunk[..n]);
    }
    data = compact_vec_within_budget(data, &mut reservation, per_op_cap);
    Ok((data, reservation))
}

/// Heap byte buffer coupled atomically to a `GlobalMemoryBudgetReservation` so callers cannot
/// drop the memory reservation while retaining the decoded or cropped buffer.
#[derive(Debug)]
pub struct ReservedByteBuffer {
    data: Vec<u8>,
    reservation: GlobalMemoryBudgetReservation,
}

impl ReservedByteBuffer {
    pub fn try_from_vec(data: Vec<u8>) -> Result<Self, NativeGisError> {
        let reservation = GlobalMemoryBudgetReservation::try_reserve(
            data.capacity() as u64,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )?;
        Self::from_reserved(data, reservation)
    }

    pub(crate) fn from_reserved(
        data: Vec<u8>,
        mut reservation: GlobalMemoryBudgetReservation,
    ) -> Result<Self, NativeGisError> {
        sync_reservation_to_capacity(
            &mut reservation,
            data.capacity(),
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )?;
        let data =
            compact_vec_within_budget(data, &mut reservation, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES);
        Ok(Self { data, reservation })
    }

    pub fn read_bounded_with_budget<R: std::io::Read>(
        reader: R,
        max_bytes: u64,
        per_op_cap: u64,
    ) -> Result<Self, NativeGisError> {
        let (data, reservation) = read_bounded_vec_with_budget(reader, 0, max_bytes, per_op_cap)
            .map_err(|e| e.into_native_error(max_bytes))?;
        Ok(Self { data, reservation })
    }

    pub fn capacity(&self) -> usize {
        self.data.capacity()
    }

    pub fn reserved_bytes(&self) -> u64 {
        self.reservation.reserved_bytes()
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

impl std::ops::Deref for ReservedByteBuffer {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.data
    }
}

impl AsRef<[u8]> for ReservedByteBuffer {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

const GDAL_OF_RASTER: c_uint = 0x02;
const GDAL_ACCESS_READ_ONLY: c_uint = 0x00;
const GDAL_READ: c_int = 0;
const GDAL_WRITE: c_int = 1;
const GDAL_BYTE: c_int = 1;
const GDAL_INT32: c_int = 5;
const GDAL_FLOAT32: c_int = 6;
const GDAL_FLOAT64: c_int = 7;
const GCI_RED_BAND: c_int = 3;
const GCI_GREEN_BAND: c_int = 4;
const GCI_BLUE_BAND: c_int = 5;
const GCI_ALPHA_BAND: c_int = 6;
const GMF_ALL_VALID: c_int = 0x01;
const GMF_ALPHA: c_int = 0x04;
type GdalGetRasterScale = unsafe extern "C" fn(RasterBand, *mut c_int) -> f64;
type GdalGetRasterOffset = unsafe extern "C" fn(RasterBand, *mut c_int) -> f64;
type GdalGetRasterColorInterpretation = unsafe extern "C" fn(RasterBand) -> c_int;
type GdalSetRasterColorInterpretation = unsafe extern "C" fn(RasterBand, c_int) -> c_int;
type GdalGetRasterColorTable = unsafe extern "C" fn(RasterBand) -> ColorTable;
type GdalGetColorEntryCount = unsafe extern "C" fn(ColorTable) -> c_int;
type GdalGetColorEntry = unsafe extern "C" fn(ColorTable, c_int) -> *const GdalColorEntry;
type GdalGetMaskBand = unsafe extern "C" fn(RasterBand) -> RasterBand;
type GdalGetMaskFlags = unsafe extern "C" fn(RasterBand) -> c_int;

type GdalOpenEx = unsafe extern "C" fn(
    *const c_char,
    c_uint,
    *const *const c_char,
    *const *const c_char,
    *const *const c_char,
) -> Dataset;
type GdalClose = unsafe extern "C" fn(Dataset);
type GdalCloseRet = unsafe extern "C" fn(Dataset) -> c_int;
type GdalFlushCache = unsafe extern "C" fn(Dataset);
type GdalFlushCacheRet = unsafe extern "C" fn(Dataset) -> c_int;
type CplErrorReset = unsafe extern "C" fn();
type CplGetLastErrorType = unsafe extern "C" fn() -> c_int;
type CplGetLastErrorMsg = unsafe extern "C" fn() -> *const c_char;
type GdalVersionInfo = unsafe extern "C" fn(*const c_char) -> *const c_char;

const CPL_CE_FAILURE: c_int = 3;

struct GdalStagedCloseOps {
    flush_void: GdalFlushCache,
    flush_ret: Option<GdalFlushCacheRet>,
    close_void: GdalClose,
    close_ret: Option<GdalCloseRet>,
    error_reset: Option<CplErrorReset>,
    last_error_type: Option<CplGetLastErrorType>,
    last_error_msg: Option<CplGetLastErrorMsg>,
}

impl GdalStagedCloseOps {
    unsafe fn load(runtime: &NativeGisRuntime) -> Result<Self, NativeGisError> {
        let flush_void = *runtime.gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")?;
        let close_void = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let error_reset = runtime
            .gdal_symbol::<CplErrorReset>(b"CPLErrorReset\0")
            .ok()
            .map(|s| *s);
        let last_error_type = runtime
            .gdal_symbol::<CplGetLastErrorType>(b"CPLGetLastErrorType\0")
            .ok()
            .map(|s| *s);
        let last_error_msg = runtime
            .gdal_symbol::<CplGetLastErrorMsg>(b"CPLGetLastErrorMsg\0")
            .ok()
            .map(|s| *s);

        // GDAL 3.7+ changed GDALFlushCache and GDALClose return types from void to CPLErr.
        let returns_cpl_err = runtime
            .gdal_symbol::<GdalVersionInfo>(b"GDALVersionInfo\0")
            .ok()
            .and_then(|sym| {
                let req = CString::new("VERSION_NUM").ok()?;
                let ptr = (*sym)(req.as_ptr());
                if ptr.is_null() {
                    return None;
                }
                CStr::from_ptr(ptr)
                    .to_str()
                    .ok()?
                    .trim()
                    .parse::<u64>()
                    .ok()
            })
            .is_some_and(|v| v >= 3_07_00_00);

        let flush_ret = if returns_cpl_err {
            runtime
                .gdal_symbol::<GdalFlushCacheRet>(b"GDALFlushCache\0")
                .ok()
                .map(|s| *s)
        } else {
            None
        };
        let close_ret = if returns_cpl_err {
            runtime
                .gdal_symbol::<GdalCloseRet>(b"GDALClose\0")
                .ok()
                .map(|s| *s)
        } else {
            None
        };

        Ok(Self {
            flush_void,
            flush_ret,
            close_void,
            close_ret,
            error_reset,
            last_error_type,
            last_error_msg,
        })
    }

    unsafe fn reset_error(&self) {
        if let Some(reset) = self.error_reset {
            reset();
        }
    }

    unsafe fn last_error(&self) -> (c_int, String) {
        let err_type = self.last_error_type.map_or(0, |f| f());
        let msg = self
            .last_error_msg
            .and_then(|f| {
                let ptr = f();
                if ptr.is_null() {
                    None
                } else {
                    Some(CStr::from_ptr(ptr).to_string_lossy().trim().to_owned())
                }
            })
            .unwrap_or_default();
        (err_type, msg)
    }

    unsafe fn flush_checked(&self, ds: Dataset, label: &str) -> Result<(), NativeGisError> {
        self.reset_error();
        let rc = if let Some(flush_ret) = self.flush_ret {
            flush_ret(ds)
        } else {
            (self.flush_void)(ds);
            0
        };
        let (err_type, err_msg) = self.last_error();
        if rc != 0 || err_type >= CPL_CE_FAILURE {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format_gdal_finalize_error(label, "flush", rc, err_type, &err_msg),
            ));
        }
        Ok(())
    }

    unsafe fn flush_close_and_sync(
        &self,
        mut guard: GdalDatasetGuard,
        staged_path: Option<&Path>,
        label: &str,
    ) -> Result<(), NativeGisError> {
        let ds = guard.take_raw();
        if ds.is_null() {
            return Ok(());
        }
        flush_close_and_sync_staged_dataset_with(
            || self.reset_error(),
            || {
                if let Some(flush_ret) = self.flush_ret {
                    flush_ret(ds)
                } else {
                    (self.flush_void)(ds);
                    0
                }
            },
            || {
                if let Some(close_ret) = self.close_ret {
                    close_ret(ds)
                } else {
                    (self.close_void)(ds);
                    0
                }
            },
            || self.last_error(),
            staged_path,
            label,
        )
    }
}

fn format_gdal_finalize_error(
    label: &str,
    stage: &str,
    rc: c_int,
    err_type: c_int,
    err_msg: &str,
) -> String {
    if err_msg.is_empty() {
        format!("{label} {stage} 失败 (rc={rc}, cpl_err_type={err_type})")
    } else {
        format!("{label} {stage} 失败 (rc={rc}, cpl_err_type={err_type}): {err_msg}")
    }
}

fn sync_staged_file_durable(path: &Path, label: &str) -> Result<(), NativeGisError> {
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|e| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{label} 刷盘打开失败: {e}"),
            )
        })?;
    file.sync_all().map_err(|e| {
        error(
            NativeGisErrorCode::DemReprojectionFailed,
            format!("{label} 刷盘同步失败: {e}"),
        )
    })
}

fn flush_close_and_sync_staged_dataset_with<FReset, FFlush, FClose, FLastErr>(
    mut reset_err: FReset,
    mut flush_fn: FFlush,
    mut close_fn: FClose,
    mut last_err_fn: FLastErr,
    staged_path: Option<&Path>,
    label: &str,
) -> Result<(), NativeGisError>
where
    FReset: FnMut(),
    FFlush: FnMut() -> c_int,
    FClose: FnMut() -> c_int,
    FLastErr: FnMut() -> (c_int, String),
{
    reset_err();
    let flush_rc = flush_fn();
    let (flush_err_type, flush_err_msg) = last_err_fn();

    // Always close the dataset handle even if flush failed so Windows/Unix file handles never leak.
    reset_err();
    let close_rc = close_fn();
    let (close_err_type, close_err_msg) = last_err_fn();

    if flush_rc != 0 || flush_err_type >= CPL_CE_FAILURE {
        return Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            format_gdal_finalize_error(label, "flush", flush_rc, flush_err_type, &flush_err_msg),
        ));
    }
    if close_rc != 0 || close_err_type >= CPL_CE_FAILURE {
        return Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            format_gdal_finalize_error(label, "close", close_rc, close_err_type, &close_err_msg),
        ));
    }
    if let Some(path) = staged_path {
        sync_staged_file_durable(path, label)?;
    }
    Ok(())
}
type GdalGetRasterXSize = unsafe extern "C" fn(Dataset) -> c_int;
type GdalGetRasterYSize = unsafe extern "C" fn(Dataset) -> c_int;
type GdalGetRasterCount = unsafe extern "C" fn(Dataset) -> c_int;
type GdalGetProjectionRef = unsafe extern "C" fn(Dataset) -> *const c_char;
type GdalGetGeoTransform = unsafe extern "C" fn(Dataset, *mut f64) -> c_int;
type GdalGetGCPCount = unsafe extern "C" fn(Dataset) -> c_int;
type GdalGetGCPProjection = unsafe extern "C" fn(Dataset) -> *const c_char;
type GdalGetRasterBand = unsafe extern "C" fn(Dataset, c_int) -> RasterBand;
type GdalGetRasterBandXSize = unsafe extern "C" fn(RasterBand) -> c_int;
type GdalGetRasterBandYSize = unsafe extern "C" fn(RasterBand) -> c_int;
type GdalGetOverviewCount = unsafe extern "C" fn(RasterBand) -> c_int;
type GdalGetOverview = unsafe extern "C" fn(RasterBand, c_int) -> RasterBand;
type GdalGetRasterDataType = unsafe extern "C" fn(RasterBand) -> c_int;
type GdalGetRasterNoDataValue = unsafe extern "C" fn(RasterBand, *mut c_int) -> f64;
type GdalGetDatasetDriver = unsafe extern "C" fn(Dataset) -> Driver;
type GdalGetDescription = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type GdalGetMetadataItem =
    unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *const c_char;
type GdalRasterIo = unsafe extern "C" fn(
    RasterBand,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
    *mut c_void,
    c_int,
    c_int,
    c_int,
    c_int,
    c_int,
) -> c_int;
type GdalGetDriverByName = unsafe extern "C" fn(*const c_char) -> Driver;
type GdalCreate = unsafe extern "C" fn(
    Driver,
    *const c_char,
    c_int,
    c_int,
    c_int,
    c_int,
    *const *const c_char,
) -> Dataset;
type GdalSetProjection = unsafe extern "C" fn(Dataset, *const c_char) -> c_int;
type GdalSetGeoTransform = unsafe extern "C" fn(Dataset, *mut f64) -> c_int;
type GdalSetRasterNoDataValue = unsafe extern "C" fn(RasterBand, f64) -> c_int;
type GdalCreateCopy = unsafe extern "C" fn(
    Driver,
    *const c_char,
    Dataset,
    c_int,
    *const *const c_char,
    *const c_void,
    *mut c_void,
) -> Dataset;
type GdalBuildOverviews = unsafe extern "C" fn(
    Dataset,
    *const c_char,
    c_int,
    *const c_int,
    c_int,
    *const c_int,
    *const c_void,
    *mut c_void,
) -> c_int;
type GdalWarpAppOptionsNew = unsafe extern "C" fn(*mut *mut c_char, *mut c_void) -> *mut c_void;
type GdalWarpAppOptionsFree = unsafe extern "C" fn(*mut c_void);
type GdalWarp = unsafe extern "C" fn(
    *const c_char,
    Dataset,
    c_int,
    *mut Dataset,
    *const c_void,
    *mut c_int,
) -> Dataset;

struct GdalWarpOptionsGuard {
    options: *mut c_void,
    free: GdalWarpAppOptionsFree,
}

impl GdalWarpOptionsGuard {
    fn new(options: *mut c_void, free: GdalWarpAppOptionsFree) -> Self {
        Self { options, free }
    }

    fn raw(&self) -> *mut c_void {
        self.options
    }
}

impl Drop for GdalWarpOptionsGuard {
    fn drop(&mut self) {
        if !self.options.is_null() {
            unsafe { (self.free)(self.options) };
        }
    }
}

struct GdalDatasetGuard {
    dataset: Dataset,
    close: GdalClose,
}

impl GdalDatasetGuard {
    fn new(dataset: Dataset, close: GdalClose) -> Self {
        Self { dataset, close }
    }

    fn raw(&self) -> Dataset {
        self.dataset
    }

    fn take_raw(&mut self) -> Dataset {
        std::mem::replace(&mut self.dataset, std::ptr::null_mut())
    }
}

impl Drop for GdalDatasetGuard {
    fn drop(&mut self) {
        if !self.dataset.is_null() {
            unsafe { (self.close)(self.dataset) };
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RasterPixelProbeRequest {
    pub source: String,
    pub lon: f64,
    pub lat: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RasterProcessRequest {
    pub sources: Vec<String>,
    pub output_path: PathBuf,
    pub operation: String,
    #[serde(default)]
    pub crop_bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub band_a: Option<usize>,
    #[serde(default)]
    pub band_b: Option<usize>,
    #[serde(default)]
    pub azimuth_deg: Option<f64>,
    #[serde(default)]
    pub altitude_deg: Option<f64>,
    #[serde(default)]
    pub z_factor: Option<f64>,
    #[serde(default)]
    pub target_crs: Option<String>,
    #[serde(default)]
    pub resampling: Option<String>,
    #[serde(default)]
    pub output_format: Option<String>,
    #[serde(default)]
    pub preserve_dtype: Option<bool>,
    #[serde(default)]
    pub preserve_native_resolution: Option<bool>,
}

fn error(code: NativeGisErrorCode, reason: impl Into<String>) -> NativeGisError {
    NativeGisError::contract(code, reason)
}

fn c_path(
    path: &Path,
    code: NativeGisErrorCode,
    reason: &'static str,
) -> Result<CString, NativeGisError> {
    let text = path.to_str().ok_or_else(|| error(code, reason))?;
    CString::new(text).map_err(|_| error(code, reason))
}

fn gdal_data_type(code: c_int) -> &'static str {
    match code {
        1 => "uint8",
        2 => "uint16",
        3 => "int16",
        4 => "uint32",
        5 => "int32",
        6 => "float32",
        7 => "float64",
        8 => "cint16",
        9 => "cint32",
        10 => "cfloat32",
        11 => "cfloat64",
        _ => "unknown",
    }
}

fn gdal_dtype_byte_size(code: c_int) -> Option<usize> {
    match code {
        1 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        7 => Some(8),
        _ => None,
    }
}

fn read_typed_sample_as_f64(code: c_int, bytes: &[u8]) -> Option<f64> {
    match code {
        1 => bytes.first().map(|&v| f64::from(v)),
        2 => bytes
            .get(..2)
            .and_then(|s| <[u8; 2]>::try_from(s).ok())
            .map(|b| f64::from(u16::from_ne_bytes(b))),
        3 => bytes
            .get(..2)
            .and_then(|s| <[u8; 2]>::try_from(s).ok())
            .map(|b| f64::from(i16::from_ne_bytes(b))),
        4 => bytes
            .get(..4)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .map(|b| f64::from(u32::from_ne_bytes(b))),
        5 => bytes
            .get(..4)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .map(|b| f64::from(i32::from_ne_bytes(b))),
        6 => bytes
            .get(..4)
            .and_then(|s| <[u8; 4]>::try_from(s).ok())
            .map(|b| f64::from(f32::from_ne_bytes(b))),
        7 => bytes
            .get(..8)
            .and_then(|s| <[u8; 8]>::try_from(s).ok())
            .map(f64::from_ne_bytes),
        _ => None,
    }
}

fn normalize_raster_output_format(
    requested: Option<&str>,
    output: &Path,
) -> Result<&'static str, NativeGisError> {
    if let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        return match raw.to_ascii_lowercase().as_str() {
            "gtiff" | "geotiff" | "tif" | "tiff" => Ok("GTiff"),
            "envi" => Ok("ENVI"),
            other => Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("不支持的输出栅格格式: {other} (仅支持 GTiff / ENVI)"),
            )),
        };
    }
    let ext = output
        .extension()
        .and_then(|v| v.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "img" | "dat" | "bsq" | "bil" | "bip" | "envi" => Ok("ENVI"),
        _ => Ok("GTiff"),
    }
}

fn normalize_warp_resampling(requested: Option<&str>) -> Result<&'static str, NativeGisError> {
    match requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None | Some("bilinear") => Ok("bilinear"),
        Some("near" | "nearest") => Ok("near"),
        Some("cubic") => Ok("cubic"),
        Some("cubicspline") => Ok("cubicspline"),
        Some("lanczos") => Ok("lanczos"),
        Some("average") => Ok("average"),
        Some("mode") => Ok("mode"),
        Some("max") => Ok("max"),
        Some("min") => Ok("min"),
        Some("med") => Ok("med"),
        Some("q1") => Ok("q1"),
        Some("q3") => Ok("q3"),
        Some(other) => Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            format!("不支持的重采样方式: {other}"),
        )),
    }
}

struct StagingDirGuard {
    inner: TileStagingDirGuard,
}

impl StagingDirGuard {
    fn create(output: &Path) -> Result<(Self, PathBuf), NativeGisError> {
        let file_name = output
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or_else(|| error(NativeGisErrorCode::DemReprojectionFailed, "输出文件名无效"))?;
        if output
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "输出路径不能包含父目录跳转 (..)",
            ));
        }
        check_no_symlink_ancestors(output, "目标输出父目录路径包含符号链接，拒绝写入")?;
        preflight_output_target(output, &HashSet::new())?;
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法创建栅格处理输出目录",
            )
        })?;
        check_no_symlink_ancestors(output, "目标输出父目录路径包含符号链接，拒绝写入")?;
        let inner = TileStagingDirGuard::create_in(parent, "tmp")?;
        let staging_file = inner.path().join(file_name);
        Ok((Self { inner }, staging_file))
    }

    fn promote_outputs(
        self,
        staging_file: &Path,
        output: &Path,
        driver: &str,
    ) -> Result<(), NativeGisError> {
        self.inner.verify_pinned_identity()?;
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        promote_single_file(staging_file, output)?;
        if driver.eq_ignore_ascii_case("ENVI") {
            if let Ok(entries) = fs::read_dir(self.inner.path()) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if fs::symlink_metadata(&path)
                        .ok()
                        .is_some_and(|m| m.is_file() && !m.file_type().is_symlink())
                        && path
                            .extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("hdr"))
                    {
                        if let Some(hdr_name) = path.file_name() {
                            let dest_hdr = parent.join(hdr_name);
                            promote_single_file(&path, &dest_hdr)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn promote_file_nofollow(
    src: &Path,
    dst: &Path,
    context_label: &str,
) -> Result<(), NativeGisError> {
    use std::io::Write;
    if dst
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            format!("{context_label}: 输出路径包含非法父目录跳转"),
        ));
    }
    #[cfg(unix)]
    {
        let src_name = src.file_name().ok_or_else(|| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 无效暂存文件名"),
            )
        })?;
        let dst_name = dst.file_name().ok_or_else(|| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 无效目标文件名"),
            )
        })?;
        let src_parent = src
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let dst_parent = dst
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let src_dir_fd = unix_dir_io::open_dir_anchored_nofollow(src_parent, false, None)?;
        let dst_dir_fd = unix_dir_io::open_dir_anchored_nofollow(dst_parent, false, None)?;
        unix_dir_io::check_target_not_symlink_or_dir_anchored(dst_dir_fd.as_raw_fd(), dst_name)?;
        if let Ok(Some(st)) = unix_dir_io::fstatat_nofollow(src_dir_fd.as_raw_fd(), src_name) {
            if unix_dir_io::is_symlink_stat(&st) || !unix_dir_io::is_reg_stat(&st) {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("{context_label}: 暂存源文件不是常规文件"),
                ));
            }
        } else {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 暂存源文件不存在"),
            ));
        }
        if unix_dir_io::renameat_anchored(
            src_dir_fd.as_raw_fd(),
            src_name,
            dst_dir_fd.as_raw_fd(),
            dst_name,
        )
        .is_ok()
        {
            return Ok(());
        }
        // Cross-device fallback: open src O_NOFOLLOW, write to O_CREAT|O_EXCL|O_NOFOLLOW tmp in dst_dir_fd, renameat_anchored
        let mut src_f = unix_dir_io::openat_readonly_nofollow(src_dir_fd.as_raw_fd(), src_name)
            .map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("{context_label}: 无法只读打开暂存源文件"),
                )
            })?;
        let tmp_name_str = format!(
            ".{}.prom_{}_{}",
            dst_name.to_string_lossy(),
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        );
        let tmp_name = OsStr::new(&tmp_name_str);
        let mut tmp_f = unix_dir_io::openat_exclusive_write(dst_dir_fd.as_raw_fd(), tmp_name)
            .map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("{context_label}: 无法在目标目录创建独占临时文件"),
                )
            })?;
        let copy_res = (|| -> std::io::Result<()> {
            std::io::copy(&mut src_f, &mut tmp_f)?;
            tmp_f.flush()?;
            tmp_f.sync_all()
        })();
        drop(tmp_f);
        if copy_res.is_err() {
            let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), tmp_name);
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 跨文件系统提交输出失败"),
            ));
        }
        unix_dir_io::check_target_not_symlink_or_dir_anchored(dst_dir_fd.as_raw_fd(), dst_name)?;
        unix_dir_io::renameat_anchored(
            dst_dir_fd.as_raw_fd(),
            tmp_name,
            dst_dir_fd.as_raw_fd(),
            dst_name,
        )
        .map_err(|_| {
            let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), tmp_name);
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 原子提交输出文件失败"),
            )
        })?;
        let _ = unix_dir_io::unlinkat_anchored(src_dir_fd.as_raw_fd(), src_name);
        Ok(())
    }
    #[cfg(not(unix))]
    {
        preflight_output_target(dst, &HashSet::new())?;
        if fs::symlink_metadata(src)
            .ok()
            .is_some_and(|m| !m.file_type().is_file() || is_reparse_or_symlink_meta(&m))
        {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 暂存源文件不是常规文件"),
            ));
        }
        if fs::rename(src, dst).is_ok() {
            return Ok(());
        }
        let dst_parent = dst
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let dst_name = dst.file_name().and_then(|s| s.to_str()).unwrap_or("output");
        let tmp_dst = dst_parent.join(format!(
            ".{dst_name}.prom_{}_{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        let mut src_f = fs::File::open(src).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 无法读取暂存源文件"),
            )
        })?;
        let mut tmp_f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_dst)
            .map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("{context_label}: 无法创建独占临时输出文件"),
                )
            })?;
        let copy_res = (|| -> std::io::Result<()> {
            std::io::copy(&mut src_f, &mut tmp_f)?;
            tmp_f.flush()?;
            tmp_f.sync_all()
        })();
        drop(tmp_f);
        if copy_res.is_err() {
            let _ = fs::remove_file(&tmp_dst);
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 复制临时输出文件失败"),
            ));
        }
        preflight_output_target(dst, &HashSet::new())?;
        fs::rename(&tmp_dst, dst).map_err(|_| {
            let _ = fs::remove_file(&tmp_dst);
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("{context_label}: 原子提交输出文件失败"),
            )
        })?;
        let _ = fs::remove_file(src);
        Ok(())
    }
}

fn promote_single_file(src: &Path, dst: &Path) -> Result<(), NativeGisError> {
    promote_file_nofollow(src, dst, "栅格处理")
}

fn is_valid_nodata(value: f64, nodata: Option<f64>) -> bool {
    value.is_finite()
        && !nodata.is_some_and(|nd| {
            if nd.is_nan() {
                false
            } else {
                (value - nd).abs() <= 1e-5
            }
        })
}

fn build_statistics_json(
    total_pixels: usize,
    valid_count: usize,
    min_val: f64,
    max_val: f64,
    sum_val: f64,
) -> Value {
    let denom = total_pixels.max(1);
    json!({
        "valid_count": valid_count,
        "total_pixels": total_pixels,
        "valid_fraction": (valid_count as f64) / (denom as f64),
        "min": (valid_count > 0).then_some(min_val),
        "max": (valid_count > 0).then_some(max_val),
        "mean": (valid_count > 0).then_some(sum_val / (valid_count as f64)),
    })
}

pub(crate) fn is_wgs84_geographic_crs(projection: &str) -> bool {
    let upper = projection.trim().to_ascii_uppercase();
    if upper.contains("PROJCS[") || upper.contains("PROJCRS[") {
        return false;
    }
    let is_geographic = upper.contains("GEOGCS[")
        || upper.contains("GEOGCRS[")
        || upper == "EPSG:4326"
        || upper == "CRS:84";
    let is_wgs84 = upper.contains("WGS 84")
        || upper.contains("WGS_1984")
        || upper.contains("WGS84")
        || upper.contains("EPSG:4326")
        || upper == "CRS:84"
        || upper.contains("EPSG\",\"4326")
        || upper.contains("EPSG\",4326");
    is_geographic && is_wgs84
}

static AUTHORIZED_LOOPBACK_BRIDGE_PREFIXES: std::sync::Mutex<Vec<String>> =
    std::sync::Mutex::new(Vec::new());

pub struct AuthorizedLoopbackBridgeGuard(String);

impl Drop for AuthorizedLoopbackBridgeGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = AUTHORIZED_LOOPBACK_BRIDGE_PREFIXES.lock() {
            if let Some(pos) = guard.iter().position(|p| p == &self.0) {
                guard.remove(pos);
            }
        }
    }
}

pub fn authorize_loopback_bridge_prefix(
    prefix: impl Into<String>,
) -> AuthorizedLoopbackBridgeGuard {
    let prefix = prefix.into();
    if let Ok(mut guard) = AUTHORIZED_LOOPBACK_BRIDGE_PREFIXES.lock() {
        guard.push(prefix.clone());
    }
    AuthorizedLoopbackBridgeGuard(prefix)
}

pub(crate) fn is_authorized_loopback_bridge_url(url: &str) -> bool {
    if let Ok(guard) = AUTHORIZED_LOOPBACK_BRIDGE_PREFIXES.lock() {
        return guard.iter().any(|prefix| url.starts_with(prefix.as_str()));
    }
    false
}

fn is_forbidden_gdal_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let oct = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_unspecified()
                || v4.is_multicast()
                || (oct[0] == 100 && (oct[1] & 0b1100_0000) == 0b0100_0000)
                || oct[0] == 0
                || oct[0] >= 240
                || (oct[0] == 192 && oct[1] == 0 && (oct[2] == 0 || oct[2] == 2))
                || (oct[0] == 198
                    && (oct[1] == 18 || oct[1] == 19 || (oct[1] == 51 && oct[2] == 100)))
                || (oct[0] == 203 && oct[1] == 0 && oct[2] == 113)
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_gdal_ip(std::net::IpAddr::V4(mapped));
            }
            let segs = v6.segments();
            // Deprecated IPv4-compatible IPv6 (::w.x.y.z)
            if segs[0] == 0
                && segs[1] == 0
                && segs[2] == 0
                && segs[3] == 0
                && segs[4] == 0
                && segs[5] == 0
                && !v6.is_unspecified()
                && !v6.is_loopback()
            {
                let compat_v4 = std::net::Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    (segs[6] & 0xff) as u8,
                    (segs[7] >> 8) as u8,
                    (segs[7] & 0xff) as u8,
                );
                return is_forbidden_gdal_ip(std::net::IpAddr::V4(compat_v4));
            }
            // NAT64 well-known prefix (64:ff9b::/96) and local-use prefix (64:ff9b:1::/48)
            if segs[0] == 0x0064
                && segs[1] == 0xff9b
                && ((segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0) || segs[2] == 1)
            {
                let embedded_v4 = std::net::Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    (segs[6] & 0xff) as u8,
                    (segs[7] >> 8) as u8,
                    (segs[7] & 0xff) as u8,
                );
                return is_forbidden_gdal_ip(std::net::IpAddr::V4(embedded_v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || ((segs[0] & 0xfe00) == 0xfc00)
                || ((segs[0] & 0xffc0) == 0xfe80)
                || ((segs[0] & 0xffc0) == 0xfec0)
                || (segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0)
                || (segs[0] == 0x2001 && segs[1] == 0x0002 && segs[2] == 0)
                || (segs[0] == 0x2001 && segs[1] == 0x0db8)
        }
    }
}

fn parse_non_canonical_ipv4(host: &str) -> Option<std::net::Ipv4Addr> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.is_empty() || parts.len() > 4 || parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for part in &parts {
        let val = if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u64::from_str_radix(hex, 16).ok()?
        } else if part.len() > 1 && part.starts_with('0') {
            if !part.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
                return None;
            }
            u64::from_str_radix(&part[1..], 8).ok()?
        } else if part.bytes().all(|b| b.is_ascii_digit()) {
            part.parse::<u64>().ok()?
        } else {
            return None;
        };
        nums.push(val);
    }
    let last_idx = nums.len() - 1;
    for &n in &nums[..last_idx] {
        if n > 255 {
            return None;
        }
    }
    let shift = 8 * (4 - last_idx);
    let max_last = (1u64 << shift) - 1;
    if nums[last_idx] > max_last {
        return None;
    }
    let mut addr: u32 = 0;
    for (idx, &n) in nums.iter().enumerate() {
        if idx < last_idx {
            addr |= (n as u32) << (24 - 8 * idx);
        } else {
            addr |= n as u32;
        }
    }
    Some(std::net::Ipv4Addr::from(addr))
}

pub(crate) fn ensure_bridged_remote_gdal_url(gdal_source: &str) -> Result<(), NativeGisError> {
    let inner = gdal_source.strip_prefix("/vsicurl/").unwrap_or("");
    validate_remote_gdal_url(inner, true)?;
    if !is_authorized_loopback_bridge_url(inner) {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_UNBRIDGED_REMOTE_GDAL_URL: 远程 /vsicurl/ 数据源必须经 SSRF 安全桥接访问",
        ));
    }
    Ok(())
}

fn validate_remote_gdal_url(url: &str, resolve_dns: bool) -> Result<(), NativeGisError> {
    if is_authorized_loopback_bridge_url(url) {
        return Ok(());
    }
    let rest = url.strip_prefix("https://").ok_or_else(|| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_NON_HTTPS_URL: 远程 /vsicurl/ 数据源仅允许 HTTPS 协议",
        )
    })?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
    if authority.is_empty() || authority.contains('@') {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_CREDENTIALS_OR_EMPTY_HOST: 远程 /vsicurl/ URL 含非法凭据或空主机",
        ));
    }
    let (host_raw, port_opt) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped.find(']').ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "SSRF_REJECTED_INVALID_HOST: IPv6 主机格式无效",
            )
        })?;
        let host = &stripped[..end];
        let after = &stripped[end + 1..];
        let port = if let Some(p_str) = after.strip_prefix(':') {
            Some(p_str.parse::<u16>().map_err(|_| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "SSRF_REJECTED_NONSTANDARD_PORT: 端口无效",
                )
            })?)
        } else if after.is_empty() {
            None
        } else {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "SSRF_REJECTED_INVALID_HOST: 主机格式无效",
            ));
        };
        (host, port)
    } else if let Some((h, p_str)) = authority.rsplit_once(':') {
        let port = p_str.parse::<u16>().map_err(|_| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "SSRF_REJECTED_NONSTANDARD_PORT: 端口无效",
            )
        })?;
        (h, Some(port))
    } else {
        (authority, None)
    };
    if port_opt.is_some_and(|p| p != 443) {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_NONSTANDARD_PORT: 仅允许标准 443 端口",
        ));
    }
    let host_lc = host_raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if host_lc.is_empty()
        || host_lc == "localhost"
        || host_lc.ends_with(".localhost")
        || host_lc.ends_with(".local")
        || host_lc.ends_with(".internal")
        || host_lc.ends_with(".arpa")
        || host_lc.contains('%')
    {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            format!("SSRF_REJECTED_UNTRUSTED_HOST: 拒绝本地或内网域名 {host_lc}"),
        ));
    }
    if let Some(ip) = host_lc
        .parse::<std::net::IpAddr>()
        .ok()
        .or_else(|| parse_non_canonical_ipv4(&host_lc).map(std::net::IpAddr::V4))
    {
        if is_forbidden_gdal_ip(ip) {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                format!("SSRF_REJECTED_PRIVATE_IP: 拒绝私网或保留 IP {host_lc}"),
            ));
        }
    }
    if resolve_dns {
        use std::net::ToSocketAddrs;
        let addrs: Vec<_> = (host_raw, port_opt.unwrap_or(443))
            .to_socket_addrs()
            .map_err(|_| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("SSRF_REJECTED_PRIVATE_OR_UNRESOLVED_HOST: {host_lc}"),
                )
            })?
            .collect();
        if addrs.is_empty() || addrs.iter().any(|a| is_forbidden_gdal_ip(a.ip())) {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                format!("SSRF_REJECTED_PRIVATE_OR_UNRESOLVED_HOST: {host_lc}"),
            ));
        }
    }
    Ok(())
}

pub fn normalize_gdal_source_string(raw: &str) -> Result<(String, bool), NativeGisError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "栅格数据源路径或 URL 不能为空",
        ));
    }
    if let Some(inner) = trimmed.strip_prefix("/vsicurl/") {
        validate_remote_gdal_url(inner, false)?;
        return Ok((trimmed.to_owned(), true));
    }
    if trimmed.starts_with("/vsi") {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "不支持直接传入底层 GDAL /vsi* 虚拟文件系统路径",
        ));
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        validate_remote_gdal_url(trimmed, false)?;
        return Ok((format!("/vsicurl/{trimmed}"), true));
    }
    let path = Path::new(trimmed);
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_RASTER_PATH: 本地栅格路径不能包含上级目录跳转 (..)",
        ));
    }
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vrt"))
    {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_VRT_SOURCE: 禁止直接打开 VRT 外部数据源引用文件",
        ));
    }
    check_no_symlink_ancestors(
        path,
        "UNSAFE_RASTER_PATH: 本地栅格父目录路径包含符号链接，拒绝读取",
    )?;
    let sym_meta = fs::symlink_metadata(path)
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "本地栅格文件不可读"))?;
    #[cfg(unix)]
    if sym_meta.file_type().is_symlink() {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_RASTER_PATH: 拒绝直接打开符号链接栅格文件",
        ));
    }
    #[cfg(not(unix))]
    if is_reparse_or_symlink_meta(&sym_meta) {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_RASTER_PATH: 拒绝直接打开符号链接或重解析点栅格文件",
        ));
    }
    let metadata = fs::metadata(path)
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "本地栅格文件不可读"))?;
    if !metadata.is_file() {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "本地栅格路径不是常规文件",
        ));
    }
    Ok((trimmed.to_owned(), false))
}

pub(crate) unsafe fn configure_gdal_runtime_for_source(
    runtime: &NativeGisRuntime,
    allow_remote_stream: bool,
) -> Result<(), NativeGisError> {
    let retry = if allow_remote_stream { "3" } else { "0" };
    let readdir = if allow_remote_stream {
        "EMPTY_DIR"
    } else {
        "NO"
    };
    let proj_data = c_path(
        &runtime.root().join(&runtime.manifest().proj_data_dir),
        NativeGisErrorCode::GisEngineUnavailable,
        "PROJ 数据目录编码无效",
    )?;
    let gdal_data = c_path(
        &runtime.root().join(&runtime.manifest().gdal_data_dir),
        NativeGisErrorCode::GisEngineUnavailable,
        "GDAL 数据目录编码无效",
    )?;
    runtime.configure_and_register_gdal(
        &[
            ("PROJ_NETWORK", "OFF"),
            ("CPL_CURL_VERBOSE", "NO"),
            ("GDAL_HTTP_MAX_RETRY", retry),
            ("GDAL_HTTP_RETRY_DELAY", "1"),
            ("GDAL_HTTP_TIMEOUT", "30"),
            ("GDAL_HTTP_MERGE_CONSECUTIVE_RANGES", "YES"),
            ("GDAL_HTTP_MULTIPLEX", "YES"),
            ("GDAL_DISABLE_READDIR_ON_OPEN", readdir),
            ("GDAL_DRIVER_PATH", ""),
        ],
        &proj_data,
        &gdal_data,
    )
}

unsafe fn enter_xyz_tile_gdal_scope(
    runtime: &NativeGisRuntime,
) -> Result<super::runtime::ThreadLocalGdalConfigGuard, NativeGisError> {
    let proj_data = c_path(
        &runtime.root().join(&runtime.manifest().proj_data_dir),
        NativeGisErrorCode::GisEngineUnavailable,
        "PROJ 数据目录编码无效",
    )?;
    let gdal_data = c_path(
        &runtime.root().join(&runtime.manifest().gdal_data_dir),
        NativeGisErrorCode::GisEngineUnavailable,
        "GDAL 数据目录编码无效",
    )?;
    runtime.ensure_gdal_registered_with_data_dirs(&proj_data, &gdal_data)?;
    super::runtime::ThreadLocalGdalConfigGuard::push(
        runtime,
        &[
            ("GDAL_DISABLE_READDIR_ON_OPEN", "NO"),
            ("GDAL_ERROR_ON_LIBJPEG_WARNING", "TRUE"),
            ("GDAL_CACHEMAX", "32"),
        ],
    )
}

/// Inspect either a local raster file or a remote COG/STAC asset via `/vsicurl/`
/// Shared GDAL driver allowlist for raster inspection and local preview rendering.
/// Keeps `JP2OpenJPEG` and `HFA` (`.img`) in parity across both paths.
fn raster_inspect_preview_driver_cstrings() -> [CString; 6] {
    [
        CString::new("GTiff").expect("static GDAL driver"),
        CString::new("JP2OpenJPEG").expect("static GDAL driver"),
        CString::new("HFA").expect("static GDAL driver"),
        CString::new("ENVI").expect("static GDAL driver"),
        CString::new("PNG").expect("static GDAL driver"),
        CString::new("JPEG").expect("static GDAL driver"),
    ]
}

unsafe fn inspect_open_gdal_dataset(
    runtime: &NativeGisRuntime,
    guard: &GdalDatasetGuard,
    source_label: &str,
    resolved_gdal_path: String,
    is_remote: bool,
    size_bytes: Option<u64>,
) -> Result<Value, NativeGisError> {
    let width = runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?(guard.raw());
    let height = runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?(guard.raw());
    let count = runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?(guard.raw());
    if width <= 0 || height <= 0 || count <= 0 {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "栅格尺寸或波段数无效",
        ));
    }
    let get_projection = runtime.gdal_symbol::<GdalGetProjectionRef>(b"GDALGetProjectionRef\0")?;
    let projection = get_projection(guard.raw());
    let crs = if projection.is_null() || CStr::from_ptr(projection).to_bytes().is_empty() {
        None
    } else {
        Some(CStr::from_ptr(projection).to_string_lossy().to_string())
    };
    let mut transform = [0.0f64; 6];
    let transform_status = runtime.gdal_symbol::<GdalGetGeoTransform>(b"GDALGetGeoTransform\0")?(
        guard.raw(),
        transform.as_mut_ptr(),
    );
    let driver =
        runtime.gdal_symbol::<GdalGetDatasetDriver>(b"GDALGetDatasetDriver\0")?(guard.raw());
    let get_description = runtime.gdal_symbol::<GdalGetDescription>(b"GDALGetDescription\0")?;
    let driver_name = if driver.is_null() {
        String::new()
    } else {
        let desc = get_description(driver);
        if desc.is_null() {
            String::new()
        } else {
            CStr::from_ptr(desc).to_string_lossy().to_string()
        }
    };
    let get_band = runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
    let get_type = runtime.gdal_symbol::<GdalGetRasterDataType>(b"GDALGetRasterDataType\0")?;
    let get_nodata =
        runtime.gdal_symbol::<GdalGetRasterNoDataValue>(b"GDALGetRasterNoDataValue\0")?;
    let mut dtypes = Vec::new();
    let mut nodata = None;
    for band_index in 1..=count {
        let band = get_band(guard.raw(), band_index);
        if band.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "栅格波段不可读取",
            ));
        }
        dtypes.push(gdal_data_type(get_type(band)));
        if band_index == 1 {
            let mut has_nodata = 0;
            let value = get_nodata(band, &mut has_nodata);
            if has_nodata != 0 {
                nodata = Some(value);
            }
        }
    }
    let get_metadata_item = runtime.gdal_symbol::<GdalGetMetadataItem>(b"GDALGetMetadataItem\0")?;
    let area_or_point_key = CString::new("AREA_OR_POINT").expect("static GDAL metadata key");
    let area_or_point =
        get_metadata_item(guard.raw(), area_or_point_key.as_ptr(), std::ptr::null());
    let area_or_point = (!area_or_point.is_null())
        .then(|| CStr::from_ptr(area_or_point).to_string_lossy().to_string());
    let img_struct_dom = CString::new("IMAGE_STRUCTURE").expect("static GDAL metadata domain");
    let layout_key = CString::new("LAYOUT").expect("static GDAL metadata key");
    let comp_key = CString::new("COMPRESSION").expect("static GDAL metadata key");
    let layout_ptr = get_metadata_item(guard.raw(), layout_key.as_ptr(), img_struct_dom.as_ptr());
    let layout =
        (!layout_ptr.is_null()).then(|| CStr::from_ptr(layout_ptr).to_string_lossy().to_string());
    let comp_ptr = get_metadata_item(guard.raw(), comp_key.as_ptr(), img_struct_dom.as_ptr());
    let compression =
        (!comp_ptr.is_null()).then(|| CStr::from_ptr(comp_ptr).to_string_lossy().to_string());
    let bounds = if transform_status == 0 {
        let west = transform[0];
        let north = transform[3];
        let east = west + transform[1] * f64::from(width) + transform[2] * f64::from(height);
        let south = north + transform[4] * f64::from(width) + transform[5] * f64::from(height);
        Some([
            west.min(east),
            south.min(north),
            west.max(east),
            south.max(north),
        ])
    } else {
        None
    };
    Ok(json!({
        "ok": true,
        "source": source_label,
        "resolved_gdal_path": resolved_gdal_path,
        "is_remote_stream": is_remote,
        "size_bytes": size_bytes,
        "readable": true,
        "metadata": {
            "driver": driver_name,
            "width": width,
            "height": height,
            "count": count,
            "dtype": dtypes,
            "crs": crs,
            "bounds": bounds,
            "geotransform": (transform_status == 0).then_some(transform),
            "pixel_size": (transform_status == 0).then_some([transform[1].abs(), transform[5].abs()]),
            "nodata": nodata,
            "area_or_point": area_or_point,
            "layout": layout,
            "compression": compression,
        }
    }))
}

/// Inspect a local raster strictly through an already-opened, verified no-follow
/// `File` handle so a symlink swap after validation cannot redirect GDAL.
pub(crate) fn inspect_raster_file_handle(
    runtime: &NativeGisRuntime,
    file: &mut fs::File,
    path: &Path,
    max_mem_bytes: u64,
) -> Result<Value, NativeGisError> {
    use std::io::{Read, Seek, SeekFrom};
    let meta = file.metadata().map_err(|_| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "无法读取已打开栅格文件属性",
        )
    })?;
    if !meta.file_type().is_file() || meta.len() == 0 {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "目标栅格文件为空或不是普通文件",
        ));
    }
    let file_len = meta.len();
    let cap_bytes = max_mem_bytes.min(MAX_PREVIEW_MEM_BYTES);
    let _proj_context = runtime.create_proj_context()?;
    let allowed_driver_names = raster_inspect_preview_driver_cstrings();
    let allowed_driver_ptrs = [
        allowed_driver_names[0].as_ptr(),
        allowed_driver_names[1].as_ptr(),
        allowed_driver_names[2].as_ptr(),
        allowed_driver_names[3].as_ptr(),
        allowed_driver_names[4].as_ptr(),
        allowed_driver_names[5].as_ptr(),
        std::ptr::null(),
    ];
    let source_label = path.to_string_lossy().into_owned();

    if file_len > cap_bytes {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            file.seek(SeekFrom::Start(0)).map_err(|_| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法重置栅格文件读取位置",
                )
            })?;
            let fd_path = format!("/dev/fd/{}", file.as_raw_fd());
            let fd_c = CString::new(fd_path.as_str())
                .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "栅格文件描述符无效"))?;
            unsafe {
                configure_gdal_runtime_for_source(runtime, false)?;
                let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
                let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
                let dataset = open(
                    fd_c.as_ptr(),
                    GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                    allowed_driver_ptrs.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                );
                if dataset.is_null() {
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "目标源不是可读取的栅格或远程 COG",
                    ));
                }
                let guard = GdalDatasetGuard::new(dataset, close);
                return inspect_open_gdal_dataset(
                    runtime,
                    &guard,
                    &source_label,
                    fd_path,
                    false,
                    Some(file_len),
                );
            }
        }
        #[cfg(windows)]
        {
            file.seek(SeekFrom::Start(0)).map_err(|_| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法重置栅格文件读取位置",
                )
            })?;
            let (final_path, _locked_handle) =
                windows_handle_io::verify_handle_matches_path_identity(file).ok_or_else(|| {
                    error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "无法校验大栅格文件句柄身份，拒绝直接打开",
                    )
                })?;
            let final_c = c_path(
                &final_path,
                NativeGisErrorCode::DemInvalidRaster,
                "栅格规范路径无效",
            )?;
            let final_label = final_path.to_string_lossy().into_owned();
            unsafe {
                configure_gdal_runtime_for_source(runtime, false)?;
                let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
                let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
                let dataset = open(
                    final_c.as_ptr(),
                    GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                    allowed_driver_ptrs.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                );
                if dataset.is_null() {
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "目标源不是可读取的栅格或远程 COG",
                    ));
                }
                let guard = GdalDatasetGuard::new(dataset, close);
                return inspect_open_gdal_dataset(
                    runtime,
                    &guard,
                    &source_label,
                    final_label,
                    false,
                    Some(file_len),
                );
            }
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "当前平台不支持无拷贝大栅格只读流式检测",
            ));
        }
    }

    file.seek(SeekFrom::Start(0)).map_err(|_| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "无法重置栅格文件读取位置",
        )
    })?;
    let mut mem_buf = Vec::new();
    file.take(cap_bytes + 1)
        .read_to_end(&mut mem_buf)
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "读取栅格文件字节失败"))?;
    if mem_buf.is_empty() || (mem_buf.len() as u64) > cap_bytes {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "预览栅格体积超出安全内存上限，拒绝直接读取",
        ));
    }

    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s.len() <= 12 && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or_else(|| "bin".to_owned());

    unsafe {
        configure_gdal_runtime_for_source(runtime, false)?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let vsi_from_mem =
            *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
        let vsi_close = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
        let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
        let vsi_stem = format!("/vsimem/eostage_inspect_{}_{}", std::process::id(), seq);
        let vsi_path = format!("{vsi_stem}.{ext}");
        let vsi_c = CString::new(vsi_path.as_str()).map_err(|_| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "内部内存栅格路径编码无效",
            )
        })?;
        let fp = vsi_from_mem(
            vsi_c.as_ptr(),
            mem_buf.as_mut_ptr(),
            mem_buf.len() as u64,
            0,
        );
        if fp.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "无法挂载内存栅格缓冲区",
            ));
        }
        let _ = vsi_close(fp);
        let mut vsi_guards = vec![VsiMemBufferGuard {
            vsi_c: vsi_c.clone(),
            unlink_fn: vsi_unlink,
            _buf: mem_buf,
        }];
        const MAX_SIDECAR_BYTES: u64 = 4 * 1024 * 1024;
        for side_ext in ["jgw", "pgw", "wld", "tfw", "prj", "hdr"] {
            let side_path = path.with_extension(side_ext);
            if let Some(mut sf) =
                open_file_readonly_nofollow_capped(&side_path, Some(MAX_SIDECAR_BYTES))
            {
                let mut side_buf = Vec::new();
                if (&mut sf)
                    .take(MAX_SIDECAR_BYTES + 1)
                    .read_to_end(&mut side_buf)
                    .is_ok()
                    && !side_buf.is_empty()
                    && (side_buf.len() as u64) <= MAX_SIDECAR_BYTES
                {
                    if let Ok(side_c) = CString::new(format!("{vsi_stem}.{side_ext}")) {
                        let sfp = vsi_from_mem(
                            side_c.as_ptr(),
                            side_buf.as_mut_ptr(),
                            side_buf.len() as u64,
                            0,
                        );
                        if !sfp.is_null() {
                            let _ = vsi_close(sfp);
                            vsi_guards.push(VsiMemBufferGuard {
                                vsi_c: side_c,
                                unlink_fn: vsi_unlink,
                                _buf: side_buf,
                            });
                        }
                    }
                }
            }
        }
        let dataset = open(
            vsi_c.as_ptr(),
            GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
            allowed_driver_ptrs.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if dataset.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "目标源不是可读取的栅格或远程 COG",
            ));
        }
        let guard = GdalDatasetGuard::new(dataset, close);
        inspect_open_gdal_dataset(
            runtime,
            &guard,
            &source_label,
            vsi_path,
            false,
            Some(file_len),
        )
    }
}

/// Inspect raster metadata (dimensions, CRS, bounds, band dtypes, nodata)
/// using HTTP Range requests without downloading the full file.
pub(crate) fn inspect_raster_source(
    runtime: &NativeGisRuntime,
    source: &str,
) -> Result<Value, NativeGisError> {
    let (gdal_source, is_remote) = normalize_gdal_source_string(source)?;
    if is_remote {
        ensure_bridged_remote_gdal_url(&gdal_source)?;
    }
    let source_c = CString::new(gdal_source.as_str())
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "栅格源编码无效"))?;
    let _proj_context = runtime.create_proj_context()?;
    let allowed_driver_names = raster_inspect_preview_driver_cstrings();
    let allowed_driver_ptrs = [
        allowed_driver_names[0].as_ptr(),
        allowed_driver_names[1].as_ptr(),
        allowed_driver_names[2].as_ptr(),
        allowed_driver_names[3].as_ptr(),
        allowed_driver_names[4].as_ptr(),
        allowed_driver_names[5].as_ptr(),
        std::ptr::null(),
    ];
    unsafe {
        configure_gdal_runtime_for_source(runtime, is_remote)?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let dataset = open(
            source_c.as_ptr(),
            GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
            allowed_driver_ptrs.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if is_remote {
            let _ = configure_gdal_runtime_for_source(runtime, false);
        }
        if dataset.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "目标源不是可读取的栅格或远程 COG",
            ));
        }
        let guard = GdalDatasetGuard::new(dataset, close);
        let size_bytes = if is_remote {
            None
        } else {
            fs::metadata(source.trim()).ok().map(|m| m.len())
        };
        inspect_open_gdal_dataset(
            runtime,
            &guard,
            source.trim(),
            gdal_source,
            is_remote,
            size_bytes,
        )
    }
}

fn decode_band_qa_semantics(band_name: &str, is_nodata: bool, raw: f64) -> Option<String> {
    if is_nodata || !raw.is_finite() {
        return None;
    }
    let upper = band_name.trim().to_ascii_uppercase();
    if upper == "SCL" || upper.contains("SCENE_CLASSIFICATION") {
        let code = raw.round() as i64;
        let label = match code {
            0 => "No Data (无数据)",
            1 => "Saturated / Defective (饱和/缺陷)",
            2 => "Dark Area Pixels (阴影/暗像元)",
            3 => "Cloud Shadows (云阴影)",
            4 => "Vegetation (植被)",
            5 => "Not Vegetated (裸土/建筑)",
            6 => "Water (水体)",
            7 => "Unclassified (未分类)",
            8 => "Cloud Medium Probability (中概率云)",
            9 => "Cloud High Probability (高概率云)",
            10 => "Thin Cirrus (薄卷云)",
            11 => "Snow / Ice (冰雪)",
            _ => "Unknown SCL Class",
        };
        return Some(format!("SCL={code}: {label}"));
    }
    if upper.contains("QA_PIXEL") {
        let bits = raw.round() as u64;
        let flags = [
            (0, "Fill"),
            (1, "Dilated Cloud"),
            (2, "Cirrus"),
            (3, "Cloud"),
            (4, "Cloud Shadow"),
            (5, "Snow"),
            (6, "Clear"),
            (7, "Water"),
        ];
        let active: Vec<&str> = flags
            .iter()
            .filter_map(|(bit, name)| ((bits & (1 << bit)) != 0).then_some(*name))
            .collect();
        return Some(if active.is_empty() {
            format!("QA_PIXEL=0x{bits:04x}")
        } else {
            format!("QA_PIXEL=0x{bits:04x} ({})", active.join(", "))
        });
    }
    None
}

/// Probe a single physical pixel at WGS84 `(lon, lat)` across all bands using
/// PROJ coordinate normalization + full 6-term affine GeoTransform inversion
/// and a `1x1` `GDALRasterIO` read (Pixel Identify / Cursor Probe).
pub(crate) fn probe_raster_pixel(
    runtime: &NativeGisRuntime,
    req: &RasterPixelProbeRequest,
) -> Result<Value, NativeGisError> {
    if !req.lon.is_finite() || !req.lat.is_finite() || req.lon.abs() > 180.0 || req.lat.abs() > 90.0
    {
        return Err(error(
            NativeGisErrorCode::AoiGeometryInvalid,
            "查询坐标 (lon, lat) 超出有效经纬度范围",
        ));
    }
    let (gdal_source, is_remote) = normalize_gdal_source_string(&req.source)?;
    if is_remote {
        ensure_bridged_remote_gdal_url(&gdal_source)?;
    }
    let source_c = CString::new(gdal_source.as_str())
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "栅格源编码无效"))?;
    let proj_context = runtime.create_proj_context()?;
    let allowed_driver_names = [
        CString::new("GTiff").expect("static GDAL driver"),
        CString::new("ENVI").expect("static GDAL driver"),
        CString::new("PNG").expect("static GDAL driver"),
        CString::new("JPEG").expect("static GDAL driver"),
    ];
    let allowed_driver_ptrs = [
        allowed_driver_names[0].as_ptr(),
        allowed_driver_names[1].as_ptr(),
        allowed_driver_names[2].as_ptr(),
        allowed_driver_names[3].as_ptr(),
        std::ptr::null(),
    ];

    unsafe {
        configure_gdal_runtime_for_source(runtime, is_remote)?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let dataset = open(
            source_c.as_ptr(),
            GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
            allowed_driver_ptrs.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if is_remote {
            let _ = configure_gdal_runtime_for_source(runtime, false);
        }
        if dataset.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "目标栅格不可读取或路径不存在",
            ));
        }
        let guard = GdalDatasetGuard::new(dataset, close);
        let width =
            runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?(guard.raw());
        let height =
            runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?(guard.raw());
        let count =
            runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?(guard.raw());
        if width <= 0 || height <= 0 || count <= 0 {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "栅格尺寸或波段数无效",
            ));
        }

        let proj_ptr =
            runtime.gdal_symbol::<GdalGetProjectionRef>(b"GDALGetProjectionRef\0")?(guard.raw());
        let projection = if proj_ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(proj_ptr).to_string_lossy().to_string()
        };
        let mut gt = [0.0_f64; 6];
        let gt_status = runtime.gdal_symbol::<GdalGetGeoTransform>(b"GDALGetGeoTransform\0")?(
            guard.raw(),
            gt.as_mut_ptr(),
        );
        if gt_status != 0 {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "目标栅格缺少有效的仿射地理变换矩阵 (GeoTransform)",
            ));
        }

        let (proj_x, proj_y) = if !projection.trim().is_empty()
            && !is_wgs84_geographic_crs(&projection)
        {
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct ProjCoord {
                x: f64,
                y: f64,
                z: f64,
                t: f64,
            }
            type ProjCreateCrs = unsafe extern "C" fn(
                *mut c_void,
                *const c_char,
                *const c_char,
                *const c_void,
            ) -> *mut c_void;
            type ProjNormalize = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
            type ProjDestroy = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
            type ProjTransFn = unsafe extern "C" fn(*mut c_void, c_int, ProjCoord) -> ProjCoord;

            let src_c = CString::new("EPSG:4326").expect("static EPSG:4326");
            let dst_c = CString::new(projection.trim()).map_err(|_| {
                error(
                    NativeGisErrorCode::DemCrsMissing,
                    "目标坐标系 WKT 包含 NUL 字节",
                )
            })?;
            let crs_create = *runtime.proj_symbol::<ProjCreateCrs>(b"proj_create_crs_to_crs\0")?;
            let normalize =
                *runtime.proj_symbol::<ProjNormalize>(b"proj_normalize_for_visualization\0")?;
            let destroy = *runtime.proj_symbol::<ProjDestroy>(b"proj_destroy\0")?;
            let trans = *runtime.proj_symbol::<ProjTransFn>(b"proj_trans\0")?;

            let op = crs_create(
                proj_context.raw(),
                src_c.as_ptr(),
                dst_c.as_ptr(),
                std::ptr::null(),
            );
            if op.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "无法创建 EPSG:4326 到目标栅格坐标系的 PROJ 变换",
                ));
            }
            let norm = normalize(proj_context.raw(), op);
            let pj = if norm.is_null() {
                op
            } else {
                destroy(op);
                norm
            };
            let out = trans(
                pj,
                1,
                ProjCoord {
                    x: req.lon,
                    y: req.lat,
                    z: 0.0,
                    t: 0.0,
                },
            );
            destroy(pj);
            if !out.x.is_finite() || !out.y.is_finite() {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "指定经纬度无法投影到目标栅格坐标系",
                ));
            }
            (out.x, out.y)
        } else {
            (req.lon, req.lat)
        };

        let det = gt[1] * gt[5] - gt[2] * gt[4];
        if !det.is_finite() || det.abs() < 1e-18 {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "仿射地理变换矩阵不可逆",
            ));
        }
        let dx = proj_x - gt[0];
        let dy = proj_y - gt[3];
        let px = (dx * gt[5] - dy * gt[2]) / det;
        let py = (gt[1] * dy - gt[4] * dx) / det;
        if !px.is_finite() || !py.is_finite() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "反算像元行列号得到非有限值",
            ));
        }
        let col = px.floor() as i64;
        let row = py.floor() as i64;
        let crs_value = (!projection.trim().is_empty()).then_some(projection);

        if col < 0 || row < 0 || col >= i64::from(width) || row >= i64::from(height) {
            return Ok(json!({
                "ok": true,
                "source": req.source.trim(),
                "lon": req.lon,
                "lat": req.lat,
                "projected_coord": [proj_x, proj_y],
                "crs": crs_value,
                "width": width,
                "height": height,
                "in_bounds": false,
                "col": col,
                "row": row,
                "bands": [],
            }));
        }

        let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
        let get_type = *runtime.gdal_symbol::<GdalGetRasterDataType>(b"GDALGetRasterDataType\0")?;
        let get_nodata =
            *runtime.gdal_symbol::<GdalGetRasterNoDataValue>(b"GDALGetRasterNoDataValue\0")?;
        let get_desc = *runtime.gdal_symbol::<GdalGetDescription>(b"GDALGetDescription\0")?;
        let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;
        let get_scale = runtime
            .gdal_symbol::<GdalGetRasterScale>(b"GDALGetRasterScale\0")
            .ok();
        let get_offset = runtime
            .gdal_symbol::<GdalGetRasterOffset>(b"GDALGetRasterOffset\0")
            .ok();

        let mut bands = Vec::with_capacity(usize::try_from(count).unwrap_or(1));
        for band_index in 1..=count {
            let band = get_band(guard.raw(), band_index);
            if band.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "栅格波段句柄为空",
                ));
            }
            let desc_ptr = get_desc(band);
            let band_name = if desc_ptr.is_null() {
                format!("Band {band_index}")
            } else {
                let raw_name = CStr::from_ptr(desc_ptr).to_string_lossy().trim().to_owned();
                if raw_name.is_empty() {
                    format!("Band {band_index}")
                } else {
                    raw_name
                }
            };
            let dtype = gdal_data_type(get_type(band));
            let mut has_nodata = 0;
            let raw_nodata = get_nodata(band, &mut has_nodata);
            let nodata = (has_nodata != 0).then_some(raw_nodata);

            let mut has_scale = 0;
            let scale = match get_scale.as_ref() {
                Some(sym) => {
                    let s = sym(band, &mut has_scale);
                    if has_scale != 0 && s.is_finite() {
                        s
                    } else {
                        1.0
                    }
                }
                None => 1.0,
            };
            let mut has_offset = 0;
            let offset = match get_offset.as_ref() {
                Some(sym) => {
                    let o = sym(band, &mut has_offset);
                    if has_offset != 0 && o.is_finite() {
                        o
                    } else {
                        0.0
                    }
                }
                None => 0.0,
            };

            let mut pixel: f64 = f64::NAN;
            let io_err = raster_io(
                band,
                GDAL_READ,
                col as c_int,
                row as c_int,
                1,
                1,
                (&mut pixel as *mut f64).cast::<c_void>(),
                1,
                1,
                GDAL_FLOAT64,
                0,
                0,
            );
            if io_err != 0 {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("读取第 {band_index} 波段像元失败 (GDAL code {io_err})"),
                ));
            }

            let is_nodata = !pixel.is_finite()
                || nodata.is_some_and(|nd| {
                    if nd.is_nan() {
                        pixel.is_nan()
                    } else {
                        (pixel - nd).abs() <= 1e-9_f64.max(nd.abs() * 1e-9)
                    }
                });
            let physical_value = (!is_nodata).then_some(pixel * scale + offset);
            let qa_semantics = decode_band_qa_semantics(&band_name, is_nodata, pixel);

            bands.push(json!({
                "band": band_index,
                "name": band_name,
                "dtype": dtype,
                "raw_value": pixel.is_finite().then_some(pixel),
                "scale": scale,
                "offset": offset,
                "physical_value": physical_value,
                "nodata": nodata.filter(|nd| nd.is_finite()),
                "is_nodata": is_nodata,
                "qa_semantics": qa_semantics,
            }));
        }

        Ok(json!({
            "ok": true,
            "source": req.source.trim(),
            "lon": req.lon,
            "lat": req.lat,
            "projected_coord": [proj_x, proj_y],
            "crs": crs_value,
            "width": width,
            "height": height,
            "in_bounds": true,
            "col": col,
            "row": row,
            "bands": bands,
        }))
    }
}

unsafe fn open_raster_dataset_ro(
    runtime: &NativeGisRuntime,
    source: &str,
) -> Result<(GdalDatasetGuard, bool), NativeGisError> {
    let (gdal_source, is_remote) = normalize_gdal_source_string(source)?;
    if is_remote {
        ensure_bridged_remote_gdal_url(&gdal_source)?;
    }
    let source_c = CString::new(gdal_source.as_str())
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "栅格源编码无效"))?;
    let allowed_driver_names = [
        CString::new("GTiff").expect("static GDAL driver"),
        CString::new("ENVI").expect("static GDAL driver"),
        CString::new("PNG").expect("static GDAL driver"),
        CString::new("JPEG").expect("static GDAL driver"),
    ];
    let allowed_driver_ptrs = [
        allowed_driver_names[0].as_ptr(),
        allowed_driver_names[1].as_ptr(),
        allowed_driver_names[2].as_ptr(),
        allowed_driver_names[3].as_ptr(),
        std::ptr::null(),
    ];
    configure_gdal_runtime_for_source(runtime, is_remote)?;
    let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
    let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
    let dataset = open(
        source_c.as_ptr(),
        GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
        allowed_driver_ptrs.as_ptr(),
        std::ptr::null(),
        std::ptr::null(),
    );
    if dataset.is_null() {
        let _ = configure_gdal_runtime_for_source(runtime, false);
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "无法打开输入栅格或远程 /vsicurl/ 数据源",
        ));
    }
    Ok((GdalDatasetGuard::new(dataset, close), is_remote))
}

unsafe fn read_dataset_georef(
    runtime: &NativeGisRuntime,
    dataset: Dataset,
) -> Result<(c_int, c_int, c_int, String, [f64; 6]), NativeGisError> {
    let get_width = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
    let get_height = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
    let get_count = *runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?;
    let get_projection = *runtime.gdal_symbol::<GdalGetProjectionRef>(b"GDALGetProjectionRef\0")?;
    let get_transform = *runtime.gdal_symbol::<GdalGetGeoTransform>(b"GDALGetGeoTransform\0")?;
    let full_width = get_width(dataset);
    let full_height = get_height(dataset);
    let band_count = get_count(dataset);
    if full_width <= 0 || full_height <= 0 || band_count <= 0 {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "栅格尺寸或波段数超出有效范围",
        ));
    }
    let proj_ptr = get_projection(dataset);
    let projection = if proj_ptr.is_null() {
        String::new()
    } else {
        CStr::from_ptr(proj_ptr).to_string_lossy().to_string()
    };
    let mut transform = [0.0f64; 6];
    if get_transform(dataset, transform.as_mut_ptr()) != 0
        || transform[1] <= 0.0
        || transform[5] >= 0.0
    {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "栅格缺少有效的北向仿射变换参数",
        ));
    }
    Ok((full_width, full_height, band_count, projection, transform))
}

unsafe fn read_dataset_georef_or_gcp(
    runtime: &NativeGisRuntime,
    dataset: Dataset,
) -> Result<(c_int, c_int, c_int, String, bool), NativeGisError> {
    match read_dataset_georef(runtime, dataset) {
        Ok((w, h, bands, crs, _)) => Ok((w, h, bands, crs, true)),
        Err(orig_err) => {
            let get_width = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
            let get_height = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
            let get_count = *runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?;
            let full_width = get_width(dataset);
            let full_height = get_height(dataset);
            let band_count = get_count(dataset);
            if full_width <= 0 || full_height <= 0 || band_count <= 0 {
                return Err(orig_err);
            }
            let get_gcp_count = *runtime.gdal_symbol::<GdalGetGCPCount>(b"GDALGetGCPCount\0")?;
            if get_gcp_count(dataset) <= 0 {
                return Err(orig_err);
            }
            let get_gcp_proj =
                *runtime.gdal_symbol::<GdalGetGCPProjection>(b"GDALGetGCPProjection\0")?;
            let gcp_proj_ptr = get_gcp_proj(dataset);
            let gcp_proj = if gcp_proj_ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(gcp_proj_ptr).to_string_lossy().to_string()
            };
            if gcp_proj.trim().is_empty() {
                return Err(orig_err);
            }
            Ok((full_width, full_height, band_count, gcp_proj, false))
        }
    }
}

#[allow(clippy::type_complexity)]
fn resolve_crop_window(
    runtime: &NativeGisRuntime,
    full_width: c_int,
    full_height: c_int,
    transform: &[f64; 6],
    projection: &str,
    crop_bbox: Option<[f64; 4]>,
) -> Result<(c_int, c_int, c_int, c_int, c_int, c_int, [f64; 6]), NativeGisError> {
    resolve_crop_window_with_policy(
        runtime,
        full_width,
        full_height,
        transform,
        projection,
        crop_bbox,
        false,
    )
}

#[allow(clippy::type_complexity)]
fn resolve_crop_window_with_policy(
    runtime: &NativeGisRuntime,
    full_width: c_int,
    full_height: c_int,
    transform: &[f64; 6],
    projection: &str,
    crop_bbox: Option<[f64; 4]>,
    preserve_native_resolution: bool,
) -> Result<(c_int, c_int, c_int, c_int, c_int, c_int, [f64; 6]), NativeGisError> {
    let (xoff, yoff, win_w, win_h, win_transform) = if let Some(bbox) = crop_bbox {
        if bbox[0] >= bbox[2] || bbox[1] >= bbox[3] {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "裁剪窗口 bbox 无效 (需满足 west < east 且 south < north)",
            ));
        }
        let is_wgs84_bbox = bbox[0].abs() <= 180.0
            && bbox[2].abs() <= 180.0
            && bbox[1].abs() <= 90.0
            && bbox[3].abs() <= 90.0;
        let is_projected_raster = !projection.trim().is_empty()
            && (!is_wgs84_geographic_crs(projection)
                || transform[0].abs() > 180.0
                || transform[3].abs() > 90.0);
        let eff_bbox = if is_wgs84_bbox && is_projected_raster {
            if let Some(proj_bbox) =
                transform_bbox_with_proj(runtime, "EPSG:4326", projection, bbox)
            {
                proj_bbox
            } else if (projection.contains("Sinusoidal") || projection.contains("6371007"))
                && transform[0].abs() > 1000.0
            {
                const R: f64 = 6_371_007.181;
                let corners = [
                    (bbox[0], bbox[1]),
                    (bbox[2], bbox[1]),
                    (bbox[2], bbox[3]),
                    (bbox[0], bbox[3]),
                ];
                let mut min_x = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for (lon, lat) in corners {
                    let lat_rad = lat.to_radians();
                    let x = R * lon.to_radians() * lat_rad.cos();
                    let y = R * lat_rad;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
                [min_x, min_y, max_x, max_y]
            } else {
                bbox
            }
        } else {
            bbox
        };
        let col0 = ((eff_bbox[0] - transform[0]) / transform[1]).floor() as i64;
        let col1 = ((eff_bbox[2] - transform[0]) / transform[1]).ceil() as i64;
        let row0 = ((eff_bbox[3] - transform[3]) / transform[5]).floor() as i64;
        let row1 = ((eff_bbox[1] - transform[3]) / transform[5]).ceil() as i64;
        let x0 = col0.clamp(0, i64::from(full_width));
        let x1 = col1.clamp(0, i64::from(full_width));
        let y0 = row0.clamp(0, i64::from(full_height));
        let y1 = row1.clamp(0, i64::from(full_height));
        if x1 <= x0 || y1 <= y0 {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "裁剪窗口与源栅格空间范围无交集",
            ));
        }
        let sub_transform = [
            transform[0] + (x0 as f64) * transform[1],
            transform[1],
            0.0,
            transform[3] + (y0 as f64) * transform[5],
            0.0,
            transform[5],
        ];
        (
            x0 as c_int,
            y0 as c_int,
            (x1 - x0) as c_int,
            (y1 - y0) as c_int,
            sub_transform,
        )
    } else {
        (0, 0, full_width, full_height, *transform)
    };

    let (out_w, out_h, out_transform) =
        compute_output_window_dims(win_w, win_h, win_transform, preserve_native_resolution)?;
    Ok((xoff, yoff, win_w, win_h, out_w, out_h, out_transform))
}

const MAX_NATIVE_CROP_DIM: i64 = 8192;

fn compute_output_window_dims(
    win_w: c_int,
    win_h: c_int,
    win_transform: [f64; 6],
    preserve_native_resolution: bool,
) -> Result<(c_int, c_int, [f64; 6]), NativeGisError> {
    if preserve_native_resolution {
        if i64::from(win_w) > MAX_NATIVE_CROP_DIM || i64::from(win_h) > MAX_NATIVE_CROP_DIM {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!(
                    "CROP_EXCEEDS_NATIVE_LIMIT: 所选区域像元尺寸 ({win_w}×{win_h}) 超出单次原生分辨率在线裁剪上限 ({MAX_NATIVE_CROP_DIM}×{MAX_NATIVE_CROP_DIM})，请缩小研究区或显式下载整景 (full)"
                ),
            ));
        }
        return Ok((win_w, win_h, win_transform));
    }
    let max_out_dim: i64 = 4096;
    let (out_w, out_h) = if i64::from(win_w) > max_out_dim || i64::from(win_h) > max_out_dim {
        let scale = (max_out_dim as f64) / (win_w.max(win_h) as f64);
        let ow = ((win_w as f64) * scale).round().max(1.0) as c_int;
        let oh = ((win_h as f64) * scale).round().max(1.0) as c_int;
        (ow.min(4096), oh.min(4096))
    } else {
        (win_w, win_h)
    };
    let mut out_transform = win_transform;
    if out_w != win_w {
        out_transform[1] = win_transform[1] * (f64::from(win_w) / f64::from(out_w));
    }
    if out_h != win_h {
        out_transform[5] = win_transform[5] * (f64::from(win_h) / f64::from(out_h));
    }
    Ok((out_w, out_h, out_transform))
}

#[allow(clippy::type_complexity)]
unsafe fn read_source_window_f32(
    runtime: &NativeGisRuntime,
    source: &str,
    band_index: c_int,
    crop_bbox: Option<[f64; 4]>,
) -> Result<(Vec<f32>, c_int, c_int, [f64; 6], String, Option<f64>, bool), NativeGisError> {
    let (guard, is_remote) = open_raster_dataset_ro(runtime, source)?;
    let (full_width, full_height, band_count, projection, transform) =
        match read_dataset_georef(runtime, guard.raw()) {
            Ok(v) => v,
            Err(err) => {
                let _ = configure_gdal_runtime_for_source(runtime, false);
                return Err(err);
            }
        };
    if band_index < 1 || band_index > band_count {
        let _ = configure_gdal_runtime_for_source(runtime, false);
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "请求波段索引或栅格尺寸超出有效范围",
        ));
    }
    let (xoff, yoff, win_w, win_h, out_w, out_h, out_transform) = match resolve_crop_window(
        runtime,
        full_width,
        full_height,
        &transform,
        &projection,
        crop_bbox,
    ) {
        Ok(v) => v,
        Err(err) => {
            let _ = configure_gdal_runtime_for_source(runtime, false);
            return Err(err);
        }
    };

    let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
    let get_nodata =
        *runtime.gdal_symbol::<GdalGetRasterNoDataValue>(b"GDALGetRasterNoDataValue\0")?;
    let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;
    let band = get_band(guard.raw(), band_index);
    if band.is_null() {
        let _ = configure_gdal_runtime_for_source(runtime, false);
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "无法获取栅格波段句柄",
        ));
    }
    let mut has_nodata = 0;
    let nodata_val = get_nodata(band, &mut has_nodata);
    let nodata = (has_nodata != 0).then_some(nodata_val);

    let mut buffer = vec![0.0f32; (out_w as usize) * (out_h as usize)];
    let status = raster_io(
        band,
        GDAL_READ,
        xoff,
        yoff,
        win_w,
        win_h,
        buffer.as_mut_ptr().cast(),
        out_w,
        out_h,
        GDAL_FLOAT32,
        0,
        0,
    );
    let _ = configure_gdal_runtime_for_source(runtime, false);
    if status != 0 {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "读取栅格窗口像元失败 (GDALRasterIO 错误)",
        ));
    }
    Ok((
        buffer,
        out_w,
        out_h,
        out_transform,
        projection,
        nodata,
        is_remote,
    ))
}

#[allow(clippy::too_many_arguments)]
fn compute_terrain_derivative(
    values: &[f32],
    width: usize,
    height: usize,
    transform: &[f64; 6],
    projection: &str,
    nodata: Option<f64>,
    operation: &str,
    azimuth_deg: f64,
    altitude_deg: f64,
    z_factor: f64,
) -> (Vec<f32>, f32) {
    let out_nodata: f32 = -9999.0;
    let mut out = vec![out_nodata; width * height];
    let is_valid = |v: f32| -> bool {
        v.is_finite()
            && !nodata.is_some_and(|nd| {
                if nd.is_nan() {
                    v.is_nan()
                } else {
                    (f64::from(v) - nd).abs() <= 1e-5
                }
            })
    };
    let is_geographic = is_wgs84_geographic_crs(projection)
        || projection.to_ascii_uppercase().contains("UNIT[\"DEGREE\"")
        || (transform[1].abs() < 0.05 && transform[0].abs() <= 180.0 && transform[3].abs() <= 90.0);

    let az_rad = azimuth_deg.to_radians();
    let alt_rad = altitude_deg.to_radians();
    let zenith_rad = std::f64::consts::FRAC_PI_2 - alt_rad;

    for r in 0..height {
        let lat = transform[3] + (r as f64 + 0.5) * transform[5];
        let (dx, dy) = if is_geographic {
            let cos_lat = lat.to_radians().cos().abs().max(0.05);
            (
                transform[1].abs() * 111_320.0 * cos_lat,
                transform[5].abs() * 111_320.0,
            )
        } else {
            (transform[1].abs().max(1e-6), transform[5].abs().max(1e-6))
        };

        for c in 0..width {
            let center = values[r * width + c];
            if !is_valid(center) {
                continue;
            }
            let r0 = r.saturating_sub(1);
            let r2 = (r + 1).min(height - 1);
            let c0 = c.saturating_sub(1);
            let c2 = (c + 1).min(width - 1);
            let sample = |rr: usize, cc: usize| -> f64 {
                let v = values[rr * width + cc];
                if is_valid(v) {
                    f64::from(v) * z_factor
                } else {
                    f64::from(center) * z_factor
                }
            };
            let z1 = sample(r0, c0);
            let z2 = sample(r0, c);
            let z3 = sample(r0, c2);
            let z4 = sample(r, c0);
            let z5 = sample(r, c);
            let z6 = sample(r, c2);
            let z7 = sample(r2, c0);
            let z8 = sample(r2, c);
            let z9 = sample(r2, c2);

            let dz_dx = ((z3 + 2.0 * z6 + z9) - (z1 + 2.0 * z4 + z7)) / (8.0 * dx);
            let dz_dy = ((z7 + 2.0 * z8 + z9) - (z1 + 2.0 * z2 + z3)) / (8.0 * dy);
            let slope_rad = (dz_dx * dz_dx + dz_dy * dz_dy).sqrt().atan();

            let result_val = match operation {
                "slope" => slope_rad.to_degrees() as f32,
                "aspect" => {
                    if dz_dx.abs() < 1e-12 && dz_dy.abs() < 1e-12 {
                        -1.0
                    } else {
                        let mut deg = dz_dy.atan2(-dz_dx).to_degrees();
                        if deg < 0.0 {
                            deg += 360.0;
                        }
                        let mut compass = 90.0 - deg;
                        if compass < 0.0 {
                            compass += 360.0;
                        }
                        compass as f32
                    }
                }
                "hillshade" => {
                    let aspect_rad = if dz_dx.abs() < 1e-12 && dz_dy.abs() < 1e-12 {
                        0.0
                    } else {
                        let mut a = std::f64::consts::PI * 0.5 - dz_dy.atan2(-dz_dx);
                        if a < 0.0 {
                            a += 2.0 * std::f64::consts::PI;
                        }
                        a
                    };
                    let hs = 255.0
                        * ((zenith_rad.cos() * slope_rad.cos())
                            + (zenith_rad.sin() * slope_rad.sin() * (az_rad - aspect_rad).cos()));
                    hs.clamp(0.0, 255.0) as f32
                }
                "tpi" => {
                    let mean_nbr = (z1 + z2 + z3 + z4 + z6 + z7 + z8 + z9) / 8.0;
                    (z5 - mean_nbr) as f32
                }
                "tri" => {
                    let sum_abs = (z1 - z5).abs()
                        + (z2 - z5).abs()
                        + (z3 - z5).abs()
                        + (z4 - z5).abs()
                        + (z6 - z5).abs()
                        + (z7 - z5).abs()
                        + (z8 - z5).abs()
                        + (z9 - z5).abs();
                    (sum_abs / 8.0) as f32
                }
                "roughness" => {
                    let nbrs = [z1, z2, z3, z4, z5, z6, z7, z8, z9];
                    let min_z = nbrs.iter().copied().fold(f64::INFINITY, f64::min);
                    let max_z = nbrs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                    (max_z - min_z) as f32
                }
                _ => center,
            };
            out[r * width + c] = result_val;
        }
    }
    (out, out_nodata)
}

#[allow(clippy::type_complexity)]
unsafe fn collect_raster_band_stats_f64(
    runtime: &NativeGisRuntime,
    band: RasterBand,
    width: c_int,
    height: c_int,
    nodata: Option<f64>,
) -> Result<(usize, usize, f64, f64, f64), NativeGisError> {
    let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;
    let total_pixels = (width as usize).saturating_mul(height as usize);
    let mut min_val = f64::INFINITY;
    let mut max_val = f64::NEG_INFINITY;
    let mut sum_val = 0.0f64;
    let mut valid_count = 0usize;
    let chunk_rows = 512.min(height).max(1);
    let mut row_buf = vec![0.0f64; (width as usize).saturating_mul(chunk_rows as usize)];
    let mut y = 0;
    while y < height {
        let rows = (height - y).min(chunk_rows);
        let len = (width as usize).saturating_mul(rows as usize);
        if raster_io(
            band,
            GDAL_READ,
            0,
            y,
            width,
            rows,
            row_buf[..len].as_mut_ptr().cast(),
            width,
            rows,
            GDAL_FLOAT64,
            0,
            0,
        ) != 0
        {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "读取输出栅格波段统计像元失败",
            ));
        }
        for &vf in &row_buf[..len] {
            if is_valid_nodata(vf, nodata) {
                min_val = min_val.min(vf);
                max_val = max_val.max(vf);
                sum_val += vf;
                valid_count += 1;
            }
        }
        y += rows;
    }
    Ok((total_pixels, valid_count, min_val, max_val, sum_val))
}

fn execute_exact_dtype_clip_or_translate(
    runtime: &NativeGisRuntime,
    request: &RasterProcessRequest,
    op: &str,
    out_fmt: &str,
) -> Result<Value, NativeGisError> {
    let output = &request.output_path;
    let _proj_ctx = runtime.create_proj_context()?;

    let (
        staging,
        staging_file,
        width,
        height,
        band_count,
        dtypes,
        projection,
        out_transform,
        nodata,
        is_remote,
        stats,
    ) = unsafe {
        let (src_guard, is_remote) = open_raster_dataset_ro(runtime, &request.sources[0])?;
        let (full_width, full_height, src_band_count, projection, transform) =
            match read_dataset_georef(runtime, src_guard.raw()) {
                Ok(v) => v,
                Err(err) => {
                    let _ = configure_gdal_runtime_for_source(runtime, false);
                    return Err(err);
                }
            };
        let (xoff, yoff, win_w, win_h, out_w, out_h, mut out_transform) =
            match resolve_crop_window_with_policy(
                runtime,
                full_width,
                full_height,
                &transform,
                &projection,
                request.crop_bbox,
                request.preserve_native_resolution.unwrap_or(false),
            ) {
                Ok(v) => v,
                Err(err) => {
                    let _ = configure_gdal_runtime_for_source(runtime, false);
                    return Err(err);
                }
            };

        let selected_bands: Vec<c_int> = if let Some(b) = request.band_a {
            if b == 0 || b > src_band_count as usize {
                let _ = configure_gdal_runtime_for_source(runtime, false);
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "请求波段索引超出源栅格波段范围",
                ));
            }
            vec![b as c_int]
        } else {
            (1..=src_band_count).collect()
        };

        let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
        let get_type = *runtime.gdal_symbol::<GdalGetRasterDataType>(b"GDALGetRasterDataType\0")?;
        let get_nodata =
            *runtime.gdal_symbol::<GdalGetRasterNoDataValue>(b"GDALGetRasterNoDataValue\0")?;
        let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;

        let mut band_infos = Vec::with_capacity(selected_bands.len());
        let mut common_dtype: Option<c_int> = None;
        for &band_idx in &selected_bands {
            let band = get_band(src_guard.raw(), band_idx);
            if band.is_null() {
                let _ = configure_gdal_runtime_for_source(runtime, false);
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法获取源栅格波段句柄",
                ));
            }
            let dt = get_type(band);
            if gdal_dtype_byte_size(dt).is_none() {
                let _ = configure_gdal_runtime_for_source(runtime, false);
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("暂不支持无损复制的像元类型: {}", gdal_data_type(dt)),
                ));
            }
            if let Some(prev) = common_dtype {
                if prev != dt {
                    let _ = configure_gdal_runtime_for_source(runtime, false);
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "源栅格各波段像元数据类型不一致，请通过 band_a 指定单波段或关闭 preserve_dtype",
                    ));
                }
            } else {
                common_dtype = Some(dt);
            }
            let mut has_nd = 0;
            let nd_val = get_nodata(band, &mut has_nd);
            band_infos.push((band_idx, band, (has_nd != 0).then_some(nd_val)));
        }
        let dtype_code = common_dtype.ok_or_else(|| {
            let _ = configure_gdal_runtime_for_source(runtime, false);
            error(NativeGisErrorCode::DemInvalidRaster, "未找到可用栅格波段")
        })?;
        let byte_size = gdal_dtype_byte_size(dtype_code).expect("validated dtype");
        let pixel_count = (out_w as usize).saturating_mul(out_h as usize);
        let mut raw_bands: Vec<(Option<f64>, Vec<u8>)> = Vec::with_capacity(band_infos.len());
        for (_, band, nd) in &band_infos {
            let mut raw = vec![0u8; pixel_count.saturating_mul(byte_size)];
            let status = raster_io(
                *band,
                GDAL_READ,
                xoff,
                yoff,
                win_w,
                win_h,
                raw.as_mut_ptr().cast(),
                out_w,
                out_h,
                dtype_code,
                0,
                0,
            );
            if status != 0 {
                let _ = configure_gdal_runtime_for_source(runtime, false);
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "读取栅格窗口原始像元失败 (GDALRasterIO 错误)",
                ));
            }
            raw_bands.push((*nd, raw));
        }
        drop(src_guard);
        let _ = configure_gdal_runtime_for_source(runtime, false);

        let drv_c = CString::new(out_fmt).expect("static GDAL driver");
        let get_driver = *runtime.gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")?;
        let driver = get_driver(drv_c.as_ptr());
        if driver.is_null() {
            return Err(error(
                NativeGisErrorCode::GisDriverUnavailable,
                format!("产品 GDAL runtime 缺少 {out_fmt} 驱动"),
            ));
        }
        let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let (staging, staging_file) = StagingDirGuard::create(output)?;
        let staging_c = c_path(
            &staging_file,
            NativeGisErrorCode::DemReprojectionFailed,
            "栅格处理输出路径编码无效",
        )?;
        let out_ds = create(
            driver,
            staging_c.as_ptr(),
            out_w,
            out_h,
            raw_bands.len() as c_int,
            dtype_code,
            std::ptr::null(),
        );
        if out_ds.is_null() {
            type CplLastErrFn = unsafe extern "C" fn() -> *const c_char;
            let detail = runtime
                .gdal_symbol::<CplLastErrFn>(b"CPLGetLastErrorMsg\0")
                .map(|f| CStr::from_ptr((*f)()).to_string_lossy().into_owned())
                .unwrap_or_default();
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("GDAL 无法创建输出 {out_fmt} 栅格 ({detail})"),
            ));
        }
        let out_guard = GdalDatasetGuard::new(out_ds, close);
        if !projection.is_empty() {
            if let Ok(proj_c) = CString::new(projection.as_str()) {
                let set_proj = *runtime.gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")?;
                let _ = set_proj(out_guard.raw(), proj_c.as_ptr());
            }
        }
        let set_tf = *runtime.gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")?;
        let _ = set_tf(out_guard.raw(), out_transform.as_mut_ptr());
        let set_nd =
            *runtime.gdal_symbol::<GdalSetRasterNoDataValue>(b"GDALSetRasterNoDataValue\0")?;

        let mut band1_stats = (0usize, 0usize, f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
        for (idx, (nd, raw)) in raw_bands.iter().enumerate() {
            let dst_band = get_band(out_guard.raw(), (idx + 1) as c_int);
            if dst_band.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "无法获取输出栅格波段",
                ));
            }
            if let Some(nd_val) = nd {
                let _ = set_nd(dst_band, *nd_val);
            }
            let mut writable = raw.clone();
            if raster_io(
                dst_band,
                GDAL_WRITE,
                0,
                0,
                out_w,
                out_h,
                writable.as_mut_ptr().cast(),
                out_w,
                out_h,
                dtype_code,
                0,
                0,
            ) != 0
            {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "写入输出栅格原始像元失败",
                ));
            }
            if idx == 0 {
                let mut min_v = f64::INFINITY;
                let mut max_v = f64::NEG_INFINITY;
                let mut sum_v = 0.0f64;
                let mut valid_c = 0usize;
                for chunk in raw.chunks_exact(byte_size) {
                    if let Some(vf) = read_typed_sample_as_f64(dtype_code, chunk) {
                        if is_valid_nodata(vf, *nd) {
                            min_v = min_v.min(vf);
                            max_v = max_v.max(vf);
                            sum_v += vf;
                            valid_c += 1;
                        }
                    }
                }
                band1_stats = (pixel_count, valid_c, min_v, max_v, sum_v);
            }
        }
        let flush = *runtime.gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")?;
        flush(out_guard.raw());
        drop(out_guard);

        let dtype_label = gdal_data_type(dtype_code);
        let dtypes = vec![dtype_label; raw_bands.len()];
        let band1_nodata = raw_bands.first().and_then(|(nd, _)| *nd);
        (
            staging,
            staging_file,
            out_w,
            out_h,
            raw_bands.len(),
            dtypes,
            projection,
            out_transform,
            band1_nodata,
            is_remote,
            band1_stats,
        )
    };

    staging.promote_outputs(&staging_file, output, out_fmt)?;
    let bytes_written = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    let west = out_transform[0];
    let north = out_transform[3];
    let east = west + out_transform[1] * f64::from(width);
    let south = north + out_transform[5] * f64::from(height);
    let (total_px, valid_cnt, min_v, max_v, sum_v) = stats;

    Ok(json!({
        "ok": true,
        "executed": true,
        "operation": op,
        "sources": request.sources,
        "is_remote_stream": is_remote,
        "output_path": output,
        "driver": out_fmt,
        "width": width,
        "height": height,
        "band_count": band_count,
        "dtype": dtypes,
        "crs": (!projection.is_empty()).then_some(projection),
        "bounds": [west.min(east), south.min(north), west.max(east), south.max(north)],
        "geotransform": out_transform,
        "nodata": nodata,
        "bytes_written": bytes_written,
        "statistics": build_statistics_json(total_px, valid_cnt, min_v, max_v, sum_v),
    }))
}

fn execute_gdal_warp_operation(
    runtime: &NativeGisRuntime,
    request: &RasterProcessRequest,
    op: &str,
    out_fmt: &str,
) -> Result<Value, NativeGisError> {
    let target_crs = request
        .target_crs
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    if let Some(ref tcrs) = target_crs {
        if tcrs.starts_with('-') || tcrs.contains(['\0', '\r', '\n']) {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "target_crs 参数包含非法前缀或控制字符",
            ));
        }
    }
    if op == "reproject" && target_crs.is_none() {
        return Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            "reproject 操作必须提供非空的 target_crs (例如 EPSG:32650)",
        ));
    }
    let resampling = normalize_warp_resampling(request.resampling.as_deref())?;
    if let Some(bbox) = request.crop_bbox {
        if !bbox.iter().all(|v| v.is_finite()) || bbox[0] >= bbox[2] || bbox[1] >= bbox[3] {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "裁剪窗口 bbox 无效 (需满足 west < east 且 south < north)",
            ));
        }
    }

    let output = &request.output_path;
    let _proj_ctx = runtime.create_proj_context()?;

    let (staging, staging_file, is_remote) = unsafe {
        let mut src_guards = Vec::with_capacity(request.sources.len());
        let mut any_remote = false;
        let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
        let get_type = *runtime.gdal_symbol::<GdalGetRasterDataType>(b"GDALGetRasterDataType\0")?;
        let mut ref_band_count: Option<c_int> = None;
        let mut ref_dtypes: Option<Vec<c_int>> = None;

        for source in &request.sources {
            let (guard, rem) = open_raster_dataset_ro(runtime, source)?;
            any_remote |= rem;
            let (_, _, band_count, crs, _) = match read_dataset_georef_or_gcp(runtime, guard.raw())
            {
                Ok(v) => v,
                Err(err) => {
                    let _ = configure_gdal_runtime_for_source(runtime, false);
                    return Err(err);
                }
            };
            if op == "reproject" && crs.trim().is_empty() {
                let _ = configure_gdal_runtime_for_source(runtime, false);
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "reproject 源栅格缺少坐标系定义 (CRS)",
                ));
            }
            let mut dtypes = Vec::with_capacity(band_count as usize);
            for b in 1..=band_count {
                let band = get_band(guard.raw(), b);
                if band.is_null() {
                    let _ = configure_gdal_runtime_for_source(runtime, false);
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "无法读取输入栅格波段句柄",
                    ));
                }
                dtypes.push(get_type(band));
            }
            if let (Some(expected_cnt), Some(expected_dts)) = (ref_band_count, ref_dtypes.as_ref())
            {
                if band_count != expected_cnt {
                    let _ = configure_gdal_runtime_for_source(runtime, false);
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        format!(
                            "镶嵌输入栅格波段数不一致: 期望 {expected_cnt}，检测到 {band_count}"
                        ),
                    ));
                }
                if &dtypes != expected_dts {
                    let _ = configure_gdal_runtime_for_source(runtime, false);
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "镶嵌输入栅格像元数据类型 (dtype) 不一致，无法直接镶嵌",
                    ));
                }
            } else {
                ref_band_count = Some(band_count);
                ref_dtypes = Some(dtypes);
            }
            src_guards.push(guard);
        }

        configure_gdal_runtime_for_source(runtime, any_remote)?;
        let options_new =
            *runtime.gdal_symbol::<GdalWarpAppOptionsNew>(b"GDALWarpAppOptionsNew\0")?;
        let options_free =
            *runtime.gdal_symbol::<GdalWarpAppOptionsFree>(b"GDALWarpAppOptionsFree\0")?;
        let warp = *runtime.gdal_symbol::<GdalWarp>(b"GDALWarp\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let flush = *runtime.gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")?;

        let mut args = vec![
            "-of".to_owned(),
            out_fmt.to_owned(),
            "-r".to_owned(),
            resampling.to_owned(),
            "-overwrite".to_owned(),
        ];
        if out_fmt == "GTiff" {
            args.push("-co".to_owned());
            args.push("COMPRESS=LZW".to_owned());
        }
        if let Some(ref tcrs) = target_crs {
            args.push("-t_srs".to_owned());
            args.push(tcrs.clone());
        }
        if let Some(bbox) = request.crop_bbox {
            let is_wgs84_bbox = bbox[0].abs() <= 180.0
                && bbox[2].abs() <= 180.0
                && bbox[1].abs() <= 90.0
                && bbox[3].abs() <= 90.0;
            if is_wgs84_bbox {
                args.push("-te_srs".to_owned());
                args.push("EPSG:4326".to_owned());
            }
            args.push("-te".to_owned());
            args.push(bbox[0].to_string());
            args.push(bbox[1].to_string());
            args.push(bbox[2].to_string());
            args.push(bbox[3].to_string());
        }

        let arg_cstrings = args
            .into_iter()
            .map(|v| {
                CString::new(v).map_err(|_| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "GDALWarp 参数包含无效空字符",
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut arg_ptrs = arg_cstrings
            .iter()
            .map(|c| c.as_ptr().cast_mut())
            .collect::<Vec<_>>();
        arg_ptrs.push(std::ptr::null_mut());

        let warp_options = options_new(arg_ptrs.as_mut_ptr(), std::ptr::null_mut());
        if warp_options.is_null() {
            let _ = configure_gdal_runtime_for_source(runtime, false);
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "GDALWarp 无法初始化转换选项",
            ));
        }
        let warp_opts_guard = GdalWarpOptionsGuard::new(warp_options, options_free);
        let (staging, staging_file) = StagingDirGuard::create(output)?;
        let staging_c = c_path(
            &staging_file,
            NativeGisErrorCode::DemReprojectionFailed,
            "GDALWarp 输出路径编码无效",
        )?;
        let mut src_ptrs = src_guards
            .iter()
            .map(GdalDatasetGuard::raw)
            .collect::<Vec<_>>();
        let mut usage_error: c_int = 0;
        let out_ds = warp(
            staging_c.as_ptr(),
            std::ptr::null_mut(),
            src_ptrs.len() as c_int,
            src_ptrs.as_mut_ptr(),
            warp_opts_guard.raw(),
            &mut usage_error,
        );
        let _ = configure_gdal_runtime_for_source(runtime, false);
        if usage_error != 0 || out_ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("GDALWarp 执行 {op} 失败 (usage_error={usage_error})"),
            ));
        }
        let out_guard = GdalDatasetGuard::new(out_ds, close);
        flush(out_guard.raw());
        drop(out_guard);
        drop(src_guards);
        (staging, staging_file, any_remote)
    };

    staging.promote_outputs(&staging_file, output, out_fmt)?;

    let (width, height, band_count, dtypes, projection, transform, nodata, stats) = unsafe {
        let output_str = output.to_str().ok_or_else(|| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "输出路径包含非 UTF-8 字符",
            )
        })?;
        let (out_guard, _) = open_raster_dataset_ro(runtime, output_str)?;
        let (width, height, band_count, projection, transform) =
            read_dataset_georef(runtime, out_guard.raw())?;
        let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
        let get_type = *runtime.gdal_symbol::<GdalGetRasterDataType>(b"GDALGetRasterDataType\0")?;
        let get_nodata =
            *runtime.gdal_symbol::<GdalGetRasterNoDataValue>(b"GDALGetRasterNoDataValue\0")?;
        let mut dtypes = Vec::with_capacity(band_count as usize);
        let mut band1 = std::ptr::null_mut();
        let mut nodata = None;
        for b in 1..=band_count {
            let band = get_band(out_guard.raw(), b);
            if band.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "输出栅格波段不可读取",
                ));
            }
            dtypes.push(gdal_data_type(get_type(band)));
            if b == 1 {
                band1 = band;
                let mut has_nd = 0;
                let nd = get_nodata(band, &mut has_nd);
                if has_nd != 0 {
                    nodata = Some(nd);
                }
            }
        }
        let stats = collect_raster_band_stats_f64(runtime, band1, width, height, nodata)?;
        let _ = configure_gdal_runtime_for_source(runtime, false);
        (
            width,
            height,
            band_count as usize,
            dtypes,
            projection,
            transform,
            nodata,
            stats,
        )
    };

    let bytes_written = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    let west = transform[0];
    let north = transform[3];
    let east = west + transform[1] * f64::from(width);
    let south = north + transform[5] * f64::from(height);
    let (total_px, valid_cnt, min_v, max_v, sum_v) = stats;

    Ok(json!({
        "ok": true,
        "executed": true,
        "operation": op,
        "sources": request.sources,
        "is_remote_stream": is_remote,
        "output_path": output,
        "driver": out_fmt,
        "width": width,
        "height": height,
        "band_count": band_count,
        "dtype": dtypes,
        "crs": (!projection.is_empty()).then_some(projection),
        "bounds": [west.min(east), south.min(north), west.max(east), south.max(north)],
        "geotransform": transform,
        "nodata": nodata,
        "bytes_written": bytes_written,
        "statistics": build_statistics_json(total_px, valid_cnt, min_v, max_v, sum_v),
    }))
}

pub(crate) fn process_raster_window(
    runtime: &NativeGisRuntime,
    request: &RasterProcessRequest,
) -> Result<Value, NativeGisError> {
    if request.sources.is_empty() {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "至少需要提供一个栅格数据源路径或远程 COG URL",
        ));
    }
    let op = request.operation.trim().to_ascii_lowercase();
    let supported_ops = [
        "clip",
        "translate",
        "reproject",
        "mosaic",
        "slope",
        "aspect",
        "hillshade",
        "tpi",
        "tri",
        "roughness",
        "ndvi",
        "ndwi",
        "nbr",
        "band_math",
    ];
    if !supported_ops.contains(&op.as_str()) {
        return Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            format!("不支持的栅格处理算子: {op}"),
        ));
    }

    let output = &request.output_path;
    let out_fmt = normalize_raster_output_format(request.output_format.as_deref(), output)?;
    if output
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            "UNSAFE_RASTER_OUTPUT_PATH: 栅格输出路径不能包含父目录跳转 (..)",
        ));
    }
    check_no_symlink_ancestors(
        output,
        "UNSAFE_RASTER_OUTPUT_PATH: 栅格输出父目录路径包含符号链接，拒绝写入",
    )?;
    preflight_output_target(output, &HashSet::new())?;

    if matches!(op.as_str(), "reproject" | "mosaic") {
        return execute_gdal_warp_operation(runtime, request, &op, out_fmt);
    }
    if matches!(op.as_str(), "clip" | "translate") && request.preserve_dtype.unwrap_or(true) {
        return execute_exact_dtype_clip_or_translate(runtime, request, &op, out_fmt);
    }

    let (out_values, width, height, mut out_transform, projection, out_nodata, is_remote) = unsafe {
        if matches!(op.as_str(), "ndvi" | "ndwi" | "nbr" | "band_math") {
            let (band_a_vals, w_a, h_a, tf_a, proj_a, nd_a, rem_a) = read_source_window_f32(
                runtime,
                &request.sources[0],
                request.band_a.unwrap_or(1) as c_int,
                request.crop_bbox,
            )?;
            let (band_b_vals, w_b, h_b, _, _, nd_b, rem_b) = if request.sources.len() >= 2 {
                read_source_window_f32(
                    runtime,
                    &request.sources[1],
                    request.band_b.unwrap_or(1) as c_int,
                    request.crop_bbox,
                )?
            } else {
                read_source_window_f32(
                    runtime,
                    &request.sources[0],
                    request.band_b.unwrap_or(2) as c_int,
                    request.crop_bbox,
                )?
            };
            if w_a != w_b || h_a != h_b {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "双波段栅格计算的两个输入窗口尺寸不一致",
                ));
            }
            let out_nd: f32 = -9999.0;
            let mut result_buf = vec![out_nd; (w_a as usize) * (h_a as usize)];
            for i in 0..result_buf.len() {
                let a = band_a_vals[i];
                let b = band_b_vals[i];
                let valid_a =
                    a.is_finite() && !nd_a.is_some_and(|nd| (f64::from(a) - nd).abs() <= 1e-5);
                let valid_b =
                    b.is_finite() && !nd_b.is_some_and(|nd| (f64::from(b) - nd).abs() <= 1e-5);
                if !valid_a || !valid_b {
                    continue;
                }
                let denom = a + b;
                if denom.abs() > 1e-6 {
                    result_buf[i] = ((a - b) / denom).clamp(-1.0, 1.0);
                }
            }
            (
                result_buf,
                w_a,
                h_a,
                tf_a,
                proj_a,
                Some(f64::from(out_nd)),
                rem_a || rem_b,
            )
        } else {
            let (vals, w, h, tf, proj, nd, rem) = read_source_window_f32(
                runtime,
                &request.sources[0],
                request.band_a.unwrap_or(1) as c_int,
                request.crop_bbox,
            )?;
            if matches!(op.as_str(), "clip" | "translate") {
                (vals, w, h, tf, proj, nd, rem)
            } else {
                let (derived, derived_nd) = compute_terrain_derivative(
                    &vals,
                    w as usize,
                    h as usize,
                    &tf,
                    &proj,
                    nd,
                    &op,
                    request.azimuth_deg.unwrap_or(315.0),
                    request.altitude_deg.unwrap_or(45.0),
                    request.z_factor.unwrap_or(1.0),
                );
                (derived, w, h, tf, proj, Some(f64::from(derived_nd)), rem)
            }
        }
    };

    let write_res = unsafe {
        configure_gdal_runtime_for_source(runtime, false)?;
        let driver_name = CString::new(out_fmt).expect("static GDAL driver");
        let get_driver = *runtime.gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")?;
        let driver = get_driver(driver_name.as_ptr());
        if driver.is_null() {
            return Err(error(
                NativeGisErrorCode::GisDriverUnavailable,
                format!("产品 GDAL runtime 缺少 {out_fmt} 驱动"),
            ));
        }
        let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let (staging, staging_file) = StagingDirGuard::create(output)?;
        let output_c = c_path(
            &staging_file,
            NativeGisErrorCode::DemReprojectionFailed,
            "栅格处理输出路径编码无效",
        )?;
        let ds = create(
            driver,
            output_c.as_ptr(),
            width,
            height,
            1,
            GDAL_FLOAT32,
            std::ptr::null(),
        );
        if ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "GDAL 无法创建输出 GeoTIFF",
            ));
        }
        let ds_guard = GdalDatasetGuard::new(ds, close);
        if !projection.is_empty() {
            if let Ok(proj_c) = CString::new(projection.as_str()) {
                let set_proj = *runtime.gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")?;
                let _ = set_proj(ds_guard.raw(), proj_c.as_ptr());
            }
        }
        let set_tf = *runtime.gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")?;
        let _ = set_tf(ds_guard.raw(), out_transform.as_mut_ptr());
        let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
        let band = get_band(ds_guard.raw(), 1);
        if band.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法获取输出 GeoTIFF 波段",
            ));
        }
        if let Some(nd) = out_nodata {
            let set_nd =
                *runtime.gdal_symbol::<GdalSetRasterNoDataValue>(b"GDALSetRasterNoDataValue\0")?;
            let _ = set_nd(band, nd);
        }
        let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;
        let mut writable = out_values.clone();
        if raster_io(
            band,
            GDAL_WRITE,
            0,
            0,
            width,
            height,
            writable.as_mut_ptr().cast(),
            width,
            height,
            GDAL_FLOAT32,
            0,
            0,
        ) != 0
        {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "写入输出 GeoTIFF 像元失败",
            ));
        }
        let flush = *runtime.gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")?;
        flush(ds_guard.raw());
        Ok::<_, NativeGisError>((staging, staging_file))
    };
    let (staging, staging_file) = write_res?;
    staging.promote_outputs(&staging_file, output, out_fmt)?;

    let mut min_val = f64::INFINITY;
    let mut max_val = f64::NEG_INFINITY;
    let mut sum_val = 0.0f64;
    let mut valid_count = 0usize;
    for &v in &out_values {
        let vf = f64::from(v);
        if is_valid_nodata(vf, out_nodata) {
            min_val = min_val.min(vf);
            max_val = max_val.max(vf);
            sum_val += vf;
            valid_count += 1;
        }
    }
    let bytes_written = fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    let west = out_transform[0];
    let north = out_transform[3];
    let east = west + out_transform[1] * f64::from(width);
    let south = north + out_transform[5] * f64::from(height);

    Ok(json!({
        "ok": true,
        "executed": true,
        "operation": op,
        "sources": request.sources,
        "is_remote_stream": is_remote,
        "output_path": output,
        "driver": out_fmt,
        "width": width,
        "height": height,
        "band_count": 1,
        "dtype": ["float32"],
        "crs": (!projection.is_empty()).then_some(projection),
        "bounds": [west.min(east), south.min(north), west.max(east), south.max(north)],
        "geotransform": out_transform,
        "nodata": out_nodata,
        "bytes_written": bytes_written,
        "statistics": build_statistics_json(out_values.len(), valid_count, min_val, max_val, sum_val),
    }))
}

#[cfg(unix)]
pub(crate) mod unix_dir_io {
    use super::*;
    use std::io;
    use std::path::Component;

    fn cstr_from_os(s: &OsStr) -> Result<CString, NativeGisError> {
        CString::new(s.as_bytes()).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "输出路径包含空字节，拒绝写入",
            )
        })
    }

    fn cstr_from_os_io(s: &OsStr) -> io::Result<CString> {
        CString::new(s.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL byte"))
    }

    pub(crate) fn fstatat_nofollow(dir_fd: RawFd, name: &OsStr) -> io::Result<Option<libc::stat>> {
        let cname = cstr_from_os_io(name)?;
        let mut st = unsafe { std::mem::zeroed::<libc::stat>() };
        let rc =
            unsafe { libc::fstatat(dir_fd, cname.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
        if rc == 0 {
            return Ok(Some(st));
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(None);
        }
        Err(err)
    }

    pub(crate) fn is_symlink_stat(st: &libc::stat) -> bool {
        (st.st_mode & libc::S_IFMT) == libc::S_IFLNK
    }

    pub(crate) fn is_dir_stat(st: &libc::stat) -> bool {
        (st.st_mode & libc::S_IFMT) == libc::S_IFDIR
    }

    pub(crate) fn is_reg_stat(st: &libc::stat) -> bool {
        (st.st_mode & libc::S_IFMT) == libc::S_IFREG
    }

    pub(crate) fn openat_dir_nofollow(dir_fd: RawFd, name: &OsStr) -> io::Result<OwnedFd> {
        let cname = cstr_from_os_io(name)?;
        let fd = unsafe {
            libc::openat(
                dir_fd,
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    pub(crate) fn mkdirat_anchored(
        dir_fd: RawFd,
        name: &OsStr,
        mode: libc::mode_t,
    ) -> io::Result<()> {
        let cname = cstr_from_os_io(name)?;
        let rc = unsafe { libc::mkdirat(dir_fd, cname.as_ptr(), mode) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[allow(dead_code)]
    pub(crate) fn renameat_anchored(
        src_dir_fd: RawFd,
        src_name: &OsStr,
        dst_dir_fd: RawFd,
        dst_name: &OsStr,
    ) -> io::Result<()> {
        let csrc = cstr_from_os_io(src_name)?;
        let cdst = cstr_from_os_io(dst_name)?;
        let rc = unsafe { libc::renameat(src_dir_fd, csrc.as_ptr(), dst_dir_fd, cdst.as_ptr()) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[allow(dead_code)]
    pub(crate) fn linkat_anchored(
        src_dir_fd: RawFd,
        src_name: &OsStr,
        dst_dir_fd: RawFd,
        dst_name: &OsStr,
    ) -> io::Result<()> {
        let csrc = cstr_from_os_io(src_name)?;
        let cdst = cstr_from_os_io(dst_name)?;
        let rc = unsafe { libc::linkat(src_dir_fd, csrc.as_ptr(), dst_dir_fd, cdst.as_ptr(), 0) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(crate) fn unlinkat_anchored_flags(
        dir_fd: RawFd,
        name: &OsStr,
        flags: libc::c_int,
    ) -> io::Result<()> {
        let cname = cstr_from_os_io(name)?;
        let rc = unsafe { libc::unlinkat(dir_fd, cname.as_ptr(), flags) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(crate) fn unlinkat_anchored(dir_fd: RawFd, name: &OsStr) -> io::Result<()> {
        unlinkat_anchored_flags(dir_fd, name, 0)
    }

    pub(crate) fn remove_dir_contents_anchored(dir_fd: RawFd) -> io::Result<()> {
        let dup_fd = unsafe { libc::fcntl(dir_fd, libc::F_DUPFD_CLOEXEC, 0) };
        if dup_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let dirp = unsafe { libc::fdopendir(dup_fd) };
        if dirp.is_null() {
            let err = io::Error::last_os_error();
            unsafe { libc::close(dup_fd) };
            return Err(err);
        }
        unsafe { libc::rewinddir(dirp) };
        let mut entries: Vec<std::ffi::OsString> = Vec::new();
        loop {
            let ent = unsafe { libc::readdir(dirp) };
            if ent.is_null() {
                break;
            }
            let name_c = unsafe { std::ffi::CStr::from_ptr((*ent).d_name.as_ptr()) };
            let bytes = name_c.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            entries.push(OsStr::from_bytes(bytes).to_os_string());
        }
        unsafe { libc::closedir(dirp) };

        let mut first_err: Option<io::Error> = None;
        for name in entries {
            match fstatat_nofollow(dir_fd, &name) {
                Ok(Some(st)) if is_dir_stat(&st) => {
                    if let Ok(sub_fd) = openat_dir_nofollow(dir_fd, &name) {
                        let _ = remove_dir_contents_anchored(sub_fd.as_raw_fd());
                    }
                    if let Err(e) = unlinkat_anchored_flags(dir_fd, &name, libc::AT_REMOVEDIR) {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
                Ok(Some(_)) => {
                    if let Err(e) = unlinkat_anchored_flags(dir_fd, &name, 0) {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        if let Some(e) = first_err {
            Err(e)
        } else {
            Ok(())
        }
    }

    pub(crate) fn fstat_fd(fd: RawFd) -> io::Result<libc::stat> {
        let mut st = unsafe { std::mem::zeroed::<libc::stat>() };
        let rc = unsafe { libc::fstat(fd, &mut st) };
        if rc == 0 {
            Ok(st)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    #[allow(clippy::unnecessary_cast)]
    pub(crate) fn dev_to_u64(dev: libc::dev_t) -> u64 {
        dev as u64
    }

    pub(crate) fn openat_exclusive_write(dir_fd: RawFd, name: &OsStr) -> io::Result<fs::File> {
        let cname = cstr_from_os_io(name)?;
        let fd = unsafe {
            libc::openat(
                dir_fd,
                cname.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { fs::File::from_raw_fd(fd) })
    }

    /// Open a regular file non-blockingly (`O_NONBLOCK | O_NOFOLLOW | O_CLOEXEC`) and confirm via
    /// `fstat` that it is a regular file so FIFOs / device nodes never block or pass.
    pub(crate) fn openat_readonly_nofollow(dir_fd: RawFd, name: &OsStr) -> io::Result<fs::File> {
        let cname = cstr_from_os_io(name)?;
        let fd = unsafe {
            libc::openat(
                dir_fd,
                cname.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { fs::File::from_raw_fd(fd) };
        let meta = file.metadata()?;
        if !meta.file_type().is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target path is not a regular file",
            ));
        }
        Ok(file)
    }

    pub(super) enum StepOutcome {
        Opened(OwnedFd),
        MissingStopped,
    }

    fn step_open_dir(
        cur_fd: RawFd,
        name: &OsStr,
        create_missing: bool,
        stop_on_missing: bool,
        cur_path: &mut PathBuf,
        mut created_tracker: Option<&mut Vec<PathBuf>>,
    ) -> Result<StepOutcome, NativeGisError> {
        let cname = cstr_from_os(name)?;
        let open_flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let mut fd = unsafe { libc::openat(cur_fd, cname.as_ptr(), open_flags) };
        if fd < 0 {
            let mut errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if errno == libc::ENOENT {
                if stop_on_missing {
                    return Ok(StepOutcome::MissingStopped);
                }
                if create_missing && name != OsStr::new("..") {
                    let mk_rc = unsafe { libc::mkdirat(cur_fd, cname.as_ptr(), 0o777) };
                    if mk_rc == 0 {
                        cur_path.push(name);
                        if let Some(ref mut tracker) = created_tracker {
                            tracker.push(cur_path.clone());
                        }
                        fd = unsafe { libc::openat(cur_fd, cname.as_ptr(), open_flags) };
                        if fd < 0 {
                            errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                        }
                    } else {
                        let mk_err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                        if mk_err == libc::EEXIST {
                            cur_path.push(name);
                            fd = unsafe { libc::openat(cur_fd, cname.as_ptr(), open_flags) };
                            if fd < 0 {
                                errno = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                            }
                        } else {
                            return Err(error(
                                NativeGisErrorCode::DemReprojectionFailed,
                                "无法创建输出父目录",
                            ));
                        }
                    }
                }
            }
            if fd < 0 {
                if errno == libc::ELOOP || errno == libc::ENOTDIR {
                    if let Ok(Some(st)) = fstatat_nofollow(cur_fd, name) {
                        if is_symlink_stat(&st) {
                            return Err(error(
                                NativeGisErrorCode::DemReprojectionFailed,
                                "目标输出父目录路径包含符号链接，拒绝写入",
                            ));
                        }
                        if !is_dir_stat(&st) {
                            return Err(error(
                                NativeGisErrorCode::DemReprojectionFailed,
                                "目标输出父路径不是目录，拒绝写入",
                            ));
                        }
                    }
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出父目录路径包含符号链接或非目录节点，拒绝写入",
                    ));
                }
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "目标输出父目录不可访问或不存在",
                ));
            }
            return Ok(StepOutcome::Opened(unsafe { OwnedFd::from_raw_fd(fd) }));
        }
        cur_path.push(name);
        Ok(StepOutcome::Opened(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    pub(super) fn walk_dir_nofollow(
        dir: &Path,
        create_missing: bool,
        stop_on_missing: bool,
        mut created_tracker: Option<&mut Vec<PathBuf>>,
    ) -> Result<Option<OwnedFd>, NativeGisError> {
        let is_abs = dir.is_absolute();
        let root_c = CString::new(if is_abs { "/" } else { "." }).expect("static path");
        let base_fd = unsafe {
            libc::open(
                root_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if base_fd < 0 {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法打开输出目录句柄",
            ));
        }
        let mut cur_fd = unsafe { OwnedFd::from_raw_fd(base_fd) };
        let mut cur_path = if is_abs {
            PathBuf::from("/")
        } else {
            PathBuf::new()
        };
        let mut first_normal_after_root = is_abs;

        for comp in dir.components() {
            match comp {
                Component::RootDir | Component::CurDir => {}
                Component::ParentDir => {
                    first_normal_after_root = false;
                    match step_open_dir(
                        cur_fd.as_raw_fd(),
                        OsStr::new(".."),
                        false,
                        stop_on_missing,
                        &mut cur_path,
                        None,
                    )? {
                        StepOutcome::Opened(fd) => cur_fd = fd,
                        StepOutcome::MissingStopped => return Ok(None),
                    }
                }
                Component::Normal(name) => {
                    // On macOS, /var, /tmp, /etc are OS root symlinks to /private/{var,tmp,etc}.
                    // Step through /private/<name> with O_NOFOLLOW rather than weakening O_NOFOLLOW.
                    let is_macos_root_alias = cfg!(target_os = "macos")
                        && first_normal_after_root
                        && matches!(name.to_str(), Some("var") | Some("tmp") | Some("etc"));
                    first_normal_after_root = false;
                    if is_macos_root_alias {
                        match step_open_dir(
                            cur_fd.as_raw_fd(),
                            OsStr::new("private"),
                            false,
                            stop_on_missing,
                            &mut cur_path,
                            None,
                        )? {
                            StepOutcome::Opened(fd) => cur_fd = fd,
                            StepOutcome::MissingStopped => return Ok(None),
                        }
                    }
                    match step_open_dir(
                        cur_fd.as_raw_fd(),
                        name,
                        create_missing,
                        stop_on_missing,
                        &mut cur_path,
                        created_tracker.as_deref_mut(),
                    )? {
                        StepOutcome::Opened(fd) => cur_fd = fd,
                        StepOutcome::MissingStopped => return Ok(None),
                    }
                }
                Component::Prefix(_) => {
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "不支持的路径前缀",
                    ));
                }
            }
        }
        Ok(Some(cur_fd))
    }

    pub(crate) fn open_dir_anchored_nofollow(
        dir: &Path,
        create_missing: bool,
        created_tracker: Option<&mut Vec<PathBuf>>,
    ) -> Result<OwnedFd, NativeGisError> {
        walk_dir_nofollow(dir, create_missing, false, created_tracker)?.ok_or_else(|| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "目标输出父目录不可访问或不存在",
            )
        })
    }

    pub(crate) fn check_target_not_symlink_or_dir_anchored(
        dir_fd: RawFd,
        name: &OsStr,
    ) -> Result<bool, NativeGisError> {
        let meta_opt = fstatat_nofollow(dir_fd, name).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法检查目标输出文件状态",
            )
        })?;
        match meta_opt {
            None => Ok(false),
            Some(st) => {
                if is_symlink_stat(&st) {
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出文件为符号链接，拒绝覆盖",
                    ));
                }
                if is_dir_stat(&st) {
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出路径为目录，拒绝覆盖",
                    ));
                }
                if !is_reg_stat(&st) {
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出路径不是常规文件，拒绝覆盖",
                    ));
                }
                Ok(true)
            }
        }
    }

    /// Move `src_name` (in `src_dir_fd`) to `dst_name` (in `dst_dir_fd`) atomically, NEVER replacing
    /// an existing destination (`AlreadyExists` if `dst_name` exists). Falls back to staged same-FS
    /// non-replacing link/rename on `EXDEV`.
    pub(super) fn move_anchored_noreplace(
        src_dir_fd: RawFd,
        src_name: &OsStr,
        dst_dir_fd: RawFd,
        dst_name: &OsStr,
    ) -> io::Result<()> {
        if fstatat_nofollow(dst_dir_fd, dst_name)?.is_some() {
            return Err(io::Error::from(io::ErrorKind::AlreadyExists));
        }
        let csrc = cstr_from_os_io(src_name)?;
        let cdst = cstr_from_os_io(dst_name)?;

        let link_fallback = || -> io::Result<()> {
            let lrc =
                unsafe { libc::linkat(src_dir_fd, csrc.as_ptr(), dst_dir_fd, cdst.as_ptr(), 0) };
            if lrc == 0 {
                let _ = unlinkat_anchored(src_dir_fd, src_name);
                return Ok(());
            }
            Err(io::Error::last_os_error())
        };

        let same_fs_res = {
            #[cfg(target_os = "macos")]
            {
                let rc = unsafe {
                    libc::renameatx_np(
                        src_dir_fd,
                        csrc.as_ptr(),
                        dst_dir_fd,
                        cdst.as_ptr(),
                        libc::RENAME_EXCL,
                    )
                };
                if rc == 0 {
                    Ok(())
                } else {
                    let err = io::Error::last_os_error();
                    if matches!(err.raw_os_error(), Some(libc::ENOTSUP) | Some(libc::EINVAL)) {
                        link_fallback()
                    } else {
                        Err(err)
                    }
                }
            }
            #[cfg(target_os = "linux")]
            {
                let rc = unsafe {
                    libc::syscall(
                        libc::SYS_renameat2,
                        src_dir_fd,
                        csrc.as_ptr(),
                        dst_dir_fd,
                        cdst.as_ptr(),
                        1 as libc::c_uint,
                    )
                };
                if rc == 0 {
                    Ok(())
                } else {
                    let err = io::Error::last_os_error();
                    if matches!(
                        err.raw_os_error(),
                        Some(libc::ENOSYS) | Some(libc::ENOTSUP) | Some(libc::EINVAL)
                    ) {
                        link_fallback()
                    } else {
                        Err(err)
                    }
                }
            }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                link_fallback()
            }
        };

        match same_fs_res {
            Ok(()) => Ok(()),
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                let mut src_file = openat_readonly_nofollow(src_dir_fd, src_name)?;
                let pid = std::process::id();
                let mut tmp_name_os = None;
                let mut tmp_file = None;
                for _ in 0..16 {
                    let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
                    let cand = format!(".eostage_xdev_{pid}_{seq}.tmp");
                    match openat_exclusive_write(dst_dir_fd, OsStr::new(&cand)) {
                        Ok(f) => {
                            tmp_name_os = Some(std::ffi::OsString::from(cand));
                            tmp_file = Some(f);
                            break;
                        }
                        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                        Err(err) => return Err(err),
                    }
                }
                let tmp_name = tmp_name_os
                    .ok_or_else(|| io::Error::other("exhausted cross-device temp names"))?;
                let mut dst_tmp =
                    tmp_file.ok_or_else(|| io::Error::other("missing cross-device temp file"))?;
                if let Err(copy_err) =
                    io::copy(&mut src_file, &mut dst_tmp).and_then(|_| dst_tmp.sync_all())
                {
                    drop(dst_tmp);
                    let _ = unlinkat_anchored(dst_dir_fd, &tmp_name);
                    return Err(copy_err);
                }
                drop(dst_tmp);
                if let Err(rn_err) =
                    move_anchored_noreplace(dst_dir_fd, &tmp_name, dst_dir_fd, dst_name)
                {
                    let _ = unlinkat_anchored(dst_dir_fd, &tmp_name);
                    return Err(rn_err);
                }
                let _ = unlinkat_anchored(src_dir_fd, src_name);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub(super) fn hash_file_sha256(file: &mut fs::File) -> io::Result<(u64, [u8; 32])> {
        use std::io::{Read, Seek};
        file.seek(io::SeekFrom::Start(0))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 16 * 1024];
        let mut total: u64 = 0;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total = total.saturating_add(n as u64);
        }
        let digest: [u8; 32] = hasher.finalize().into();
        Ok((total, digest))
    }

    pub(super) struct DirFlockGuard {
        locked_fds: Vec<RawFd>,
    }

    impl DirFlockGuard {
        pub(super) fn lock_exclusive(fds: &[RawFd]) -> io::Result<Self> {
            let mut items: Vec<(u64, u64, RawFd)> = Vec::with_capacity(fds.len());
            for &fd in fds {
                let st = fstat_fd(fd)?;
                items.push((st.st_dev as u64, st.st_ino as u64, fd));
            }
            items.sort_unstable_by_key(|x| (x.0, x.1));
            items.dedup_by_key(|x| (x.0, x.1));
            let mut guard = Self {
                locked_fds: Vec::with_capacity(items.len()),
            };
            for (_, _, fd) in items {
                loop {
                    let rc = unsafe { libc::flock(fd, libc::LOCK_EX) };
                    if rc == 0 {
                        guard.locked_fds.push(fd);
                        break;
                    }
                    let err = io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::EINTR) {
                        continue;
                    }
                    return Err(err);
                }
            }
            Ok(guard)
        }
    }

    impl Drop for DirFlockGuard {
        fn drop(&mut self) {
            for &fd in self.locked_fds.iter().rev() {
                unsafe {
                    libc::flock(fd, libc::LOCK_UN);
                }
            }
        }
    }
}

#[cfg(not(unix))]
fn dir_publish_lock_key_for_path(dir: &Path) -> Result<String, NativeGisError> {
    let canon = fs::canonicalize(dir).map_err(|e| {
        error(
            NativeGisErrorCode::DemReprojectionFailed,
            format!("无法解析目标输出目录路径 ({}): {e}", dir.display()),
        )
    })?;
    let mut normalized = canon.to_string_lossy().to_lowercase();
    while normalized.len() > 3 && (normalized.ends_with('\\') || normalized.ends_with('/')) {
        normalized.pop();
    }
    let digest: [u8; 32] = Sha256::digest(normalized.as_bytes()).into();
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    Ok(hex)
}

/// Cross-process output-directory publish serialization guard for cooperating same-user instances
/// across all Windows logon sessions and elevation levels (`LockFileEx` on `LOCALAPPDATA\EOStage\dir_locks\`).
#[cfg(not(unix))]
pub struct NonUnixDirPublishLockGuard {
    #[cfg(windows)]
    locked_files: Vec<fs::File>,
    #[cfg(not(windows))]
    guards: Vec<std::sync::MutexGuard<'static, ()>>,
}

#[cfg(all(not(unix), windows))]
#[link(name = "kernel32")]
extern "system" {
    fn LockFileEx(
        h_file: *mut c_void,
        dw_flags: u32,
        dw_reserved: u32,
        n_number_of_bytes_to_lock_low: u32,
        n_number_of_bytes_to_lock_high: u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn UnlockFileEx(
        h_file: *mut c_void,
        dw_reserved: u32,
        n_number_of_bytes_to_unlock_low: u32,
        n_number_of_bytes_to_unlock_high: u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
}

#[cfg(all(not(unix), not(windows)))]
static NON_UNIX_DIR_LOCKS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, &'static std::sync::Mutex<()>>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

#[cfg(not(unix))]
impl NonUnixDirPublishLockGuard {
    pub fn lock_exclusive(dirs: &[&Path]) -> Result<Self, NativeGisError> {
        let mut keys = std::collections::BTreeSet::new();
        for dir in dirs {
            keys.insert(dir_publish_lock_key_for_path(dir)?);
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[repr(C)]
            struct Overlapped {
                internal: usize,
                internal_high: usize,
                offset: u32,
                offset_high: u32,
                h_event: *mut c_void,
            }
            const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;

            let lock_root = std::env::var_os("LOCALAPPDATA")
                .filter(|v| !v.is_empty())
                .map(|v| PathBuf::from(v).join("EOStage").join("dir_locks"))
                .unwrap_or_else(|| std::env::temp_dir().join("eostage_dir_locks"));
            check_no_symlink_ancestors(&lock_root.join("probe.lock"), "无法验证发布锁目录安全性")?;
            fs::create_dir_all(&lock_root).map_err(|e| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("无法创建目标输出目录发布锁目录: {e}"),
                )
            })?;

            let mut guard = Self {
                locked_files: Vec::with_capacity(keys.len()),
            };
            for key_hex in keys {
                let lock_path = lock_root.join(format!("{key_hex}.lock"));
                if let Ok(meta) = fs::symlink_metadata(&lock_path) {
                    if is_reparse_or_symlink_meta(&meta) || meta.is_dir() {
                        return Err(error(
                            NativeGisErrorCode::DemReprojectionFailed,
                            "目标输出目录发布锁路径异常，拒绝使用",
                        ));
                    }
                }
                let file = fs::OpenOptions::new()
                    .create(true)
                    .truncate(false)
                    .read(true)
                    .write(true)
                    .open(&lock_path)
                    .map_err(|e| {
                        error(
                            NativeGisErrorCode::DemReprojectionFailed,
                            format!("无法打开目标输出目录发布锁文件: {e}"),
                        )
                    })?;
                let meta = fs::symlink_metadata(&lock_path).map_err(|e| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        format!("无法校验目标输出目录发布锁文件: {e}"),
                    )
                })?;
                if is_reparse_or_symlink_meta(&meta) || !meta.file_type().is_file() {
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出目录发布锁不是常规文件，拒绝锁定",
                    ));
                }
                let mut ov: Overlapped = unsafe { std::mem::zeroed() };
                let ok = unsafe {
                    LockFileEx(
                        file.as_raw_handle(),
                        LOCKFILE_EXCLUSIVE_LOCK,
                        0,
                        1,
                        0,
                        (&mut ov as *mut Overlapped).cast::<c_void>(),
                    )
                };
                if ok == 0 {
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        format!("无法锁定目标输出目录: {}", std::io::Error::last_os_error()),
                    ));
                }
                guard.locked_files.push(file);
            }
            Ok(guard)
        }
        #[cfg(not(windows))]
        {
            let mut locks: Vec<&'static std::sync::Mutex<()>> = Vec::with_capacity(keys.len());
            {
                let mut map = NON_UNIX_DIR_LOCKS.lock().map_err(|_| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出目录发布锁状态异常",
                    )
                })?;
                for key in keys {
                    let m = *map
                        .entry(key)
                        .or_insert_with(|| Box::leak(Box::new(std::sync::Mutex::new(()))));
                    locks.push(m);
                }
            }
            let mut guards = Vec::with_capacity(locks.len());
            for m in locks {
                guards.push(m.lock().map_err(|_| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出目录发布锁已被污染",
                    )
                })?);
            }
            Ok(Self { guards })
        }
    }
}

#[cfg(not(unix))]
impl Drop for NonUnixDirPublishLockGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            #[repr(C)]
            struct Overlapped {
                internal: usize,
                internal_high: usize,
                offset: u32,
                offset_high: u32,
                h_event: *mut c_void,
            }
            for file in self.locked_files.drain(..).rev() {
                let mut ov: Overlapped = unsafe { std::mem::zeroed() };
                unsafe {
                    let _ = UnlockFileEx(
                        file.as_raw_handle(),
                        0,
                        1,
                        0,
                        (&mut ov as *mut Overlapped).cast::<c_void>(),
                    );
                }
            }
        }
        #[cfg(not(windows))]
        {
            while self.guards.pop().is_some() {}
        }
    }
}

pub(crate) struct TileStagingDirGuard {
    dir: PathBuf,
    preserve: bool,
    #[cfg(unix)]
    dir_fd: Option<OwnedFd>,
    #[cfg(unix)]
    parent_fd: OwnedFd,
    #[cfg(unix)]
    parent_dir: PathBuf,
    #[cfg(unix)]
    dir_name: std::ffi::OsString,
}

impl TileStagingDirGuard {
    pub(crate) fn create_in(parent: &Path, prefix: &str) -> Result<Self, NativeGisError> {
        let base_dir = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        let pid = std::process::id();
        #[cfg(unix)]
        {
            let parent_fd = unix_dir_io::open_dir_anchored_nofollow(base_dir, false, None)?;
            for _ in 0..64 {
                let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
                let cand_name = format!(".eostage_{prefix}_{pid}_{seq}");
                let cand_os = OsStr::new(&cand_name);
                match unix_dir_io::mkdirat_anchored(parent_fd.as_raw_fd(), cand_os, 0o700) {
                    Ok(()) => {
                        let dir_fd =
                            unix_dir_io::openat_dir_nofollow(parent_fd.as_raw_fd(), cand_os)
                                .map_err(|_| {
                                    error(
                                        NativeGisErrorCode::DemReprojectionFailed,
                                        "无法打开已创建的隔离暂存目录句柄",
                                    )
                                })?;
                        return Ok(Self {
                            dir: base_dir.join(&cand_name),
                            preserve: false,
                            dir_fd: Some(dir_fd),
                            parent_fd,
                            parent_dir: base_dir.to_path_buf(),
                            dir_name: cand_os.to_os_string(),
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => {
                        return Err(error(
                            NativeGisErrorCode::DemReprojectionFailed,
                            "无法创建隔离暂存目录",
                        ));
                    }
                }
            }
            Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法分配唯一隔离暂存目录",
            ))
        }
        #[cfg(not(unix))]
        {
            // On Windows, preflight symlink checks + fs::rename govern staging; concurrent
            // NTFS reparse-point swap between preflight and fs::rename is out of scope.
            for _ in 0..64 {
                let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
                let candidate = base_dir.join(format!(".eostage_{prefix}_{pid}_{seq}"));
                match fs::create_dir(&candidate) {
                    Ok(()) => {
                        return Ok(Self {
                            dir: candidate,
                            preserve: false,
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => {
                        return Err(error(
                            NativeGisErrorCode::DemReprojectionFailed,
                            "无法创建隔离暂存目录",
                        ));
                    }
                }
            }
            Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法分配唯一隔离暂存目录",
            ))
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }

    #[cfg(unix)]
    fn dir_fd_raw(&self) -> RawFd {
        self.dir_fd
            .as_ref()
            .expect("staging dir_fd only taken in Drop")
            .as_raw_fd()
    }

    /// Verify that the staging directory and its parent path still resolve to the exact pinned
    /// kernel inodes (`(st_dev, st_ino)`) created by `TileStagingDirGuard::create_in`.
    pub(crate) fn verify_pinned_identity(&self) -> Result<(), NativeGisError> {
        #[cfg(unix)]
        {
            let cur_parent_fd =
                unix_dir_io::open_dir_anchored_nofollow(&self.parent_dir, false, None)?;
            let expected_parent_st =
                unix_dir_io::fstat_fd(self.parent_fd.as_raw_fd()).map_err(|_| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "暂存父目录状态失效",
                    )
                })?;
            let actual_parent_st =
                unix_dir_io::fstat_fd(cur_parent_fd.as_raw_fd()).map_err(|_| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "暂存父目录状态失效",
                    )
                })?;
            if expected_parent_st.st_dev != actual_parent_st.st_dev
                || expected_parent_st.st_ino != actual_parent_st.st_ino
            {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "暂存父目录在写入期间被替换，拒绝发布",
                ));
            }
            let expected_stage_st = unix_dir_io::fstat_fd(self.dir_fd_raw()).map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "暂存目录状态失效",
                )
            })?;
            let actual_stage_st =
                unix_dir_io::fstatat_nofollow(cur_parent_fd.as_raw_fd(), &self.dir_name)
                    .ok()
                    .flatten()
                    .ok_or_else(|| {
                        error(
                            NativeGisErrorCode::DemReprojectionFailed,
                            "暂存目录在写入期间被移除或替换，拒绝发布",
                        )
                    })?;
            if expected_stage_st.st_dev != actual_stage_st.st_dev
                || expected_stage_st.st_ino != actual_stage_st.st_ino
                || !unix_dir_io::is_dir_stat(&actual_stage_st)
            {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "暂存目录在写入期间被替换为非预期对象，拒绝发布",
                ));
            }
        }
        Ok(())
    }

    /// Disarm automatic cleanup so preserved backups remain durably on disk when rollback fails.
    fn preserve_for_recovery(&mut self) -> &Path {
        self.preserve = true;
        &self.dir
    }
}

impl Drop for TileStagingDirGuard {
    fn drop(&mut self) {
        if !self.preserve {
            #[cfg(unix)]
            {
                if let Some(dfd) = self.dir_fd.take() {
                    let _ = unix_dir_io::remove_dir_contents_anchored(dfd.as_raw_fd());
                    drop(dfd);
                }
                let _ = unix_dir_io::unlinkat_anchored_flags(
                    self.parent_fd.as_raw_fd(),
                    &self.dir_name,
                    libc::AT_REMOVEDIR,
                );
            }
            #[cfg(not(unix))]
            {
                let _ = fs::remove_dir_all(&self.dir);
            }
        }
    }
}

#[cfg(not(unix))]
fn collect_nonexistent_ancestors(dir: &Path) -> Vec<PathBuf> {
    let mut created = Vec::new();
    let mut cur = Some(dir);
    while let Some(p) = cur {
        if p.as_os_str().is_empty() || p.exists() {
            break;
        }
        created.push(p.to_path_buf());
        cur = p.parent();
    }
    created
}

struct CreatedDirRollbackGuard(Vec<PathBuf>);

impl CreatedDirRollbackGuard {
    fn arm_for(dir: &Path) -> Result<Self, NativeGisError> {
        #[cfg(unix)]
        {
            let mut created = Vec::new();
            let res = unix_dir_io::open_dir_anchored_nofollow(dir, true, Some(&mut created));
            created.reverse();
            let guard = Self(created);
            let _dir_fd = res?;
            Ok(guard)
        }
        #[cfg(not(unix))]
        {
            let created = collect_nonexistent_ancestors(dir);
            if !created.is_empty() {
                fs::create_dir_all(dir).map_err(|_| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "无法创建拼接 GeoTIFF 输出目录",
                    )
                })?;
            }
            Ok(Self(created))
        }
    }

    fn disarm(&mut self) {
        self.0.clear();
    }
}

impl Drop for CreatedDirRollbackGuard {
    fn drop(&mut self) {
        for d in &self.0 {
            #[cfg(unix)]
            if let Some(dname) = d.file_name() {
                let parent = d
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                if let Ok(pfd) = unix_dir_io::open_dir_anchored_nofollow(parent, false, None) {
                    let _ = unix_dir_io::unlinkat_anchored_flags(
                        pfd.as_raw_fd(),
                        dname,
                        libc::AT_REMOVEDIR,
                    );
                }
            }
            #[cfg(not(unix))]
            {
                let _ = fs::remove_dir(d);
            }
        }
    }
}

fn canonical_path_identity(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
        let resolved_parent = if parent.as_os_str().is_empty() {
            std::env::current_dir()
                .ok()
                .and_then(|cwd| fs::canonicalize(cwd).ok())
        } else {
            fs::canonicalize(parent).ok()
        };
        if let Some(rp) = resolved_parent {
            return rp.join(file_name);
        }
    }
    path.to_path_buf()
}

#[cfg(not(unix))]
fn is_macos_os_root_symlink(_path: &Path) -> bool {
    false
}

#[cfg(not(unix))]
fn is_reparse_or_symlink_meta(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg_attr(unix, allow(dead_code))]
pub(crate) fn check_no_symlink_ancestors(
    target: &Path,
    err_msg: &str,
) -> Result<(), NativeGisError> {
    #[cfg(unix)]
    {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        unix_dir_io::walk_dir_nofollow(parent, false, true, None)
            .map(|_| ())
            .map_err(|e| {
                let detail = e.to_string();
                if detail.contains("符号链接") {
                    error(NativeGisErrorCode::DemReprojectionFailed, err_msg)
                } else {
                    e
                }
            })
    }
    #[cfg(not(unix))]
    {
        for ancestor in target.ancestors().skip(1) {
            if ancestor.as_os_str().is_empty() || is_macos_os_root_symlink(ancestor) {
                break;
            }
            if let Ok(meta) = fs::symlink_metadata(ancestor) {
                if is_reparse_or_symlink_meta(&meta) {
                    return Err(error(NativeGisErrorCode::DemReprojectionFailed, err_msg));
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn preflight_output_target(
    target: &Path,
    protected_sources: &HashSet<PathBuf>,
) -> Result<(), NativeGisError> {
    #[cfg(unix)]
    {
        let file_name = target.file_name().ok_or_else(|| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "目标输出路径缺少文件名，拒绝覆盖",
            )
        })?;
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if let Some(dir_fd) = unix_dir_io::walk_dir_nofollow(parent, false, true, None)? {
            unix_dir_io::check_target_not_symlink_or_dir_anchored(dir_fd.as_raw_fd(), file_name)?;
        }
    }
    #[cfg(not(unix))]
    {
        check_no_symlink_ancestors(target, "目标输出父目录路径包含符号链接，拒绝写入")?;
        if let Ok(meta) = fs::symlink_metadata(target) {
            if is_reparse_or_symlink_meta(&meta) {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "目标输出文件为符号链接，拒绝覆盖",
                ));
            }
            if meta.is_dir() {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "目标输出路径为目录，拒绝覆盖",
                ));
            }
        }
    }
    if !protected_sources.is_empty() && protected_sources.contains(&canonical_path_identity(target))
    {
        return Err(error(
            NativeGisErrorCode::DemReprojectionFailed,
            "目标输出路径与输入瓦片路径冲突，拒绝覆盖",
        ));
    }
    Ok(())
}

fn remove_aux_xml_if_safe(
    target: &Path,
    protected_sources: &HashSet<PathBuf>,
    #[cfg(unix)] pinned_parent_fd: Option<RawFd>,
) {
    let mut aux_os = target.as_os_str().to_os_string();
    aux_os.push(".aux.xml");
    let aux_path = PathBuf::from(aux_os);
    if !protected_sources.is_empty()
        && protected_sources.contains(&canonical_path_identity(&aux_path))
    {
        return;
    }
    #[cfg(unix)]
    {
        let Some(aux_name) = aux_path.file_name() else {
            return;
        };
        let owned_parent;
        let parent_fd = match pinned_parent_fd {
            Some(fd) => fd,
            None => {
                let parent = aux_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let Ok(fd) = unix_dir_io::open_dir_anchored_nofollow(parent, false, None) else {
                    return;
                };
                owned_parent = fd;
                owned_parent.as_raw_fd()
            }
        };
        if let Ok(Some(st)) = unix_dir_io::fstatat_nofollow(parent_fd, aux_name) {
            if unix_dir_io::is_reg_stat(&st) {
                let _ = unix_dir_io::unlinkat_anchored(parent_fd, aux_name);
            }
        }
    }
    #[cfg(not(unix))]
    {
        if let Ok(meta) = fs::symlink_metadata(&aux_path) {
            if meta.file_type().is_file() {
                let _ = fs::remove_file(&aux_path);
            }
        }
    }
}

#[cfg(not(unix))]
#[derive(Clone, Copy, PartialEq, Eq)]
struct NonUnixFileId {
    #[cfg(windows)]
    vol_serial: u32,
    #[cfg(windows)]
    file_index_high: u32,
    #[cfg(windows)]
    file_index_low: u32,
}

#[cfg(not(unix))]
fn read_non_unix_file_id(f: &fs::File) -> Result<NonUnixFileId, std::io::Error> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct ByHandleFileInformation {
            dw_file_attributes: u32,
            ft_creation_time: [u32; 2],
            ft_last_access_time: [u32; 2],
            ft_last_write_time: [u32; 2],
            dw_volume_serial_number: u32,
            n_file_size_high: u32,
            n_file_size_low: u32,
            n_number_of_links: u32,
            n_file_index_high: u32,
            n_file_index_low: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetFileInformationByHandle(
                h_file: *mut c_void,
                lp_file_information: *mut ByHandleFileInformation,
            ) -> i32;
        }
        let mut info: ByHandleFileInformation = unsafe { std::mem::zeroed() };
        let rc = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) };
        if rc == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(NonUnixFileId {
            vol_serial: info.dw_volume_serial_number,
            file_index_high: info.n_file_index_high,
            file_index_low: info.n_file_index_low,
        })
    }
    #[cfg(not(windows))]
    {
        let _ = f;
        Ok(NonUnixFileId {})
    }
}

#[cfg(not(unix))]
fn hash_and_id_file_non_unix(
    path: &Path,
) -> Result<(NonUnixFileId, u64, [u8; 32]), std::io::Error> {
    use std::io::Read;
    let meta = fs::symlink_metadata(path)?;
    if is_reparse_or_symlink_meta(&meta) || !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "target is not a regular file",
        ));
    }
    let mut f = fs::File::open(path)?;
    let file_id = read_non_unix_file_id(&f)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((file_id, total, hasher.finalize().into()))
}

#[cfg(not(unix))]
fn move_file_noreplace_non_unix(src: &Path, dst: &Path) -> Result<(), std::io::Error> {
    if let Ok(meta) = fs::symlink_metadata(dst) {
        if is_reparse_or_symlink_meta(&meta) || meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "destination is symlink or directory",
            ));
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(
                lp_existing_file_name: *const u16,
                lp_new_file_name: *const u16,
                dw_flags: u32,
            ) -> i32;
        }
        let src_w: Vec<u16> = src
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let dst_w: Vec<u16> = dst
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // Omit MOVEFILE_REPLACE_EXISTING so MoveFileExW fails atomically if `dst` exists.
        let rc = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) };
        if rc != 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
    #[cfg(not(windows))]
    {
        if fs::symlink_metadata(dst).is_ok() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        fs::hard_link(src, dst)?;
        if let Err(err) = fs::remove_file(src) {
            let _ = fs::remove_file(dst);
            return Err(err);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
#[cfg(test)]
#[allow(clippy::enum_variant_names)]
enum BatchPublishTestFault {
    FailRestoreForEntry(usize),
    FailPhase1CheckForEntry(usize),
    FailPhase1CheckAndRestoreForEntry {
        fail_check_idx: usize,
        fail_restore_idx: usize,
    },
    #[cfg(unix)]
    FailPhase1AfterExternalCreate {
        create_idx: usize,
        fail_check_idx: usize,
    },
    #[cfg(unix)]
    FailPhase2BeforeMoveExternalCreate(usize),
    #[cfg(unix)]
    FailCommitAfterInPlaceModify {
        modify_idx: usize,
        fail_idx: usize,
    },
}

#[cfg(unix)]
struct PinnedBatchEntry {
    src_owned_fd: Option<OwnedFd>,
    src_fd: RawFd,
    src_name: std::ffi::OsString,
    dst_owned_fd: Option<OwnedFd>,
    dst_fd: RawFd,
    dst_name: std::ffi::OsString,
}

struct CommittedBatchEntry {
    idx: usize,
    size: u64,
    sha256: [u8; 32],
    #[cfg(not(unix))]
    win_file_id: NonUnixFileId,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    file: fs::File,
}

#[allow(clippy::too_many_arguments)]
fn rollback_batch_after_error(
    #[cfg_attr(unix, allow(unused_variables))] entries: &[(PathBuf, PathBuf)],
    backups: &[(usize, PathBuf, std::ffi::OsString)],
    committed: Vec<CommittedBatchEntry>,
    staging_dir: &mut TileStagingDirGuard,
    #[cfg(unix)] pinned_entries: &[PinnedBatchEntry],
    #[cfg(test)] test_fault: Option<BatchPublishTestFault>,
    base_err_msg: &str,
    partial_restore_err_prefix: &str,
) -> NativeGisError {
    let mut unrestored_backups: Vec<PathBuf> = Vec::new();
    let mut restored_indices: HashSet<usize> = HashSet::new();
    let mut committed_indices: HashSet<usize> = HashSet::with_capacity(committed.len());
    for ce in &committed {
        committed_indices.insert(ce.idx);
    }

    #[cfg(unix)]
    let stage_fd = staging_dir.dir_fd_raw();

    #[cfg(test)]
    let should_fail_restore = |entry_idx: usize| -> bool {
        matches!(
            test_fault,
            Some(BatchPublishTestFault::FailRestoreForEntry(fi))
                | Some(BatchPublishTestFault::FailPhase1CheckAndRestoreForEntry {
                    fail_restore_idx: fi,
                    ..
                }) if fi == entry_idx
        )
    };
    #[cfg(not(test))]
    let should_fail_restore = |_entry_idx: usize| -> bool { false };

    for ce in committed.into_iter().rev() {
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut ce = ce;
        let c_idx = ce.idx;
        #[cfg(unix)]
        let still_owns_committed = {
            let pe = &pinned_entries[c_idx];
            let stat_matches = match unix_dir_io::fstatat_nofollow(pe.dst_fd, &pe.dst_name) {
                Ok(Some(cur_st)) => {
                    (unix_dir_io::dev_to_u64(cur_st.st_dev), cur_st.st_ino) == (ce.dev, ce.ino)
                }
                _ => false,
            };
            let hash_matches = unix_dir_io::hash_file_sha256(&mut ce.file)
                .map(|(sz, dig)| sz == ce.size && dig == ce.sha256)
                .unwrap_or(false);
            stat_matches && hash_matches
        };
        #[cfg(not(unix))]
        let still_owns_committed = hash_and_id_file_non_unix(&entries[c_idx].1)
            .is_ok_and(|(fid, sz, dig)| fid == ce.win_file_id && sz == ce.size && dig == ce.sha256);

        if let Some((_, b_path, b_name_os)) = backups.iter().find(|(bi, _, _)| *bi == c_idx) {
            #[cfg(not(unix))]
            let _ = b_name_os;
            if should_fail_restore(c_idx) {
                unrestored_backups.push(b_path.clone());
                continue;
            }
            #[cfg(unix)]
            {
                if !still_owns_committed {
                    unrestored_backups.push(b_path.clone());
                    continue;
                }
                let pe = &pinned_entries[c_idx];
                // Quarantine destination into staging_dir using non-replacing move, verify
                // ownership & SHA-256 privately before unlinking, then restore backup using
                // non-replacing move (never RENAME_SWAP so a double race can never displace another file).
                let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
                let probe_name = std::ffi::OsString::from(format!(".rb_probe_{c_idx}_{seq}"));
                if unix_dir_io::move_anchored_noreplace(
                    pe.dst_fd,
                    &pe.dst_name,
                    stage_fd,
                    &probe_name,
                )
                .is_ok()
                {
                    let probe_stat_matches =
                        match unix_dir_io::fstatat_nofollow(stage_fd, &probe_name) {
                            Ok(Some(st)) => {
                                (unix_dir_io::dev_to_u64(st.st_dev), st.st_ino) == (ce.dev, ce.ino)
                            }
                            _ => false,
                        };
                    let probe_matches = probe_stat_matches
                        && unix_dir_io::hash_file_sha256(&mut ce.file)
                            .map(|(sz, dig)| sz == ce.size && dig == ce.sha256)
                            .unwrap_or(false);
                    if probe_matches {
                        let _ = unix_dir_io::unlinkat_anchored(stage_fd, &probe_name);
                        if unix_dir_io::move_anchored_noreplace(
                            stage_fd,
                            b_name_os,
                            pe.dst_fd,
                            &pe.dst_name,
                        )
                        .is_ok()
                        {
                            restored_indices.insert(c_idx);
                        } else {
                            unrestored_backups.push(b_path.clone());
                        }
                    } else {
                        if unix_dir_io::move_anchored_noreplace(
                            stage_fd,
                            &probe_name,
                            pe.dst_fd,
                            &pe.dst_name,
                        )
                        .is_err()
                        {
                            unrestored_backups.push(staging_dir.path().join(&probe_name));
                        }
                        unrestored_backups.push(b_path.clone());
                    }
                } else {
                    unrestored_backups.push(b_path.clone());
                }
            }
            #[cfg(not(unix))]
            {
                if !still_owns_committed {
                    unrestored_backups.push(b_path.clone());
                    continue;
                }
                let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
                let probe_path = staging_dir.path().join(format!(".rb_probe_{c_idx}_{seq}"));
                if move_file_noreplace_non_unix(&entries[c_idx].1, &probe_path).is_ok() {
                    let probe_matches =
                        hash_and_id_file_non_unix(&probe_path).is_ok_and(|(fid, sz, dig)| {
                            fid == ce.win_file_id && sz == ce.size && dig == ce.sha256
                        });
                    if probe_matches {
                        let _ = fs::remove_file(&probe_path);
                        let restore_res = restore_backup_entry_non_unix(
                            #[cfg(test)]
                            test_fault,
                            c_idx,
                            b_path,
                            &entries[c_idx].1,
                        );
                        if restore_res.is_ok() {
                            restored_indices.insert(c_idx);
                        } else {
                            unrestored_backups.push(b_path.clone());
                        }
                    } else {
                        if move_file_noreplace_non_unix(&probe_path, &entries[c_idx].1).is_err() {
                            unrestored_backups.push(probe_path);
                        }
                        unrestored_backups.push(b_path.clone());
                    }
                } else {
                    unrestored_backups.push(b_path.clone());
                }
            }
        } else {
            #[cfg(unix)]
            if still_owns_committed {
                // Quarantine into staging_dir and re-verify before unlinking; NEVER unlink directly on dst_fd.
                let pe = &pinned_entries[c_idx];
                let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
                let probe_name = std::ffi::OsString::from(format!(".rb_probe_{c_idx}_{seq}"));
                if unix_dir_io::move_anchored_noreplace(
                    pe.dst_fd,
                    &pe.dst_name,
                    stage_fd,
                    &probe_name,
                )
                .is_ok()
                {
                    let probe_stat_matches =
                        match unix_dir_io::fstatat_nofollow(stage_fd, &probe_name) {
                            Ok(Some(st)) => {
                                (unix_dir_io::dev_to_u64(st.st_dev), st.st_ino) == (ce.dev, ce.ino)
                            }
                            _ => false,
                        };
                    let probe_matches = probe_stat_matches
                        && unix_dir_io::hash_file_sha256(&mut ce.file)
                            .map(|(sz, dig)| sz == ce.size && dig == ce.sha256)
                            .unwrap_or(false);
                    if probe_matches {
                        let _ = unix_dir_io::unlinkat_anchored(stage_fd, &probe_name);
                    } else if unix_dir_io::move_anchored_noreplace(
                        stage_fd,
                        &probe_name,
                        pe.dst_fd,
                        &pe.dst_name,
                    )
                    .is_err()
                    {
                        unrestored_backups.push(staging_dir.path().join(&probe_name));
                    }
                }
            }
            #[cfg(not(unix))]
            if still_owns_committed {
                let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
                let probe_path = staging_dir.path().join(format!(".rb_probe_{c_idx}_{seq}"));
                if move_file_noreplace_non_unix(&entries[c_idx].1, &probe_path).is_ok() {
                    let probe_matches =
                        hash_and_id_file_non_unix(&probe_path).is_ok_and(|(fid, sz, dig)| {
                            fid == ce.win_file_id && sz == ce.size && dig == ce.sha256
                        });
                    if probe_matches {
                        let _ = fs::remove_file(&probe_path);
                    } else if move_file_noreplace_non_unix(&probe_path, &entries[c_idx].1).is_err()
                    {
                        unrestored_backups.push(probe_path);
                    }
                } else {
                    unrestored_backups.push(entries[c_idx].1.clone());
                }
            }
        }
    }

    for (b_idx, b_path, b_name_os) in backups.iter().rev() {
        if !committed_indices.contains(b_idx) && !restored_indices.contains(b_idx) {
            if should_fail_restore(*b_idx) {
                unrestored_backups.push(b_path.clone());
                continue;
            }
            #[cfg(unix)]
            {
                let pe = &pinned_entries[*b_idx];
                // Atomic non-replacing restore: if an external writer created a file at `dst_name`
                // before this Phase-1 rollback, EEXIST keeps the external file intact and preserves backup.
                if unix_dir_io::move_anchored_noreplace(
                    stage_fd,
                    b_name_os,
                    pe.dst_fd,
                    &pe.dst_name,
                )
                .is_err()
                {
                    unrestored_backups.push(b_path.clone());
                }
            }
            #[cfg(not(unix))]
            {
                let _ = b_name_os;
                let restore_res = restore_backup_entry_non_unix(
                    #[cfg(test)]
                    test_fault,
                    *b_idx,
                    b_path,
                    &entries[*b_idx].1,
                );
                if restore_res.is_err() {
                    unrestored_backups.push(b_path.clone());
                }
            }
        }
    }

    if !unrestored_backups.is_empty() {
        let recovery_dir = staging_dir.preserve_for_recovery().to_path_buf();
        return error(
            NativeGisErrorCode::DemReprojectionFailed,
            format!("{partial_restore_err_prefix}: {}", recovery_dir.display()),
        );
    }
    error(NativeGisErrorCode::DemReprojectionFailed, base_err_msg)
}

fn publish_file_batch_atomically(
    entries: &[(PathBuf, PathBuf)],
    staging_dir: &mut TileStagingDirGuard,
    protected_sources: &HashSet<PathBuf>,
) -> Result<(), NativeGisError> {
    publish_file_batch_atomically_impl(
        entries,
        staging_dir,
        protected_sources,
        #[cfg(test)]
        None,
    )
}

fn publish_file_batch_atomically_impl(
    entries: &[(PathBuf, PathBuf)],
    staging_dir: &mut TileStagingDirGuard,
    protected_sources: &HashSet<PathBuf>,
    #[cfg(test)] test_fault: Option<BatchPublishTestFault>,
) -> Result<(), NativeGisError> {
    staging_dir.verify_pinned_identity()?;
    let mut seen_targets = HashSet::with_capacity(entries.len());
    for (_, target_dst) in entries {
        preflight_output_target(target_dst, protected_sources)?;
        if !seen_targets.insert(canonical_path_identity(target_dst)) {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "输出文件路径存在重复冲突，拒绝发布",
            ));
        }
    }

    #[cfg(unix)]
    let pinned_entries: Vec<PinnedBatchEntry> = {
        let mut out = Vec::with_capacity(entries.len());
        for (staged_src, target_dst) in entries {
            let src_name = staged_src
                .file_name()
                .ok_or_else(|| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "暂存源文件路径缺少文件名",
                    )
                })?
                .to_os_string();
            let dst_name = target_dst
                .file_name()
                .ok_or_else(|| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "目标输出文件路径缺少文件名",
                    )
                })?
                .to_os_string();
            let src_parent = staged_src
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let (src_owned_fd, src_fd) = if src_parent == staging_dir.path() {
                (None, staging_dir.dir_fd_raw())
            } else {
                let fd = unix_dir_io::open_dir_anchored_nofollow(src_parent, false, None)?;
                let raw = fd.as_raw_fd();
                (Some(fd), raw)
            };
            let dst_parent = target_dst
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let (dst_owned_fd, dst_fd) = if dst_parent == staging_dir.parent_dir {
                (None, staging_dir.parent_fd.as_raw_fd())
            } else {
                let fd = unix_dir_io::open_dir_anchored_nofollow(dst_parent, false, None)?;
                let raw = fd.as_raw_fd();
                (Some(fd), raw)
            };
            out.push(PinnedBatchEntry {
                src_owned_fd,
                src_fd,
                src_name,
                dst_owned_fd,
                dst_fd,
                dst_name,
            });
        }
        out
    };

    #[cfg(unix)]
    let _dir_lock = {
        let dst_fds: Vec<RawFd> = pinned_entries.iter().map(|pe| pe.dst_fd).collect();
        unix_dir_io::DirFlockGuard::lock_exclusive(&dst_fds).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法锁定目标输出目录，请稍后重试",
            )
        })?
    };
    #[cfg(not(unix))]
    let _dir_lock = {
        let parents: Vec<&Path> = entries
            .iter()
            .map(|(_, dst)| {
                dst.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."))
            })
            .collect();
        NonUnixDirPublishLockGuard::lock_exclusive(&parents)?
    };

    // Hold backup file names inside `staging_dir` so rollback uses anchored moves without string path joins.
    // EVERY error once Phase 1 starts must route through `rollback_batch_after_error` (never early `?`).
    let mut backups: Vec<(usize, PathBuf, std::ffi::OsString)> = Vec::new();
    for (idx, (_, _target_dst)) in entries.iter().enumerate() {
        #[cfg(all(test, unix))]
        if let Some(BatchPublishTestFault::FailPhase1AfterExternalCreate {
            create_idx,
            fail_check_idx,
        }) = test_fault
        {
            if idx == fail_check_idx {
                let _ = fs::write(
                    &entries[create_idx].1,
                    b"CONCURRENT_PHASE1_EXTERNAL_FILE_MUST_SURVIVE",
                );
            }
        }
        #[cfg(test)]
        let injected_phase1_fail = match test_fault {
            Some(BatchPublishTestFault::FailPhase1CheckForEntry(fi))
            | Some(BatchPublishTestFault::FailPhase1CheckAndRestoreForEntry {
                fail_check_idx: fi,
                ..
            }) => fi == idx,
            #[cfg(unix)]
            Some(BatchPublishTestFault::FailPhase1AfterExternalCreate {
                fail_check_idx: fi,
                ..
            }) => fi == idx,
            _ => false,
        };
        #[cfg(not(test))]
        let injected_phase1_fail = false;

        #[cfg(unix)]
        type BatchBackupFileId = (u64, u64);
        #[cfg(not(unix))]
        type BatchBackupFileId = NonUnixFileId;

        let target_id_res: Result<Option<BatchBackupFileId>, NativeGisError> =
            if injected_phase1_fail {
                Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "injected phase-1 target verification failure",
                ))
            } else {
                #[cfg(unix)]
                {
                    let pe = &pinned_entries[idx];
                    unix_dir_io::check_target_not_symlink_or_dir_anchored(pe.dst_fd, &pe.dst_name)
                        .and_then(|_| {
                            match unix_dir_io::openat_readonly_nofollow(pe.dst_fd, &pe.dst_name) {
                                Ok(orig_f) => {
                                    let st = unix_dir_io::fstat_fd(orig_f.as_raw_fd()).map_err(
                                        |_| {
                                            error(
                                                NativeGisErrorCode::DemReprojectionFailed,
                                                "无法读取待备份输出文件元数据",
                                            )
                                        },
                                    )?;
                                    if !unix_dir_io::is_reg_stat(&st) {
                                        Err(error(
                                            NativeGisErrorCode::DemReprojectionFailed,
                                            "目标输出路径不是常规文件，拒绝覆盖",
                                        ))
                                    } else {
                                        Ok(Some((st.st_dev as u64, st.st_ino as u64)))
                                    }
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                                Err(e) if e.raw_os_error() == Some(libc::ELOOP) => Err(error(
                                    NativeGisErrorCode::DemReprojectionFailed,
                                    "目标输出文件为符号链接，拒绝覆盖",
                                )),
                                Err(_) => Err(error(
                                    NativeGisErrorCode::DemReprojectionFailed,
                                    "无法打开目标输出文件以校验状态",
                                )),
                            }
                        })
                }
                #[cfg(not(unix))]
                {
                    (|| -> Result<Option<BatchBackupFileId>, NativeGisError> {
                        match fs::symlink_metadata(_target_dst) {
                            Ok(meta) => {
                                if is_reparse_or_symlink_meta(&meta) {
                                    Err(error(
                                        NativeGisErrorCode::DemReprojectionFailed,
                                        "目标输出文件为符号链接，拒绝覆盖",
                                    ))
                                } else if meta.is_dir() {
                                    Err(error(
                                        NativeGisErrorCode::DemReprojectionFailed,
                                        "目标输出路径为目录，拒绝覆盖",
                                    ))
                                } else {
                                    let orig_f = fs::File::open(_target_dst).map_err(|_| {
                                        error(
                                            NativeGisErrorCode::DemReprojectionFailed,
                                            "无法打开目标输出文件以读取文件标识",
                                        )
                                    })?;
                                    let fmeta = orig_f.metadata().map_err(|_| {
                                        error(
                                            NativeGisErrorCode::DemReprojectionFailed,
                                            "无法校验目标输出文件类型",
                                        )
                                    })?;
                                    if !fmeta.file_type().is_file() {
                                        Err(error(
                                            NativeGisErrorCode::DemReprojectionFailed,
                                            "目标输出路径不是常规文件，拒绝覆盖",
                                        ))
                                    } else {
                                        let orig_id =
                                            read_non_unix_file_id(&orig_f).map_err(|_| {
                                                error(
                                                    NativeGisErrorCode::DemReprojectionFailed,
                                                    "无法读取目标输出文件标识",
                                                )
                                            })?;
                                        drop(orig_f);
                                        Ok(Some(orig_id))
                                    }
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                            Err(_) => Err(error(
                                NativeGisErrorCode::DemReprojectionFailed,
                                "无法检查目标输出文件状态",
                            )),
                        }
                    })()
                }
            };

        let orig_backup_id_opt = match target_id_res {
            Ok(id_opt) => id_opt,
            Err(check_err) => {
                if backups.is_empty() {
                    return Err(check_err);
                }
                return Err(rollback_batch_after_error(
                    entries,
                    &backups,
                    Vec::new(),
                    staging_dir,
                    #[cfg(unix)]
                    &pinned_entries,
                    #[cfg(test)]
                    test_fault,
                    &check_err.to_string(),
                    "备份阶段校验失败且回滚恢复失败，原文件备份已保留于",
                ));
            }
        };

        if let Some(orig_id) = orig_backup_id_opt {
            let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
            let bak_name = format!("batch_bak_{idx}_{seq}");
            let bak_name_os = std::ffi::OsString::from(&bak_name);
            let bak_path = staging_dir.path().join(&bak_name);
            let backup_res = {
                #[cfg(unix)]
                {
                    let pe = &pinned_entries[idx];
                    unix_dir_io::move_anchored_noreplace(
                        pe.dst_fd,
                        &pe.dst_name,
                        staging_dir.dir_fd_raw(),
                        &bak_name_os,
                    )
                }
                #[cfg(not(unix))]
                {
                    move_file_noreplace_non_unix(_target_dst, &bak_path)
                }
            };
            if backup_res.is_err() {
                return Err(rollback_batch_after_error(
                    entries,
                    &backups,
                    Vec::new(),
                    staging_dir,
                    #[cfg(unix)]
                    &pinned_entries,
                    #[cfg(test)]
                    test_fault,
                    "无法备份已有输出文件，已中止覆盖并保持原文件不变",
                    "无法备份已有输出文件且回滚恢复失败，原文件备份已保留于",
                ));
            }
            backups.push((idx, bak_path.clone(), bak_name_os.clone()));
            let backup_id_matches: bool = {
                #[cfg(unix)]
                {
                    unix_dir_io::fstatat_nofollow(staging_dir.dir_fd_raw(), &bak_name_os)
                        .ok()
                        .flatten()
                        .is_some_and(|st| {
                            (unix_dir_io::dev_to_u64(st.st_dev), st.st_ino) == orig_id
                        })
                }
                #[cfg(not(unix))]
                {
                    fs::symlink_metadata(&bak_path)
                        .ok()
                        .filter(|m| !is_reparse_or_symlink_meta(m) && m.file_type().is_file())
                        .and_then(|_| fs::File::open(&bak_path).ok())
                        .and_then(|f| read_non_unix_file_id(&f).ok())
                        .is_some_and(|actual_id| actual_id == orig_id)
                }
            };
            if !backup_id_matches {
                return Err(rollback_batch_after_error(
                    entries,
                    &backups,
                    Vec::new(),
                    staging_dir,
                    #[cfg(unix)]
                    &pinned_entries,
                    #[cfg(test)]
                    test_fault,
                    "检测到输出文件在备份前被并发替换，已中止覆盖",
                    "检测到并发替换且回滚恢复失败，原文件备份已保留于",
                ));
            }
        }
    }

    let mut committed: Vec<CommittedBatchEntry> = Vec::with_capacity(entries.len());
    for (idx, (_staged_src, _target_dst)) in entries.iter().enumerate() {
        #[cfg(all(test, unix))]
        match test_fault {
            Some(BatchPublishTestFault::FailPhase2BeforeMoveExternalCreate(ei)) if ei == idx => {
                let _ = fs::write(&entries[idx].1, b"CONCURRENT_PHASE2_RACE_EXTERNAL_FILE");
            }
            Some(BatchPublishTestFault::FailCommitAfterInPlaceModify {
                modify_idx,
                fail_idx,
            }) if fail_idx == idx => {
                let p = &entries[modify_idx].1;
                if let Ok(mut f) = fs::OpenOptions::new().write(true).open(p) {
                    use std::io::Write;
                    let _ = f.write_all(b"INPLACE_MODIFIED");
                    let _ = f.sync_all();
                }
            }
            _ => {}
        }

        #[cfg(all(test, unix))]
        let forced_phase2_fail = matches!(
            test_fault,
            Some(BatchPublishTestFault::FailCommitAfterInPlaceModify { fail_idx, .. })
                if fail_idx == idx
        );
        #[cfg(not(all(test, unix)))]
        let forced_phase2_fail = false;

        #[cfg(unix)]
        let mut staged_entry_opt: Option<CommittedBatchEntry> = None;
        #[cfg(unix)]
        let publish_res: Result<(), std::io::Error> = if forced_phase2_fail {
            Err(std::io::Error::other("injected phase-2 fault"))
        } else {
            (|| {
                let pe = &pinned_entries[idx];
                let _ = &pe.src_owned_fd;
                let _ = &pe.dst_owned_fd;
                let mut staged_file =
                    unix_dir_io::openat_readonly_nofollow(pe.src_fd, &pe.src_name)?;
                let st = unix_dir_io::fstat_fd(staged_file.as_raw_fd())?;
                let (size, sha256) = unix_dir_io::hash_file_sha256(&mut staged_file)?;
                unix_dir_io::move_anchored_noreplace(
                    pe.src_fd,
                    &pe.src_name,
                    pe.dst_fd,
                    &pe.dst_name,
                )?;
                staged_entry_opt = Some(CommittedBatchEntry {
                    idx,
                    dev: st.st_dev as u64,
                    ino: st.st_ino as u64,
                    size,
                    sha256,
                    file: staged_file,
                });
                Ok(())
            })()
        };
        #[cfg(not(unix))]
        let mut non_unix_entry_opt: Option<CommittedBatchEntry> = None;
        #[cfg(not(unix))]
        let publish_res = if forced_phase2_fail {
            Err(std::io::Error::other("injected phase-2 fault"))
        } else {
            hash_and_id_file_non_unix(_staged_src).and_then(|(win_file_id, size, sha256)| {
                move_file_noreplace_non_unix(_staged_src, _target_dst)?;
                non_unix_entry_opt = Some(CommittedBatchEntry {
                    idx,
                    size,
                    sha256,
                    win_file_id,
                });
                Ok(())
            })
        };

        if publish_res.is_err() {
            return Err(rollback_batch_after_error(
                entries,
                &backups,
                committed,
                staging_dir,
                #[cfg(unix)]
                &pinned_entries,
                #[cfg(test)]
                test_fault,
                "无法将已验证的结果文件原子写入目标路径",
                "原子发布失败且部分原文件回滚恢复失败，已保留原文件备份于",
            ));
        }
        #[cfg(unix)]
        committed.push(staged_entry_opt.expect("committed entry initialized"));
        #[cfg(not(unix))]
        committed.push(non_unix_entry_opt.expect("committed entry initialized"));
    }

    drop(committed);

    for (_, b_path, b_name_os) in backups {
        #[cfg(unix)]
        let _ = unix_dir_io::unlinkat_anchored(staging_dir.dir_fd_raw(), &b_name_os);
        #[cfg(not(unix))]
        let _ = (b_name_os, fs::remove_file(b_path));
        #[cfg(unix)]
        let _ = b_path;
    }
    for (idx, (_, target_dst)) in entries.iter().enumerate() {
        #[cfg(unix)]
        remove_aux_xml_if_safe(
            target_dst,
            protected_sources,
            Some(pinned_entries[idx].dst_fd),
        );
        #[cfg(not(unix))]
        {
            let _ = idx;
            remove_aux_xml_if_safe(target_dst, protected_sources);
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn restore_backup_entry_non_unix(
    #[cfg(test)] test_fault: Option<BatchPublishTestFault>,
    entry_idx: usize,
    bak_path: &Path,
    target_dst: &Path,
) -> Result<(), std::io::Error> {
    #[cfg(test)]
    match test_fault {
        Some(BatchPublishTestFault::FailRestoreForEntry(fault_idx))
        | Some(BatchPublishTestFault::FailPhase1CheckAndRestoreForEntry {
            fail_restore_idx: fault_idx,
            ..
        }) if fault_idx == entry_idx => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected rollback restore failure",
            ));
        }
        _ => {}
    }
    let _ = entry_idx;
    move_file_noreplace_non_unix(bak_path, target_dst)
}

struct TileGdalOps {
    get_band: GdalGetRasterBand,
    get_count: GdalGetRasterCount,
    raster_io: GdalRasterIo,
    get_color_interp: GdalGetRasterColorInterpretation,
    set_color_interp: GdalSetRasterColorInterpretation,
    get_color_table: GdalGetRasterColorTable,
    get_color_entry_count: GdalGetColorEntryCount,
    get_color_entry: GdalGetColorEntry,
    get_mask_band: GdalGetMaskBand,
    get_mask_flags: GdalGetMaskFlags,
}

impl TileGdalOps {
    unsafe fn load(runtime: &NativeGisRuntime) -> Result<Self, NativeGisError> {
        Ok(Self {
            get_band: *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?,
            get_count: *runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?,
            raster_io: *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?,
            get_color_interp: *runtime.gdal_symbol::<GdalGetRasterColorInterpretation>(
                b"GDALGetRasterColorInterpretation\0",
            )?,
            set_color_interp: *runtime.gdal_symbol::<GdalSetRasterColorInterpretation>(
                b"GDALSetRasterColorInterpretation\0",
            )?,
            get_color_table: *runtime
                .gdal_symbol::<GdalGetRasterColorTable>(b"GDALGetRasterColorTable\0")?,
            get_color_entry_count: *runtime
                .gdal_symbol::<GdalGetColorEntryCount>(b"GDALGetColorEntryCount\0")?,
            get_color_entry: *runtime.gdal_symbol::<GdalGetColorEntry>(b"GDALGetColorEntry\0")?,
            get_mask_band: *runtime.gdal_symbol::<GdalGetMaskBand>(b"GDALGetMaskBand\0")?,
            get_mask_flags: *runtime.gdal_symbol::<GdalGetMaskFlags>(b"GDALGetMaskFlags\0")?,
        })
    }
}

fn xyz_allowed_tile_driver_cstrings() -> [CString; 5] {
    [
        CString::new("PNG").expect("static GDAL driver"),
        CString::new("JPEG").expect("static GDAL driver"),
        CString::new("WEBP").expect("static GDAL driver"),
        CString::new("GTiff").expect("static GDAL driver"),
        CString::new("ENVI").expect("static GDAL driver"),
    ]
}

fn fast_tile_has_alpha_probe(path: &Path) -> Option<bool> {
    use std::io::Read;
    let mut file = open_tile_file_readonly_nofollow(path)?;
    let mut head = [0u8; 65_536];
    let n = file.read(&mut head).ok()?;
    let bytes = &head[..n];
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(false);
    }
    if bytes.len() >= 33 && &bytes[0..8] == b"\x89PNG\r\n\x1a\n" && &bytes[12..16] == b"IHDR" {
        let color_type = bytes[25];
        if color_type == 4 || color_type == 6 {
            return Some(true);
        }
        let mut offset = 8usize;
        while let Some(len_end) = offset.checked_add(8) {
            if len_end > bytes.len() {
                return None;
            }
            let chunk_len = u32::from_be_bytes([
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]) as usize;
            let ctype = &bytes[offset + 4..offset + 8];
            let data_start = offset + 8;
            let data_end = data_start.checked_add(chunk_len)?;
            let next_off = data_end.checked_add(4)?;
            if next_off > bytes.len() {
                return None;
            }
            if ctype == b"tRNS" {
                let trns_slice = &bytes[data_start..data_end];
                return Some(match color_type {
                    3 => trns_slice.iter().any(|&a| a < 255),
                    0 | 2 => !trns_slice.is_empty(),
                    _ => true,
                });
            }
            if ctype == b"IDAT" || ctype == b"IEND" {
                return Some(false);
            }
            offset = next_off;
        }
        return None;
    }
    None
}

unsafe fn dataset_has_alpha(ops: &TileGdalOps, ds: Dataset) -> bool {
    let bands = (ops.get_count)(ds);
    if bands < 1 {
        return false;
    }
    if bands >= 4 {
        let b4 = (ops.get_band)(ds, 4);
        if !b4.is_null() && ((ops.get_color_interp)(b4) == GCI_ALPHA_BAND || bands == 4) {
            return true;
        }
    }
    if bands == 2 {
        let b2 = (ops.get_band)(ds, 2);
        if !b2.is_null() {
            let ci = (ops.get_color_interp)(b2);
            let mf = (ops.get_mask_flags)(b2);
            if ci == GCI_ALPHA_BAND || (mf & GMF_ALPHA) != 0 || bands == 2 {
                return true;
            }
        }
    }
    let b1 = (ops.get_band)(ds, 1);
    if b1.is_null() {
        return false;
    }
    let ct = (ops.get_color_table)(b1);
    if !ct.is_null() {
        let count = (ops.get_color_entry_count)(ct).clamp(0, 256);
        for idx in 0..count {
            let entry = (ops.get_color_entry)(ct, idx);
            if !entry.is_null() && (*entry).c4 < 255 {
                return true;
            }
        }
    }
    let mf = (ops.get_mask_flags)(b1);
    (mf & GMF_ALL_VALID) == 0
}

unsafe fn set_mosaic_band_color_interps(ops: &TileGdalOps, ds: Dataset, bands: c_int) {
    let interps = [GCI_RED_BAND, GCI_GREEN_BAND, GCI_BLUE_BAND, GCI_ALPHA_BAND];
    for (idx, ci) in interps.iter().take(bands.clamp(1, 4) as usize).enumerate() {
        let band = (ops.get_band)(ds, (idx + 1) as c_int);
        if !band.is_null() {
            let _ = (ops.set_color_interp)(band, *ci);
        }
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn decode_gdal_dataset_rgba(
    ops: &TileGdalOps,
    ds: Dataset,
    src_x: c_int,
    src_y: c_int,
    src_w: c_int,
    src_h: c_int,
    dst_w: c_int,
    dst_h: c_int,
    need_alpha: bool,
) -> Option<Vec<Vec<u8>>> {
    let src_bands = (ops.get_count)(ds);
    if src_bands < 1 || src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
        return None;
    }
    let px_len = (dst_w as usize).checked_mul(dst_h as usize)?;
    let out_bands = if need_alpha { 4 } else { 3 };
    let b1 = (ops.get_band)(ds, 1);
    if b1.is_null() {
        return None;
    }

    let read_band_into = |band: RasterBand, buf: &mut [u8]| -> bool {
        (ops.raster_io)(
            band,
            GDAL_READ,
            src_x,
            src_y,
            src_w,
            src_h,
            buf.as_mut_ptr().cast(),
            dst_w,
            dst_h,
            GDAL_BYTE,
            0,
            0,
        ) == 0
    };

    let ct = if src_bands == 1 {
        (ops.get_color_table)(b1)
    } else {
        std::ptr::null_mut()
    };

    if src_bands == 1 && !ct.is_null() && (ops.get_color_entry_count)(ct) > 0 {
        let count = (ops.get_color_entry_count)(ct).clamp(0, 256);
        let mut lut = [[0u8, 0u8, 0u8, 255u8]; 256];
        let mut palette_has_alpha = false;
        for (i, slot) in lut.iter_mut().enumerate().take(count as usize) {
            let entry = (ops.get_color_entry)(ct, i as c_int);
            if !entry.is_null() {
                let c4 = (*entry).c4.clamp(0, 255) as u8;
                if c4 < 255 {
                    palette_has_alpha = true;
                }
                *slot = [
                    (*entry).c1.clamp(0, 255) as u8,
                    (*entry).c2.clamp(0, 255) as u8,
                    (*entry).c3.clamp(0, 255) as u8,
                    c4,
                ];
            } else {
                *slot = [0, 0, 0, 255];
            }
        }
        let mut idx_buf = vec![0u8; px_len];
        if !read_band_into(b1, &mut idx_buf) {
            return None;
        }
        let mut bufs = vec![vec![0u8; px_len]; out_bands];
        for (i, &pidx) in idx_buf.iter().enumerate() {
            let rgba = lut[pidx as usize];
            bufs[0][i] = rgba[0];
            bufs[1][i] = rgba[1];
            bufs[2][i] = rgba[2];
            if need_alpha {
                bufs[3][i] = rgba[3];
            }
        }
        if need_alpha && !palette_has_alpha && ((ops.get_mask_flags)(b1) & GMF_ALL_VALID) == 0 {
            let mb = (ops.get_mask_band)(b1);
            if !mb.is_null() {
                let mut mask_buf = vec![255u8; px_len];
                if !read_band_into(mb, &mut mask_buf) {
                    return None;
                }
                for i in 0..px_len {
                    bufs[3][i] = bufs[3][i].min(mask_buf[i]);
                }
            }
        }
        return Some(bufs);
    }

    let mut bufs = vec![vec![0u8; px_len]; out_bands];
    if src_bands >= 3 {
        for (b, buf) in bufs.iter_mut().enumerate().take(3) {
            let sb = (ops.get_band)(ds, (b + 1) as c_int);
            if sb.is_null() || !read_band_into(sb, buf) {
                return None;
            }
        }
        if need_alpha {
            if src_bands >= 4 {
                let b4 = (ops.get_band)(ds, 4);
                if b4.is_null() || !read_band_into(b4, &mut bufs[3]) {
                    return None;
                }
            } else if ((ops.get_mask_flags)(b1) & GMF_ALL_VALID) == 0 {
                let mb = (ops.get_mask_band)(b1);
                if !mb.is_null() {
                    if !read_band_into(mb, &mut bufs[3]) {
                        return None;
                    }
                } else {
                    bufs[3].fill(255);
                }
            } else {
                bufs[3].fill(255);
            }
        }
        return Some(bufs);
    }

    // 1-band Gray or 2-band Gray + Alpha
    let mut gray_buf = vec![0u8; px_len];
    if !read_band_into(b1, &mut gray_buf) {
        return None;
    }
    bufs[0].copy_from_slice(&gray_buf);
    bufs[1].copy_from_slice(&gray_buf);
    bufs[2] = gray_buf;
    if need_alpha {
        if src_bands == 2 {
            let b2 = (ops.get_band)(ds, 2);
            if b2.is_null() || !read_band_into(b2, &mut bufs[3]) {
                return None;
            }
        } else if ((ops.get_mask_flags)(b1) & GMF_ALL_VALID) == 0 {
            let mb = (ops.get_mask_band)(b1);
            if !mb.is_null() {
                if !read_band_into(mb, &mut bufs[3]) {
                    return None;
                }
            } else {
                bufs[3].fill(255);
            }
        } else {
            bufs[3].fill(255);
        }
    }
    Some(bufs)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn stitch_xyz_tiles_to_geotiff(
    runtime: &NativeGisRuntime,
    tiles: &[(u32, u32, PathBuf)],
    x_min: u32,
    x_max: u32,
    y_min: u32,
    y_max: u32,
    geotransform: [f64; 6],
    projection_wkt: &str,
    output_path: &Path,
    compression: &str,
    build_pyramids: bool,
    export_format: &str,
) -> Result<Value, NativeGisError> {
    stitch_xyz_tiles_to_geotiff_anchored(
        runtime,
        tiles,
        x_min,
        x_max,
        y_min,
        y_max,
        geotransform,
        projection_wkt,
        output_path,
        compression,
        build_pyramids,
        export_format,
        None,
    )
}

#[allow(dead_code)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn stitch_xyz_tiles_to_geotiff_anchored(
    runtime: &NativeGisRuntime,
    tiles: &[(u32, u32, PathBuf)],
    x_min: u32,
    x_max: u32,
    y_min: u32,
    y_max: u32,
    geotransform: [f64; 6],
    projection_wkt: &str,
    output_path: &Path,
    compression: &str,
    build_pyramids: bool,
    export_format: &str,
    expected_parent_dev_ino: Option<(u64, u64)>,
) -> Result<Value, NativeGisError> {
    stitch_xyz_tiles_to_geotiff_anchored_with_quota(
        runtime,
        tiles,
        x_min,
        x_max,
        y_min,
        y_max,
        geotransform,
        projection_wkt,
        output_path,
        compression,
        build_pyramids,
        export_format,
        expected_parent_dev_ino,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stitch_xyz_tiles_to_geotiff_anchored_with_quota(
    runtime: &NativeGisRuntime,
    tiles: &[(u32, u32, PathBuf)],
    x_min: u32,
    x_max: u32,
    y_min: u32,
    y_max: u32,
    geotransform: [f64; 6],
    projection_wkt: &str,
    output_path: &Path,
    compression: &str,
    build_pyramids: bool,
    export_format: &str,
    expected_parent_dev_ino: Option<(u64, u64)>,
    reserve_disk_bytes: Option<&dyn Fn(u64) -> Result<(), NativeGisError>>,
) -> Result<Value, NativeGisError> {
    stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
        runtime,
        tiles,
        x_min,
        x_max,
        y_min,
        y_max,
        geotransform,
        projection_wkt,
        output_path,
        compression,
        build_pyramids,
        export_format,
        expected_parent_dev_ino,
        reserve_disk_bytes,
        None,
        None,
        None,
    )
}

#[allow(dead_code, clippy::too_many_arguments)]
pub(crate) fn stitch_xyz_tiles_to_geotiff_with_clip(
    runtime: &NativeGisRuntime,
    tiles: &[(u32, u32, PathBuf)],
    x_min: u32,
    x_max: u32,
    y_min: u32,
    y_max: u32,
    geotransform: [f64; 6],
    projection_wkt: &str,
    output_path: &Path,
    compression: &str,
    build_pyramids: bool,
    export_format: &str,
    clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
    clip_bbox_mercator: Option<[f64; 4]>,
) -> Result<Value, NativeGisError> {
    stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
        runtime,
        tiles,
        x_min,
        x_max,
        y_min,
        y_max,
        geotransform,
        projection_wkt,
        output_path,
        compression,
        build_pyramids,
        export_format,
        clip_rings_lonlat,
        clip_bbox_mercator,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
    runtime: &NativeGisRuntime,
    tiles: &[(u32, u32, PathBuf)],
    x_min: u32,
    x_max: u32,
    y_min: u32,
    y_max: u32,
    geotransform: [f64; 6],
    projection_wkt: &str,
    output_path: &Path,
    compression: &str,
    build_pyramids: bool,
    export_format: &str,
    clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
    clip_bbox_mercator: Option<[f64; 4]>,
    target_crs: Option<&str>,
) -> Result<Value, NativeGisError> {
    stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
        runtime,
        tiles,
        x_min,
        x_max,
        y_min,
        y_max,
        geotransform,
        projection_wkt,
        output_path,
        compression,
        build_pyramids,
        export_format,
        None,
        None,
        clip_rings_lonlat,
        clip_bbox_mercator,
        target_crs,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn stitch_xyz_tiles_to_geotiff_anchored_with_quota_and_clip_crs(
    runtime: &NativeGisRuntime,
    tiles: &[(u32, u32, PathBuf)],
    x_min: u32,
    x_max: u32,
    y_min: u32,
    y_max: u32,
    geotransform: [f64; 6],
    projection_wkt: &str,
    output_path: &Path,
    compression: &str,
    build_pyramids: bool,
    export_format: &str,
    #[cfg_attr(not(unix), allow(unused_variables))] expected_parent_dev_ino: Option<(u64, u64)>,
    reserve_disk_bytes: Option<&dyn Fn(u64) -> Result<(), NativeGisError>>,
    clip_rings_lonlat: Option<&[Vec<[f64; 2]>]>,
    clip_bbox_mercator: Option<[f64; 4]>,
    target_crs: Option<&str>,
) -> Result<Value, NativeGisError> {
    if tiles.is_empty() || x_max < x_min || y_max < y_min {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "没有可用于拼接的瓦片",
        ));
    }
    if let Some(raw_crs) = target_crs.map(str::trim).filter(|s| !s.is_empty()) {
        if raw_crs.starts_with('-') || raw_crs.contains(['\0', '\r', '\n']) {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "target_crs 参数包含非法前缀或控制字符",
            ));
        }
    }
    let warp_target_crs: Option<String> = target_crs
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase())
        .filter(|s| s != "EPSG:3857" && s != "3857");
    let needs_warp = warp_target_crs.is_some();

    #[cfg(unix)]
    if let Some((exp_dev, exp_ino)) = expected_parent_dev_ino {
        let parent_dir = output_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let cur_fd = unix_dir_io::open_dir_anchored_nofollow(parent_dir, false, None)?;
        let cur_st = unix_dir_io::fstat_fd(cur_fd.as_raw_fd()).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "输出目录状态不可用",
            )
        })?;
        if (cur_st.st_dev as u64, cur_st.st_ino as u64) != (exp_dev, exp_ino) {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "输出目录在拼接前被替换，拒绝读取或发布",
            ));
        }
    }
    let cols_u64 = u64::from(x_max - x_min) + 1;
    let rows_u64 = u64::from(y_max - y_min) + 1;
    let full_w_i64 = i64::try_from(cols_u64)
        .ok()
        .and_then(|c| c.checked_mul(256))
        .filter(|w| *w > 0 && *w <= i64::from(c_int::MAX))
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "拼接栅格宽度超出支持范围",
            )
        })?;
    let full_h_i64 = i64::try_from(rows_u64)
        .ok()
        .and_then(|r| r.checked_mul(256))
        .filter(|h| *h > 0 && *h <= i64::from(c_int::MAX))
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "拼接栅格高度超出支持范围",
            )
        })?;
    let (col_start, col_end, row_start, row_end) =
        if let Some([bx0, by0, bx1, by1]) = clip_bbox_mercator {
            if !bx0.is_finite()
                || !by0.is_finite()
                || !bx1.is_finite()
                || !by1.is_finite()
                || bx0 >= bx1
                || by0 >= by1
            {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "INVALID_CLIP_BBOX: 裁剪边界必须为有限数值且满足 min < max",
                ));
            }
            if geotransform[1] <= 0.0 || geotransform[5] >= 0.0 {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "INVALID_GEOTRANSFORM: 瓦片网格地理变换步长方向无效",
                ));
            }
            let raw_cs = ((bx0 - geotransform[0]) / geotransform[1]).floor() as i64;
            let raw_ce = ((bx1 - geotransform[0]) / geotransform[1]).ceil() as i64;
            let raw_rs = ((by1 - geotransform[3]) / geotransform[5]).floor() as i64;
            let raw_re = ((by0 - geotransform[3]) / geotransform[5]).ceil() as i64;
            let cs = raw_cs.max(0);
            let ce = raw_ce.min(full_w_i64);
            let rs = raw_rs.max(0);
            let re = raw_re.min(full_h_i64);
            if cs >= ce || rs >= re {
                return Err(error(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "DISJOINT_CLIP_BBOX: 裁剪边界与目标瓦片网格无有效交集",
                ));
            }
            (cs, ce, rs, re)
        } else {
            (0, full_w_i64, 0, full_h_i64)
        };
    let mut out_w = (col_end - col_start) as c_int;
    let mut out_h = (row_end - row_start) as c_int;
    let _proj_context = runtime.create_proj_context()?;
    let _out_c = c_path(
        output_path,
        NativeGisErrorCode::DemReprojectionFailed,
        "拼接 GeoTIFF 输出路径编码无效",
    )?;
    let wkt_c = CString::new(projection_wkt)
        .map_err(|_| error(NativeGisErrorCode::DemCrsMissing, "投影 WKT 字符串编码无效"))?;
    let mut tf = geotransform;
    tf[0] += (col_start as f64) * geotransform[1];
    tf[3] += (row_start as f64) * geotransform[5];
    let mut effective_wkt = projection_wkt.to_owned();
    let mut stitched_count = 0usize;
    let mut pyramids_built = false;
    let mut exported_extra_path: Option<String> = None;

    let norm_comp = compression.trim().to_ascii_uppercase();
    let (mut effective_comp, requested_comp_label) = match norm_comp.as_str() {
        "LZW" => (Some("COMPRESS=LZW"), "LZW"),
        "DEFLATE" => (Some("COMPRESS=DEFLATE"), "DEFLATE"),
        "JPEG" => (Some("COMPRESS=JPEG"), "JPEG"),
        "WEBP" => (Some("COMPRESS=WEBP"), "WEBP"),
        "NONE" | "" => (None, "NONE"),
        _ => (Some("COMPRESS=DEFLATE"), "DEFLATE"),
    };
    let fmt_lower = export_format.trim().to_ascii_lowercase();
    let is_native_cog = fmt_lower == "cog";
    let extra_driver_and_ext = match fmt_lower.as_str() {
        "png" => Some(("PNG", "png", Some("pgw"))),
        "jpg" | "jpeg" => Some(("JPEG", "jpg", Some("jgw"))),
        "envi" => Some(("ENVI", "bin", None)),
        _ => None,
    };
    let active_rings = clip_rings_lonlat.filter(|rings| rings.iter().any(|r| r.len() >= 3));
    let clip_active = active_rings.is_some() || clip_bbox_mercator.is_some();
    let projected_edges = if let Some(rings) = active_rings {
        let edges = crate::optical_clip::build_projected_polygon_edges(
            runtime,
            &_proj_context,
            "EPSG:3857",
            rings,
        )
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::AoiGeometryInvalid,
                "无法将 AOI 多边形边界投影至底图坐标系",
            )
        })?;
        Some(edges)
    } else {
        None
    };

    unsafe {
        let _tile_gdal_scope = enter_xyz_tile_gdal_scope(runtime)?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_driver = *runtime.gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")?;
        let get_meta = *runtime.gdal_symbol::<GdalGetMetadataItem>(b"GDALGetMetadataItem\0")?;
        let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0")?;
        let set_proj = *runtime.gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")?;
        let set_tf = *runtime.gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")?;
        let get_x = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_y = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let staged_close_ops = GdalStagedCloseOps::load(runtime)?;
        let tile_ops = TileGdalOps::load(runtime)?;

        let driver_supports_webp = |drv: Driver| -> bool {
            let opt_key = CString::new("DMD_CREATIONOPTIONLIST").unwrap();
            let ptr = get_meta(drv, opt_key.as_ptr(), std::ptr::null());
            if ptr.is_null() {
                false
            } else {
                CStr::from_ptr(ptr)
                    .to_string_lossy()
                    .to_ascii_uppercase()
                    .contains("WEBP")
            }
        };

        let gtiff_name = CString::new("GTiff").expect("static GDAL driver");
        let driver = get_driver(gtiff_name.as_ptr());
        if driver.is_null() {
            return Err(error(
                NativeGisErrorCode::GisDriverUnavailable,
                "GTiff 驱动不可用",
            ));
        }

        let cog_driver = if is_native_cog {
            let cog_name = CString::new("COG").expect("static GDAL driver");
            let drv = get_driver(cog_name.as_ptr());
            if drv.is_null() {
                return Err(error(
                    NativeGisErrorCode::GisDriverUnavailable,
                    "产品 GDAL runtime 缺少原生 COG 驱动",
                ));
            }
            if requested_comp_label == "WEBP" && !driver_supports_webp(drv) {
                return Err(error(
                    NativeGisErrorCode::GisDriverUnavailable,
                    "当前 GDAL COG 驱动不支持 WEBP 压缩",
                ));
            }
            Some(drv)
        } else {
            if requested_comp_label == "WEBP" && !driver_supports_webp(driver) {
                return Err(error(
                    NativeGisErrorCode::GisDriverUnavailable,
                    "当前 GDAL GTiff 驱动不支持 WEBP 压缩",
                ));
            }
            None
        };

        let protected_sources: HashSet<PathBuf> = tiles
            .iter()
            .map(|(_, _, p)| canonical_path_identity(p))
            .collect();

        let extra_target = if let Some((drv_str, ext_str, world_ext_opt)) = extra_driver_and_ext {
            let drv_c = CString::new(drv_str).map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("GDAL 驱动名称无效: {drv_str}"),
                )
            })?;
            let copy_drv = get_driver(drv_c.as_ptr());
            if copy_drv.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("GDAL 未注册 {drv_str} 驱动，无法导出 {fmt_lower} 格式"),
                ));
            }
            let extra_path = output_path.with_extension(ext_str);
            Some((copy_drv, drv_str, extra_path, world_ext_opt))
        } else {
            None
        };

        // Redline #1 & Codex R4 Major 2/3: Preflight ALL output destinations and sidecars
        // (symlinks, existing directories, canonical input tile collisions, duplicate paths)
        // BEFORE creating output directory, staging files, or reading/mutating anything.
        let mut planned_destinations: Vec<PathBuf> = vec![output_path.to_path_buf()];
        if let Some((_, drv_str, ref extra_path, world_ext_opt)) = extra_target {
            planned_destinations.push(extra_path.clone());
            if drv_str == "ENVI" {
                planned_destinations.push(extra_path.with_extension("hdr"));
            }
            if let Some(w_ext) = world_ext_opt {
                planned_destinations.push(extra_path.with_extension(w_ext));
                planned_destinations.push(extra_path.with_extension("prj"));
            }
        }
        let mut unique_destinations = HashSet::with_capacity(planned_destinations.len());
        for dest in &planned_destinations {
            preflight_output_target(dest, &protected_sources)?;
            if !unique_destinations.insert(canonical_path_identity(dest)) {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "导出目标路径与主 GeoTIFF 或附属文件路径冲突",
                ));
            }
        }

        // Redline #1: Pre-scan tiles for readability & alpha via `/vsimem/` (`O_NOFOLLOW | O_NONBLOCK`)
        // BEFORE creating output directory/files so FIFOs, symlinks, and corrupt headers cannot stall or hijack paths.
        let vsi_from_mem =
            *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
        let vsi_close = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
        let allowed_driver_names = xyz_allowed_tile_driver_cstrings();
        let allowed_driver_ptrs = [
            allowed_driver_names[0].as_ptr(),
            allowed_driver_names[1].as_ptr(),
            allowed_driver_names[2].as_ptr(),
            allowed_driver_names[3].as_ptr(),
            allowed_driver_names[4].as_ptr(),
            std::ptr::null(),
        ];

        let mut readable_count = 0usize;
        let mut has_alpha = false;
        for (tx, ty, tile_path) in tiles {
            if *tx < x_min || *tx > x_max || *ty < y_min || *ty > y_max {
                continue;
            }
            let tile_col0 = i64::from(*tx - x_min) * 256;
            let tile_row0 = i64::from(*ty - y_min) * 256;
            if tile_col0.max(col_start) >= (tile_col0 + 256).min(col_end)
                || tile_row0.max(row_start) >= (tile_row0 + 256).min(row_end)
            {
                continue;
            }
            if readable_count > 0 && has_alpha {
                break;
            }
            if readable_count > 0 {
                if let Some(alpha_known) = fast_tile_has_alpha_probe(tile_path) {
                    if alpha_known {
                        has_alpha = true;
                        break;
                    }
                    continue;
                }
            }
            let Some(mut src_tile) = open_tile_vsimem_readonly(
                open,
                close,
                vsi_from_mem,
                vsi_close,
                vsi_unlink,
                tile_path,
                allowed_driver_ptrs.as_ptr(),
            )?
            else {
                continue;
            };
            src_tile.mem.reserve_additional(
                (256 * 256 * 4 * 2) as u64,
                SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
            )?;
            let src_w = get_x(src_tile.ds.raw());
            let src_h = get_y(src_tile.ds.raw());
            if (tile_ops.get_count)(src_tile.ds.raw()) >= 1
                && src_w > 0
                && src_h > 0
                && decode_gdal_dataset_rgba(
                    &tile_ops,
                    src_tile.ds.raw(),
                    0,
                    0,
                    src_w,
                    src_h,
                    src_w.min(256),
                    src_h.min(256),
                    false,
                )
                .is_some()
            {
                readable_count += 1;
                if !has_alpha && dataset_has_alpha(&tile_ops, src_tile.ds.raw()) {
                    has_alpha = true;
                }
            }
        }
        if readable_count == 0 {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "没有任何可读且可解码的瓦片可用于拼接",
            ));
        }

        // Bound GDAL's internal block cache so on-disk tiled BigTIFF staging flushes cleanly
        // to disk instead of exhausting RAM or tripping the old 224 MiB `/vsimem/` ceiling.
        const GDAL_DISK_STAGING_CACHE_BYTES: u64 = 64 * 1024 * 1024;
        if let Ok(set_cache_max64) =
            runtime.gdal_symbol::<unsafe extern "C" fn(i64)>(b"GDALSetCacheMax64\0")
        {
            (*set_cache_max64)(GDAL_DISK_STAGING_CACHE_BYTES as i64);
        }
        let clip_wants_alpha = clip_active
            && !matches!(fmt_lower.as_str(), "jpg" | "jpeg")
            && requested_comp_label != "JPEG";
        let mut out_bands: c_int = if has_alpha || clip_wants_alpha { 4 } else { 3 };
        let uncompressed_bytes = u64::try_from(out_w)
            .ok()
            .and_then(|w| w.checked_mul(u64::try_from(out_h).ok()?))
            .and_then(|px| px.checked_mul(u64::try_from(out_bands).ok()?))
            .ok_or_else(|| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "拼接栅格磁盘体积估算溢出",
                )
            })?;
        // Disk-space preflight guard before creating output directories or staging files.
        let parent_dir = output_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let staging_disk_multiplier: u64 = if needs_warp || is_native_cog || extra_target.is_some()
        {
            2
        } else {
            1
        };
        let base_disk_bytes = if effective_comp.is_none() {
            uncompressed_bytes
        } else {
            uncompressed_bytes / 2
        };
        let with_pyramids_bytes = if build_pyramids && !is_native_cog {
            base_disk_bytes.saturating_mul(135) / 100
        } else {
            base_disk_bytes
        };
        let estimated_disk_bytes = with_pyramids_bytes
            .saturating_mul(staging_disk_multiplier)
            .saturating_add(32 * 1024 * 1024);
        if let Ok(avail_bytes) = crate::bigtiff_writer::available_disk_bytes(parent_dir) {
            if avail_bytes < estimated_disk_bytes {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!(
                        "XYZ_INSUFFICIENT_DISK_SPACE: 磁盘可用空间不足（需要约 {} MiB，当前可用 {} MiB）",
                        estimated_disk_bytes / (1024 * 1024),
                        avail_bytes / (1024 * 1024)
                    ),
                ));
            }
        }
        // Reserve only the constant bounded GDAL block cache in global RAM budget.
        let _mem_budget_guard = GlobalMemoryBudgetReservation::try_reserve(
            GDAL_DISK_STAGING_CACHE_BYTES,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )?;
        let mut compression_adjusted_for_alpha = false;
        let effective_comp_label = if has_alpha && requested_comp_label == "JPEG" {
            effective_comp = Some("COMPRESS=DEFLATE");
            compression_adjusted_for_alpha = true;
            "DEFLATE"
        } else {
            requested_comp_label
        };

        // Create isolated on-disk staging directory (`TileStagingDirGuard`) before opening GDAL
        // datasets so LIFO drop order guarantees every GDAL handle closes BEFORE cleanup.
        let mut created_dir_guard = CreatedDirRollbackGuard::arm_for(parent_dir)?;
        let mut staging_dir = TileStagingDirGuard::create_in(parent_dir, "mosaic_stage")?;
        staging_dir.verify_pinned_identity()?;
        #[cfg(unix)]
        if let Some((exp_dev, exp_ino)) = expected_parent_dev_ino {
            let st = unix_dir_io::fstat_fd(staging_dir.parent_fd.as_raw_fd()).map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "输出父目录状态失效",
                )
            })?;
            if (st.st_dev as u64, st.st_ino as u64) != (exp_dev, exp_ino) {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "输出父目录在暂存前被替换，拒绝写入",
                ));
            }
        }

        let base_disk_path = staging_dir.path().join("mosaic_work.tif");
        let base_disk_c = c_path(
            &base_disk_path,
            NativeGisErrorCode::DemReprojectionFailed,
            "暂存 GeoTIFF 路径编码无效",
        )?;

        let mut opt_cstrings: Vec<CString> = vec![
            CString::new("TILED=YES").unwrap(),
            CString::new("BLOCKXSIZE=256").unwrap(),
            CString::new("BLOCKYSIZE=256").unwrap(),
            CString::new("BIGTIFF=IF_SAFER").unwrap(),
            CString::new("SPARSE_OK=TRUE").unwrap(),
        ];
        if out_bands == 4 {
            opt_cstrings.push(CString::new("ALPHA=YES").unwrap());
        }
        if needs_warp || is_native_cog {
            opt_cstrings.push(CString::new("COMPRESS=DEFLATE").unwrap());
        } else if let Some(comp_opt) = effective_comp {
            if let Ok(cs) = CString::new(comp_opt) {
                opt_cstrings.push(cs);
            }
        }
        let mut opt_ptrs: Vec<*const c_char> = opt_cstrings.iter().map(|c| c.as_ptr()).collect();
        opt_ptrs.push(std::ptr::null());
        let create_opts = opt_ptrs.as_ptr();

        let out_ds = create(
            driver,
            base_disk_c.as_ptr(),
            out_w,
            out_h,
            out_bands,
            GDAL_BYTE,
            create_opts,
        );
        if out_ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "创建拼接 GeoTIFF 数据集失败",
            ));
        }
        let mut out_guard = GdalDatasetGuard::new(out_ds, close);
        set_proj(out_guard.raw(), wkt_c.as_ptr());
        set_tf(out_guard.raw(), tf.as_mut_ptr());
        set_mosaic_band_color_interps(&tile_ops, out_guard.raw(), out_bands);

        let mut sub_buf = Vec::new();
        let mut mask_buf = Vec::new();
        for (tx, ty, tile_path) in tiles {
            if *tx < x_min || *tx > x_max || *ty < y_min || *ty > y_max {
                continue;
            }
            let tile_col0 = i64::from(*tx - x_min) * 256;
            let tile_col1 = tile_col0 + 256;
            let tile_row0 = i64::from(*ty - y_min) * 256;
            let tile_row1 = tile_row0 + 256;
            let ov_col0 = tile_col0.max(col_start);
            let ov_col1 = tile_col1.min(col_end);
            let ov_row0 = tile_row0.max(row_start);
            let ov_row1 = tile_row1.min(row_end);
            if ov_col0 >= ov_col1 || ov_row0 >= ov_row1 {
                continue;
            }

            let Some(mut src_tile) = open_tile_vsimem_readonly(
                open,
                close,
                vsi_from_mem,
                vsi_close,
                vsi_unlink,
                tile_path,
                allowed_driver_ptrs.as_ptr(),
            )?
            else {
                drop(out_guard);
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("瓦片无法打开: {}", tile_path.display()),
                ));
            };
            src_tile.mem.reserve_additional(
                (256 * 256 * 4 * 2) as u64,
                SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
            )?;
            let src_w = get_x(src_tile.ds.raw());
            let src_h = get_y(src_tile.ds.raw());
            let Some(mut decoded_bands) = decode_gdal_dataset_rgba(
                &tile_ops,
                src_tile.ds.raw(),
                0,
                0,
                src_w,
                src_h,
                256,
                256,
                out_bands == 4,
            ) else {
                drop(src_tile);
                drop(out_guard);
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("瓦片像素解码失败: {}", tile_path.display()),
                ));
            };
            let dst_x = (ov_col0 - col_start) as c_int;
            let dst_y = (ov_row0 - row_start) as c_int;
            let copy_w = (ov_col1 - ov_col0) as usize;
            let copy_h = (ov_row1 - ov_row0) as usize;
            let local_x0 = (ov_col0 - tile_col0) as usize;
            let local_y0 = (ov_row0 - tile_row0) as usize;
            let is_full_tile = copy_w == 256 && copy_h == 256 && local_x0 == 0 && local_y0 == 0;
            let npx = copy_w * copy_h;

            let use_mask = if let Some(edges) = projected_edges.as_deref() {
                mask_buf.resize(npx, false);
                let tile_gt = [
                    tf[0] + f64::from(dst_x) * tf[1],
                    tf[1],
                    0.0,
                    tf[3],
                    0.0,
                    tf[5],
                ];
                crate::optical_clip::rasterize_projected_polygon_strip(
                    edges,
                    &tile_gt,
                    dst_y as usize,
                    copy_w,
                    copy_h,
                    &mut mask_buf,
                );
                true
            } else {
                false
            };

            for (b_idx, buf) in decoded_bands.iter_mut().enumerate() {
                let db = (tile_ops.get_band)(out_guard.raw(), (b_idx + 1) as c_int);
                let write_ok = if db.is_null() {
                    false
                } else if is_full_tile && !use_mask {
                    (tile_ops.raster_io)(
                        db,
                        GDAL_WRITE,
                        dst_x,
                        dst_y,
                        256,
                        256,
                        buf.as_mut_ptr().cast(),
                        256,
                        256,
                        GDAL_BYTE,
                        0,
                        0,
                    ) == 0
                } else {
                    sub_buf.resize(npx, 0);
                    for r in 0..copy_h {
                        let src_row_off = (local_y0 + r) * 256 + local_x0;
                        let dst_row_off = r * copy_w;
                        sub_buf[dst_row_off..dst_row_off + copy_w]
                            .copy_from_slice(&buf[src_row_off..src_row_off + copy_w]);
                    }
                    if use_mask {
                        for i in 0..npx {
                            if !mask_buf[i] {
                                sub_buf[i] = 0;
                            }
                        }
                    }
                    (tile_ops.raster_io)(
                        db,
                        GDAL_WRITE,
                        dst_x,
                        dst_y,
                        copy_w as c_int,
                        copy_h as c_int,
                        sub_buf.as_mut_ptr().cast(),
                        copy_w as c_int,
                        copy_h as c_int,
                        GDAL_BYTE,
                        0,
                        0,
                    ) == 0
                };
                if !write_ok {
                    drop(src_tile);
                    drop(out_guard);
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        "写入拼接栅格数据失败",
                    ));
                }
            }
            stitched_count += 1;
        }
        staged_close_ops.flush_checked(out_guard.raw(), "拼接 GeoTIFF")?;

        if stitched_count == 0 {
            drop(out_guard);
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "没有成功拼接任何有效瓦片",
            ));
        }

        let mut active_base_path = base_disk_path.clone();
        if let Some(ref target_crs_str) = warp_target_crs {
            let warped_path = staging_dir.path().join("mosaic_warped.tif");
            let warped_c = c_path(
                &warped_path,
                NativeGisErrorCode::DemReprojectionFailed,
                "重投影暂存路径编码无效",
            )?;
            let warp_options_new =
                *runtime.gdal_symbol::<GdalWarpAppOptionsNew>(b"GDALWarpAppOptionsNew\0")?;
            let warp_options_free =
                *runtime.gdal_symbol::<GdalWarpAppOptionsFree>(b"GDALWarpAppOptionsFree\0")?;
            let warp = *runtime.gdal_symbol::<GdalWarp>(b"GDALWarp\0")?;

            let mut warp_args = vec![
                "-of".to_owned(),
                "GTiff".to_owned(),
                "-t_srs".to_owned(),
                target_crs_str.clone(),
                "-r".to_owned(),
                "bilinear".to_owned(),
                "-overwrite".to_owned(),
                "-co".to_owned(),
                "TILED=YES".to_owned(),
                "-co".to_owned(),
                "BLOCKXSIZE=256".to_owned(),
                "-co".to_owned(),
                "BLOCKYSIZE=256".to_owned(),
                "-co".to_owned(),
                "BIGTIFF=IF_SAFER".to_owned(),
                "-co".to_owned(),
                "SPARSE_OK=TRUE".to_owned(),
            ];
            if !is_native_cog {
                if let Some(comp_opt) = effective_comp {
                    warp_args.push("-co".to_owned());
                    warp_args.push(comp_opt.to_owned());
                }
            } else {
                warp_args.push("-co".to_owned());
                warp_args.push("COMPRESS=DEFLATE".to_owned());
            }
            if out_bands == 3
                && !matches!(fmt_lower.as_str(), "jpg" | "jpeg" | "envi")
                && effective_comp_label != "JPEG"
            {
                warp_args.push("-dstalpha".to_owned());
            }

            let warp_arg_cstrings = warp_args
                .into_iter()
                .map(|v| {
                    CString::new(v).map_err(|_| {
                        error(
                            NativeGisErrorCode::DemReprojectionFailed,
                            "GDALWarp 重投影参数包含无效空字符",
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut warp_arg_ptrs = warp_arg_cstrings
                .iter()
                .map(|c| c.as_ptr().cast_mut())
                .collect::<Vec<_>>();
            warp_arg_ptrs.push(std::ptr::null_mut());

            let warp_opts = warp_options_new(warp_arg_ptrs.as_mut_ptr(), std::ptr::null_mut());
            if warp_opts.is_null() {
                drop(out_guard);
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "GDALWarp 无法初始化重投影参数",
                ));
            }
            let warp_opts_guard = GdalWarpOptionsGuard::new(warp_opts, warp_options_free);
            let mut src_raw = out_guard.raw();
            let mut usage_error: c_int = 0;
            let warped_ds = warp(
                warped_c.as_ptr(),
                std::ptr::null_mut(),
                1,
                &mut src_raw,
                warp_opts_guard.raw(),
                &mut usage_error,
            );
            drop(warp_opts_guard);
            // Close source handle BEFORE unlinking intermediate file (Windows-safe).
            drop(out_guard);
            let _ = fs::remove_file(&base_disk_path);
            if usage_error != 0 || warped_ds.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("GDALWarp 将瓦片拼接重投影至 {target_crs_str} 失败"),
                ));
            }
            let warped_guard = GdalDatasetGuard::new(warped_ds, close);
            staged_close_ops.flush_checked(warped_guard.raw(), "重投影 GeoTIFF")?;
            let (warped_w, warped_h, warped_bands, warped_wkt, warped_tf) =
                read_dataset_georef(runtime, warped_guard.raw())?;
            out_w = warped_w;
            out_h = warped_h;
            out_bands = warped_bands;
            tf = warped_tf;
            if !warped_wkt.trim().is_empty() {
                effective_wkt = warped_wkt;
            }
            if out_bands == 4 {
                set_mosaic_band_color_interps(&tile_ops, warped_guard.raw(), 4);
            }
            out_guard = warped_guard;
            active_base_path = warped_path;
        }
        let active_wkt_c = CString::new(effective_wkt.as_str()).unwrap_or(wkt_c);

        let mut jpeg_alpha_flattened = false;
        let mut cog_staged_path_opt: Option<PathBuf> = None;
        type ExtraDiskExportInfo = (
            &'static str,
            PathBuf,
            Option<(PathBuf, PathBuf)>,
            PathBuf,
            Option<&'static str>,
            String,
        );
        let mut extra_disk_info: Option<ExtraDiskExportInfo> = None;

        if let Some(cog_drv) = cog_driver {
            let create_copy = *runtime.gdal_symbol::<GdalCreateCopy>(b"GDALCreateCopy\0")?;
            let cog_path = staging_dir.path().join("mosaic_cog.tif");
            let cog_c = c_path(
                &cog_path,
                NativeGisErrorCode::DemReprojectionFailed,
                "COG 暂存路径编码无效",
            )?;
            let cog_comp = format!("COMPRESS={effective_comp_label}");
            let cog_cstrings = [
                CString::new(cog_comp).unwrap(),
                CString::new("BLOCKSIZE=256").unwrap(),
                CString::new("OVERVIEW_RESAMPLING=AVERAGE").unwrap(),
                CString::new("BIGTIFF=IF_SAFER").unwrap(),
            ];
            let cog_ptrs = [
                cog_cstrings[0].as_ptr(),
                cog_cstrings[1].as_ptr(),
                cog_cstrings[2].as_ptr(),
                cog_cstrings[3].as_ptr(),
                std::ptr::null(),
            ];
            let cog_ds = create_copy(
                cog_drv,
                cog_c.as_ptr(),
                out_guard.raw(),
                0,
                cog_ptrs.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
            );
            // Close source handle BEFORE unlinking intermediate file (Windows-safe).
            drop(out_guard);
            let _ = fs::remove_file(&active_base_path);
            if cog_ds.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!(
                        "GDAL COG 驱动生成 Cloud-Optimized GeoTIFF 失败 (COMPRESS={effective_comp_label})"
                    ),
                ));
            }
            let cog_guard = GdalDatasetGuard::new(cog_ds, close);
            staged_close_ops.flush_close_and_sync(cog_guard, Some(&cog_path), "COG 暂存文件")?;
            cog_staged_path_opt = Some(cog_path);
            pyramids_built = true;
        } else {
            // Build internal multi-scale pyramid overviews (2x, 4x, 8x, 16x) on disk if requested.
            if build_pyramids && stitched_count > 0 {
                if let Ok(build_ovr) =
                    runtime.gdal_symbol::<GdalBuildOverviews>(b"GDALBuildOverviews\0")
                {
                    let resampling_c = CString::new("AVERAGE").unwrap();
                    let factors: [c_int; 4] = [2, 4, 8, 16];
                    if (*build_ovr)(
                        out_guard.raw(),
                        resampling_c.as_ptr(),
                        factors.len() as c_int,
                        factors.as_ptr(),
                        0,
                        std::ptr::null(),
                        std::ptr::null(),
                        std::ptr::null_mut(),
                    ) == 0
                    {
                        pyramids_built = true;
                        staged_close_ops.flush_checked(out_guard.raw(), "金字塔概览")?;
                    }
                }
            }

            // Export additional format (PNG / JPEG / ENVI) directly inside `staging_dir`.
            if let Some((copy_drv, drv_str, extra_path, world_ext_opt)) = extra_target {
                let create_copy = *runtime.gdal_symbol::<GdalCreateCopy>(b"GDALCreateCopy\0")?;
                let ext_str = extra_path
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("dat")
                    .to_owned();
                let extra_staged = staging_dir.path().join(format!("mosaic_extra.{ext_str}"));
                let extra_staged_c = c_path(
                    &extra_staged,
                    NativeGisErrorCode::DemReprojectionFailed,
                    "附加导出暂存路径编码无效",
                )?;
                let envi_hdr_paths = if drv_str == "ENVI" {
                    let hdr_a = staging_dir.path().join("mosaic_extra.hdr");
                    let hdr_b = staging_dir
                        .path()
                        .join(format!("mosaic_extra.{ext_str}.hdr"));
                    Some((hdr_a, hdr_b))
                } else {
                    None
                };

                let mut _rgb_staging_guard_opt: Option<GdalDatasetGuard> = None;
                let mut rgb_disk_path_opt: Option<PathBuf> = None;
                let source_for_copy = if out_bands == 4 && drv_str == "JPEG" {
                    let rgb_path = staging_dir.path().join("mosaic_jpeg_rgb.tif");
                    let rgb_c = c_path(
                        &rgb_path,
                        NativeGisErrorCode::DemReprojectionFailed,
                        "JPEG 3波段暂存路径编码无效",
                    )?;
                    rgb_disk_path_opt = Some(rgb_path);
                    let rgb_opts = [
                        CString::new("TILED=YES").unwrap(),
                        CString::new("BLOCKXSIZE=256").unwrap(),
                        CString::new("BLOCKYSIZE=256").unwrap(),
                        CString::new("BIGTIFF=IF_SAFER").unwrap(),
                        CString::new("SPARSE_OK=TRUE").unwrap(),
                    ];
                    let rgb_opt_ptrs = [
                        rgb_opts[0].as_ptr(),
                        rgb_opts[1].as_ptr(),
                        rgb_opts[2].as_ptr(),
                        rgb_opts[3].as_ptr(),
                        rgb_opts[4].as_ptr(),
                        std::ptr::null(),
                    ];
                    let rgb_ds = create(
                        driver,
                        rgb_c.as_ptr(),
                        out_w,
                        out_h,
                        3,
                        GDAL_BYTE,
                        rgb_opt_ptrs.as_ptr(),
                    );
                    if rgb_ds.is_null() {
                        drop(out_guard);
                        return Err(error(
                            NativeGisErrorCode::DemReprojectionFailed,
                            "创建 JPEG 3波段临时拼接数据集失败",
                        ));
                    }
                    let rgb_guard = GdalDatasetGuard::new(rgb_ds, close);
                    set_proj(rgb_guard.raw(), active_wkt_c.as_ptr());
                    set_tf(rgb_guard.raw(), tf.as_mut_ptr());
                    set_mosaic_band_color_interps(&tile_ops, rgb_guard.raw(), 3);

                    let b_r_in = (tile_ops.get_band)(out_guard.raw(), 1);
                    let b_g_in = (tile_ops.get_band)(out_guard.raw(), 2);
                    let b_b_in = (tile_ops.get_band)(out_guard.raw(), 3);
                    let b_a_in = (tile_ops.get_band)(out_guard.raw(), 4);
                    let b_r_out = (tile_ops.get_band)(rgb_guard.raw(), 1);
                    let b_g_out = (tile_ops.get_band)(rgb_guard.raw(), 2);
                    let b_b_out = (tile_ops.get_band)(rgb_guard.raw(), 3);
                    let mut tile_r = vec![0u8; 256 * 256];
                    let mut tile_g = vec![0u8; 256 * 256];
                    let mut tile_b = vec![0u8; 256 * 256];
                    let mut tile_a = vec![0u8; 256 * 256];
                    let mut y_off = 0 as c_int;
                    while y_off < out_h {
                        let bh = (out_h - y_off).min(256);
                        let mut x_off = 0 as c_int;
                        while x_off < out_w {
                            let bw = (out_w - x_off).min(256);
                            let block_npx = (bw as usize) * (bh as usize);
                            let r_ok = (tile_ops.raster_io)(
                                b_r_in,
                                GDAL_READ,
                                x_off,
                                y_off,
                                bw,
                                bh,
                                tile_r.as_mut_ptr().cast(),
                                bw,
                                bh,
                                GDAL_BYTE,
                                0,
                                0,
                            ) == 0;
                            let g_ok = (tile_ops.raster_io)(
                                b_g_in,
                                GDAL_READ,
                                x_off,
                                y_off,
                                bw,
                                bh,
                                tile_g.as_mut_ptr().cast(),
                                bw,
                                bh,
                                GDAL_BYTE,
                                0,
                                0,
                            ) == 0;
                            let b_ok = (tile_ops.raster_io)(
                                b_b_in,
                                GDAL_READ,
                                x_off,
                                y_off,
                                bw,
                                bh,
                                tile_b.as_mut_ptr().cast(),
                                bw,
                                bh,
                                GDAL_BYTE,
                                0,
                                0,
                            ) == 0;
                            let a_ok = (tile_ops.raster_io)(
                                b_a_in,
                                GDAL_READ,
                                x_off,
                                y_off,
                                bw,
                                bh,
                                tile_a.as_mut_ptr().cast(),
                                bw,
                                bh,
                                GDAL_BYTE,
                                0,
                                0,
                            ) == 0;
                            if !(r_ok && g_ok && b_ok && a_ok) {
                                drop(rgb_guard);
                                drop(out_guard);
                                return Err(error(
                                    NativeGisErrorCode::DemReprojectionFailed,
                                    "读取 RGBA 拼接块用于 JPEG 合成失败",
                                ));
                            }
                            for i in 0..block_npx {
                                let a = u16::from(tile_a[i]);
                                tile_r[i] = ((u16::from(tile_r[i]) * a + 127) / 255) as u8;
                                tile_g[i] = ((u16::from(tile_g[i]) * a + 127) / 255) as u8;
                                tile_b[i] = ((u16::from(tile_b[i]) * a + 127) / 255) as u8;
                            }
                            let w_r_ok = (tile_ops.raster_io)(
                                b_r_out,
                                GDAL_WRITE,
                                x_off,
                                y_off,
                                bw,
                                bh,
                                tile_r.as_mut_ptr().cast(),
                                bw,
                                bh,
                                GDAL_BYTE,
                                0,
                                0,
                            ) == 0;
                            let w_g_ok = (tile_ops.raster_io)(
                                b_g_out,
                                GDAL_WRITE,
                                x_off,
                                y_off,
                                bw,
                                bh,
                                tile_g.as_mut_ptr().cast(),
                                bw,
                                bh,
                                GDAL_BYTE,
                                0,
                                0,
                            ) == 0;
                            let w_b_ok = (tile_ops.raster_io)(
                                b_b_out,
                                GDAL_WRITE,
                                x_off,
                                y_off,
                                bw,
                                bh,
                                tile_b.as_mut_ptr().cast(),
                                bw,
                                bh,
                                GDAL_BYTE,
                                0,
                                0,
                            ) == 0;
                            if !(w_r_ok && w_g_ok && w_b_ok) {
                                drop(rgb_guard);
                                drop(out_guard);
                                return Err(error(
                                    NativeGisErrorCode::DemReprojectionFailed,
                                    "写入 JPEG 3波段临时拼接块失败",
                                ));
                            }
                            x_off += 256;
                        }
                        y_off += 256;
                    }
                    staged_close_ops.flush_checked(rgb_guard.raw(), "JPEG 3波段暂存")?;
                    jpeg_alpha_flattened = true;
                    _rgb_staging_guard_opt = Some(rgb_guard);
                    _rgb_staging_guard_opt.as_ref().unwrap().raw()
                } else {
                    out_guard.raw()
                };

                let copy_ds = create_copy(
                    copy_drv,
                    extra_staged_c.as_ptr(),
                    source_for_copy,
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                );
                if copy_ds.is_null() {
                    drop(_rgb_staging_guard_opt);
                    drop(out_guard);
                    return Err(error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        format!(
                            "GDAL {drv_str} 驱动生成 {fmt_lower} 导出文件失败 (尺寸 {out_w}x{out_h}；若为 JPEG 请确认不超过 65,535 像素上限)"
                        ),
                    ));
                }
                let copy_guard = GdalDatasetGuard::new(copy_ds, close);
                // Close copy and temporary RGB handles with checked error & sync BEFORE unlinking/publishing.
                staged_close_ops.flush_close_and_sync(
                    copy_guard,
                    Some(&extra_staged),
                    "附加导出暂存文件",
                )?;
                if let Some(rgb_guard) = _rgb_staging_guard_opt.take() {
                    staged_close_ops.flush_close_and_sync(rgb_guard, None, "JPEG 3波段暂存")?;
                }
                if let Some(rgb_p) = rgb_disk_path_opt {
                    let _ = fs::remove_file(rgb_p);
                }
                extra_disk_info = Some((
                    drv_str,
                    extra_staged,
                    envi_hdr_paths,
                    extra_path,
                    world_ext_opt,
                    ext_str,
                ));
            }
            // Explicitly flush, close (checking CPL errors), and fsync primary dataset BEFORE publish.
            staged_close_ops.flush_close_and_sync(
                out_guard,
                Some(&active_base_path),
                "拼接 GeoTIFF 暂存文件",
            )?;
        }

        // Release GDAL cache memory reservation before final disk publish.
        drop(_mem_budget_guard);

        let write_staged_bytes =
            |staged_name: &str, body: &[u8], err_prefix: &str| -> Result<PathBuf, NativeGisError> {
                use std::io::Write;
                let staged_path = staging_dir.path().join(staged_name);
                let mut f = {
                    #[cfg(unix)]
                    {
                        unix_dir_io::openat_exclusive_write(
                            staging_dir.dir_fd_raw(),
                            OsStr::new(staged_name),
                        )
                    }
                    #[cfg(not(unix))]
                    {
                        fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&staged_path)
                    }
                }
                .map_err(|e| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        format!("{err_prefix}: {e}"),
                    )
                })?;
                f.write_all(body).and_then(|_| f.sync_all()).map_err(|e| {
                    error(
                        NativeGisErrorCode::DemReprojectionFailed,
                        format!("{err_prefix}: {e}"),
                    )
                })?;
                Ok(staged_path)
            };

        let staged_file_len = |p: &Path, err_msg: &str| -> Result<u64, NativeGisError> {
            let meta = fs::metadata(p)
                .map_err(|_| error(NativeGisErrorCode::DemReprojectionFailed, err_msg))?;
            if !meta.is_file() || meta.len() == 0 {
                return Err(error(NativeGisErrorCode::DemReprojectionFailed, err_msg));
            }
            Ok(meta.len())
        };

        let mut publish_batch: Vec<(PathBuf, PathBuf)> = Vec::new();
        let published_main_bytes: u64;
        let mut total_staged_output_bytes: u64 = 0;

        let check_and_add_budget = |total: &mut u64, add_len: u64| -> Result<(), NativeGisError> {
            *total = total.checked_add(add_len).ok_or_else(|| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "拼接导出体积溢出",
                )
            })?;
            if let Some(reserve_fn) = reserve_disk_bytes {
                reserve_fn(add_len)?;
            }
            Ok(())
        };

        if let Some(cog_staged_path) = cog_staged_path_opt {
            published_main_bytes =
                staged_file_len(&cog_staged_path, "无法读取 COG 磁盘暂存输出文件")?;
            check_and_add_budget(&mut total_staged_output_bytes, published_main_bytes)?;
            publish_batch.push((cog_staged_path, output_path.to_path_buf()));
        } else {
            published_main_bytes =
                staged_file_len(&active_base_path, "无法读取拼接 GeoTIFF 磁盘暂存输出文件")?;
            check_and_add_budget(&mut total_staged_output_bytes, published_main_bytes)?;
            publish_batch.push((active_base_path, output_path.to_path_buf()));

            if let Some((
                drv_str,
                extra_staged_path,
                envi_hdr_paths,
                extra_path,
                world_ext_opt,
                _ext_str,
            )) = extra_disk_info
            {
                let extra_len =
                    staged_file_len(&extra_staged_path, "无法读取附加导出格式暂存文件")?;
                check_and_add_budget(&mut total_staged_output_bytes, extra_len)?;
                publish_batch.push((extra_staged_path, extra_path.clone()));

                if drv_str == "ENVI" {
                    let hdr_staged_path = envi_hdr_paths
                        .and_then(|(hdr_a, hdr_b)| {
                            if hdr_a.is_file() {
                                Some(hdr_a)
                            } else if hdr_b.is_file() {
                                Some(hdr_b)
                            } else {
                                None
                            }
                        })
                        .ok_or_else(|| {
                            error(
                                NativeGisErrorCode::DemReprojectionFailed,
                                "ENVI 导出缺少 .hdr 头文件，拒绝发布",
                            )
                        })?;
                    let hdr_len =
                        staged_file_len(&hdr_staged_path, "ENVI .hdr 头文件为空，拒绝发布")?;
                    sync_staged_file_durable(&hdr_staged_path, "ENVI .hdr 头文件")?;
                    check_and_add_budget(&mut total_staged_output_bytes, hdr_len)?;
                    publish_batch.push((hdr_staged_path, extra_path.with_extension("hdr")));
                }

                if let Some(w_ext) = world_ext_opt {
                    let ul_x = tf[0] + tf[1] * 0.5;
                    let ul_y = tf[3] + tf[5] * 0.5;
                    let w_content = format!(
                        "{:.8}\n0.00000000\n0.00000000\n{:.8}\n{:.6}\n{:.6}\n",
                        tf[1], tf[5], ul_x, ul_y
                    );
                    check_and_add_budget(
                        &mut total_staged_output_bytes,
                        (w_content.len() + effective_wkt.len()) as u64,
                    )?;
                    let w_name = format!("mosaic_extra.{w_ext}");
                    let staged_w = write_staged_bytes(
                        &w_name,
                        w_content.as_bytes(),
                        "无法写入世界坐标系文件",
                    )?;
                    let staged_prj = write_staged_bytes(
                        "mosaic_extra.prj",
                        effective_wkt.as_bytes(),
                        "无法写入投影定义文件",
                    )?;
                    publish_batch.push((staged_w, extra_path.with_extension(w_ext)));
                    publish_batch.push((staged_prj, extra_path.with_extension("prj")));
                }
                exported_extra_path = Some(extra_path.to_string_lossy().to_string());
            }
        }

        #[cfg(unix)]
        if let Some((exp_dev, exp_ino)) = expected_parent_dev_ino {
            let st = unix_dir_io::fstat_fd(staging_dir.parent_fd.as_raw_fd()).map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "输出父目录状态失效",
                )
            })?;
            if (st.st_dev as u64, st.st_ino as u64) != (exp_dev, exp_ino) {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "输出父目录在发布前被替换，拒绝发布",
                ));
            }
        }
        publish_file_batch_atomically(&publish_batch, &mut staging_dir, &protected_sources)?;
        created_dir_guard.disarm();

        let bytes = published_main_bytes;
        let exported_path_final = exported_extra_path
            .clone()
            .unwrap_or_else(|| output_path.to_string_lossy().to_string());
        Ok(json!({
            "ok": stitched_count > 0 && bytes > 0,
            "output_path": output_path.to_string_lossy(),
            "exported_extra_path": exported_extra_path,
            "exported_path": exported_path_final,
            "staged_output_bytes": total_staged_output_bytes,
            "compression": effective_comp_label,
            "requested_compression": requested_comp_label,
            "compression_adjusted_for_alpha": compression_adjusted_for_alpha,
            "jpeg_alpha_flattened": jpeg_alpha_flattened,
            "pyramids_built": pyramids_built,
            "export_format": fmt_lower,
            "crs": warp_target_crs.as_deref().unwrap_or("EPSG:3857"),
            "width": out_w,
            "height": out_h,
            "bands": out_bands,
            "has_alpha": has_alpha,
            "clipped_to_aoi": clip_active,
            "alpha_band": out_bands == 4,
            "geotransform": tf,
            "stitched_tiles": stitched_count,
            "bytes": bytes,
        }))
    }
}

#[cfg(windows)]
mod windows_handle_io {
    use std::ffi::OsString;
    use std::fs;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED, FILE_SHARE_READ, VOLUME_NAME_DOS,
    };

    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct WindowsFileIdentity {
        volume_serial: u32,
        file_index_high: u32,
        file_index_low: u32,
        file_size: u64,
    }

    pub(super) fn file_identity_from_handle(file: &fs::File) -> Option<(WindowsFileIdentity, u32)> {
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::zeroed();
        let ok = unsafe {
            GetFileInformationByHandle(file.as_raw_handle() as HANDLE, info.as_mut_ptr())
        };
        if ok == 0 {
            return None;
        }
        let info = unsafe { info.assume_init() };
        if (info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY)) != 0
        {
            return None;
        }
        let file_size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        Some((
            WindowsFileIdentity {
                volume_serial: info.dwVolumeSerialNumber,
                file_index_high: info.nFileIndexHigh,
                file_index_low: info.nFileIndexLow,
                file_size,
            },
            info.dwFileAttributes,
        ))
    }

    fn normalize_windows_final_path(path: PathBuf) -> PathBuf {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            PathBuf::from(format!(r"\\{rest}"))
        } else if let Some(rest) = text.strip_prefix(r"\\?\") {
            if rest.len() < 248 {
                PathBuf::from(rest)
            } else {
                path
            }
        } else {
            path
        }
    }

    pub(super) fn final_path_from_handle(file: &fs::File) -> Option<PathBuf> {
        let handle = file.as_raw_handle() as HANDLE;
        let flags = VOLUME_NAME_DOS | FILE_NAME_NORMALIZED;
        let needed = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, flags) };
        if needed == 0 || needed > 32_768 {
            return None;
        }
        let mut buf = vec![0_u16; needed as usize + 1];
        let written =
            unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, flags) };
        if written == 0 || (written as usize) >= buf.len() {
            return None;
        }
        buf.truncate(written as usize);
        Some(normalize_windows_final_path(PathBuf::from(
            OsString::from_wide(&buf),
        )))
    }

    /// Open a regular file read-only while blocking concurrent rename/delete/write
    /// (`FILE_SHARE_READ` only) and refusing reparse points (`FILE_FLAG_OPEN_REPARSE_POINT`).
    pub(super) fn open_file_readonly_share_read_nofollow(path: &Path) -> Option<fs::File> {
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .ok()?;
        let _ = file_identity_from_handle(&file)?;
        if !file.metadata().ok()?.file_type().is_file() {
            return None;
        }
        Some(file)
    }

    /// Resolve the normalized path strictly from the already-open handle and
    /// confirm that reopening that path yields the identical volume serial and
    /// file index before handing the path to GDAL (while `file` remains open
    /// with `FILE_SHARE_READ` so the target cannot be swapped or mutated).
    pub(super) fn verify_handle_matches_path_identity(
        file: &fs::File,
    ) -> Option<(PathBuf, fs::File)> {
        let (orig_id, _) = file_identity_from_handle(file)?;
        let final_path = final_path_from_handle(file)?;
        let reopened = open_file_readonly_share_read_nofollow(&final_path)?;
        let (reopened_id, _) = file_identity_from_handle(&reopened)?;
        (reopened_id == orig_id).then_some((final_path, reopened))
    }
}

const MAX_VERIFY_TILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PREVIEW_MEM_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PREVIEW_SIDECAR_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) fn open_file_readonly_nofollow_capped(
    path: &Path,
    max_bytes: Option<u64>,
) -> Option<fs::File> {
    #[cfg(unix)]
    {
        let fname = path.file_name()?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent_fd = unix_dir_io::open_dir_anchored_nofollow(parent, false, None).ok()?;
        let f = unix_dir_io::openat_readonly_nofollow(parent_fd.as_raw_fd(), fname).ok()?;
        let meta = f.metadata().ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        if let Some(limit) = max_bytes {
            if meta.len() == 0 || meta.len() > limit {
                return None;
            }
        }
        Some(f)
    }
    #[cfg(not(unix))]
    {
        if check_no_symlink_ancestors(path, "父目录包含符号链接，拒绝读取").is_err() {
            return None;
        }
        let sym_meta = fs::symlink_metadata(path).ok()?;
        if is_reparse_or_symlink_meta(&sym_meta) || !sym_meta.file_type().is_file() {
            return None;
        }
        #[cfg(windows)]
        let f = windows_handle_io::open_file_readonly_share_read_nofollow(path)?;
        #[cfg(not(windows))]
        let f = fs::File::open(path).ok()?;
        let meta = f.metadata().ok()?;
        if !meta.file_type().is_file() {
            return None;
        }
        if let Some(limit) = max_bytes {
            if meta.len() == 0 || meta.len() > limit {
                return None;
            }
        }
        Some(f)
    }
}

fn open_tile_file_readonly_nofollow(tile_path: &Path) -> Option<fs::File> {
    open_file_readonly_nofollow_capped(tile_path, Some(MAX_VERIFY_TILE_BYTES))
}

/// Read a local raster tile via a single verified `O_NOFOLLOW | O_NONBLOCK` regular-file handle
/// with a strict upper size bound AND upfront global memory budget reservation so FIFOs, device
/// nodes, or concurrent path swaps never stall or read arbitrary memory outside the global budget.
fn read_tile_bytes_nofollow_parts(
    tile_path: &Path,
) -> Result<Option<(Vec<u8>, GlobalMemoryBudgetReservation)>, NativeGisError> {
    let Some(file) = open_tile_file_readonly_nofollow(tile_path) else {
        return Ok(None);
    };
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    if file_len == 0 || file_len > MAX_VERIFY_TILE_BYTES {
        return Ok(None);
    }
    let (buf, mem_guard) = match read_bounded_vec_with_budget(
        file,
        file_len,
        MAX_VERIFY_TILE_BYTES,
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    ) {
        Ok(ok) => ok,
        Err(BoundedReadError::Budget(e)) => return Err(e),
        Err(BoundedReadError::Alloc) => {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "读取瓦片文件内存分配失败",
            ));
        }
        Err(BoundedReadError::OverLimit | BoundedReadError::Io(_)) => return Ok(None),
    };
    if buf.is_empty() {
        return Ok(None);
    }
    Ok(Some((buf, mem_guard)))
}

fn read_tile_bytes_nofollow_reserved(
    tile_path: &Path,
) -> Result<Option<ReservedByteBuffer>, NativeGisError> {
    let Some((buf, mem_guard)) = read_tile_bytes_nofollow_parts(tile_path)? else {
        return Ok(None);
    };
    Ok(Some(ReservedByteBuffer::from_reserved(buf, mem_guard)?))
}

/// Field drop order ensures `GDALClose` runs BEFORE `VsiMemBufferGuard` unlinks `/vsimem/`
/// and frees the backing Rust `Vec<u8>`.
struct VsiGdalDatasetGuard {
    ds: GdalDatasetGuard,
    _vsi: VsiMemBufferGuard,
}

impl VsiGdalDatasetGuard {
    fn raw(&self) -> *mut c_void {
        self.ds.raw()
    }
}

/// Field drop order ensures `VsiGdalDatasetGuard` (`GDALClose` + `/vsimem/` unlink + `_buf` free)
/// runs strictly BEFORE `GlobalMemoryBudgetReservation` releases global memory budget.
struct ReservedTileDataset {
    ds: VsiGdalDatasetGuard,
    mem: GlobalMemoryBudgetReservation,
}

unsafe fn open_tile_vsimem_readonly(
    open: GdalOpenEx,
    close: GdalClose,
    vsi_from_mem: VsiFileFromMemBuffer,
    vsi_close: VsiFCloseL,
    vsi_unlink: VsiUnlink,
    tile_path: &Path,
    allowed_driver_ptrs: *const *const c_char,
) -> Result<Option<ReservedTileDataset>, NativeGisError> {
    let Some((mut owned_buf, mem)) = read_tile_bytes_nofollow_parts(tile_path)? else {
        return Ok(None);
    };
    let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
    let ext = sniff_vsimem_tile_ext(&owned_buf);
    let Ok(vsi_c) = CString::new(format!(
        "/vsimem/eostage_stitch_tile_{}_{}.{}",
        std::process::id(),
        seq,
        ext
    )) else {
        return Ok(None);
    };
    let fp = vsi_from_mem(
        vsi_c.as_ptr(),
        owned_buf.as_mut_ptr(),
        owned_buf.len() as u64,
        0,
    );
    if fp.is_null() {
        return Ok(None);
    }
    let _ = vsi_close(fp);
    let vsi_guard = VsiMemBufferGuard {
        vsi_c,
        unlink_fn: vsi_unlink,
        _buf: owned_buf,
    };
    let src_ds = open(
        vsi_guard.vsi_c.as_ptr(),
        GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
        allowed_driver_ptrs,
        std::ptr::null(),
        std::ptr::null(),
    );
    if src_ds.is_null() {
        return Ok(None);
    }
    Ok(Some(ReservedTileDataset {
        ds: VsiGdalDatasetGuard {
            ds: GdalDatasetGuard::new(src_ds, close),
            _vsi: vsi_guard,
        },
        mem,
    }))
}

/// Crop an in-memory parent tile payload to child quadrant `(sub_ix, sub_iy)` at zoom difference
/// `shift` (`sub_div = 1 << shift`) and bilinearly upsample it to `256 x 256` entirely inside
/// GDAL `/vsimem/` without creating temporary files on disk.
pub(crate) fn crop_and_upsample_subtile_bytes(
    runtime: &NativeGisRuntime,
    bytes: &[u8],
    sub_ix: u32,
    sub_iy: u32,
    shift: u32,
    ext_hint: &str,
) -> Result<Option<ReservedByteBuffer>, NativeGisError> {
    const MAX_SUBTILE_INPUT_BYTES: usize = 64 * 1024 * 1024;
    if shift == 0 {
        return Ok(None);
    }
    if shift > 6 {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "子瓦片缩放级差超出支持范围 (1..=6)",
        ));
    }
    let sub_div = 1u32 << shift;
    if sub_ix >= sub_div || sub_iy >= sub_div {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "子瓦片象限坐标越界",
        ));
    }
    if bytes.is_empty() || bytes.len() > MAX_SUBTILE_INPUT_BYTES {
        return Ok(None);
    }
    let mut crop_mem = GlobalMemoryBudgetReservation::try_reserve(
        bytes.len() as u64,
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    )?;
    let _proj_context = runtime.create_proj_context()?;
    let ext_lower = ext_hint.trim().trim_start_matches('.').to_ascii_lowercase();
    let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
    let src_ext = sniff_vsimem_tile_ext(bytes);
    let src_vsi_c = CString::new(format!(
        "/vsimem/eostage_subtile_src_{}_{}.{}",
        std::process::id(),
        seq,
        src_ext
    ))
    .map_err(|_| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "内部内存瓦片路径编码无效",
        )
    })?;
    let mut owned_src = bytes.to_vec();

    let out_bytes_opt: Option<Vec<u8>> = unsafe {
        let _tile_gdal_scope = enter_xyz_tile_gdal_scope(runtime)?;
        let vsi_from_mem =
            *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
        let vsi_close = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
        let vsi_get_mem_buf =
            *runtime.gdal_symbol::<VsiGetMemFileBuffer>(b"VSIGetMemFileBuffer\0")?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_driver = *runtime.gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")?;
        let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0")?;
        let create_copy = *runtime.gdal_symbol::<GdalCreateCopy>(b"GDALCreateCopy\0")?;
        let get_x = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_y = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let flush = *runtime.gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")?;
        let tile_ops = TileGdalOps::load(runtime)?;

        let src_fp = vsi_from_mem(
            src_vsi_c.as_ptr(),
            owned_src.as_mut_ptr(),
            owned_src.len() as u64,
            0,
        );
        if src_fp.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "无法挂载内存子瓦片输入缓冲区",
            ));
        }
        let _ = vsi_close(src_fp);
        let src_vsi_guard = VsiMemBufferGuard {
            vsi_c: src_vsi_c,
            unlink_fn: vsi_unlink,
            _buf: owned_src,
        };

        let (bands, crop_w, crop_h, band_buffers) = {
            let allowed_driver_names = xyz_allowed_tile_driver_cstrings();
            let allowed_driver_ptrs = [
                allowed_driver_names[0].as_ptr(),
                allowed_driver_names[1].as_ptr(),
                allowed_driver_names[2].as_ptr(),
                allowed_driver_names[3].as_ptr(),
                allowed_driver_names[4].as_ptr(),
                std::ptr::null(),
            ];
            let src_ds = open(
                src_vsi_guard.vsi_c.as_ptr(),
                GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                allowed_driver_ptrs.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            );
            if src_ds.is_null() {
                return Ok(None);
            }
            let src_guard = GdalDatasetGuard::new(src_ds, close);
            let raw_w = get_x(src_guard.raw());
            let raw_h = get_y(src_guard.raw());
            let pixel_count = (raw_w.max(0) as u64).saturating_mul(raw_h.max(0) as u64);
            if raw_w <= 0 || raw_h <= 0 || pixel_count == 0 || pixel_count > 16_777_216 {
                return Ok(None);
            }
            let src_w = raw_w as u32;
            let src_h = raw_h as u32;
            let src_has_alpha = dataset_has_alpha(&tile_ops, src_guard.raw());
            let cw = (src_w / sub_div).max(1);
            let ch = (src_h / sub_div).max(1);
            let cx = (sub_ix * cw).min(src_w.saturating_sub(cw));
            let cy = (sub_iy * ch).min(src_h.saturating_sub(ch));
            let decode_extra = u64::from(cw)
                .saturating_mul(u64::from(ch))
                .saturating_mul(4)
                .saturating_add((256 * 256 * 8) as u64);
            crop_mem.reserve_additional(decode_extra, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES)?;

            let Some(bufs) = decode_gdal_dataset_rgba(
                &tile_ops,
                src_guard.raw(),
                cx as c_int,
                cy as c_int,
                cw as c_int,
                ch as c_int,
                cw as c_int,
                ch as c_int,
                src_has_alpha,
            ) else {
                return Ok(None);
            };
            let b_count = bufs.len() as c_int;
            (b_count, cw as usize, ch as usize, bufs)
        };
        drop(src_vsi_guard);

        // Bilinearly upsample from (crop_w x crop_h) to (256 x 256).
        // When alpha is present (bands == 4), interpolate premultiplied RGB to avoid dark edge halos.
        let mut upsampled_bands: Vec<Vec<u8>> = vec![vec![0u8; 256 * 256]; bands as usize];
        if bands == 4 && band_buffers.len() == 4 {
            for dy in 0..256usize {
                let sy = ((dy as f64 + 0.5) * (crop_h as f64) / 256.0 - 0.5)
                    .clamp(0.0, (crop_h.saturating_sub(1)) as f64);
                let y0 = sy.floor() as usize;
                let y1 = (y0 + 1).min(crop_h.saturating_sub(1));
                let wy = sy - (y0 as f64);
                for dx in 0..256usize {
                    let sx = ((dx as f64 + 0.5) * (crop_w as f64) / 256.0 - 0.5)
                        .clamp(0.0, (crop_w.saturating_sub(1)) as f64);
                    let x0 = sx.floor() as usize;
                    let x1 = (x0 + 1).min(crop_w.saturating_sub(1));
                    let wx = sx - (x0 as f64);

                    let i00 = y0 * crop_w + x0;
                    let i10 = y0 * crop_w + x1;
                    let i01 = y1 * crop_w + x0;
                    let i11 = y1 * crop_w + x1;

                    let a00 = f64::from(band_buffers[3][i00]);
                    let a10 = f64::from(band_buffers[3][i10]);
                    let a01 = f64::from(band_buffers[3][i01]);
                    let a11 = f64::from(band_buffers[3][i11]);
                    let a_top = a00 * (1.0 - wx) + a10 * wx;
                    let a_bot = a01 * (1.0 - wx) + a11 * wx;
                    let a_val = a_top * (1.0 - wy) + a_bot * wy;
                    let dst_idx = dy * 256 + dx;
                    upsampled_bands[3][dst_idx] = a_val.round().clamp(0.0, 255.0) as u8;

                    if a_val <= 1e-6 {
                        upsampled_bands[0][dst_idx] = 0;
                        upsampled_bands[1][dst_idx] = 0;
                        upsampled_bands[2][dst_idx] = 0;
                    } else {
                        for b in 0..3usize {
                            let v00 = f64::from(band_buffers[b][i00]) * a00;
                            let v10 = f64::from(band_buffers[b][i10]) * a10;
                            let v01 = f64::from(band_buffers[b][i01]) * a01;
                            let v11 = f64::from(band_buffers[b][i11]) * a11;
                            let top = v00 * (1.0 - wx) + v10 * wx;
                            let bot = v01 * (1.0 - wx) + v11 * wx;
                            let premul = top * (1.0 - wy) + bot * wy;
                            upsampled_bands[b][dst_idx] =
                                (premul / a_val).round().clamp(0.0, 255.0) as u8;
                        }
                    }
                }
            }
        } else {
            for (b_idx, src_buf) in band_buffers.iter().enumerate() {
                for dy in 0..256usize {
                    let sy = ((dy as f64 + 0.5) * (crop_h as f64) / 256.0 - 0.5)
                        .clamp(0.0, (crop_h.saturating_sub(1)) as f64);
                    let y0 = sy.floor() as usize;
                    let y1 = (y0 + 1).min(crop_h.saturating_sub(1));
                    let wy = sy - (y0 as f64);
                    for dx in 0..256usize {
                        let sx = ((dx as f64 + 0.5) * (crop_w as f64) / 256.0 - 0.5)
                            .clamp(0.0, (crop_w.saturating_sub(1)) as f64);
                        let x0 = sx.floor() as usize;
                        let x1 = (x0 + 1).min(crop_w.saturating_sub(1));
                        let wx = sx - (x0 as f64);
                        let v00 = f64::from(src_buf[y0 * crop_w + x0]);
                        let v10 = f64::from(src_buf[y0 * crop_w + x1]);
                        let v01 = f64::from(src_buf[y1 * crop_w + x0]);
                        let v11 = f64::from(src_buf[y1 * crop_w + x1]);
                        let top = v00 * (1.0 - wx) + v10 * wx;
                        let bot = v01 * (1.0 - wx) + v11 * wx;
                        let val = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
                        upsampled_bands[b_idx][dy * 256 + dx] = val;
                    }
                }
            }
        }

        let mid_vsi_c = CString::new(format!(
            "/vsimem/eostage_subtile_mid_{}_{}.tif",
            std::process::id(),
            seq
        ))
        .map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "内部内存中间瓦片路径编码无效",
            )
        })?;
        let mid_vsi_guard = VsiMemPathGuard {
            vsi_c: mid_vsi_c,
            unlink_fn: vsi_unlink,
        };
        let gtiff_name = CString::new("GTiff").expect("static GDAL driver");
        let gtiff_drv = get_driver(gtiff_name.as_ptr());
        if gtiff_drv.is_null() {
            return Ok(None);
        }
        let alpha_opt = CString::new("ALPHA=YES").unwrap();
        let tmp_opts = [alpha_opt.as_ptr(), std::ptr::null()];
        let tmp_ds = create(
            gtiff_drv,
            mid_vsi_guard.vsi_c.as_ptr(),
            256,
            256,
            bands,
            GDAL_BYTE,
            if bands == 4 {
                tmp_opts.as_ptr()
            } else {
                std::ptr::null()
            },
        );
        if tmp_ds.is_null() {
            return Ok(None);
        }
        let tmp_guard = GdalDatasetGuard::new(tmp_ds, close);
        set_mosaic_band_color_interps(&tile_ops, tmp_guard.raw(), bands);
        for (idx, mut buf) in upsampled_bands.into_iter().enumerate() {
            let db = (tile_ops.get_band)(tmp_guard.raw(), (idx + 1) as c_int);
            if db.is_null()
                || (tile_ops.raster_io)(
                    db,
                    GDAL_WRITE,
                    0,
                    0,
                    256,
                    256,
                    buf.as_mut_ptr().cast(),
                    256,
                    256,
                    GDAL_BYTE,
                    0,
                    0,
                ) != 0
            {
                return Ok(None);
            }
        }
        flush(tmp_guard.raw());

        // Never attempt 4-band JPEG CreateCopy; preserve alpha via PNG when bands == 4.
        let target_drv_name = if bands == 4 || ext_lower == "png" {
            "PNG"
        } else if ext_lower == "jpg" || ext_lower == "jpeg" {
            "JPEG"
        } else {
            "PNG"
        };
        let target_out_ext = if target_drv_name == "PNG" {
            "png"
        } else {
            "jpg"
        };
        let out_vsi_c = CString::new(format!(
            "/vsimem/eostage_subtile_out_{}_{}.{}",
            std::process::id(),
            seq,
            target_out_ext
        ))
        .map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "内部内存输出瓦片路径编码无效",
            )
        })?;
        let out_vsi_guard = VsiMemPathGuard {
            vsi_c: out_vsi_c,
            unlink_fn: vsi_unlink,
        };
        let Ok(drv_c) = CString::new(target_drv_name) else {
            return Ok(None);
        };
        let copy_drv = get_driver(drv_c.as_ptr());
        if copy_drv.is_null() {
            return Ok(None);
        }
        let copy_ds = create_copy(
            copy_drv,
            out_vsi_guard.vsi_c.as_ptr(),
            tmp_guard.raw(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if copy_ds.is_null() {
            return Ok(None);
        }
        let copy_guard = GdalDatasetGuard::new(copy_ds, close);
        flush(copy_guard.raw());
        drop(copy_guard);
        drop(tmp_guard);
        drop(mid_vsi_guard);

        let mut out_len: u64 = 0;
        let ptr = vsi_get_mem_buf(out_vsi_guard.vsi_c.as_ptr(), &mut out_len, 0);
        if ptr.is_null() || out_len == 0 || out_len > (MAX_SUBTILE_INPUT_BYTES as u64) {
            return Ok(None);
        }
        let need_peak = out_len.saturating_mul(2);
        if crop_mem.reserved_bytes() < need_peak {
            crop_mem.reserve_additional(
                need_peak - crop_mem.reserved_bytes(),
                SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
            )?;
        }
        let out_bytes = std::slice::from_raw_parts(ptr, out_len as usize).to_vec();
        drop(out_vsi_guard);
        Some(out_bytes)
    };
    out_bytes_opt
        .map(|bytes_vec| ReservedByteBuffer::from_reserved(bytes_vec, crop_mem))
        .transpose()
}

/// Crop a parent tile at `tile_path` to the child quadrant `(sub_ix, sub_iy)` at zoom
/// difference `shift` (`sub_div = 1 << shift`) and bilinearly upsample it to `256 x 256`
/// in-place via `/vsimem/` so GDAL never reads/writes untrusted disk temp paths.
pub(crate) fn crop_and_upsample_subtile(
    runtime: &NativeGisRuntime,
    tile_path: &Path,
    sub_ix: u32,
    sub_iy: u32,
    shift: u32,
) -> Result<bool, NativeGisError> {
    use std::io::Write;
    if shift == 0 {
        return Ok(false);
    }
    let Some(src_bytes) = read_tile_bytes_nofollow_reserved(tile_path)? else {
        return Ok(false);
    };
    let ext_lower = tile_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("jpg")
        .to_ascii_lowercase();
    let Some(out_bytes) =
        crop_and_upsample_subtile_bytes(runtime, &src_bytes, sub_ix, sub_iy, shift, &ext_lower)?
    else {
        return Ok(false);
    };

    let tile_parent = tile_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp_ext = sniff_vsimem_tile_ext(&out_bytes);
    // Callers overwriting `tile_path` in-place must receive matching container encoding;
    // callers that handle container re-extension (e.g. RGBA JPEG -> PNG) use `crop_and_upsample_subtile_bytes`.
    let matches_target_ext = ext_lower == tmp_ext || (ext_lower == "jpeg" && tmp_ext == "jpg");
    if !matches_target_ext {
        return Ok(false);
    }
    let mut staging_dir = TileStagingDirGuard::create_in(tile_parent, "subtile_stage")?;
    let tmp_name = format!("subtile_out.{tmp_ext}");
    let tmp_out = staging_dir.path().join(&tmp_name);
    {
        let mut f = {
            #[cfg(unix)]
            {
                unix_dir_io::openat_exclusive_write(staging_dir.dir_fd_raw(), OsStr::new(&tmp_name))
            }
            #[cfg(not(unix))]
            {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp_out)
            }
        }
        .map_err(|err| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                format!("创建子瓦片暂存文件失败: {err}"),
            )
        })?;
        f.write_all(&out_bytes)
            .and_then(|_| f.sync_all())
            .map_err(|err| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("写入子瓦片暂存文件失败: {err}"),
                )
            })?;
    }
    publish_file_batch_atomically(
        &[(tmp_out, tile_path.to_path_buf())],
        &mut staging_dir,
        &HashSet::new(),
    )?;
    Ok(true)
}

type VsiFileFromMemBuffer = unsafe extern "C" fn(*const c_char, *mut u8, u64, c_int) -> *mut c_void;
type VsiGetMemFileBuffer = unsafe extern "C" fn(*const c_char, *mut u64, c_int) -> *const u8;
type VsiFCloseL = unsafe extern "C" fn(*mut c_void) -> c_int;
type VsiUnlink = unsafe extern "C" fn(*const c_char) -> c_int;

struct VsiMemBufferGuard {
    vsi_c: CString,
    unlink_fn: VsiUnlink,
    _buf: Vec<u8>,
}

impl Drop for VsiMemBufferGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.unlink_fn)(self.vsi_c.as_ptr());
        }
    }
}

struct VsiMemPathGuard {
    vsi_c: CString,
    unlink_fn: VsiUnlink,
}

impl Drop for VsiMemPathGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.unlink_fn)(self.vsi_c.as_ptr());
        }
    }
}

fn sniff_vsimem_tile_ext(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        "tif"
    } else {
        "img"
    }
}

/// Strictly decode an image tile payload through product-owned GDAL `/vsimem/` without
/// reading from a pathname that could be swapped concurrently on disk.
pub(crate) fn verify_xyz_tile_decodable_bytes(
    runtime: &NativeGisRuntime,
    bytes: &[u8],
) -> Result<bool, NativeGisError> {
    const MAX_VERIFY_TILE_BYTES: usize = 64 * 1024 * 1024;
    if bytes.is_empty() || bytes.len() > MAX_VERIFY_TILE_BYTES {
        return Ok(false);
    }
    let mut verify_mem = GlobalMemoryBudgetReservation::try_reserve(
        bytes.len() as u64,
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    )?;
    let _proj_context = runtime.create_proj_context()?;
    let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
    let ext = sniff_vsimem_tile_ext(bytes);
    let vsi_name = format!(
        "/vsimem/eostage_tile_verify_{}_{}.{}",
        std::process::id(),
        seq,
        ext
    );
    let vsi_c = CString::new(vsi_name).map_err(|_| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "内部内存瓦片路径编码无效",
        )
    })?;
    let mut owned_buf = bytes.to_vec();
    unsafe {
        let _tile_gdal_scope = enter_xyz_tile_gdal_scope(runtime)?;
        let vsi_from_mem =
            *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
        let vsi_close = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_x = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_y = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let tile_ops = TileGdalOps::load(runtime)?;

        let fp = vsi_from_mem(
            vsi_c.as_ptr(),
            owned_buf.as_mut_ptr(),
            owned_buf.len() as u64,
            0,
        );
        if fp.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "无法挂载内存瓦片缓冲区",
            ));
        }
        let _ = vsi_close(fp);
        let vsi_guard = VsiMemBufferGuard {
            vsi_c,
            unlink_fn: vsi_unlink,
            _buf: owned_buf,
        };

        let allowed_driver_names = xyz_allowed_tile_driver_cstrings();
        let allowed_driver_ptrs = [
            allowed_driver_names[0].as_ptr(),
            allowed_driver_names[1].as_ptr(),
            allowed_driver_names[2].as_ptr(),
            allowed_driver_names[3].as_ptr(),
            allowed_driver_names[4].as_ptr(),
            std::ptr::null(),
        ];
        let src_ds = open(
            vsi_guard.vsi_c.as_ptr(),
            GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
            allowed_driver_ptrs.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if src_ds.is_null() {
            return Ok(false);
        }
        let src_guard = GdalDatasetGuard::new(src_ds, close);
        let src_w = get_x(src_guard.raw());
        let src_h = get_y(src_guard.raw());
        let bands = (tile_ops.get_count)(src_guard.raw());
        let pixel_count = (src_w.max(0) as u64).saturating_mul(src_h.max(0) as u64);
        if src_w <= 0 || src_h <= 0 || bands < 1 || pixel_count == 0 || pixel_count > 16_777_216 {
            return Ok(false);
        }
        let has_alpha = dataset_has_alpha(&tile_ops, src_guard.raw());
        let px_bytes = pixel_count.saturating_mul(6);
        verify_mem.reserve_additional(px_bytes, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES)?;
        let decoded = decode_gdal_dataset_rgba(
            &tile_ops,
            src_guard.raw(),
            0,
            0,
            src_w,
            src_h,
            src_w,
            src_h,
            has_alpha,
        );
        Ok(decoded.is_some())
    }
}

/// Strictly decode an image tile from a single verified `O_NOFOLLOW | O_NONBLOCK` open handle through `/vsimem/`.
pub(crate) fn verify_xyz_tile_decodable(
    runtime: &NativeGisRuntime,
    tile_path: &Path,
) -> Result<bool, NativeGisError> {
    let Some(buf) = read_tile_bytes_nofollow_reserved(tile_path)? else {
        return Ok(false);
    };
    verify_xyz_tile_decodable_bytes(runtime, &buf)
}

/// Transcode an arbitrary GDAL-decodable XYZ tile payload (JPEG, WebP, PNG, TIFF, etc.)
/// into a canonical PNG byte stream strictly inside `/vsimem/` without touching disk.
pub(crate) fn transcode_xyz_tile_to_png_bytes(
    runtime: &NativeGisRuntime,
    bytes: &[u8],
) -> Result<ReservedByteBuffer, NativeGisError> {
    if bytes.is_empty() || (bytes.len() as u64) > MAX_VERIFY_TILE_BYTES {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "瓦片载荷为空或超过转码大小上限",
        ));
    }
    let mut transcode_mem = GlobalMemoryBudgetReservation::try_reserve(
        bytes.len() as u64,
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    )?;
    let _proj_context = runtime.create_proj_context()?;
    let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let src_ext = sniff_vsimem_tile_ext(bytes);
    let src_vsi_c = CString::new(format!(
        "/vsimem/eostage_transcode_src_{pid}_{seq}.{src_ext}"
    ))
    .map_err(|_| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "内部内存转码源路径编码无效",
        )
    })?;
    let mut owned_src = bytes.to_vec();

    let out_bytes: Vec<u8> = unsafe {
        let _tile_gdal_scope = enter_xyz_tile_gdal_scope(runtime)?;
        let vsi_from_mem =
            *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
        let vsi_get_mem_buf =
            *runtime.gdal_symbol::<VsiGetMemFileBuffer>(b"VSIGetMemFileBuffer\0")?;
        let vsi_close = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_driver = *runtime.gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")?;
        let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0")?;
        let create_copy = *runtime.gdal_symbol::<GdalCreateCopy>(b"GDALCreateCopy\0")?;
        let get_x = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_y = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let flush = *runtime.gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")?;
        let tile_ops = TileGdalOps::load(runtime)?;

        let src_fp = vsi_from_mem(
            src_vsi_c.as_ptr(),
            owned_src.as_mut_ptr(),
            owned_src.len() as u64,
            0,
        );
        if src_fp.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "无法挂载待转码瓦片内存缓冲区",
            ));
        }
        let _ = vsi_close(src_fp);
        let src_vsi_guard = VsiMemBufferGuard {
            vsi_c: src_vsi_c,
            unlink_fn: vsi_unlink,
            _buf: owned_src,
        };

        let allowed_driver_names = xyz_allowed_tile_driver_cstrings();
        let allowed_driver_ptrs = [
            allowed_driver_names[0].as_ptr(),
            allowed_driver_names[1].as_ptr(),
            allowed_driver_names[2].as_ptr(),
            allowed_driver_names[3].as_ptr(),
            allowed_driver_names[4].as_ptr(),
            std::ptr::null(),
        ];
        let src_ds = open(
            src_vsi_guard.vsi_c.as_ptr(),
            GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
            allowed_driver_ptrs.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if src_ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "无法解码待转码瓦片为有效栅格",
            ));
        }
        let src_guard = GdalDatasetGuard::new(src_ds, close);
        let raw_w = get_x(src_guard.raw());
        let raw_h = get_y(src_guard.raw());
        let bands = (tile_ops.get_count)(src_guard.raw());
        let pixel_count = (raw_w.max(0) as u64).saturating_mul(raw_h.max(0) as u64);
        if raw_w <= 0 || raw_h <= 0 || bands < 1 || pixel_count == 0 || pixel_count > 16_777_216 {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "待转码瓦片尺寸或波段异常",
            ));
        }
        let need_alpha = dataset_has_alpha(&tile_ops, src_guard.raw());
        transcode_mem.reserve_additional(
            pixel_count.saturating_mul(8),
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )?;
        let decoded = decode_gdal_dataset_rgba(
            &tile_ops,
            src_guard.raw(),
            0,
            0,
            raw_w,
            raw_h,
            raw_w,
            raw_h,
            need_alpha,
        )
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "待转码瓦片像素读取失败",
            )
        })?;
        drop(src_guard);
        drop(src_vsi_guard);

        let mid_vsi_c = CString::new(format!("/vsimem/eostage_transcode_mid_{pid}_{seq}.tif"))
            .map_err(|_| {
                error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "内部转码中间路径编码无效",
                )
            })?;
        let mid_vsi_guard = VsiMemPathGuard {
            vsi_c: mid_vsi_c,
            unlink_fn: vsi_unlink,
        };
        let gtiff_name = CString::new("GTiff").expect("static GDAL driver");
        let gtiff_drv = get_driver(gtiff_name.as_ptr());
        if gtiff_drv.is_null() {
            return Err(error(
                NativeGisErrorCode::GisDriverUnavailable,
                "GTiff 驱动不可用，无法执行瓦片转码",
            ));
        }
        let out_bands = decoded.len() as c_int;
        let alpha_opt = CString::new("ALPHA=YES").unwrap();
        let tmp_opts = [alpha_opt.as_ptr(), std::ptr::null()];
        let mid_ds = create(
            gtiff_drv,
            mid_vsi_guard.vsi_c.as_ptr(),
            raw_w,
            raw_h,
            out_bands,
            GDAL_BYTE,
            if out_bands == 4 {
                tmp_opts.as_ptr()
            } else {
                std::ptr::null()
            },
        );
        if mid_ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "创建瓦片转码中间数据集失败",
            ));
        }
        let mid_guard = GdalDatasetGuard::new(mid_ds, close);
        set_mosaic_band_color_interps(&tile_ops, mid_guard.raw(), out_bands);
        for (idx, mut buf) in decoded.into_iter().enumerate() {
            let db = (tile_ops.get_band)(mid_guard.raw(), (idx + 1) as c_int);
            if db.is_null()
                || (tile_ops.raster_io)(
                    db,
                    GDAL_WRITE,
                    0,
                    0,
                    raw_w,
                    raw_h,
                    buf.as_mut_ptr().cast(),
                    raw_w,
                    raw_h,
                    GDAL_BYTE,
                    0,
                    0,
                ) != 0
            {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "写入瓦片转码中间像素失败",
                ));
            }
        }
        flush(mid_guard.raw());

        let out_vsi_str = format!("/vsimem/eostage_transcode_out_{pid}_{seq}.png");
        let out_vsi_c = CString::new(out_vsi_str.clone()).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "内部 PNG 转码输出路径编码无效",
            )
        })?;
        let _out_aux_guard = VsiMemPathGuard {
            vsi_c: CString::new(format!("{out_vsi_str}.aux.xml")).unwrap(),
            unlink_fn: vsi_unlink,
        };
        let out_vsi_guard = VsiMemPathGuard {
            vsi_c: out_vsi_c,
            unlink_fn: vsi_unlink,
        };
        let png_name = CString::new("PNG").expect("static GDAL driver");
        let png_drv = get_driver(png_name.as_ptr());
        if png_drv.is_null() {
            return Err(error(
                NativeGisErrorCode::GisDriverUnavailable,
                "PNG 驱动不可用，无法统一 MBTiles 瓦片格式",
            ));
        }
        let copy_ds = create_copy(
            png_drv,
            out_vsi_guard.vsi_c.as_ptr(),
            mid_guard.raw(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if copy_ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "GDAL PNG 转码生成失败",
            ));
        }
        let copy_guard = GdalDatasetGuard::new(copy_ds, close);
        flush(copy_guard.raw());
        drop(copy_guard);
        drop(mid_guard);
        drop(mid_vsi_guard);

        let mut out_len: u64 = 0;
        let ptr = vsi_get_mem_buf(out_vsi_guard.vsi_c.as_ptr(), &mut out_len, 0);
        if ptr.is_null() || !(8..=MAX_VERIFY_TILE_BYTES).contains(&out_len) {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "PNG 转码输出缓冲区无效或超出限制",
            ));
        }
        let need_peak = out_len.saturating_mul(2);
        if transcode_mem.reserved_bytes() < need_peak {
            transcode_mem.reserve_additional(
                need_peak - transcode_mem.reserved_bytes(),
                SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
            )?;
        }
        let out_bytes = std::slice::from_raw_parts(ptr, out_len as usize).to_vec();
        drop(out_vsi_guard);
        if !out_bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "PNG 转码输出签名校验失败",
            ));
        }
        out_bytes
    };
    ReservedByteBuffer::from_reserved(out_bytes, transcode_mem)
}

pub(crate) fn encode_rgba_png(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, NativeGisError> {
    encode_rgba_png_bytes(width, height, rgba, true)
}

/// Composites a semi-transparent annotation overlay tile onto a 256x256 base tile
/// entirely in memory (using GDAL `/vsimem/` without disk temp files) and returns
/// encoded PNG or JPEG bytes matching `output_is_png`.
pub(crate) fn composite_xyz_tile_overlay_bytes(
    runtime: &NativeGisRuntime,
    base_bytes: &[u8],
    overlay_bytes: &[u8],
    output_is_png: bool,
) -> Result<Vec<u8>, NativeGisError> {
    if base_bytes.is_empty()
        || overlay_bytes.is_empty()
        || base_bytes.len() as u64 > MAX_VERIFY_TILE_BYTES
        || overlay_bytes.len() as u64 > MAX_VERIFY_TILE_BYTES
    {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "瓦片字节内容为空或超出限制，无法叠加合成",
        ));
    }
    let mut mem_guard = GlobalMemoryBudgetReservation::try_reserve(
        (base_bytes.len() + overlay_bytes.len() + 256 * 256 * 4 * 6) as u64,
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    )?;
    let _proj_context = runtime.create_proj_context()?;
    let pid = std::process::id();
    let nonce = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);

    let out_rgba = unsafe {
        let _tile_gdal_scope = enter_xyz_tile_gdal_scope(runtime)?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_x = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_y = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let vsi_from_mem =
            *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
        let vsi_close_l = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
        let tile_ops = TileGdalOps::load(runtime)?;
        let allowed_driver_names = xyz_allowed_tile_driver_cstrings();
        let allowed_driver_ptrs = [
            allowed_driver_names[0].as_ptr(),
            allowed_driver_names[1].as_ptr(),
            allowed_driver_names[2].as_ptr(),
            allowed_driver_names[3].as_ptr(),
            allowed_driver_names[4].as_ptr(),
            std::ptr::null(),
        ];

        let decode_256 = |label: &str, raw_bytes: &[u8]| -> Result<[Vec<u8>; 4], NativeGisError> {
            let ext = sniff_vsimem_tile_ext(raw_bytes);
            let vsi_c = CString::new(format!("/vsimem/eostage_ovl_{pid}_{nonce}_{label}.{ext}"))
                .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "vsimem 路径无效"))?;
            let mut owned = raw_bytes.to_vec();
            let fp = vsi_from_mem(vsi_c.as_ptr(), owned.as_mut_ptr(), owned.len() as u64, 0);
            if fp.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法将瓦片字节挂载至 GDAL /vsimem/",
                ));
            }
            let _ = vsi_close_l(fp);
            let _vsi_guard = VsiMemBufferGuard {
                vsi_c: vsi_c.clone(),
                unlink_fn: vsi_unlink,
                _buf: owned,
            };
            let ds = open(
                vsi_c.as_ptr(),
                GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                allowed_driver_ptrs.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            );
            if ds.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "GDAL 无法解码瓦片图像载荷",
                ));
            }
            let guard = GdalDatasetGuard::new(ds, close);
            let src_w = get_x(guard.raw());
            let src_h = get_y(guard.raw());
            if src_w <= 0 || src_h <= 0 || (tile_ops.get_count)(guard.raw()) < 1 {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "瓦片图像尺寸或波段数无效",
                ));
            }
            let bands = decode_gdal_dataset_rgba(
                &tile_ops,
                guard.raw(),
                0,
                0,
                src_w,
                src_h,
                256,
                256,
                true,
            )
            .ok_or_else(|| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "读取瓦片 RGBA 像元失败",
                )
            })?;
            let mut it = bands.into_iter();
            Ok([
                it.next().unwrap_or_default(),
                it.next().unwrap_or_default(),
                it.next().unwrap_or_default(),
                it.next().unwrap_or_else(|| vec![255u8; 256 * 256]),
            ])
        };

        let mut base_planes = decode_256("base", base_bytes)?;
        let ovl_planes = decode_256("ovl", overlay_bytes)?;
        let npx = 256usize * 256usize;
        let mut blended_rgba = vec![0u8; npx * 4];
        for i in 0..npx {
            let ov_a = ovl_planes[3][i];
            if ov_a == 255 {
                base_planes[0][i] = ovl_planes[0][i];
                base_planes[1][i] = ovl_planes[1][i];
                base_planes[2][i] = ovl_planes[2][i];
                base_planes[3][i] = 255;
            } else if ov_a > 0 {
                let a = f32::from(ov_a) / 255.0;
                let inv = 1.0 - a;
                for c in 0..3 {
                    let blended =
                        f32::from(ovl_planes[c][i]) * a + f32::from(base_planes[c][i]) * inv;
                    base_planes[c][i] = blended.round().clamp(0.0, 255.0) as u8;
                }
                let alpha = f32::from(ov_a) + f32::from(base_planes[3][i]) * inv;
                base_planes[3][i] = alpha.round().clamp(0.0, 255.0) as u8;
            }
            let off = i * 4;
            blended_rgba[off] = base_planes[0][i];
            blended_rgba[off + 1] = base_planes[1][i];
            blended_rgba[off + 2] = base_planes[2][i];
            blended_rgba[off + 3] = base_planes[3][i];
        }
        blended_rgba
    };

    if output_is_png {
        return encode_rgba_png(256, 256, &out_rgba);
    }

    let out_jpg_vsi = CString::new(format!("/vsimem/eostage_ovl_{pid}_{nonce}_out.jpg"))
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "vsimem 输出路径无效"))?;
    let out_aux_vsi = CString::new(format!("/vsimem/eostage_ovl_{pid}_{nonce}_out.jpg.aux.xml"))
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "vsimem aux 路径无效"))?;

    unsafe {
        let _tile_gdal_scope = enter_xyz_tile_gdal_scope(runtime)?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_driver = *runtime.gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")?;
        let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0")?;
        let create_copy = *runtime.gdal_symbol::<GdalCreateCopy>(b"GDALCreateCopy\0")?;
        let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
        let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;
        let flush = *runtime.gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")?;
        let vsi_get_mem = *runtime.gdal_symbol::<VsiGetMemFileBuffer>(b"VSIGetMemFileBuffer\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;

        let _jpg_vsi_guard = VsiMemPathGuard {
            vsi_c: out_jpg_vsi.clone(),
            unlink_fn: vsi_unlink,
        };
        let _aux_vsi_guard = VsiMemPathGuard {
            vsi_c: out_aux_vsi,
            unlink_fn: vsi_unlink,
        };

        let mem_name = CString::new("MEM").expect("static GDAL driver");
        let mem_drv = get_driver(mem_name.as_ptr());
        let jpg_name = CString::new("JPEG").expect("static GDAL driver");
        let jpg_drv = get_driver(jpg_name.as_ptr());
        if mem_drv.is_null() || jpg_drv.is_null() {
            return Err(error(
                NativeGisErrorCode::GisDriverUnavailable,
                "MEM 或 JPEG GDAL 驱动不可用",
            ));
        }

        let empty_c = CString::new("").expect("empty path");
        let mem_ds = create(
            mem_drv,
            empty_c.as_ptr(),
            256,
            256,
            3,
            GDAL_BYTE,
            std::ptr::null(),
        );
        if mem_ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "无法创建内存 RGB 瓦片数据集",
            ));
        }
        let mem_ds_guard = GdalDatasetGuard::new(mem_ds, close);
        let npx = 256usize * 256usize;
        let mut planes = [vec![0u8; npx], vec![0u8; npx], vec![0u8; npx]];
        #[allow(clippy::needless_range_loop)]
        for i in 0..npx {
            let off = i * 4;
            planes[0][i] = out_rgba[off];
            planes[1][i] = out_rgba[off + 1];
            planes[2][i] = out_rgba[off + 2];
        }
        for (b_idx, plane) in planes.iter_mut().enumerate() {
            let db = get_band(mem_ds_guard.raw(), (b_idx + 1) as c_int);
            if db.is_null()
                || raster_io(
                    db,
                    GDAL_WRITE,
                    0,
                    0,
                    256,
                    256,
                    plane.as_mut_ptr().cast(),
                    256,
                    256,
                    GDAL_BYTE,
                    0,
                    0,
                ) != 0
            {
                return Err(error(
                    NativeGisErrorCode::DemReprojectionFailed,
                    "写入合成瓦片 RGB 波段失败",
                ));
            }
        }

        let jpg_ds = create_copy(
            jpg_drv,
            out_jpg_vsi.as_ptr(),
            mem_ds_guard.raw(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        if jpg_ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "GDAL JPEG 编码合成瓦片失败",
            ));
        }
        let jpg_guard = GdalDatasetGuard::new(jpg_ds, close);
        flush(jpg_guard.raw());
        drop(jpg_guard);

        let mut mem_len: u64 = 0;
        let mem_ptr = vsi_get_mem(out_jpg_vsi.as_ptr(), &mut mem_len, 0);
        if mem_ptr.is_null() || mem_len == 0 || mem_len > MAX_VERIFY_TILE_BYTES {
            return Err(error(
                NativeGisErrorCode::DemReprojectionFailed,
                "读取合成 JPEG 内存缓冲区失败",
            ));
        }
        mem_guard.reserve_additional(mem_len, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES)?;
        Ok(std::slice::from_raw_parts(mem_ptr, mem_len as usize).to_vec())
    }
}

/// Encode an interleaved 8-bit `[R, G, B, A, ...]` buffer into a standard PNG byte stream
/// (color type `6` RGBA when `include_alpha == true`, or color type `2` RGB when `false`).
pub fn encode_rgba_png_bytes(
    width: u32,
    height: u32,
    rgba: &[u8],
    include_alpha: bool,
) -> Result<Vec<u8>, NativeGisError> {
    use flate2::write::ZlibEncoder;
    use flate2::{Compression, Crc};
    use std::io::Write;

    let expected_len = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || rgba.len() != expected_len {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "PNG 预览图像尺寸与 RGBA 缓冲区长度不匹配",
        ));
    }

    let mut out = Vec::with_capacity(64 + expected_len / 2);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let write_chunk = |dest: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]| {
        dest.extend_from_slice(&(data.len() as u32).to_be_bytes());
        dest.extend_from_slice(chunk_type);
        dest.extend_from_slice(data);
        let mut crc = Crc::new();
        crc.update(chunk_type);
        crc.update(data);
        dest.extend_from_slice(&crc.sum().to_be_bytes());
    };

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // 8-bit
    ihdr[9] = if include_alpha { 6 } else { 2 }; // RGBA or RGB
    ihdr[10] = 0; // Deflate
    ihdr[11] = 0; // Adaptive filter
    ihdr[12] = 0; // No interlace
    write_chunk(&mut out, b"IHDR", &ihdr);

    let row_rgba_bytes = (width as usize) * 4;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let mut rgb_row = if include_alpha {
        Vec::new()
    } else {
        Vec::with_capacity((width as usize) * 3)
    };
    for y in 0..(height as usize) {
        encoder.write_all(&[0u8]).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "PNG 扫描线压缩失败",
            )
        })?;
        let row_start = y * row_rgba_bytes;
        let row_slice = &rgba[row_start..row_start + row_rgba_bytes];
        let write_slice: &[u8] = if include_alpha {
            row_slice
        } else {
            rgb_row.clear();
            for px in row_slice.as_chunks::<4>().0 {
                rgb_row.extend_from_slice(&px[..3]);
            }
            &rgb_row
        };
        encoder.write_all(write_slice).map_err(|_| {
            error(
                NativeGisErrorCode::DemReprojectionFailed,
                "PNG 像元流写入失败",
            )
        })?;
    }
    let idat = encoder.finish().map_err(|_| {
        error(
            NativeGisErrorCode::DemReprojectionFailed,
            "PNG Zlib 流结束失败",
        )
    })?;
    write_chunk(&mut out, b"IDAT", &idat);
    write_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Strictly decode an arbitrary XYZ raster tile payload (JPEG, WebP, PNG, TIFF) in `/vsimem/`
/// into `(width, height, interleaved_rgba_bytes, memory_reservation)`.
pub(crate) fn decode_xyz_tile_rgba_bytes_reserved(
    runtime: &NativeGisRuntime,
    raw_bytes: &[u8],
) -> Result<(u32, u32, ReservedByteBuffer), NativeGisError> {
    if raw_bytes.is_empty() || (raw_bytes.len() as u64) > MAX_VERIFY_TILE_BYTES {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "瓦片载荷为空或超出允许解码上限",
        ));
    }
    let mut mem_budget = GlobalMemoryBudgetReservation::try_reserve(
        raw_bytes.len() as u64,
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    )?;
    let _proj_context = runtime.create_proj_context()?;
    let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let ext = sniff_vsimem_tile_ext(raw_bytes);
    let vsi_c = CString::new(format!("/vsimem/eostage_decode_rgba_{pid}_{seq}.{ext}"))
        .map_err(|_| error(NativeGisErrorCode::DemInvalidRaster, "内部解码路径编码无效"))?;
    let mut owned = raw_bytes.to_vec();

    unsafe {
        let _tile_gdal_scope = enter_xyz_tile_gdal_scope(runtime)?;
        let vsi_from_mem =
            *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
        let vsi_close = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
        let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_x = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_y = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let tile_ops = TileGdalOps::load(runtime)?;

        let fp = vsi_from_mem(vsi_c.as_ptr(), owned.as_mut_ptr(), owned.len() as u64, 0);
        if fp.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "瓦片内存挂载失败",
            ));
        }
        vsi_close(fp);
        let vsi_guard = VsiMemPathGuard {
            vsi_c: vsi_c.clone(),
            unlink_fn: vsi_unlink,
        };
        let allowed_driver_names = xyz_allowed_tile_driver_cstrings();
        let allowed_driver_ptrs = [
            allowed_driver_names[0].as_ptr(),
            allowed_driver_names[1].as_ptr(),
            allowed_driver_names[2].as_ptr(),
            allowed_driver_names[3].as_ptr(),
            allowed_driver_names[4].as_ptr(),
            std::ptr::null(),
        ];
        let ds = open(
            vsi_c.as_ptr(),
            GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
            allowed_driver_ptrs.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if ds.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "瓦片图像解码失败",
            ));
        }
        let ds_guard = GdalDatasetGuard::new(ds, close);
        let w = get_x(ds_guard.raw());
        let h = get_y(ds_guard.raw());
        let bands = (tile_ops.get_count)(ds_guard.raw());
        let px_count = (w.max(0) as u64).saturating_mul(h.max(0) as u64);
        if !(1..=4096).contains(&w)
            || !(1..=4096).contains(&h)
            || bands < 1
            || px_count == 0
            || px_count > 16_777_216
        {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "瓦片尺寸超出允许解码边界 (1..=4096)",
            ));
        }
        let rgba_bytes = px_count.saturating_mul(4);
        mem_budget.reserve_additional(
            rgba_bytes.saturating_mul(2),
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )?;
        let decoded = decode_gdal_dataset_rgba(&tile_ops, ds_guard.raw(), 0, 0, w, h, w, h, true)
            .ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "瓦片 RGBA 像元读取失败",
            )
        })?;
        let n_px = (w as usize) * (h as usize);
        let mut rgba = Vec::with_capacity(n_px * 4);
        #[allow(clippy::needless_range_loop)]
        for i in 0..n_px {
            rgba.push(decoded[0][i]);
            rgba.push(decoded[1][i]);
            rgba.push(decoded[2][i]);
            rgba.push(decoded[3][i]);
        }
        drop(decoded);
        drop(ds_guard);
        drop(vsi_guard);
        drop(owned);
        Ok((
            w as u32,
            h as u32,
            ReservedByteBuffer::from_reserved(rgba, mem_budget)?,
        ))
    }
}

/// Rectify a GCJ-02 Slippy tile cluster into a single true WGS-84 Web-Mercator tile
/// (`tile_size x tile_size` RGBA pixels) via premultiplied-alpha bilinear resampling across
/// exact pixelwise `wgs84_to_gcj02` projections.
///
/// Returns `Some((rgba, has_alpha))`, or `None` when zero pixels intersect valid source tiles.
pub fn warp_gcj02_tiles_to_wgs84_tile_rgba<F>(
    z: u32,
    target_tx: u32,
    target_ty: u32,
    tile_size: u32,
    mut fetch_gcj_tile: F,
) -> Result<Option<(ReservedByteBuffer, bool)>, NativeGisError>
where
    F: FnMut(u32, u32) -> Option<(u32, u32, std::sync::Arc<ReservedByteBuffer>)>,
{
    if tile_size == 0 || z > 30 {
        return Ok(None);
    }
    let n_u64 = 1u64 << z;
    let n_tiles = n_u64 as f64;
    let max_idx = (n_u64 - 1) as i64;
    let ts = tile_size as usize;
    let out_cap_bytes = (ts as u64)
        .checked_mul(ts as u64)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "GCJ-02 重投影输出瓦片尺寸溢出",
            )
        })?;
    let mem_budget = GlobalMemoryBudgetReservation::try_reserve(
        out_cap_bytes,
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    )?;
    let mut out = vec![0u8; ts * ts * 4];
    let mut any_valid_px = false;
    let mut has_alpha = false;

    // Infer source tile dimensions from the nearest available tile around target center so
    // both 256px and 512px source tiles maintain crisp pixel-center alignment.
    let center_lon = (f64::from(target_tx) + 0.5) / n_tiles * 360.0 - 180.0;
    let center_lat = (std::f64::consts::PI * (1.0 - 2.0 * (f64::from(target_ty) + 0.5) / n_tiles))
        .sinh()
        .atan()
        .to_degrees();
    let (cg_lon, cg_lat) = crate::lbs::wgs84_to_gcj02(center_lon, center_lat);
    let cg_x = (((cg_lon + 180.0) / 360.0 * n_tiles).floor() as i64).clamp(0, max_idx) as u32;
    let cg_lat_rad = cg_lat.clamp(-85.05112878, 85.05112878).to_radians();
    let cg_y = (((1.0 - (cg_lat_rad.tan() + 1.0 / cg_lat_rad.cos()).ln() / std::f64::consts::PI)
        / 2.0
        * n_tiles)
        .floor() as i64)
        .clamp(0, max_idx) as u32;

    let mut default_sw_sh: Option<(u32, u32)> =
        fetch_gcj_tile(cg_x, cg_y).map(|(w, h, _)| (w.max(1), h.max(1)));

    for py in 0..ts {
        let ty_f = f64::from(target_ty) + (py as f64 + 0.5) / f64::from(tile_size);
        let wgs_lat = (std::f64::consts::PI * (1.0 - 2.0 * ty_f / n_tiles))
            .sinh()
            .atan()
            .to_degrees();
        for px in 0..ts {
            let tx_f = f64::from(target_tx) + (px as f64 + 0.5) / f64::from(tile_size);
            let wgs_lon = tx_f / n_tiles * 360.0 - 180.0;
            let (gcj_lon, gcj_lat) = crate::lbs::wgs84_to_gcj02(wgs_lon, wgs_lat);
            let gx_f = ((gcj_lon + 180.0) / 360.0 * n_tiles).clamp(0.0, n_tiles - 1e-9);
            let gcj_lat_rad = gcj_lat.clamp(-85.05112878, 85.05112878).to_radians();
            let gy_f = ((1.0
                - (gcj_lat_rad.tan() + 1.0 / gcj_lat_rad.cos()).ln() / std::f64::consts::PI)
                / 2.0
                * n_tiles)
                .clamp(0.0, n_tiles - 1e-9);

            if default_sw_sh.is_none() {
                let probe_tx = (gx_f.floor() as i64).clamp(0, max_idx) as u32;
                let probe_ty = (gy_f.floor() as i64).clamp(0, max_idx) as u32;
                if let Some((w, h, _)) = fetch_gcj_tile(probe_tx, probe_ty) {
                    default_sw_sh = Some((w.max(1), h.max(1)));
                }
            }
            let (src_w_u32, src_h_u32) = default_sw_sh.unwrap_or((tile_size, tile_size));
            let sw = i64::from(src_w_u32);
            let sh = i64::from(src_h_u32);

            let global_px = gx_f * (sw as f64) - 0.5;
            let global_py = gy_f * (sh as f64) - 0.5;
            let ix0 = global_px.floor() as i64;
            let iy0 = global_py.floor() as i64;
            let fx = global_px - (ix0 as f64);
            let fy = global_py - (iy0 as f64);

            let weights = [
                (ix0, iy0, (1.0 - fx) * (1.0 - fy)),
                (ix0 + 1, iy0, fx * (1.0 - fy)),
                (ix0, iy0 + 1, (1.0 - fx) * fy),
                (ix0 + 1, iy0 + 1, fx * fy),
            ];

            let mut sum_r = 0.0_f64;
            let mut sum_g = 0.0_f64;
            let mut sum_b = 0.0_f64;
            let mut sum_a = 0.0_f64;
            let mut valid_w = 0.0_f64;

            for (sx_px, sy_px, w) in weights {
                if w <= 0.0 {
                    continue;
                }
                let stx_i = sx_px.div_euclid(sw).rem_euclid(n_u64 as i64);
                let sty_i = sy_px.div_euclid(sh);
                if sty_i < 0 || sty_i > max_idx {
                    continue;
                }
                let stx = stx_i as u32;
                let sty = sty_i as u32;
                let Some((tw, th, buf)) = fetch_gcj_tile(stx, sty) else {
                    continue;
                };
                if tw == 0 || th == 0 {
                    continue;
                }
                let lx = if tw == src_w_u32 {
                    sx_px.rem_euclid(sw) as usize
                } else {
                    (((sx_px.rem_euclid(sw) as f64) / (sw as f64)) * f64::from(tw))
                        .floor()
                        .clamp(0.0, f64::from(tw - 1)) as usize
                };
                let ly = if th == src_h_u32 {
                    sy_px.rem_euclid(sh) as usize
                } else {
                    (((sy_px.rem_euclid(sh) as f64) / (sh as f64)) * f64::from(th))
                        .floor()
                        .clamp(0.0, f64::from(th - 1)) as usize
                };
                let idx = (ly * (tw as usize) + lx) * 4;
                if idx + 3 >= buf.len() {
                    continue;
                }
                let a_norm = f64::from(buf[idx + 3]) / 255.0;
                sum_r += w * f64::from(buf[idx]) * a_norm;
                sum_g += w * f64::from(buf[idx + 1]) * a_norm;
                sum_b += w * f64::from(buf[idx + 2]) * a_norm;
                sum_a += w * a_norm;
                valid_w += w;
            }

            let out_idx = (py * ts + px) * 4;
            if valid_w > 1e-6 {
                any_valid_px = true;
                let out_a = (sum_a / valid_w).clamp(0.0, 1.0);
                let out_a_u8 = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                if out_a_u8 < 255 {
                    has_alpha = true;
                }
                if out_a > 1e-6 {
                    let denom = valid_w * out_a;
                    out[out_idx] = (sum_r / denom).round().clamp(0.0, 255.0) as u8;
                    out[out_idx + 1] = (sum_g / denom).round().clamp(0.0, 255.0) as u8;
                    out[out_idx + 2] = (sum_b / denom).round().clamp(0.0, 255.0) as u8;
                }
                out[out_idx + 3] = out_a_u8;
            } else {
                has_alpha = true;
                out[out_idx + 3] = 0;
            }
        }
    }

    if any_valid_px {
        Ok(Some((
            ReservedByteBuffer::from_reserved(out, mem_budget)?,
            has_alpha,
        )))
    } else {
        Ok(None)
    }
}

pub(crate) fn transform_bbox_with_proj(
    runtime: &NativeGisRuntime,
    src_crs: &str,
    dst_crs: &str,
    bbox: [f64; 4],
) -> Option<[f64; 4]> {
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct ProjCoord {
        x: f64,
        y: f64,
        z: f64,
        t: f64,
    }
    type ProjCreateCrs = unsafe extern "C" fn(
        *mut c_void,
        *const c_char,
        *const c_char,
        *const c_void,
    ) -> *mut c_void;
    type ProjNormalize = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
    type ProjDestroy = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
    type ProjTransFn = unsafe extern "C" fn(*mut c_void, c_int, ProjCoord) -> ProjCoord;

    let src_c = CString::new(src_crs.trim()).ok()?;
    let dst_c = CString::new(dst_crs.trim()).ok()?;
    let ctx_guard = runtime.create_proj_context().ok()?;
    let ctx = ctx_guard.raw();
    unsafe {
        let crs_create = *runtime
            .proj_symbol::<ProjCreateCrs>(b"proj_create_crs_to_crs\0")
            .ok()?;
        let normalize = *runtime
            .proj_symbol::<ProjNormalize>(b"proj_normalize_for_visualization\0")
            .ok()?;
        let destroy = *runtime.proj_symbol::<ProjDestroy>(b"proj_destroy\0").ok()?;
        let trans = *runtime.proj_symbol::<ProjTransFn>(b"proj_trans\0").ok()?;

        let op = crs_create(ctx, src_c.as_ptr(), dst_c.as_ptr(), std::ptr::null());
        if op.is_null() {
            return None;
        }
        let norm = normalize(ctx, op);
        let pj = if norm.is_null() {
            op
        } else {
            destroy(op);
            norm
        };

        let mx = (bbox[0] + bbox[2]) * 0.5;
        let my = (bbox[1] + bbox[3]) * 0.5;
        let samples = [
            (bbox[0], bbox[1]),
            (bbox[2], bbox[1]),
            (bbox[2], bbox[3]),
            (bbox[0], bbox[3]),
            (mx, bbox[1]),
            (mx, bbox[3]),
            (bbox[0], my),
            (bbox[2], my),
        ];
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut valid_pts = 0usize;
        for (sx, sy) in samples {
            let out = trans(
                pj,
                1,
                ProjCoord {
                    x: sx,
                    y: sy,
                    z: 0.0,
                    t: 0.0,
                },
            );
            if out.x.is_finite() && out.y.is_finite() {
                min_x = min_x.min(out.x);
                max_x = max_x.max(out.x);
                min_y = min_y.min(out.y);
                max_y = max_y.max(out.y);
                valid_pts += 1;
            }
        }
        destroy(pj);
        if valid_pts >= 4 && min_x < max_x && min_y < max_y {
            Some([min_x, min_y, max_x, max_y])
        } else {
            None
        }
    }
}

fn dataset_bounds_to_wgs84(
    runtime: &NativeGisRuntime,
    projection: &str,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
) -> [f64; 4] {
    if !projection.trim().is_empty() && !is_wgs84_geographic_crs(projection) {
        if let Some(b) = transform_bbox_with_proj(
            runtime,
            projection,
            "EPSG:4326",
            [
                min_x.min(max_x),
                min_y.min(max_y),
                min_x.max(max_x),
                min_y.max(max_y),
            ],
        ) {
            return [
                b[0].clamp(-180.0, 180.0),
                b[1].clamp(-90.0, 90.0),
                b[2].clamp(-180.0, 180.0),
                b[3].clamp(-90.0, 90.0),
            ];
        }
    }
    let proj_upper = projection.to_ascii_uppercase();
    let is_web_mercator = proj_upper.contains("PSEUDO-MERCATOR")
        || proj_upper.contains("MERCATOR_1SP")
        || proj_upper.contains("3857");
    if is_web_mercator {
        let origin_shift = 20_037_508.342_789_244_f64;
        let merc_to_lon = |x: f64| (x / origin_shift) * 180.0;
        let merc_to_lat = |y: f64| {
            let lat_rad = 2.0 * ((y / origin_shift * std::f64::consts::PI).exp().atan())
                - std::f64::consts::FRAC_PI_2;
            lat_rad.to_degrees()
        };
        let w = merc_to_lon(min_x).clamp(-180.0, 180.0);
        let e = merc_to_lon(max_x).clamp(-180.0, 180.0);
        let s = merc_to_lat(min_y).clamp(-85.051_129, 85.051_129);
        let n = merc_to_lat(max_y).clamp(-85.051_129, 85.051_129);
        return [w.min(e), s.min(n), w.max(e), s.max(n)];
    }
    if proj_upper.contains("SINUSOIDAL") || proj_upper.contains("6371007") {
        const R: f64 = 6_371_007.181;
        let corners = [
            (min_x, min_y),
            (max_x, min_y),
            (max_x, max_y),
            (min_x, max_y),
        ];
        let mut w = f64::INFINITY;
        let mut s = f64::INFINITY;
        let mut e = f64::NEG_INFINITY;
        let mut n = f64::NEG_INFINITY;
        for (x, y) in corners {
            let lat_rad = (y / R).clamp(-1.55, 1.55);
            let lon_rad = x / (R * lat_rad.cos().max(1e-4));
            let lon = lon_rad.to_degrees().clamp(-180.0, 180.0);
            let lat = lat_rad.to_degrees().clamp(-90.0, 90.0);
            w = w.min(lon);
            e = e.max(lon);
            s = s.min(lat);
            n = n.max(lat);
        }
        return [w, s, e, n];
    }
    [
        min_x.min(max_x),
        min_y.min(max_y),
        min_x.max(max_x),
        min_y.max(max_y),
    ]
}

struct PreviewDatasetGuard {
    ds: GdalDatasetGuard,
    // Keep any verified fd/handle alive until strictly after GDALClose runs.
    _verified_file: Option<fs::File>,
    _vsi_files: Vec<VsiMemBufferGuard>,
}

impl PreviewDatasetGuard {
    fn raw(&self) -> *mut c_void {
        self.ds.raw()
    }
}

/// Select the smallest overview band whose dimensions are at least `(target_w, target_h)`.
/// Falls back to the full-resolution base band if no overview qualifies or symbols are absent.
#[allow(clippy::too_many_arguments)]
unsafe fn select_preview_overview_band(
    base_band: RasterBand,
    base_w: c_int,
    base_h: c_int,
    target_w: c_int,
    target_h: c_int,
    get_ov_count: Option<GdalGetOverviewCount>,
    get_ov: Option<GdalGetOverview>,
    get_band_x: Option<GdalGetRasterBandXSize>,
    get_band_y: Option<GdalGetRasterBandYSize>,
) -> (RasterBand, c_int, c_int) {
    let (Some(get_ov_count), Some(get_ov), Some(get_band_x), Some(get_band_y)) =
        (get_ov_count, get_ov, get_band_x, get_band_y)
    else {
        return (base_band, base_w, base_h);
    };
    let count = get_ov_count(base_band);
    if count <= 0 {
        return (base_band, base_w, base_h);
    }
    let mut best = (base_band, base_w, base_h);
    let mut best_area = i64::from(base_w) * i64::from(base_h);
    for idx in 0..count {
        let ov = get_ov(base_band, idx);
        if ov.is_null() {
            continue;
        }
        let ow = get_band_x(ov);
        let oh = get_band_y(ov);
        if ow >= target_w && oh >= target_h {
            let area = i64::from(ow) * i64::from(oh);
            if area < best_area {
                best = (ov, ow, oh);
                best_area = area;
            }
        }
    }
    best
}

/// Compute robust 2%–98% percentile stretch bounds on an already downsampled Float32 buffer.
/// Runs in O(N) expected time using `select_nth_unstable_by` without sorting the whole array.
fn compute_percentile_stretch_bounds(vals: &[f32], is_valid: impl Fn(f32) -> bool) -> (f64, f64) {
    let mut samples = Vec::new();
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &v in vals {
        if is_valid(v) {
            let vf = f64::from(v);
            min_v = min_v.min(vf);
            max_v = max_v.max(vf);
            samples.push(v);
        }
    }
    if samples.is_empty() || !min_v.is_finite() || !max_v.is_finite() {
        return (0.0, 1.0);
    }
    if (max_v - min_v).abs() < 1e-9 {
        return (min_v, min_v);
    }
    if samples.len() >= 16 {
        let last = samples.len() - 1;
        let lo_idx = ((last as f64) * 0.02).round() as usize;
        let hi_idx = ((last as f64) * 0.98).round() as usize;
        let (_, lo_val, after) = samples.select_nth_unstable_by(lo_idx, |a, b| a.total_cmp(b));
        let lo = f64::from(*lo_val);
        let hi = if hi_idx > lo_idx {
            let (_, hi_val, _) =
                after.select_nth_unstable_by(hi_idx - lo_idx - 1, |a, b| a.total_cmp(b));
            f64::from(*hi_val)
        } else {
            lo
        };
        if lo.is_finite() && hi.is_finite() && (hi - lo) > 1e-9 {
            return (lo, hi);
        }
    }
    (min_v, max_v)
}

fn appended_sidecar_path(raster_path: &Path, suffix: &str) -> PathBuf {
    let mut name = raster_path.as_os_str().to_os_string();
    name.push(".");
    name.push(suffix);
    PathBuf::from(name)
}

fn has_sibling_sidecar(raster_path: &Path, ext: &str, allow_appended: bool) -> bool {
    let replaced = raster_path.with_extension(ext);
    if fs::symlink_metadata(&replaced).is_ok() {
        return true;
    }
    if allow_appended {
        let appended = appended_sidecar_path(raster_path, ext);
        if fs::symlink_metadata(&appended).is_ok() {
            return true;
        }
    }
    false
}

fn read_verified_prj_sidecar(raster_path: &Path) -> Option<String> {
    use std::io::Read;
    let prj_path = raster_path.with_extension("prj");
    let mut file = open_file_readonly_nofollow_capped(&prj_path, Some(MAX_PREVIEW_SIDECAR_BYTES))?;
    let mut buf = Vec::new();
    (&mut file)
        .take(MAX_PREVIEW_SIDECAR_BYTES + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.is_empty() || (buf.len() as u64) > MAX_PREVIEW_SIDECAR_BYTES {
        return None;
    }
    let text = std::str::from_utf8(&buf).ok()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(unix)]
fn unix_fd_dataset_path(file: &fs::File) -> Option<CString> {
    use std::os::unix::io::AsRawFd;
    CString::new(format!("/dev/fd/{}", file.as_raw_fd())).ok()
}

#[cfg(unix)]
fn open_raster_and_optional_ovr_unix(raster_path: &Path) -> Option<(fs::File, Option<fs::File>)> {
    let fname = raster_path.file_name()?;
    let parent = raster_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent_fd = unix_dir_io::open_dir_anchored_nofollow(parent, false, None).ok()?;
    let raster_file = unix_dir_io::openat_readonly_nofollow(parent_fd.as_raw_fd(), fname).ok()?;
    let raster_meta = raster_file.metadata().ok()?;
    if !raster_meta.file_type().is_file() {
        return None;
    }
    let mut ovr_name = fname.to_os_string();
    ovr_name.push(".ovr");
    let ovr_file = unix_dir_io::openat_readonly_nofollow(parent_fd.as_raw_fd(), &ovr_name)
        .ok()
        .filter(|f| {
            f.metadata()
                .is_ok_and(|meta| meta.file_type().is_file() && meta.len() > 0)
        });
    Some((raster_file, ovr_file))
}

#[cfg_attr(not(unix), allow(dead_code))]
fn external_ovr_dimensions_compatible(
    src_w: c_int,
    src_h: c_int,
    ovr_w: c_int,
    ovr_h: c_int,
    out_w: c_int,
    out_h: c_int,
) -> bool {
    if src_w <= 0 || src_h <= 0 || ovr_w <= 0 || ovr_h <= 0 || out_w <= 0 || out_h <= 0 {
        return false;
    }
    if ovr_w > src_w || ovr_h > src_h || (ovr_w == src_w && ovr_h == src_h) {
        return false;
    }
    if ovr_w < out_w || ovr_h < out_h {
        return false;
    }
    let rx = f64::from(ovr_w) / f64::from(src_w);
    let ry = f64::from(ovr_h) / f64::from(src_h);
    (rx - ry).abs() <= 0.02
}

/// Semantic Crameri v8.0.1 rendering style inferred for a single-band raster.
#[derive(Debug, Clone, PartialEq)]
pub struct SingleBandScientificStyle {
    pub colormap_id: String,
    pub stretch_vmin: f64,
    pub stretch_vmax: f64,
    pub zero_anchored: bool,
}

/// Rendered preview PNG with geographic extent and optional continuous colorbar metadata.
#[derive(Debug, Clone)]
pub struct RasterPreviewRenderOutput {
    pub png_bytes: Vec<u8>,
    pub wgs84_bbox: [f64; 4],
    pub colormap_id: Option<String>,
    pub stretch_vmin: Option<f64>,
    pub stretch_vmax: Option<f64>,
    pub zero_anchored: bool,
}

fn extract_semantic_tokens(raw: &str) -> Vec<String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    for (idx, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        let split_camel = !current.is_empty()
            && ch.is_ascii_uppercase()
            && (chars
                .get(idx.wrapping_sub(1))
                .is_some_and(char::is_ascii_lowercase)
                || (chars
                    .get(idx.wrapping_sub(1))
                    .is_some_and(char::is_ascii_uppercase)
                    && chars.get(idx + 1).is_some_and(char::is_ascii_lowercase)));
        if split_camel {
            tokens.push(std::mem::take(&mut current));
        }
        current.push(ch.to_ascii_lowercase());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn has_semantic_token(tokens: &[String], exacts: &[&str], prefixes: &[&str]) -> bool {
    tokens.iter().any(|token| {
        exacts.contains(&token.as_str()) || prefixes.iter().any(|prefix| token.starts_with(prefix))
    })
}

/// Infer a Crameri v8.0.1 scientific colormap and physical stretch range for a
/// single-band raster from its filename stem, band description, integer flag,
/// and robust `[vmin, vmax]` range.
///
/// DEM / elevation layers strictly use pure perceptual hypsometric ramps
/// (`batlowW` for single-sign elevations, `oleron` for topo-bathymetry crossing
/// sea level `0.0`) with zero automatic or MDOW hillshade.
pub fn infer_single_band_scientific_style(
    file_stem: &str,
    band_description: &str,
    _dtype_is_integer: bool,
    vmin: f64,
    vmax: f64,
) -> SingleBandScientificStyle {
    let (lo, hi) = if vmin.is_finite() && vmax.is_finite() {
        if vmin <= vmax {
            (vmin, vmax)
        } else {
            (vmax, vmin)
        }
    } else {
        (0.0, 1.0)
    };

    let mut tokens = extract_semantic_tokens(file_stem);
    tokens.extend(extract_semantic_tokens(band_description));

    // 1. Wrapped interferometric phase within [-pi, +pi] -> cyclic Crameri `romaO`.
    let is_unwrapped = has_semantic_token(&tokens, &["unw", "unwrap", "unwrapped"], &["unwrap"]);
    let is_phase = has_semantic_token(
        &tokens,
        &[
            "wrap",
            "wrapped",
            "wrapphase",
            "phase",
            "phs",
            "ifg",
            "interferogram",
        ],
        &["wrap", "interferogram"],
    );
    if is_phase && !is_unwrapped && lo >= -3.2 && hi <= 3.2 {
        return SingleBandScientificStyle {
            colormap_id: insar_colormap::DEFAULT_WRAPPED_PHASE_COLORMAP.to_owned(),
            stretch_vmin: -std::f64::consts::PI,
            stretch_vmax: std::f64::consts::PI,
            zero_anchored: false,
        };
    }

    // 2. Coherence / correlation within [0.0, 1.05] -> sequential Crameri `oslo`.
    let is_coherence = has_semantic_token(
        &tokens,
        &[
            "coh",
            "coherence",
            "corr",
            "correlation",
            "cc",
            "tcoh",
            "tempcoh",
            "spatialcoh",
        ],
        &["coh", "corr"],
    );
    if is_coherence && lo >= -0.05 && hi <= 1.05 {
        return SingleBandScientificStyle {
            colormap_id: insar_colormap::DEFAULT_COHERENCE_COLORMAP.to_owned(),
            stretch_vmin: 0.0,
            stretch_vmax: 1.0,
            zero_anchored: false,
        };
    }

    // 3. Signed deformation / velocity / difference / anomaly / residual / unwrapped phase ->
    //    diverging Crameri `roma` with zero-anchored symmetric bounds [-M, +M],
    //    even when [lo, hi] is single-sign (e.g. clipped subsidence bowl [-65, -1.2],
    //    zero-bounded uplift [0, +28], or glacier/landslide dsm_diff [-15, -0.5]).
    let is_signed_deformation = has_semantic_token(
        &tokens,
        &[
            "vel",
            "velocity",
            "disp",
            "displacement",
            "los",
            "diff",
            "difference",
            "ddem",
            "anom",
            "anomaly",
            "resid",
            "residual",
            "deform",
            "deformation",
            "subside",
            "subsidence",
            "uplift",
            "unw",
            "unwrap",
            "unwrapped",
        ],
        &["veloc", "displac", "deform", "subsid", "anom", "resid"],
    );
    if is_signed_deformation {
        let sym_max = lo.abs().max(hi.abs()).max(1e-6);
        return SingleBandScientificStyle {
            colormap_id: insar_colormap::DEFAULT_DEFORMATION_COLORMAP.to_owned(),
            stretch_vmin: -sym_max,
            stretch_vmax: sym_max,
            zero_anchored: true,
        };
    }

    // 4. DEM / Elevation / Bathymetry -> pure Crameri hypsometric ramp (`batlowW`
    //    or sea-level zero-anchored `oleron`), strictly zero MDOW hillshade.
    let is_dem = has_semantic_token(
        &tokens,
        &[
            "dem",
            "cop30",
            "cop90",
            "glo30",
            "glo90",
            "srtm",
            "nasadem",
            "aw3d",
            "aw3d30",
            "fabdem",
            "aster",
            "astergdem",
            "gdem",
            "merit",
            "elev",
            "elevation",
            "dtm",
            "dsm",
            "hgt",
            "topo",
            "topography",
            "bathy",
            "bathymetry",
            "gebco",
            "etopo",
        ],
        &[
            "cop30", "cop90", "glo30", "glo90", "srtm", "nasadem", "aw3d", "fabdem", "elev",
            "bathy", "gebco", "etopo",
        ],
    );
    if is_dem {
        if lo < 0.0 && hi > 0.0 {
            return SingleBandScientificStyle {
                colormap_id: insar_colormap::DEFAULT_TOPO_BATHY_COLORMAP.to_owned(),
                stretch_vmin: lo,
                stretch_vmax: hi,
                zero_anchored: true,
            };
        }
        return SingleBandScientificStyle {
            colormap_id: "batlowW".to_owned(),
            stretch_vmin: lo,
            stretch_vmax: hi,
            zero_anchored: false,
        };
    }

    // 5. Vegetation / Water / Slope & Thermal indices using official Crameri v8.0.1 LUTs.
    let is_vegetation = has_semantic_token(
        &tokens,
        &["ndvi", "evi", "lai", "savi", "msavi", "gndvi"],
        &[],
    );
    if is_vegetation {
        if lo < 0.0 && hi > 0.0 {
            return SingleBandScientificStyle {
                colormap_id: "cork".to_owned(),
                stretch_vmin: lo,
                stretch_vmax: hi,
                zero_anchored: true,
            };
        }
        return SingleBandScientificStyle {
            colormap_id: "glasgow".to_owned(),
            stretch_vmin: lo,
            stretch_vmax: hi,
            zero_anchored: false,
        };
    }

    let is_water_index = has_semantic_token(&tokens, &["ndwi", "mndwi", "awei", "ndmi"], &[]);
    if is_water_index {
        if lo < 0.0 && hi > 0.0 {
            return SingleBandScientificStyle {
                colormap_id: "cork_r".to_owned(),
                stretch_vmin: lo,
                stretch_vmax: hi,
                zero_anchored: true,
            };
        }
        return SingleBandScientificStyle {
            colormap_id: "oslo_r".to_owned(),
            stretch_vmin: lo,
            stretch_vmax: hi,
            zero_anchored: false,
        };
    }

    let is_slope_or_thermal = has_semantic_token(
        &tokens,
        &[
            "slope",
            "roughness",
            "tri",
            "tpi",
            "lst",
            "temp",
            "temperature",
            "thermal",
        ],
        &["rough", "temperat", "thermal"],
    );
    if is_slope_or_thermal {
        return SingleBandScientificStyle {
            colormap_id: "lajolla".to_owned(),
            stretch_vmin: lo,
            stretch_vmax: hi,
            zero_anchored: false,
        };
    }

    // 6. Default perceptual sequential fallback -> Crameri `batlow` over [p2, p98].
    SingleBandScientificStyle {
        colormap_id: insar_colormap::DEFAULT_SCALAR_COLORMAP.to_owned(),
        stretch_vmin: lo,
        stretch_vmax: hi,
        zero_anchored: false,
    }
}

fn render_palette_indices_rgba(
    indices: &[i32],
    palette: &[[u8; 4]],
    nodata: Option<f64>,
    rgba: &mut [u8],
) {
    let nodata_i32 = nodata
        .filter(|nd| nd.is_finite() && (nd.fract().abs() <= 1e-6))
        .map(|nd| nd.round() as i32);
    for (i, &val) in indices.iter().enumerate() {
        if nodata_i32.is_some_and(|nd| val == nd) {
            rgba[i * 4..i * 4 + 4].copy_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        if val >= 0 {
            if let Some(color) = palette.get(val as usize) {
                rgba[i * 4..i * 4 + 4].copy_from_slice(color);
                continue;
            }
        }
        rgba[i * 4..i * 4 + 4].copy_from_slice(&[0, 0, 0, 0]);
    }
}

fn apply_single_band_scale_offset(
    raw_vals: &[f32],
    nodata: Option<f64>,
    scale: f64,
    offset: f64,
) -> Vec<f32> {
    let eff_scale = if scale.is_finite() && scale != 0.0 {
        scale
    } else {
        1.0
    };
    let eff_offset = if offset.is_finite() { offset } else { 0.0 };
    raw_vals
        .iter()
        .map(|&raw| {
            let is_valid = raw.is_finite()
                && !nodata.is_some_and(|nd| {
                    if nd.is_nan() {
                        raw.is_nan()
                    } else {
                        let tol = 1e-5_f64.max(nd.abs() * 1e-6);
                        (f64::from(raw) - nd).abs() <= tol
                    }
                });
            if !is_valid {
                f32::NAN
            } else {
                let calibrated = f64::from(raw) * eff_scale + eff_offset;
                if calibrated.is_finite() {
                    calibrated as f32
                } else {
                    f32::NAN
                }
            }
        })
        .collect()
}

fn render_single_band_crameri_rgba(
    vals: &[f32],
    nodata: Option<f64>,
    style: &SingleBandScientificStyle,
    rgba: &mut [u8],
) {
    let lut = insar_colormap::lut_256(&style.colormap_id);
    let is_constant = (style.stretch_vmax - style.stretch_vmin).abs() < 1e-12;
    let stretch = if style.zero_anchored && style.stretch_vmin < 0.0 && style.stretch_vmax > 0.0 {
        insar_colormap::ZeroAnchoredStretch::asymmetric(style.stretch_vmin, style.stretch_vmax)
    } else {
        insar_colormap::ZeroAnchoredStretch::linear(style.stretch_vmin, style.stretch_vmax)
    };
    for (i, &v) in vals.iter().enumerate() {
        let valid = v.is_finite()
            && !nodata.is_some_and(|nd| {
                if nd.is_nan() {
                    v.is_nan()
                } else {
                    (f64::from(v) - nd).abs() <= 1e-5
                }
            });
        if !valid {
            rgba[i * 4..i * 4 + 4].copy_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let u = if is_constant {
            0.5
        } else {
            stretch.normalize(f64::from(v))
        };
        let [r, g, b] = insar_colormap::sample_lut_rgb(&lut, u);
        rgba[i * 4] = r;
        rgba[i * 4 + 1] = g;
        rgba[i * 4 + 2] = b;
        rgba[i * 4 + 3] = 235;
    }
}

/// Render a lightweight RGBA PNG preview (`<= max_dim` on longest axis) and return
/// `(png_bytes, wgs84_bbox_[west, south, east, north])` for map image overlays.
pub(crate) fn render_raster_preview_png(
    runtime: &NativeGisRuntime,
    raster_path: &Path,
    max_dim: u32,
) -> Result<(Vec<u8>, [f64; 4]), NativeGisError> {
    let rendered = render_raster_preview_png_with_meta(runtime, raster_path, max_dim)?;
    Ok((rendered.png_bytes, rendered.wgs84_bbox))
}

/// Render a lightweight RGBA PNG preview (`<= max_dim` on longest axis) together with
/// semantic Crameri v8.0.1 colormap and physical stretch metadata for colorbar legends.
/// Validates the input via `O_NOFOLLOW | O_NONBLOCK` regular-file opens, streams pixels
/// directly via GDAL read-only open + overview/stride `GDALRasterIO` (supporting >1 GiB
/// GeoTIFF/COGs with bounded RAM), and only falls back to `/vsimem/` for small sidecar-
/// dependent rasters (<= 256 MiB). On Unix, both the raster and any external `.ovr`
/// pyramid stay strictly bound to verified file descriptors via `/dev/fd/<fd>`.
pub(crate) fn render_raster_preview_png_with_meta(
    runtime: &NativeGisRuntime,
    raster_path: &Path,
    max_dim: u32,
) -> Result<RasterPreviewRenderOutput, NativeGisError> {
    use std::io::{Read, Seek, SeekFrom};
    #[cfg(unix)]
    let (verified_file, mut verified_ovr_file) = open_raster_and_optional_ovr_unix(raster_path)
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "用于生成地图预览图的栅格文件不存在或为不安全路径",
            )
        })?;
    #[cfg(not(unix))]
    let verified_file = open_file_readonly_nofollow_capped(raster_path, None).ok_or_else(|| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "用于生成地图预览图的栅格文件不存在或为不安全路径",
        )
    })?;
    let verified_meta = verified_file.metadata().map_err(|_| {
        error(
            NativeGisErrorCode::DemInvalidRaster,
            "无法读取预览栅格文件属性",
        )
    })?;
    let file_len = verified_meta.len();
    if file_len == 0 {
        return Err(error(
            NativeGisErrorCode::DemInvalidRaster,
            "用于生成地图预览图的栅格文件为空",
        ));
    }
    let ext = raster_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| {
            matches!(
                s.as_str(),
                "tif" | "tiff" | "png" | "jpg" | "jpeg" | "jp2" | "bin" | "img" | "dat"
            )
        })
        .ok_or_else(|| {
            error(
                NativeGisErrorCode::DemInvalidRaster,
                "不支持的预览栅格格式，拒绝从路径重开",
            )
        })?;
    let _proj_context = runtime.create_proj_context()?;
    let cap_dim = max_dim.clamp(64, 1024);

    unsafe {
        configure_gdal_runtime_for_source(runtime, false)?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_w = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_h = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let get_cnt = *runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?;
        let get_proj = *runtime.gdal_symbol::<GdalGetProjectionRef>(b"GDALGetProjectionRef\0")?;
        let get_tf = *runtime.gdal_symbol::<GdalGetGeoTransform>(b"GDALGetGeoTransform\0")?;
        let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
        let get_dtype =
            *runtime.gdal_symbol::<GdalGetRasterDataType>(b"GDALGetRasterDataType\0")?;
        let get_nd =
            *runtime.gdal_symbol::<GdalGetRasterNoDataValue>(b"GDALGetRasterNoDataValue\0")?;
        let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;
        let get_ov_count = runtime
            .gdal_symbol::<GdalGetOverviewCount>(b"GDALGetOverviewCount\0")
            .ok()
            .map(|sym| *sym);
        let get_ov = runtime
            .gdal_symbol::<GdalGetOverview>(b"GDALGetOverview\0")
            .ok()
            .map(|sym| *sym);
        let get_band_x = runtime
            .gdal_symbol::<GdalGetRasterBandXSize>(b"GDALGetRasterBandXSize\0")
            .ok()
            .map(|sym| *sym);
        let get_band_y = runtime
            .gdal_symbol::<GdalGetRasterBandYSize>(b"GDALGetRasterBandYSize\0")
            .ok()
            .map(|sym| *sym);
        let get_desc = runtime
            .gdal_symbol::<GdalGetDescription>(b"GDALGetDescription\0")
            .ok()
            .map(|sym| *sym);
        let get_color_table = runtime
            .gdal_symbol::<GdalGetRasterColorTable>(b"GDALGetRasterColorTable\0")
            .ok()
            .map(|sym| *sym);
        let get_color_entry_count = runtime
            .gdal_symbol::<GdalGetColorEntryCount>(b"GDALGetColorEntryCount\0")
            .ok()
            .map(|sym| *sym);
        let get_color_entry = runtime
            .gdal_symbol::<GdalGetColorEntry>(b"GDALGetColorEntry\0")
            .ok()
            .map(|sym| *sym);
        let get_scale = runtime
            .gdal_symbol::<GdalGetRasterScale>(b"GDALGetRasterScale\0")
            .ok()
            .map(|sym| *sym);
        let get_offset = runtime
            .gdal_symbol::<GdalGetRasterOffset>(b"GDALGetRasterOffset\0")
            .ok()
            .map(|sym| *sym);

        let allowed_driver_names = raster_inspect_preview_driver_cstrings();
        let allowed_driver_ptrs = [
            allowed_driver_names[0].as_ptr(),
            allowed_driver_names[1].as_ptr(),
            allowed_driver_names[2].as_ptr(),
            allowed_driver_names[3].as_ptr(),
            allowed_driver_names[4].as_ptr(),
            allowed_driver_names[5].as_ptr(),
            std::ptr::null(),
        ];

        // 1. Prefer direct read-only streaming open against the already-verified file descriptor /
        //    canonical path so GDAL reads only overview tiles or strided blocks with bounded RAM
        //    (never buffering the full raster into memory).
        let mut guard: Option<PreviewDatasetGuard> = None;
        let mut verified_file_opt = Some(verified_file);
        let mut tf = [0.0f64; 6];
        let mut has_direct_tf = false;
        let mut used_direct_fd = false;
        let mut sidecar_proj_override: Option<String> = None;
        let has_sidecar_crs = has_sibling_sidecar(raster_path, "prj", false)
            || has_sibling_sidecar(raster_path, "aux.xml", true);

        if let Some(ref mut vf) = verified_file_opt {
            #[cfg(unix)]
            let direct_path = {
                let _ = vf.seek(SeekFrom::Start(0));
                unix_fd_dataset_path(vf)
            };
            #[cfg(windows)]
            let (direct_path, locked_handle) = {
                let _ = vf.seek(SeekFrom::Start(0));
                match windows_handle_io::verify_handle_matches_path_identity(vf) {
                    Some((final_path, locked)) => (
                        c_path(
                            &final_path,
                            NativeGisErrorCode::DemInvalidRaster,
                            "无效路径",
                        )
                        .ok(),
                        Some(locked),
                    ),
                    None => (None, None),
                }
            };
            #[cfg(not(windows))]
            let locked_handle: Option<fs::File> = None;
            #[cfg(all(not(unix), not(windows)))]
            let direct_path: Option<CString> = None;

            if let Some(ref direct_c) = direct_path {
                let ds = open(
                    direct_c.as_ptr(),
                    GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                    allowed_driver_ptrs.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                );
                if !ds.is_null() {
                    let candidate = GdalDatasetGuard::new(ds, close);
                    if get_tf(candidate.raw(), tf.as_mut_ptr()) == 0 {
                        let proj_ptr = get_proj(candidate.raw());
                        let embedded_proj_empty =
                            proj_ptr.is_null() || CStr::from_ptr(proj_ptr).to_bytes().is_empty();
                        if embedded_proj_empty && has_sidecar_crs {
                            if file_len > MAX_PREVIEW_MEM_BYTES {
                                sidecar_proj_override = read_verified_prj_sidecar(raster_path);
                                has_direct_tf = true;
                                used_direct_fd = true;
                                guard = Some(PreviewDatasetGuard {
                                    ds: candidate,
                                    _verified_file: locked_handle
                                        .or_else(|| verified_file_opt.take()),
                                    _vsi_files: Vec::new(),
                                });
                            }
                            // For <= 256 MiB rasters with missing embedded CRS and sibling
                            // `.prj`/`.aux.xml` sidecars, fall through to `/vsimem/` so GDAL
                            // mounts the verified sidecars alongside the dataset.
                        } else {
                            has_direct_tf = true;
                            used_direct_fd = true;
                            guard = Some(PreviewDatasetGuard {
                                ds: candidate,
                                _verified_file: locked_handle.or_else(|| verified_file_opt.take()),
                                _vsi_files: Vec::new(),
                            });
                        }
                    }
                }
            }
        }

        // 2. Fallback to `/vsimem/` only for small sidecar-dependent rasters (<= 256 MiB)
        //    whose embedded header lacks a geotransform or failed direct descriptor open.
        if guard.is_none() {
            if file_len > MAX_PREVIEW_MEM_BYTES {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "GDAL 无法以只读流式方式打开该大栅格或缺少地理参考变换",
                ));
            }
            let mut vf = verified_file_opt.take().ok_or_else(|| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法重新获取预览栅格文件句柄",
                )
            })?;
            vf.seek(SeekFrom::Start(0)).map_err(|_| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法重置预览栅格文件读取位置",
                )
            })?;
            let mut mem_buf = Vec::new();
            (&mut vf)
                .take(MAX_PREVIEW_MEM_BYTES + 1)
                .read_to_end(&mut mem_buf)
                .map_err(|_| {
                    error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "读取预览栅格文件字节失败",
                    )
                })?;
            if mem_buf.is_empty() || (mem_buf.len() as u64) > MAX_PREVIEW_MEM_BYTES {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "预览栅格字节流无效或超出安全内存上限",
                ));
            }
            let vsi_from_mem =
                *runtime.gdal_symbol::<VsiFileFromMemBuffer>(b"VSIFileFromMemBuffer\0")?;
            let vsi_close = *runtime.gdal_symbol::<VsiFCloseL>(b"VSIFCloseL\0")?;
            let vsi_unlink = *runtime.gdal_symbol::<VsiUnlink>(b"VSIUnlink\0")?;
            let seq = STAGING_NONCE.fetch_add(1, Ordering::Relaxed);
            let vsi_stem = format!("/vsimem/eostage_preview_{}_{}", std::process::id(), seq);
            let vsi_c = CString::new(format!("{vsi_stem}.{ext}")).map_err(|_| {
                error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "内部内存预览路径编码无效",
                )
            })?;
            let fp = vsi_from_mem(
                vsi_c.as_ptr(),
                mem_buf.as_mut_ptr(),
                mem_buf.len() as u64,
                0,
            );
            if fp.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法挂载内存预览缓冲区",
                ));
            }
            let _ = vsi_close(fp);
            let mut vsi_guards = vec![VsiMemBufferGuard {
                vsi_c: vsi_c.clone(),
                unlink_fn: vsi_unlink,
                _buf: mem_buf,
            }];
            for side_ext in ["jgw", "pgw", "wld", "tfw", "prj", "hdr"] {
                let side_path = raster_path.with_extension(side_ext);
                if let Some(mut sf) =
                    open_file_readonly_nofollow_capped(&side_path, Some(MAX_PREVIEW_SIDECAR_BYTES))
                {
                    let mut side_buf = Vec::new();
                    if (&mut sf)
                        .take(MAX_PREVIEW_SIDECAR_BYTES + 1)
                        .read_to_end(&mut side_buf)
                        .is_ok()
                        && !side_buf.is_empty()
                        && (side_buf.len() as u64) <= MAX_PREVIEW_SIDECAR_BYTES
                    {
                        if let Ok(side_c) = CString::new(format!("{vsi_stem}.{side_ext}")) {
                            let sfp = vsi_from_mem(
                                side_c.as_ptr(),
                                side_buf.as_mut_ptr(),
                                side_buf.len() as u64,
                                0,
                            );
                            if !sfp.is_null() {
                                let _ = vsi_close(sfp);
                                vsi_guards.push(VsiMemBufferGuard {
                                    vsi_c: side_c,
                                    unlink_fn: vsi_unlink,
                                    _buf: side_buf,
                                });
                            }
                        }
                    }
                }
            }
            let aux_path = appended_sidecar_path(raster_path, "aux.xml");
            if let Some(mut af) =
                open_file_readonly_nofollow_capped(&aux_path, Some(MAX_PREVIEW_SIDECAR_BYTES))
            {
                let mut aux_buf = Vec::new();
                if (&mut af)
                    .take(MAX_PREVIEW_SIDECAR_BYTES + 1)
                    .read_to_end(&mut aux_buf)
                    .is_ok()
                    && !aux_buf.is_empty()
                    && (aux_buf.len() as u64) <= MAX_PREVIEW_SIDECAR_BYTES
                {
                    if let Ok(aux_c) = CString::new(format!("{vsi_stem}.{ext}.aux.xml")) {
                        let afp = vsi_from_mem(
                            aux_c.as_ptr(),
                            aux_buf.as_mut_ptr(),
                            aux_buf.len() as u64,
                            0,
                        );
                        if !afp.is_null() {
                            let _ = vsi_close(afp);
                            vsi_guards.push(VsiMemBufferGuard {
                                vsi_c: aux_c,
                                unlink_fn: vsi_unlink,
                                _buf: aux_buf,
                            });
                        }
                    }
                }
            }
            let ds = open(
                vsi_c.as_ptr(),
                GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                allowed_driver_ptrs.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            );
            if ds.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "GDAL 无法打开目标栅格生成预览图",
                ));
            }
            guard = Some(PreviewDatasetGuard {
                ds: GdalDatasetGuard::new(ds, close),
                _verified_file: None,
                _vsi_files: vsi_guards,
            });
        }

        let guard = guard.expect("preview dataset guard initialized");
        let src_w = get_w(guard.raw());
        let src_h = get_h(guard.raw());
        let band_cnt = get_cnt(guard.raw());
        if src_w <= 0 || src_h <= 0 || band_cnt <= 0 {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "栅格尺寸或波段数无效",
            ));
        }
        let proj_ptr = get_proj(guard.raw());
        let projection = if proj_ptr.is_null() {
            sidecar_proj_override.unwrap_or_default()
        } else {
            let embedded = CStr::from_ptr(proj_ptr).to_string_lossy().to_string();
            if embedded.trim().is_empty() {
                sidecar_proj_override.unwrap_or(embedded)
            } else {
                embedded
            }
        };
        if !has_direct_tf && get_tf(guard.raw(), tf.as_mut_ptr()) != 0 {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "预览栅格缺少有效地理参考变换",
            ));
        }
        let x0 = tf[0];
        let y0 = tf[3];
        let x1 = x0 + tf[1] * f64::from(src_w) + tf[2] * f64::from(src_h);
        let y1 = y0 + tf[4] * f64::from(src_w) + tf[5] * f64::from(src_h);
        let wgs84_bbox = dataset_bounds_to_wgs84(
            runtime,
            &projection,
            x0.min(x1),
            y0.min(y1),
            x0.max(x1),
            y0.max(y1),
        );

        let scale = ((cap_dim as f64) / (src_w.max(src_h) as f64)).min(1.0);
        let out_w = ((src_w as f64 * scale).round() as c_int).max(1);
        let out_h = ((src_h as f64 * scale).round() as c_int).max(1);
        let npx = (out_w as usize) * (out_h as usize);
        let mut rgba = vec![0u8; npx * 4];

        let b1 = get_band(guard.raw(), 1);
        if b1.is_null() {
            return Err(error(
                NativeGisErrorCode::DemInvalidRaster,
                "无法获取栅格第一波段",
            ));
        }
        let dtype1 = get_dtype(b1);

        #[cfg(unix)]
        let ovr_guard: Option<(PreviewDatasetGuard, c_int, c_int)> = if used_direct_fd
            && src_w > out_w
            && src_h > out_h
            && get_ov_count.is_some_and(|f| f(b1) <= 0)
        {
            verified_ovr_file.take().and_then(|mut ovr_file| {
                let _ = ovr_file.seek(SeekFrom::Start(0));
                let ovr_fd_c = unix_fd_dataset_path(&ovr_file)?;
                let gtiff_driver_ptrs = [allowed_driver_names[0].as_ptr(), std::ptr::null()];
                let ovr_ds = open(
                    ovr_fd_c.as_ptr(),
                    GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                    gtiff_driver_ptrs.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                );
                if ovr_ds.is_null() {
                    return None;
                }
                let candidate = PreviewDatasetGuard {
                    ds: GdalDatasetGuard::new(ovr_ds, close),
                    _verified_file: Some(ovr_file),
                    _vsi_files: Vec::new(),
                };
                if get_cnt(candidate.raw()) != band_cnt {
                    return None;
                }
                let ovr_w = get_w(candidate.raw());
                let ovr_h = get_h(candidate.raw());
                if !external_ovr_dimensions_compatible(src_w, src_h, ovr_w, ovr_h, out_w, out_h) {
                    return None;
                }
                let check_bands = if band_cnt >= 3 { band_cnt.min(4) } else { 1 };
                for idx in 1..=check_bands {
                    let ob = get_band(candidate.raw(), idx);
                    let sb = get_band(guard.raw(), idx);
                    if ob.is_null() || sb.is_null() || get_dtype(ob) != get_dtype(sb) {
                        return None;
                    }
                }
                Some((candidate, ovr_w, ovr_h))
            })
        } else {
            None
        };
        #[cfg(not(unix))]
        let ovr_guard: Option<(PreviewDatasetGuard, c_int, c_int)> = None;
        #[cfg(not(unix))]
        let _ = used_direct_fd;

        let (pixel_ds, pixel_w, pixel_h) = match ovr_guard.as_ref() {
            Some((og, ow, oh)) => (og.raw(), *ow, *oh),
            None => (guard.raw(), src_w, src_h),
        };

        let mut colormap_id: Option<String> = None;
        let mut stretch_vmin: Option<f64> = None;
        let mut stretch_vmax: Option<f64> = None;
        let mut zero_anchored = false;

        if band_cnt >= 3 && dtype1 == GDAL_BYTE {
            let mut r_buf = vec![0u8; npx];
            let mut g_buf = vec![0u8; npx];
            let mut b_buf = vec![0u8; npx];
            let pb1 = get_band(pixel_ds, 1);
            let b2 = get_band(pixel_ds, 2);
            let b3 = get_band(pixel_ds, 3);
            if pb1.is_null() || b2.is_null() || b3.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法读取 RGB 波段",
                ));
            }
            let (rb1, rw1, rh1) = select_preview_overview_band(
                pb1,
                pixel_w,
                pixel_h,
                out_w,
                out_h,
                get_ov_count,
                get_ov,
                get_band_x,
                get_band_y,
            );
            let (rb2, rw2, rh2) = select_preview_overview_band(
                b2,
                pixel_w,
                pixel_h,
                out_w,
                out_h,
                get_ov_count,
                get_ov,
                get_band_x,
                get_band_y,
            );
            let (rb3, rw3, rh3) = select_preview_overview_band(
                b3,
                pixel_w,
                pixel_h,
                out_w,
                out_h,
                get_ov_count,
                get_ov,
                get_band_x,
                get_band_y,
            );
            if raster_io(
                rb1,
                GDAL_READ,
                0,
                0,
                rw1,
                rh1,
                r_buf.as_mut_ptr().cast(),
                out_w,
                out_h,
                GDAL_BYTE,
                0,
                0,
            ) != 0
                || raster_io(
                    rb2,
                    GDAL_READ,
                    0,
                    0,
                    rw2,
                    rh2,
                    g_buf.as_mut_ptr().cast(),
                    out_w,
                    out_h,
                    GDAL_BYTE,
                    0,
                    0,
                ) != 0
                || raster_io(
                    rb3,
                    GDAL_READ,
                    0,
                    0,
                    rw3,
                    rh3,
                    b_buf.as_mut_ptr().cast(),
                    out_w,
                    out_h,
                    GDAL_BYTE,
                    0,
                    0,
                ) != 0
            {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "读取 RGB 预览像元失败",
                ));
            }
            let mut a_buf = vec![255u8; npx];
            if band_cnt >= 4 {
                let b4 = get_band(pixel_ds, 4);
                if !b4.is_null() {
                    let (rb4, rw4, rh4) = select_preview_overview_band(
                        b4,
                        pixel_w,
                        pixel_h,
                        out_w,
                        out_h,
                        get_ov_count,
                        get_ov,
                        get_band_x,
                        get_band_y,
                    );
                    let _ = raster_io(
                        rb4,
                        GDAL_READ,
                        0,
                        0,
                        rw4,
                        rh4,
                        a_buf.as_mut_ptr().cast(),
                        out_w,
                        out_h,
                        GDAL_BYTE,
                        0,
                        0,
                    );
                }
            }
            for i in 0..npx {
                rgba[i * 4] = r_buf[i];
                rgba[i * 4 + 1] = g_buf[i];
                rgba[i * 4 + 2] = b_buf[i];
                rgba[i * 4 + 3] = a_buf[i];
            }
        } else if band_cnt >= 3 {
            let mut chans: Vec<Vec<f32>> = Vec::with_capacity(3);
            let mut nds: Vec<Option<f64>> = Vec::with_capacity(3);
            for idx in 1..=3 {
                let meta_b = get_band(guard.raw(), idx);
                let pb = get_band(pixel_ds, idx);
                if meta_b.is_null() || pb.is_null() {
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "无法读取多波段预览数据",
                    ));
                }
                let mut has_nd = 0;
                let nd_val = get_nd(meta_b, &mut has_nd);
                nds.push((has_nd != 0).then_some(nd_val));
                let (rb, rw, rh) = select_preview_overview_band(
                    pb,
                    pixel_w,
                    pixel_h,
                    out_w,
                    out_h,
                    get_ov_count,
                    get_ov,
                    get_band_x,
                    get_band_y,
                );
                let mut buf = vec![0.0f32; npx];
                if raster_io(
                    rb,
                    GDAL_READ,
                    0,
                    0,
                    rw,
                    rh,
                    buf.as_mut_ptr().cast(),
                    out_w,
                    out_h,
                    GDAL_FLOAT32,
                    0,
                    0,
                ) != 0
                {
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "读取多波段浮点像元失败",
                    ));
                }
                chans.push(buf);
            }
            let mut mins = [0.0f64; 3];
            let mut maxs = [1.0f64; 3];
            for c in 0..3 {
                let nd = nds[c];
                let (lo, hi) = compute_percentile_stretch_bounds(&chans[c], |v| {
                    v.is_finite() && !nd.is_some_and(|nd| (f64::from(v) - nd).abs() <= 1e-5)
                });
                mins[c] = lo;
                maxs[c] = hi;
            }
            for i in 0..npx {
                let mut any_valid = false;
                for c in 0..3 {
                    let v = chans[c][i];
                    let vf = f64::from(v);
                    if v.is_finite() && !nds[c].is_some_and(|nd| (vf - nd).abs() <= 1e-5) {
                        any_valid = true;
                        let span = maxs[c] - mins[c];
                        let norm = if span.abs() < 1e-12 {
                            0.5
                        } else {
                            ((vf - mins[c]) / span).clamp(0.0, 1.0)
                        };
                        rgba[i * 4 + c] = (norm * 255.0).round() as u8;
                    }
                }
                rgba[i * 4 + 3] = if any_valid { 255 } else { 0 };
            }
        } else {
            let mut has_nd = 0;
            let nd_val = get_nd(b1, &mut has_nd);
            let nodata = (has_nd != 0).then_some(nd_val);
            let pb1 = get_band(pixel_ds, 1);
            if pb1.is_null() {
                return Err(error(
                    NativeGisErrorCode::DemInvalidRaster,
                    "无法获取栅格第一波段",
                ));
            }
            let (rb1, rw1, rh1) = select_preview_overview_band(
                pb1,
                pixel_w,
                pixel_h,
                out_w,
                out_h,
                get_ov_count,
                get_ov,
                get_band_x,
                get_band_y,
            );
            let dtype_is_integer = (1..=5).contains(&dtype1);
            let embedded_palette: Option<Vec<[u8; 4]>> = if dtype_is_integer {
                match (get_color_table, get_color_entry_count, get_color_entry) {
                    (Some(get_ct), Some(get_ct_len), Some(get_ct_entry)) => {
                        let ct = get_ct(b1);
                        if !ct.is_null() {
                            let count = get_ct_len(ct);
                            if count > 0 {
                                let capped = (count as usize).min(65_536);
                                let mut entries = Vec::with_capacity(capped);
                                for idx in 0..capped {
                                    let entry_ptr = get_ct_entry(ct, idx as c_int);
                                    if entry_ptr.is_null() {
                                        entries.push([0, 0, 0, 0]);
                                    } else {
                                        let e = *entry_ptr;
                                        entries.push([
                                            e.c1.clamp(0, 255) as u8,
                                            e.c2.clamp(0, 255) as u8,
                                            e.c3.clamp(0, 255) as u8,
                                            e.c4.clamp(0, 255) as u8,
                                        ]);
                                    }
                                }
                                Some(entries)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            } else {
                None
            };

            if let Some(palette) = embedded_palette {
                let mut indices = vec![0i32; npx];
                if raster_io(
                    rb1,
                    GDAL_READ,
                    0,
                    0,
                    rw1,
                    rh1,
                    indices.as_mut_ptr().cast(),
                    out_w,
                    out_h,
                    GDAL_INT32,
                    0,
                    0,
                ) != 0
                {
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "读取单波段调色板预览像元失败",
                    ));
                }
                render_palette_indices_rgba(&indices, &palette, nodata, &mut rgba);
                colormap_id = Some("gdal_palette".to_owned());
            } else {
                let mut raw_vals = vec![0.0f32; npx];
                if raster_io(
                    rb1,
                    GDAL_READ,
                    0,
                    0,
                    rw1,
                    rh1,
                    raw_vals.as_mut_ptr().cast(),
                    out_w,
                    out_h,
                    GDAL_FLOAT32,
                    0,
                    0,
                ) != 0
                {
                    return Err(error(
                        NativeGisErrorCode::DemInvalidRaster,
                        "读取单波段预览像元失败",
                    ));
                }
                let mut has_scale = 0;
                let band_scale = get_scale
                    .map(|f| {
                        let s = f(b1, &mut has_scale);
                        if has_scale != 0 && s.is_finite() && s != 0.0 {
                            s
                        } else {
                            1.0
                        }
                    })
                    .unwrap_or(1.0);
                let mut has_offset = 0;
                let band_offset = get_offset
                    .map(|f| {
                        let o = f(b1, &mut has_offset);
                        if has_offset != 0 && o.is_finite() {
                            o
                        } else {
                            0.0
                        }
                    })
                    .unwrap_or(0.0);
                // Filter raw nodata first and apply GDAL scale/offset to match probe_raster_pixel.
                let vals =
                    apply_single_band_scale_offset(&raw_vals, nodata, band_scale, band_offset);
                let (min_v, max_v) = compute_percentile_stretch_bounds(&vals, |v| v.is_finite());
                let file_stem = raster_path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                let band_desc = get_desc
                    .and_then(|f| {
                        let ptr = f(b1);
                        (!ptr.is_null()).then(|| CStr::from_ptr(ptr).to_string_lossy().into_owned())
                    })
                    .unwrap_or_default();
                let style = infer_single_band_scientific_style(
                    file_stem,
                    &band_desc,
                    dtype_is_integer,
                    min_v,
                    max_v,
                );
                render_single_band_crameri_rgba(&vals, None, &style, &mut rgba);
                colormap_id = Some(style.colormap_id);
                stretch_vmin = Some(style.stretch_vmin);
                stretch_vmax = Some(style.stretch_vmax);
                zero_anchored = style.zero_anchored;
            }
        }

        let png_bytes = encode_rgba_png(out_w as u32, out_h as u32, &rgba)?;
        Ok(RasterPreviewRenderOutput {
            png_bytes,
            wgs84_bbox,
            colormap_id,
            stretch_vmin,
            stretch_vmax,
            zero_anchored,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::NativeGisRuntimeIdentity;

    fn require_runtime() -> NativeGisRuntime {
        let mut candidates = Vec::new();
        if let Some(env_root) = std::env::var_os("INSAR_GIS_RUNTIME_ROOT") {
            candidates.push(PathBuf::from(env_root));
        }
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/gis"));
        candidates.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../runtime/gis"));
        for candidate in candidates {
            if candidate.join("manifest.json").is_file() {
                let identity = NativeGisRuntimeIdentity::from_product_root(&candidate)
                    .unwrap_or_else(|e| {
                        panic!(
                            "invalid GIS runtime manifest at {}: {e}",
                            candidate.display()
                        )
                    });
                return NativeGisRuntime::load_identity(&identity).unwrap_or_else(|e| {
                    panic!("failed to load GIS runtime at {}: {e}", candidate.display())
                });
            }
        }
        panic!("INSAR_GIS_RUNTIME_ROOT product GIS runtime must be available for stream_ops tests");
    }

    #[test]
    fn normalize_source_recognizes_http_as_vsicurl() {
        let (resolved, is_remote) =
            normalize_gdal_source_string("https://example.com/cog/dem.tif").unwrap();
        assert!(is_remote);
        assert_eq!(resolved, "/vsicurl/https://example.com/cog/dem.tif");
        assert!(normalize_gdal_source_string("http://127.0.0.1/cog/dem.tif").is_err());
        assert!(normalize_gdal_source_string("/vsicurl/http://169.254.169.254/latest").is_err());
        assert!(normalize_gdal_source_string("https://127.0.0.1/secret.tif").is_err());
        assert!(
            normalize_gdal_source_string("/vsicurl/https://metadata.local/secret.tif").is_err()
        );
        let _guard = authorize_loopback_bridge_prefix("http://127.0.0.1:43210/tok123/");
        let (bridged, br_remote) =
            normalize_gdal_source_string("/vsicurl/http://127.0.0.1:43210/tok123/cog.tif").unwrap();
        assert!(br_remote);
        assert_eq!(bridged, "/vsicurl/http://127.0.0.1:43210/tok123/cog.tif");
        assert!(ensure_bridged_remote_gdal_url(&bridged).is_ok());
        assert!(
            ensure_bridged_remote_gdal_url("/vsicurl/https://example.com/unbridged.tif").is_err()
        );

        // Reserved IPv4 / IPv6 & VRT rejection
        let cgnat_ip: std::net::IpAddr = [100, 64, 0, 1].into();
        let bench_ip: std::net::IpAddr = [198, 18, 0, 1].into();
        let doc_ip: std::net::IpAddr = [192, 0, 2, 1].into();
        let ietf_ip: std::net::IpAddr = [192, 0, 0, 1].into();
        let zero_ip: std::net::IpAddr = [0, 0, 0, 1].into();
        let class_e: std::net::IpAddr = [240, 0, 0, 1].into();
        let v6_doc: std::net::IpAddr = "2001:db8::1".parse().unwrap();
        for bad_ip in [
            cgnat_ip, bench_ip, doc_ip, ietf_ip, zero_ip, class_e, v6_doc,
        ] {
            assert!(is_forbidden_gdal_ip(bad_ip), "must block {bad_ip}");
        }
        assert!(normalize_gdal_source_string("/tmp/evil_external.vrt").is_err());

        // Scientific native-resolution crop mode preserves >4096 windows up to 8192 and fails closed above.
        let tf = [500000.0, 10.0, 0.0, 4200000.0, 0.0, -10.0];
        let (nw, nh, ntf) = compute_output_window_dims(5000, 6000, tf, true).unwrap();
        assert_eq!((nw, nh), (5000, 6000));
        assert_eq!(ntf, tf);
        let oversized = compute_output_window_dims(8193, 5000, tf, true).unwrap_err();
        assert!(oversized.to_string().contains("CROP_EXCEEDS_NATIVE_LIMIT"));
        let (dw, dh, dtf) = compute_output_window_dims(8000, 6000, tf, false).unwrap();
        assert_eq!((dw, dh), (4096, 3072));
        assert!((dtf[1] - 10.0 * (8000.0 / 4096.0)).abs() < 1e-9);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn native_stream_ops_slope_hillshade_ndvi_and_clip_work_with_real_gdal() {
        let runtime = require_runtime();
        let dir =
            std::env::temp_dir().join(format!("insar-gis-stream-ops-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let dem_path = dir.join("dem.tif");
        let nir_path = dir.join("nir.tif");
        let red_path = dir.join("red.tif");
        let w = 4;
        let h = 4;
        let mut tf = [117.0, 0.01, 0.0, 32.0, 0.0, -0.01];
        let wkt = CString::new(
            r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4326"]]"#,
        )
        .unwrap();

        unsafe {
            configure_gdal_runtime_for_source(&runtime, false).unwrap();
            let get_driver = *runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap();
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let set_proj = *runtime
                .gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")
                .unwrap();
            let set_tf = *runtime
                .gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")
                .unwrap();
            let get_band = *runtime
                .gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")
                .unwrap();
            let raster_io = *runtime
                .gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")
                .unwrap();
            let flush = *runtime
                .gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")
                .unwrap();
            let drv_name = CString::new("GTiff").unwrap();
            let drv = get_driver(drv_name.as_ptr());

            let mut write_tif = |p: &Path, data: &[f32]| {
                let pc = c_path(p, NativeGisErrorCode::DemInvalidRaster, "test path").unwrap();
                let ds = create(drv, pc.as_ptr(), w, h, 1, GDAL_FLOAT32, std::ptr::null());
                let g = GdalDatasetGuard::new(ds, close);
                set_proj(g.raw(), wkt.as_ptr());
                set_tf(g.raw(), tf.as_mut_ptr());
                let b = get_band(g.raw(), 1);
                let mut buf = data.to_vec();
                assert_eq!(
                    raster_io(
                        b,
                        GDAL_WRITE,
                        0,
                        0,
                        w,
                        h,
                        buf.as_mut_ptr().cast(),
                        w,
                        h,
                        GDAL_FLOAT32,
                        0,
                        0
                    ),
                    0
                );
                flush(g.raw());
            };

            let dem_vals: Vec<f32> = (0..16).map(|i| 100.0 + (i as f32) * 25.0).collect();
            let nir_vals: Vec<f32> = vec![0.6f32; 16];
            let red_vals: Vec<f32> = vec![0.2f32; 16];
            write_tif(&dem_path, &dem_vals);
            write_tif(&nir_path, &nir_vals);
            write_tif(&red_path, &red_vals);
        }

        let inspected =
            inspect_raster_source(&runtime, &dem_path.to_string_lossy()).expect("inspect dem");
        assert_eq!(inspected["metadata"]["width"], 4);
        assert_eq!(inspected["metadata"]["height"], 4);

        let slope_out = dir.join("slope.tif");
        let slope_res = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![dem_path.to_string_lossy().to_string()],
                output_path: slope_out.clone(),
                operation: "slope".to_owned(),
                crop_bbox: None,
                band_a: None,
                band_b: None,
                azimuth_deg: None,
                altitude_deg: None,
                z_factor: None,
                ..Default::default()
            },
        )
        .expect("compute slope");
        assert!(slope_out.is_file());
        assert!(slope_res["statistics"]["max"].as_f64().unwrap() > 0.5);

        let ndvi_out = dir.join("ndvi.tif");
        let ndvi_res = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![
                    nir_path.to_string_lossy().to_string(),
                    red_path.to_string_lossy().to_string(),
                ],
                output_path: ndvi_out.clone(),
                operation: "ndvi".to_owned(),
                crop_bbox: Some([117.0, 31.97, 117.03, 32.0]),
                band_a: Some(1),
                band_b: Some(1),
                azimuth_deg: None,
                altitude_deg: None,
                z_factor: None,
                ..Default::default()
            },
        )
        .expect("compute ndvi on cropped window");
        assert!(ndvi_out.is_file());
        let mean_ndvi = ndvi_res["statistics"]["mean"].as_f64().unwrap();
        assert!(
            (mean_ndvi - 0.5).abs() < 1e-4,
            "expected (0.6-0.2)/(0.6+0.2) = 0.5"
        );

        let (prev_png, prev_bbox) =
            render_raster_preview_png(&runtime, &dem_path, 256).expect("render dem preview png");
        assert!(prev_png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!((prev_bbox[0] - 117.0).abs() < 1e-5);
        assert!((prev_bbox[3] - 32.0).abs() < 1e-5);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn native_cog_driver_webp_compression_and_overview_decimation_work() {
        let runtime = require_runtime();
        let dir = std::env::temp_dir().join(format!(
            "insar-gis-cog-webp-decimate-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Create a 256x256 PNG tile and stitch into both native COG+DEFLATE and COG+WEBP
        let tile_path = dir.join("tile_0_0.png");
        let mut rgba = vec![0u8; 256 * 256 * 4];
        for y in 0..256usize {
            for x in 0..256usize {
                let idx = (y * 256 + x) * 4;
                rgba[idx] = x as u8;
                rgba[idx + 1] = y as u8;
                rgba[idx + 2] = 128;
                rgba[idx + 3] = 255;
            }
        }
        let tile_png = encode_rgba_png(256, 256, &rgba).expect("encode tile png");
        fs::write(&tile_path, &tile_png).unwrap();

        let epsg3857_wkt = r#"PROJCS["WGS 84 / Pseudo-Mercator",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Mercator_1SP"],PARAMETER["central_meridian",0],PARAMETER["scale_factor",1],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let gt = [13_050_000.0, 10.0, 0.0, 3_750_000.0, 0.0, -10.0];

        let cog_webp_path = dir.join("mosaic_cog_webp.tif");
        let stitch_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(10, 20, tile_path.clone())],
            10,
            10,
            20,
            20,
            gt,
            epsg3857_wkt,
            &cog_webp_path,
            "WEBP",
            true,
            "cog",
        )
        .expect("stitch native COG with WEBP compression");
        assert_eq!(stitch_res["ok"], true);
        assert_eq!(stitch_res["export_format"], "cog");
        assert_eq!(stitch_res["compression"], "WEBP");
        assert_eq!(stitch_res["pyramids_built"], true);
        assert!(cog_webp_path.is_file());

        let cog_info = inspect_raster_source(&runtime, &cog_webp_path.to_string_lossy())
            .expect("inspect COG WEBP output");
        assert_eq!(cog_info["metadata"]["layout"], "COG");
        assert_eq!(cog_info["metadata"]["compression"], "WEBP");

        // Verify EPSG:3857 -> WGS84 preview bbox conversion & PNG header
        let (mosaic_png, wgs84_bbox) =
            render_raster_preview_png(&runtime, &cog_webp_path, 128).expect("mosaic preview png");
        assert!(mosaic_png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            wgs84_bbox[0] > 117.0
                && wgs84_bbox[2] < 118.0
                && wgs84_bbox[1] > 31.0
                && wgs84_bbox[3] < 33.0,
            "EPSG:3857 Mercator bounds must convert to Hefei WGS84 degrees, got: {:?}",
            wgs84_bbox
        );

        // 2. Test >4096 pixel window decimation preserving full spatial extent without OOM
        let large_tif = dir.join("large_5000x2500.tif");
        let wkt_4326 = CString::new(
            r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4326"]]"#,
        )
        .unwrap();
        let mut large_tf = [116.0, 0.0004, 0.0, 33.0, 0.0, -0.0004]; // covers [116.0, 32.0, 118.0, 33.0] across 5000x2500 px
        unsafe {
            configure_gdal_runtime_for_source(&runtime, false).unwrap();
            let get_driver = *runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap();
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let set_proj = *runtime
                .gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")
                .unwrap();
            let set_tf = *runtime
                .gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")
                .unwrap();
            let flush = *runtime
                .gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")
                .unwrap();
            let drv_name = CString::new("GTiff").unwrap();
            let drv = get_driver(drv_name.as_ptr());
            let opt = CString::new("COMPRESS=DEFLATE").unwrap();
            let opts = [opt.as_ptr(), std::ptr::null()];
            let pc = c_path(
                &large_tif,
                NativeGisErrorCode::DemInvalidRaster,
                "large tif",
            )
            .unwrap();
            let ds = create(drv, pc.as_ptr(), 5000, 2500, 1, GDAL_BYTE, opts.as_ptr());
            let g = GdalDatasetGuard::new(ds, close);
            set_proj(g.raw(), wkt_4326.as_ptr());
            set_tf(g.raw(), large_tf.as_mut_ptr());
            flush(g.raw());
        }

        let clipped_large = dir.join("clipped_full_extent.tif");
        let clip_res = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![large_tif.to_string_lossy().to_string()],
                output_path: clipped_large.clone(),
                operation: "clip".to_owned(),
                crop_bbox: Some([116.0, 32.0, 118.0, 33.0]),
                band_a: Some(1),
                band_b: None,
                azimuth_deg: None,
                altitude_deg: None,
                z_factor: None,
                ..Default::default()
            },
        )
        .expect("clip 5000x2500 window via 4096 overview decimation");
        assert_eq!(clip_res["width"], 4096);
        assert_eq!(clip_res["height"], 2048);
        let bounds = clip_res["bounds"].as_array().unwrap();
        assert!((bounds[0].as_f64().unwrap() - 116.0).abs() < 1e-6);
        assert!((bounds[1].as_f64().unwrap() - 32.0).abs() < 1e-6);
        assert!((bounds[2].as_f64().unwrap() - 118.0).abs() < 1e-6);
        assert!((bounds[3].as_f64().unwrap() - 33.0).abs() < 1e-6);

        // 1. Multi-band UInt16 scientific clip preserves dtype, all bands, and exact pixel values
        let mb_u16_path = dir.join("multiband_u16.tif");
        unsafe {
            let drv_c = CString::new("GTiff").unwrap();
            let drv = (*runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap())(drv_c.as_ptr());
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let flush = *runtime
                .gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")
                .unwrap();
            let get_band = *runtime
                .gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")
                .unwrap();
            let raster_io = *runtime
                .gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")
                .unwrap();
            let set_proj = *runtime
                .gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")
                .unwrap();
            let set_tf = *runtime
                .gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")
                .unwrap();
            let set_nd = *runtime
                .gdal_symbol::<GdalSetRasterNoDataValue>(b"GDALSetRasterNoDataValue\0")
                .unwrap();
            let pc = c_path(
                &mb_u16_path,
                NativeGisErrorCode::DemInvalidRaster,
                "u16 test",
            )
            .unwrap();
            let ds = create(drv, pc.as_ptr(), 8, 8, 3, 2, std::ptr::null());
            assert!(!ds.is_null());
            let g = GdalDatasetGuard::new(ds, close);
            let mut tf = [117.0, 0.01, 0.0, 32.0, 0.0, -0.01];
            let crs_wkt = CString::new("EPSG:4326").unwrap();
            let _ = set_proj(g.raw(), crs_wkt.as_ptr());
            let _ = set_tf(g.raw(), tf.as_mut_ptr());
            for band_idx in 1..=3 {
                let b = get_band(g.raw(), band_idx);
                let _ = set_nd(b, 0.0);
                let mut data: Vec<u16> = (0..64)
                    .map(|idx| ((band_idx as u16) * 1000) + (idx as u16) + 1)
                    .collect();
                assert_eq!(
                    raster_io(
                        b,
                        GDAL_WRITE,
                        0,
                        0,
                        8,
                        8,
                        data.as_mut_ptr().cast(),
                        8,
                        8,
                        2,
                        0,
                        0,
                    ),
                    0
                );
            }
            flush(g.raw());
        }
        let u16_clip_out = dir.join("multiband_u16_clip.tif");
        let u16_clip_res = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![mb_u16_path.to_string_lossy().to_string()],
                output_path: u16_clip_out.clone(),
                operation: "clip".to_owned(),
                crop_bbox: Some([117.011, 31.941, 117.049, 31.979]),
                ..Default::default()
            },
        )
        .expect("exact dtype multi-band clip");
        assert_eq!(u16_clip_res["band_count"], 3);
        assert_eq!(u16_clip_res["dtype"], json!(["uint16", "uint16", "uint16"]));
        let inspected_u16 =
            inspect_raster_source(&runtime, &u16_clip_out.to_string_lossy()).expect("inspect u16");
        assert_eq!(inspected_u16["metadata"]["count"], 3);
        assert_eq!(
            inspected_u16["metadata"]["dtype"],
            json!(["uint16", "uint16", "uint16"])
        );
        assert_eq!(inspected_u16["metadata"]["width"], 4);
        assert_eq!(inspected_u16["metadata"]["height"], 4);
        unsafe {
            let (g, _) = open_raster_dataset_ro(&runtime, &u16_clip_out.to_string_lossy()).unwrap();
            let get_band = *runtime
                .gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")
                .unwrap();
            let raster_io = *runtime
                .gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")
                .unwrap();
            let mut b3 = vec![0u16; 16];
            assert_eq!(
                raster_io(
                    get_band(g.raw(), 3),
                    GDAL_READ,
                    0,
                    0,
                    4,
                    4,
                    b3.as_mut_ptr().cast(),
                    4,
                    4,
                    2,
                    0,
                    0,
                ),
                0
            );
            // Row 2..6, Col 1..5 of original 8x8 -> index 2*8+1 = 17 => 3000 + 17 + 1 = 3018
            assert_eq!(b3[0], 3018);
        }

        // 2. ENVI format translate generates both data binary and companion .hdr
        let envi_out = dir.join("translated_envi.bin");
        let envi_res = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![mb_u16_path.to_string_lossy().to_string()],
                output_path: envi_out.clone(),
                operation: "translate".to_owned(),
                output_format: Some("ENVI".to_owned()),
                ..Default::default()
            },
        )
        .expect("translate to ENVI");
        assert_eq!(envi_res["driver"], "ENVI");
        assert!(envi_out.is_file());
        assert!(dir.join("translated_envi.hdr").is_file());
        let inspected_envi =
            inspect_raster_source(&runtime, &envi_out.to_string_lossy()).expect("inspect envi");
        assert_eq!(inspected_envi["metadata"]["driver"], "ENVI");
        assert_eq!(
            inspected_envi["metadata"]["dtype"],
            json!(["uint16", "uint16", "uint16"])
        );

        // 3. Reproject Int16 DEM from EPSG:4326 to EPSG:32650 via GDALWarp
        let i16_dem_path = dir.join("dem_i16.tif");
        let i16_tile2_path = dir.join("dem_i16_east.tif");
        let i16_tile_f32_path = dir.join("dem_f32_mismatch.tif");
        unsafe {
            let drv_c = CString::new("GTiff").unwrap();
            let drv = (*runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap())(drv_c.as_ptr());
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let flush = *runtime
                .gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")
                .unwrap();
            let get_band = *runtime
                .gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")
                .unwrap();
            let raster_io = *runtime
                .gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")
                .unwrap();
            let set_proj = *runtime
                .gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")
                .unwrap();
            let set_tf = *runtime
                .gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")
                .unwrap();
            let set_nd = *runtime
                .gdal_symbol::<GdalSetRasterNoDataValue>(b"GDALSetRasterNoDataValue\0")
                .unwrap();

            for (path, origin_lon) in [(&i16_dem_path, 117.0), (&i16_tile2_path, 117.1)] {
                let pc = c_path(path, NativeGisErrorCode::DemInvalidRaster, "i16 tile").unwrap();
                let ds = create(drv, pc.as_ptr(), 10, 10, 1, 3, std::ptr::null());
                let g = GdalDatasetGuard::new(ds, close);
                let mut tf = [origin_lon, 0.01, 0.0, 32.0, 0.0, -0.01];
                let crs_wkt = CString::new("EPSG:4326").unwrap();
                let _ = set_proj(g.raw(), crs_wkt.as_ptr());
                let _ = set_tf(g.raw(), tf.as_mut_ptr());
                let b = get_band(g.raw(), 1);
                let _ = set_nd(b, -32768.0);
                let mut data: Vec<i16> = (0..100).map(|idx| 120 + (idx as i16)).collect();
                assert_eq!(
                    raster_io(
                        b,
                        GDAL_WRITE,
                        0,
                        0,
                        10,
                        10,
                        data.as_mut_ptr().cast(),
                        10,
                        10,
                        3,
                        0,
                        0,
                    ),
                    0
                );
                flush(g.raw());
            }

            let pc = c_path(
                &i16_tile_f32_path,
                NativeGisErrorCode::DemInvalidRaster,
                "f32 tile",
            )
            .unwrap();
            let ds = create(drv, pc.as_ptr(), 10, 10, 1, GDAL_FLOAT32, std::ptr::null());
            let g = GdalDatasetGuard::new(ds, close);
            let mut tf = [117.2, 0.01, 0.0, 32.0, 0.0, -0.01];
            let crs_wkt = CString::new("EPSG:4326").unwrap();
            let _ = set_proj(g.raw(), crs_wkt.as_ptr());
            let _ = set_tf(g.raw(), tf.as_mut_ptr());
            let mut data = vec![50.0f32; 100];
            assert_eq!(
                raster_io(
                    get_band(g.raw(), 1),
                    GDAL_WRITE,
                    0,
                    0,
                    10,
                    10,
                    data.as_mut_ptr().cast(),
                    10,
                    10,
                    GDAL_FLOAT32,
                    0,
                    0,
                ),
                0
            );
            flush(g.raw());
        }

        let reproj_out = dir.join("dem_utm50n.tif");
        let reproj_res = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![i16_dem_path.to_string_lossy().to_string()],
                output_path: reproj_out.clone(),
                operation: "reproject".to_owned(),
                target_crs: Some("EPSG:32650".to_owned()),
                resampling: Some("near".to_owned()),
                ..Default::default()
            },
        )
        .expect("reproject int16 raster to EPSG:32650");
        assert!(reproj_out.is_file());
        assert_eq!(reproj_res["dtype"], json!(["int16"]));
        let reproj_crs = reproj_res["crs"].as_str().unwrap_or_default();
        assert!(
            reproj_crs.contains("32650") || reproj_crs.contains("UTM zone 50N"),
            "unexpected projected crs: {reproj_crs}"
        );
        let reproj_gt = reproj_res["geotransform"].as_array().unwrap();
        assert!(reproj_gt[0].as_f64().unwrap() > 100_000.0);

        // 4. Multi-tile mosaic merges extent and fails closed on dtype mismatch
        let mosaic_out = dir.join("dem_mosaic.tif");
        let mosaic_res = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![
                    i16_dem_path.to_string_lossy().to_string(),
                    i16_tile2_path.to_string_lossy().to_string(),
                ],
                output_path: mosaic_out.clone(),
                operation: "mosaic".to_owned(),
                resampling: Some("near".to_owned()),
                ..Default::default()
            },
        )
        .expect("mosaic two i16 tiles");
        assert!(mosaic_out.is_file());
        assert_eq!(mosaic_res["width"], 20);
        assert_eq!(mosaic_res["height"], 10);
        assert_eq!(mosaic_res["dtype"], json!(["int16"]));

        let mismatch_err = process_raster_window(
            &runtime,
            &RasterProcessRequest {
                sources: vec![
                    i16_dem_path.to_string_lossy().to_string(),
                    i16_tile_f32_path.to_string_lossy().to_string(),
                ],
                output_path: dir.join("mismatch_mosaic.tif"),
                operation: "mosaic".to_owned(),
                ..Default::default()
            },
        )
        .expect_err("mosaic must reject mismatched dtypes");
        assert!(mismatch_err.to_string().contains("dtype"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn probe_raster_pixel_reads_scaled_multiband_and_scl_semantics_across_crs() {
        let runtime = require_runtime();
        let dir =
            std::env::temp_dir().join(format!("insar-gis-pixel-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        type GdalSetDescriptionFn = unsafe extern "C" fn(*mut c_void, *const c_char);
        type GdalSetRasterScaleFn = unsafe extern "C" fn(*mut c_void, f64) -> c_int;

        let tif_path = dir.join("probe_32650_multiband.tif");
        // UTM Zone 50N bounds covering Hefei center (~117.211E, 31.825N -> 520000E, 3521000N)
        let wkt_32650 = CString::new(
            r#"PROJCS["WGS 84 / UTM zone 50N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",117],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","32650"]]"#,
        )
        .unwrap();
        let origin_x = 520_000.0_f64;
        let origin_y = 3_521_000.0_f64;
        let pixel_size = 100.0_f64;
        let mut tf = [origin_x, pixel_size, 0.0, origin_y, 0.0, -pixel_size];

        unsafe {
            configure_gdal_runtime_for_source(&runtime, false).unwrap();
            let get_driver = *runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap();
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let set_proj = *runtime
                .gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")
                .unwrap();
            let set_tf = *runtime
                .gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")
                .unwrap();
            let get_band = *runtime
                .gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")
                .unwrap();
            let set_desc = *runtime
                .gdal_symbol::<GdalSetDescriptionFn>(b"GDALSetDescription\0")
                .unwrap();
            let set_scale = *runtime
                .gdal_symbol::<GdalSetRasterScaleFn>(b"GDALSetRasterScale\0")
                .unwrap();
            let set_nodata = *runtime
                .gdal_symbol::<GdalSetRasterNoDataValue>(b"GDALSetRasterNoDataValue\0")
                .unwrap();
            let raster_io = *runtime
                .gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")
                .unwrap();
            let flush = *runtime
                .gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")
                .unwrap();

            let drv_name = CString::new("GTiff").unwrap();
            let drv = get_driver(drv_name.as_ptr());
            let opts = [std::ptr::null()];
            let pc = c_path(&tif_path, NativeGisErrorCode::DemInvalidRaster, "probe tif").unwrap();
            // 4x4, 2 bands Float32
            let ds = create(drv, pc.as_ptr(), 4, 4, 2, GDAL_FLOAT32, opts.as_ptr());
            assert!(!ds.is_null());
            let g = GdalDatasetGuard::new(ds, close);
            set_proj(g.raw(), wkt_32650.as_ptr());
            set_tf(g.raw(), tf.as_mut_ptr());

            let b1 = get_band(g.raw(), 1);
            let b1_name = CString::new("B04").unwrap();
            set_desc(b1, b1_name.as_ptr());
            set_scale(b1, 0.0001);
            set_nodata(b1, -9999.0);
            let mut b1_data = vec![1000.0_f32; 16];
            b1_data[4 + 2] = 1500.0; // row 1, col 2
            b1_data[0] = -9999.0; // row 0, col 0 = nodata
            raster_io(
                b1,
                GDAL_WRITE,
                0,
                0,
                4,
                4,
                b1_data.as_mut_ptr().cast::<c_void>(),
                4,
                4,
                GDAL_FLOAT32,
                0,
                0,
            );

            let b2 = get_band(g.raw(), 2);
            let b2_name = CString::new("SCL").unwrap();
            set_desc(b2, b2_name.as_ptr());
            let mut b2_data = vec![5.0_f32; 16];
            b2_data[4 + 2] = 4.0; // row 1, col 2 = Vegetation
            raster_io(
                b2,
                GDAL_WRITE,
                0,
                0,
                4,
                4,
                b2_data.as_mut_ptr().cast::<c_void>(),
                4,
                4,
                GDAL_FLOAT32,
                0,
                0,
            );
            flush(g.raw());
        }

        // Convert small symmetric box around cell (col=2, row=1) -> center in WGS84
        let px_center_x = origin_x + 2.5 * pixel_size;
        let px_center_y = origin_y - 1.5 * pixel_size;
        let wgs84_box = transform_bbox_with_proj(
            &runtime,
            "EPSG:32650",
            "EPSG:4326",
            [
                px_center_x - 5.0,
                px_center_y - 5.0,
                px_center_x + 5.0,
                px_center_y + 5.0,
            ],
        )
        .expect("project UTM 50N pixel center to WGS84");
        let wgs84_pt = [
            (wgs84_box[0] + wgs84_box[2]) * 0.5,
            (wgs84_box[1] + wgs84_box[3]) * 0.5,
        ];

        let hit = probe_raster_pixel(
            &runtime,
            &RasterPixelProbeRequest {
                source: tif_path.to_string_lossy().to_string(),
                lon: wgs84_pt[0],
                lat: wgs84_pt[1],
            },
        )
        .expect("probe pixel inside bounds");
        assert_eq!(hit["in_bounds"], true);
        assert_eq!(hit["col"], 2);
        assert_eq!(hit["row"], 1);
        let bands = hit["bands"].as_array().unwrap();
        assert_eq!(bands.len(), 2);
        assert_eq!(bands[0]["name"], "B04");
        assert_eq!(bands[0]["is_nodata"], false);
        assert!((bands[0]["physical_value"].as_f64().unwrap() - 0.15).abs() < 1e-6);
        assert_eq!(bands[1]["name"], "SCL");
        assert_eq!(bands[1]["qa_semantics"], "SCL=4: Vegetation (植被)");

        let nd_x = origin_x + 0.5 * pixel_size;
        let nd_y = origin_y - 0.5 * pixel_size;
        let nodata_box = transform_bbox_with_proj(
            &runtime,
            "EPSG:32650",
            "EPSG:4326",
            [nd_x - 5.0, nd_y - 5.0, nd_x + 5.0, nd_y + 5.0],
        )
        .unwrap();
        let nodata_center = [
            (nodata_box[0] + nodata_box[2]) * 0.5,
            (nodata_box[1] + nodata_box[3]) * 0.5,
        ];
        let nd_hit = probe_raster_pixel(
            &runtime,
            &RasterPixelProbeRequest {
                source: tif_path.to_string_lossy().to_string(),
                lon: nodata_center[0],
                lat: nodata_center[1],
            },
        )
        .unwrap();
        assert_eq!(nd_hit["bands"][0]["is_nodata"], true);
        assert!(nd_hit["bands"][0]["physical_value"].is_null());

        let outside = probe_raster_pixel(
            &runtime,
            &RasterPixelProbeRequest {
                source: tif_path.to_string_lossy().to_string(),
                lon: wgs84_pt[0] + 5.0,
                lat: wgs84_pt[1] + 5.0,
            },
        )
        .unwrap();
        assert_eq!(outside["in_bounds"], false);
        assert_eq!(outside["bands"].as_array().unwrap().len(), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    fn encode_test_png_custom(
        width: u32,
        height: u32,
        color_type: u8,
        palette_rgb: Option<&[[u8; 3]]>,
        trns: Option<&[u8]>,
        raw_pixels: &[u8],
    ) -> Vec<u8> {
        use flate2::write::ZlibEncoder;
        use flate2::{Compression, Crc};
        use std::io::Write;

        let bpp: usize = match color_type {
            0 | 3 => 1,
            2 => 3,
            4 => 2,
            6 => 4,
            _ => panic!("unsupported color_type"),
        };
        let row_bytes = (width as usize) * bpp;
        assert_eq!(raw_pixels.len(), row_bytes * (height as usize));

        let mut out = Vec::new();
        out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        let write_chunk = |dest: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]| {
            dest.extend_from_slice(&(data.len() as u32).to_be_bytes());
            dest.extend_from_slice(chunk_type);
            dest.extend_from_slice(data);
            let mut crc = Crc::new();
            crc.update(chunk_type);
            crc.update(data);
            dest.extend_from_slice(&crc.sum().to_be_bytes());
        };

        let mut ihdr = [0u8; 13];
        ihdr[0..4].copy_from_slice(&width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&height.to_be_bytes());
        ihdr[8] = 8;
        ihdr[9] = color_type;
        write_chunk(&mut out, b"IHDR", &ihdr);

        if let Some(pal) = palette_rgb {
            let mut plte = Vec::with_capacity(pal.len() * 3);
            for rgb in pal {
                plte.extend_from_slice(rgb);
            }
            write_chunk(&mut out, b"PLTE", &plte);
        }
        if let Some(trns_bytes) = trns {
            write_chunk(&mut out, b"tRNS", trns_bytes);
        }

        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        for y in 0..(height as usize) {
            enc.write_all(&[0u8]).unwrap();
            enc.write_all(&raw_pixels[y * row_bytes..(y + 1) * row_bytes])
                .unwrap();
        }
        let idat = enc.finish().unwrap();
        write_chunk(&mut out, b"IDAT", &idat);
        write_chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn fast_tile_has_alpha_probe_handles_all_formats_and_malformed_chunks() {
        let dir = std::env::temp_dir().join(format!("insar-gis-probe-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p_rgba = dir.join("rgba.png");
        fs::write(
            &p_rgba,
            encode_test_png_custom(2, 2, 6, None, None, &[0u8; 16]),
        )
        .unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_rgba), Some(true));

        let p_ga = dir.join("ga.png");
        fs::write(
            &p_ga,
            encode_test_png_custom(2, 2, 4, None, None, &[0u8; 8]),
        )
        .unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_ga), Some(true));

        let p_pal_alpha = dir.join("pal_alpha.png");
        fs::write(
            &p_pal_alpha,
            encode_test_png_custom(
                2,
                2,
                3,
                Some(&[[0, 0, 0], [255, 0, 0]]),
                Some(&[0, 255]),
                &[0, 1, 1, 0],
            ),
        )
        .unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_pal_alpha), Some(true));

        let p_pal_opaque = dir.join("pal_opaque.png");
        fs::write(
            &p_pal_opaque,
            encode_test_png_custom(
                2,
                2,
                3,
                Some(&[[10, 20, 30], [40, 50, 60]]),
                Some(&[255, 255]),
                &[0, 1, 1, 0],
            ),
        )
        .unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_pal_opaque), Some(false));

        let p_pal_notrns = dir.join("pal_notrns.png");
        fs::write(
            &p_pal_notrns,
            encode_test_png_custom(2, 2, 3, Some(&[[10, 20, 30]]), None, &[0; 4]),
        )
        .unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_pal_notrns), Some(false));

        let p_rgb_trns = dir.join("rgb_trns.png");
        fs::write(
            &p_rgb_trns,
            encode_test_png_custom(2, 2, 2, None, Some(&[0, 0, 0, 0, 0, 0]), &[10u8; 12]),
        )
        .unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_rgb_trns), Some(true));

        let p_gray_trns = dir.join("gray_trns.png");
        fs::write(
            &p_gray_trns,
            encode_test_png_custom(2, 2, 0, None, Some(&[0, 0]), &[10u8; 4]),
        )
        .unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_gray_trns), Some(true));

        let p_jpg = dir.join("opaque.jpg");
        fs::write(&p_jpg, b"\xFF\xD8\xFF\xE0\x00\x10JFIF\x00\x01").unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_jpg), Some(false));

        // Malformed PNG with u32::MAX chunk length must fail safely without panic -> None
        let p_bad = dir.join("bad_len.png");
        let mut bad = Vec::new();
        bad.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bad.extend_from_slice(&13u32.to_be_bytes());
        bad.extend_from_slice(b"IHDR");
        bad.extend_from_slice(&[0u8; 13]);
        bad[17] = 1;
        bad[21] = 1;
        bad[24] = 8;
        bad[25] = 3; // paletted
        bad.extend_from_slice(&0u32.to_be_bytes());
        bad.extend_from_slice(&u32::MAX.to_be_bytes());
        bad.extend_from_slice(b"tRNS");
        bad.extend_from_slice(&[0u8; 8]);
        fs::write(&p_bad, &bad).unwrap();
        assert_eq!(fast_tile_has_alpha_probe(&p_bad), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn xyz_tile_stitch_and_subtile_preserve_alpha_palette_and_handle_jpeg_edge_cases() {
        let runtime = require_runtime();
        let dir = std::env::temp_dir().join(format!("insar-gis-xyz-alpha-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let wkt = r#"PROJCS["WGS 84 / Pseudo-Mercator",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Mercator_1SP"],PARAMETER["central_meridian",0],PARAMETER["scale_factor",1],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let gt = [13_050_000.0, 10.0, 0.0, 3_750_000.0, 0.0, -10.0];

        let read_rgba_band_pixels = |path: &Path| -> (c_int, Vec<c_int>, Vec<Vec<u8>>) {
            unsafe {
                configure_gdal_runtime_for_source(&runtime, false).unwrap();
                let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0").unwrap();
                let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
                let get_count = *runtime
                    .gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")
                    .unwrap();
                let get_x = *runtime
                    .gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")
                    .unwrap();
                let get_y = *runtime
                    .gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")
                    .unwrap();
                let get_band = *runtime
                    .gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")
                    .unwrap();
                let get_ci = *runtime
                    .gdal_symbol::<GdalGetRasterColorInterpretation>(
                        b"GDALGetRasterColorInterpretation\0",
                    )
                    .unwrap();
                let raster_io = *runtime
                    .gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")
                    .unwrap();
                let pc = c_path(path, NativeGisErrorCode::DemInvalidRaster, "bad").unwrap();
                let ds = open(
                    pc.as_ptr(),
                    GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                );
                assert!(!ds.is_null(), "failed to open {}", path.display());
                let g = GdalDatasetGuard::new(ds, close);
                let bands = get_count(g.raw());
                let w = get_x(g.raw()) as usize;
                let h = get_y(g.raw()) as usize;
                let mut interps = Vec::new();
                let mut out_bufs = Vec::new();
                for b in 1..=bands {
                    let band = get_band(g.raw(), b);
                    interps.push(get_ci(band));
                    let mut buf = vec![0u8; w * h];
                    assert_eq!(
                        raster_io(
                            band,
                            GDAL_READ,
                            0,
                            0,
                            w as c_int,
                            h as c_int,
                            buf.as_mut_ptr().cast(),
                            w as c_int,
                            h as c_int,
                            GDAL_BYTE,
                            0,
                            0,
                        ),
                        0
                    );
                    out_bufs.push(buf);
                }
                (bands, interps, out_bufs)
            }
        };

        // 1. Tile (0,0): 4-band RGBA PNG (left transparent A=0, right opaque (20,40,60,255))
        let mut rgba_px = vec![0u8; 256 * 256 * 4];
        for y in 0..256usize {
            for x in 0..256usize {
                let i = (y * 256 + x) * 4;
                if x >= 128 {
                    rgba_px[i] = 20;
                    rgba_px[i + 1] = 40;
                    rgba_px[i + 2] = 60;
                    rgba_px[i + 3] = 255;
                }
            }
        }
        let tile_rgba = dir.join("tile_rgba.png");
        fs::write(&tile_rgba, encode_rgba_png(256, 256, &rgba_px).unwrap()).unwrap();

        // 2. Tile (1,0): 1-band paletted PNG (PLTE + tRNS: index 0 -> transparent (0,0,0,0), index 1 -> opaque green (15,210,35,255))
        let mut pal_px = vec![0u8; 256 * 256];
        for y in 0..256usize {
            for x in 0..256usize {
                if y >= 128 {
                    pal_px[y * 256 + x] = 1;
                }
            }
        }
        let tile_pal = dir.join("tile_pal.png");
        fs::write(
            &tile_pal,
            encode_test_png_custom(
                256,
                256,
                3,
                Some(&[[10, 10, 10], [15, 210, 35]]),
                Some(&[0, 255]),
                &pal_px,
            ),
        )
        .unwrap();

        // 3. Tile (0,1): 2-band Gray+Alpha PNG (top transparent A=0, bottom opaque gray=180, A=255)
        let mut ga_px = vec![0u8; 256 * 256 * 2];
        for y in 0..256usize {
            for x in 0..256usize {
                let i = (y * 256 + x) * 2;
                if y >= 128 {
                    ga_px[i] = 180;
                    ga_px[i + 1] = 255;
                }
            }
        }
        let tile_ga = dir.join("tile_ga.png");
        fs::write(
            &tile_ga,
            encode_test_png_custom(256, 256, 4, None, None, &ga_px),
        )
        .unwrap();

        // 4. Tile (1,1): 3-band opaque RGB PNG (90,100,110) — wait: put this at (2,0) so (1,1) stays missing!
        let mut rgb_px = vec![0u8; 256 * 256 * 3];
        for px in rgb_px.as_chunks_mut::<3>().0 {
            px[0] = 90;
            px[1] = 100;
            px[2] = 110;
        }
        let tile_rgb = dir.join("tile_rgb.png");
        fs::write(
            &tile_rgb,
            encode_test_png_custom(256, 256, 2, None, None, &rgb_px),
        )
        .unwrap();

        // A. Mixed mosaic (3x2 grid with missing gap at (1,1), (2,1)) -> GTiff DEFLATE
        let mixed_tif = dir.join("mixed_mosaic.tif");
        let mixed_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[
                (10, 20, tile_rgba.clone()),
                (11, 20, tile_pal.clone()),
                (12, 20, tile_rgb.clone()),
                (10, 21, tile_ga.clone()),
            ],
            10,
            12,
            20,
            21,
            gt,
            wkt,
            &mixed_tif,
            "DEFLATE",
            true,
            "gtiff",
        )
        .expect("mixed mosaic gtiff");
        assert_eq!(mixed_res["bands"], 4);
        assert_eq!(mixed_res["has_alpha"], true);
        let (b, interps, bufs) = read_rgba_band_pixels(&mixed_tif);
        assert_eq!(b, 4);
        assert_eq!(
            interps,
            vec![GCI_RED_BAND, GCI_GREEN_BAND, GCI_BLUE_BAND, GCI_ALPHA_BAND]
        );
        let w = 768usize;
        // RGBA tile (0,0): x=10 transparent, x=200 opaque (20,40,60,255)
        assert_eq!(bufs[3][10 * w + 10], 0);
        assert_eq!(
            (
                bufs[0][10 * w + 200],
                bufs[1][10 * w + 200],
                bufs[2][10 * w + 200],
                bufs[3][10 * w + 200]
            ),
            (20, 40, 60, 255)
        );
        // Paletted+tRNS tile (1,0): top transparent (A=0), bottom expanded RGB (15,210,35,255)
        assert_eq!(bufs[3][10 * w + 300], 0);
        assert_eq!(
            (
                bufs[0][200 * w + 300],
                bufs[1][200 * w + 300],
                bufs[2][200 * w + 300],
                bufs[3][200 * w + 300]
            ),
            (15, 210, 35, 255)
        );
        // Opaque RGB tile (2,0): must receive A=255 in mixed 4-band mosaic
        assert_eq!(
            (
                bufs[0][50 * w + 550],
                bufs[1][50 * w + 550],
                bufs[2][50 * w + 550],
                bufs[3][50 * w + 550]
            ),
            (90, 100, 110, 255)
        );
        // Gray+Alpha tile (0,1): top A=0, bottom (180,180,180,255)
        assert_eq!(bufs[3][270 * w + 50], 0);
        assert_eq!(
            (
                bufs[0][450 * w + 50],
                bufs[1][450 * w + 50],
                bufs[2][450 * w + 50],
                bufs[3][450 * w + 50]
            ),
            (180, 180, 180, 255)
        );
        // Missing tile gap (1,1): must be transparent (A=0)
        assert_eq!(bufs[3][350 * w + 350], 0);

        // B. PNG, ENVI, COG (with COMPRESS=JPEG -> DEFLATE alpha fallback), and export_format="jpg"
        let out_png_tif = dir.join("pal_png.tif");
        let png_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, tile_pal.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &out_png_tif,
            "DEFLATE",
            false,
            "png",
        )
        .expect("paletted tile -> png export");
        assert_eq!(png_res["bands"], 4);
        let exported_png = PathBuf::from(png_res["exported_extra_path"].as_str().unwrap());
        let (pb, p_interps, p_bufs) = read_rgba_band_pixels(&exported_png);
        assert_eq!(pb, 4);
        assert_eq!(p_interps[3], GCI_ALPHA_BAND);
        assert_eq!(p_bufs[3][10 * 256 + 10], 0);
        assert_eq!(
            (
                p_bufs[0][200 * 256 + 10],
                p_bufs[1][200 * 256 + 10],
                p_bufs[2][200 * 256 + 10],
                p_bufs[3][200 * 256 + 10]
            ),
            (15, 210, 35, 255)
        );

        let cog_jpeg_fallback = dir.join("cog_jpeg_fallback.tif");
        let cog_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, tile_pal.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &cog_jpeg_fallback,
            "JPEG",
            true,
            "cog",
        )
        .expect("COG with JPEG compression on alpha tile must fall back to DEFLATE");
        assert_eq!(cog_res["compression"], "DEFLATE");
        assert_eq!(cog_res["requested_compression"], "JPEG");
        assert_eq!(cog_res["compression_adjusted_for_alpha"], true);
        assert_eq!(cog_res["bands"], 4);
        let (cb, _, c_bufs) = read_rgba_band_pixels(&cog_jpeg_fallback);
        assert_eq!(cb, 4);
        assert_eq!(c_bufs[3][10 * 256 + 10], 0);
        assert_eq!(c_bufs[3][200 * 256 + 10], 255);
        assert!(!dir.join("cog_jpeg_fallback.cog_staging.tif").exists());

        let jpg_export_tif = dir.join("jpg_export.tif");
        let jpg_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, tile_rgba.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &jpg_export_tif,
            "DEFLATE",
            false,
            "jpg",
        )
        .expect("export_format=jpg on RGBA tile");
        assert_eq!(jpg_res["bands"], 4);
        assert_eq!(jpg_res["jpeg_alpha_flattened"], true);
        let exported_jpg = PathBuf::from(jpg_res["exported_extra_path"].as_str().unwrap());
        assert!(exported_jpg.is_file());
        let (jb, _, _) = read_rgba_band_pixels(&exported_jpg);
        assert_eq!(jb, 3);
        let (j_tif_b, _, _) = read_rgba_band_pixels(&jpg_export_tif);
        assert_eq!(j_tif_b, 4);
        assert!(!dir.join("jpg_export.jpeg_rgb_staging.tif").exists());

        // C. crop_and_upsample_subtile on paletted+tRNS & RGBA preserves colors, alpha & does not delete tile_path!
        let sub_pal = dir.join("sub_pal.png");
        fs::copy(&tile_pal, &sub_pal).unwrap();
        assert!(crop_and_upsample_subtile(&runtime, &sub_pal, 1, 1, 1).expect("crop paletted tile"));
        assert!(
            sub_pal.is_file(),
            "crop_and_upsample_subtile must preserve output file"
        );
        assert!(!dir.join("sub_pal.subtile_tmp.tif").exists());
        assert!(!dir.join("sub_pal.subtile_out.png").exists());
        let (sb, s_interps, s_bufs) = read_rgba_band_pixels(&sub_pal);
        assert_eq!(sb, 4);
        assert_eq!(s_interps[3], GCI_ALPHA_BAND);
        // Bottom-right quadrant (1,1) of tile_pal is uniformly opaque green (15,210,35,255)
        assert_eq!(
            (s_bufs[0][0], s_bufs[1][0], s_bufs[2][0], s_bufs[3][0]),
            (15, 210, 35, 255)
        );

        let sub_rgba = dir.join("sub_rgba.png");
        fs::copy(&tile_rgba, &sub_rgba).unwrap();
        assert!(crop_and_upsample_subtile(&runtime, &sub_rgba, 0, 0, 1).expect("crop rgba tile"));
        assert!(sub_rgba.is_file());
        let (srb, _, sr_bufs) = read_rgba_band_pixels(&sub_rgba);
        assert_eq!(srb, 4);
        // Top-left quadrant (0,0) of tile_rgba is all transparent (0,0,0,0)
        assert_eq!(sr_bufs[3][128 * 256 + 128], 0);

        // D. Negative Redline #1: unreadable tiles create zero directories on disk
        let ghost_dir = dir.join("never_created/nested");
        let neg_err = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, dir.join("missing_tile.png"))],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &ghost_dir.join("mosaic.tif"),
            "DEFLATE",
            false,
            "gtiff",
        )
        .unwrap_err();
        assert_eq!(neg_err.code(), NativeGisErrorCode::DemInvalidRaster);
        assert!(
            !dir.join("never_created").exists(),
            "zero side effects before rejection: output dir must not be created"
        );

        // E. Adversarial Major 1: predictable staging names placed as input source or unrelated file MUST NOT be deleted
        let col_dir = dir.join("collision_guard");
        fs::create_dir_all(&col_dir).unwrap();
        let src_named_jpeg_staging = col_dir.join("mosaic.jpeg_rgb_staging.tif");
        let src_named_cog_staging = col_dir.join("mosaic.cog_staging.tif");
        let png_bytes = fs::read(&tile_rgba).unwrap();
        fs::write(&src_named_jpeg_staging, &png_bytes).unwrap();
        fs::write(&src_named_cog_staging, &png_bytes).unwrap();
        let col_out_tif = col_dir.join("mosaic.tif");
        let col_jpg_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, src_named_jpeg_staging.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &col_out_tif,
            "DEFLATE",
            false,
            "jpg",
        )
        .expect("jpg export must not touch sibling mosaic.jpeg_rgb_staging.tif");
        assert_eq!(col_jpg_res["ok"], true);
        assert!(src_named_jpeg_staging.is_file());
        assert_eq!(fs::read(&src_named_jpeg_staging).unwrap(), png_bytes);

        let col_cog_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, src_named_cog_staging.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &col_out_tif,
            "DEFLATE",
            true,
            "cog",
        )
        .expect("cog export must not touch sibling mosaic.cog_staging.tif");
        assert_eq!(col_cog_res["ok"], true);
        assert!(src_named_cog_staging.is_file());
        assert_eq!(fs::read(&src_named_cog_staging).unwrap(), png_bytes);

        // F. Adversarial Major 2A: PNG with valid IHDR + corrupt IDAT fails pixel decode without overwriting sentinel output
        let sentinel_out = col_dir.join("sentinel_mosaic.tif");
        let sentinel_bytes = b"EOSTAGE_SENTINEL_PRESERVED_OUTPUT_DO_NOT_OVERWRITE";
        fs::write(&sentinel_out, sentinel_bytes).unwrap();
        let mut corrupt_idat_png = encode_rgba_png(256, 256, &rgba_px).unwrap();
        // Flip bytes inside IDAT payload after IHDR (byte ~50) so IHDR is valid but zlib stream is corrupt
        let idat_pos = corrupt_idat_png
            .windows(4)
            .position(|w| w == b"IDAT")
            .unwrap()
            + 6;
        corrupt_idat_png[idat_pos] ^= 0xFF;
        corrupt_idat_png[idat_pos + 1] ^= 0x55;
        let corrupt_tile_path = col_dir.join("corrupt_idat.png");
        fs::write(&corrupt_tile_path, &corrupt_idat_png).unwrap();
        let corrupt_err = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, corrupt_tile_path.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &sentinel_out,
            "DEFLATE",
            false,
            "gtiff",
        )
        .unwrap_err();
        assert_eq!(corrupt_err.code(), NativeGisErrorCode::DemInvalidRaster);
        assert_eq!(
            fs::read(&sentinel_out).unwrap(),
            sentinel_bytes,
            "corrupt IDAT failure must leave existing sentinel output completely untouched"
        );
        // Also when [valid_tile, corrupt_tile] is stitched, fail closed and keep sentinel untouched!
        let mixed_corrupt_err = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, tile_rgba.clone()), (1, 0, corrupt_tile_path)],
            0,
            1,
            0,
            0,
            gt,
            wkt,
            &sentinel_out,
            "DEFLATE",
            false,
            "gtiff",
        )
        .unwrap_err();
        assert_eq!(
            mixed_corrupt_err.code(),
            NativeGisErrorCode::DemInvalidRaster
        );
        assert_eq!(fs::read(&sentinel_out).unwrap(), sentinel_bytes);

        // G. Codex R4 Major 2A: input tile named <output_path>.aux.xml MUST NOT be deleted
        let aux_test_tif = col_dir.join("aux_protected_mosaic.tif");
        let input_named_aux = col_dir.join("aux_protected_mosaic.tif.aux.xml");
        fs::write(&input_named_aux, &png_bytes).unwrap();
        let aux_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, input_named_aux.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &aux_test_tif,
            "DEFLATE",
            false,
            "gtiff",
        )
        .expect("stitch using tile named *.aux.xml");
        assert_eq!(aux_res["ok"], true);
        assert!(
            input_named_aux.is_file(),
            "input tile named <output>.aux.xml must never be deleted by cleanup"
        );
        assert_eq!(fs::read(&input_named_aux).unwrap(), png_bytes);

        // H. Codex R4 Major 2B: input tile colliding with derived .pgw / .prj sidecar rejects upfront
        let pgw_collide_tif = col_dir.join("pgw_collision.tif");
        let pgw_sentinel = b"SENTINEL_PGW_COLLISION_TIF";
        fs::write(&pgw_collide_tif, pgw_sentinel).unwrap();
        let input_named_pgw = col_dir.join("pgw_collision.pgw");
        fs::write(&input_named_pgw, &png_bytes).unwrap();
        let pgw_err = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, input_named_pgw.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &pgw_collide_tif,
            "DEFLATE",
            false,
            "png",
        )
        .unwrap_err();
        assert_eq!(pgw_err.code(), NativeGisErrorCode::DemReprojectionFailed);
        assert_eq!(fs::read(&input_named_pgw).unwrap(), png_bytes);
        assert_eq!(fs::read(&pgw_collide_tif).unwrap(), pgw_sentinel);

        // I. Codex R4 Major 3: existing directory at extra output (.png) preserves sentinel primary .tif
        let dir_block_tif = col_dir.join("dir_blocked_mosaic.tif");
        let dir_block_sentinel = b"SENTINEL_PRIMARY_MUST_SURVIVE_EXTRA_FAILURE";
        fs::write(&dir_block_tif, dir_block_sentinel).unwrap();
        fs::create_dir_all(col_dir.join("dir_blocked_mosaic.png")).unwrap();
        let dir_block_err = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, tile_rgba.clone())],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &dir_block_tif,
            "DEFLATE",
            false,
            "png",
        )
        .unwrap_err();
        assert_eq!(
            dir_block_err.code(),
            NativeGisErrorCode::DemReprojectionFailed
        );
        assert_eq!(
            fs::read(&dir_block_tif).unwrap(),
            dir_block_sentinel,
            "failing on secondary .png directory target must leave primary .tif untouched"
        );

        // J. Codex R4 Major 1: GDAL verify_xyz_tile_decodable accepts valid PNG & rejects filter-byte-5 PNG
        assert!(verify_xyz_tile_decodable(&runtime, &tile_rgba).expect("verify valid RGBA"));
        let mut raw_bad_scanline = Vec::new();
        {
            use flate2::write::ZlibEncoder;
            use flate2::{Compression, Crc};
            use std::io::Write;
            let ihdr_data = [
                0u8, 0, 0, 1, // width = 1
                0, 0, 0, 1, // height = 1
                8, // bit depth
                2, // color type RGB
                0, 0, 0, // compression, filter, interlace=0
            ];
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&[5u8, 10, 20, 30]).unwrap(); // filter byte 5 is illegal in PNG spec
            let bad_idat = enc.finish().unwrap();
            let push_chunk = |out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]| {
                out.extend_from_slice(&(data.len() as u32).to_be_bytes());
                out.extend_from_slice(tag);
                out.extend_from_slice(data);
                let mut crc = Crc::new();
                crc.update(tag);
                crc.update(data);
                out.extend_from_slice(&crc.sum().to_be_bytes());
            };
            raw_bad_scanline.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            push_chunk(&mut raw_bad_scanline, b"IHDR", &ihdr_data);
            push_chunk(&mut raw_bad_scanline, b"IDAT", &bad_idat);
            push_chunk(&mut raw_bad_scanline, b"IEND", &[]);
        }
        let bad_scanline_path = col_dir.join("filter5_bad.png");
        fs::write(&bad_scanline_path, &raw_bad_scanline).unwrap();
        assert!(!verify_xyz_tile_decodable(&runtime, &bad_scanline_path)
            .expect("verify filter-byte-5 PNG"));

        #[cfg(unix)]
        {
            let real_anc = dir.join("real_anc_target");
            fs::create_dir_all(&real_anc).unwrap();
            let sym_anc = dir.join("sym_anc_dir");
            std::os::unix::fs::symlink(&real_anc, &sym_anc).unwrap();
            let nested_through_sym = sym_anc.join("nested_new").join("mosaic.tif");
            let sym_anc_err = stitch_xyz_tiles_to_geotiff(
                &runtime,
                &[(0, 0, tile_rgba.clone())],
                0,
                0,
                0,
                0,
                gt,
                wkt,
                &nested_through_sym,
                "DEFLATE",
                false,
                "gtiff",
            )
            .unwrap_err();
            assert_eq!(
                sym_anc_err.code(),
                NativeGisErrorCode::DemReprojectionFailed
            );
            assert!(
                !real_anc.join("nested_new").exists(),
                "must reject symlinked ancestor before create_dir_all writes through symlink"
            );
        }

        // L. Claude Opus M1 regression: GDAL_ERROR_ON_LIBJPEG_WARNING is strictly thread-local
        // to XYZ tile paths (must NOT leak to non-tile GDAL callers or clobber global GDAL_HTTP_MAX_RETRY).
        {
            let valid_jpg = col_dir.join("mosaic.jpg");
            let mut jpg_bytes = fs::read(&valid_jpg).expect("read GDAL-generated mosaic.jpg");
            let sos_pos = jpg_bytes
                .windows(2)
                .position(|w| w == [0xFF, 0xDA])
                .expect("find SOS marker in JPEG");
            jpg_bytes.splice(sos_pos..sos_pos, [0x00u8, 0x00u8]);
            let warn_jpg = col_dir.join("extraneous_warn.jpg");
            fs::write(&warn_jpg, &jpg_bytes).unwrap();
            fs::copy(
                col_dir.join("mosaic.jgw"),
                col_dir.join("extraneous_warn.jgw"),
            )
            .unwrap();
            fs::copy(
                col_dir.join("mosaic.prj"),
                col_dir.join("extraneous_warn.prj"),
            )
            .unwrap();

            unsafe {
                configure_gdal_runtime_for_source(&runtime, true).expect("set remote retry=3");
            }
            assert!(
                !verify_xyz_tile_decodable(&runtime, &warn_jpg)
                    .expect("verify warn_jpg in tile mode"),
                "strict thread-local tile mode must reject JPEG triggering libjpeg warning"
            );
            unsafe {
                let get_cfg = *runtime
                    .gdal_symbol::<unsafe extern "C" fn(*const c_char, *const c_char) -> *const c_char>(
                        b"CPLGetConfigOption\0",
                    )
                    .unwrap();
                let key = CString::new("GDAL_HTTP_MAX_RETRY").unwrap();
                let val = CStr::from_ptr(get_cfg(key.as_ptr(), std::ptr::null()))
                    .to_string_lossy()
                    .to_string();
                assert_eq!(
                    val, "3",
                    "verify_xyz_tile_decodable must not overwrite global GDAL_HTTP_MAX_RETRY"
                );
            }
            let (preview_png, _) = render_raster_preview_png(&runtime, &warn_jpg, 256).expect(
                "non-tile GDAL caller must still decode JPEG with non-fatal libjpeg warning",
            );
            assert!(
                preview_png.starts_with(b"\x89PNG\r\n\x1a\n"),
                "render_raster_preview_png must return valid PNG for warning-tolerant raster"
            );
        }

        // M. In-memory `/vsimem/` crop_and_upsample_subtile_bytes + FIFO non-blocking verify regression
        {
            let rgba_bytes = fs::read(&tile_rgba).unwrap();
            let cropped_bytes =
                crop_and_upsample_subtile_bytes(&runtime, &rgba_bytes, 1, 0, 1, "png")
                    .expect("crop_and_upsample_subtile_bytes")
                    .expect("valid cropped PNG bytes");
            assert!(
                cropped_bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "cropped output must be PNG"
            );
            assert!(
                verify_xyz_tile_decodable_bytes(&runtime, &cropped_bytes)
                    .expect("verify cropped subtile bytes"),
                "cropped subtile payload must decode strictly through /vsimem/"
            );
            assert!(
                crop_and_upsample_subtile_bytes(&runtime, &rgba_bytes, 0, 0, 0, "png")
                    .unwrap()
                    .is_none(),
                "shift == 0 must be no-op"
            );
            assert!(
                crop_and_upsample_subtile_bytes(
                    &runtime,
                    b"\x89PNG\r\n\x1a\ntruncated",
                    0,
                    0,
                    1,
                    "png"
                )
                .unwrap()
                .is_none(),
                "truncated tile payload must return None"
            );
            assert!(
                crop_and_upsample_subtile_bytes(&runtime, &rgba_bytes, 0, 0, 7, "png").is_err(),
                "shift > 6 must fail loudly instead of silently clamping"
            );
            assert!(
                crop_and_upsample_subtile_bytes(&runtime, &rgba_bytes, 2, 0, 1, "png").is_err(),
                "out-of-bounds subtile coordinate must fail loudly"
            );
            #[cfg(unix)]
            {
                let fifo_path = col_dir.join("tile_fifo.png");
                let fifo_c = CString::new(fifo_path.to_string_lossy().as_bytes()).unwrap();
                let rc = unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) };
                assert_eq!(rc, 0, "mkfifo must succeed in test dir");
                assert!(!verify_xyz_tile_decodable(&runtime, &fifo_path)
                    .expect("verify FIFO must reject without blocking"));
                assert_eq!(fast_tile_has_alpha_probe(&fifo_path), None);
                let fifo_stitch_err = stitch_xyz_tiles_to_geotiff(
                    &runtime,
                    &[(0, 0, fifo_path.clone())],
                    0,
                    0,
                    0,
                    0,
                    gt,
                    wkt,
                    &dir.join("fifo_mosaic.tif"),
                    "DEFLATE",
                    false,
                    "gtiff",
                )
                .expect_err("stitch_xyz_tiles_to_geotiff must reject FIFO without blocking");
                assert_eq!(fifo_stitch_err.code(), NativeGisErrorCode::DemInvalidRaster);
                let fifo_preview_err = render_raster_preview_png(&runtime, &fifo_path, 256)
                    .expect_err("render_raster_preview_png must reject FIFO without blocking");
                assert_eq!(
                    fifo_preview_err.code(),
                    NativeGisErrorCode::DemInvalidRaster
                );
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn publish_file_batch_preserves_unrestored_backup_durably_on_rollback_failure() {
        let root = std::env::temp_dir().join(format!(
            "eostage_batch_rollback_backup_{}_{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();

        let target_a = root.join("output_a.tif");
        let sentinel_a = b"ORIGINAL_OUTPUT_A_MUST_NEVER_BE_LOST";
        fs::write(&target_a, sentinel_a).unwrap();

        let second_parent = root.join("sub_locked");
        fs::create_dir_all(&second_parent).unwrap();
        let target_b = second_parent.join("output_b.tif");

        let mut staging = TileStagingDirGuard::create_in(&root, "rollback_test").unwrap();
        let staged_a = staging.path().join("staged_a.tif");
        let staged_b = staging.path().join("staged_b.tif");
        fs::write(&staged_a, b"NEW_STAGED_A").unwrap();
        fs::write(&staged_b, b"NEW_STAGED_B").unwrap();

        // Trigger Phase 2 publish failure on entry 1 (missing staged_b) AFTER entry 0 committed,
        // and inject a rollback restore failure for entry 0 so backup preservation must trigger.
        fs::remove_file(&staged_b).unwrap();
        let err = publish_file_batch_atomically_impl(
            &[
                (staged_a.clone(), target_a.clone()),
                (staged_b.clone(), target_b.clone()),
            ],
            &mut staging,
            &HashSet::new(),
            Some(BatchPublishTestFault::FailRestoreForEntry(0)),
        )
        .expect_err("failed rollback restore must return explicit recovery error");
        let err_msg = err.to_string();
        assert!(
            err_msg.contains("保留")
                && err_msg.contains(&staging.path().to_string_lossy().to_string()),
            "error must report preserved recovery directory, got: {err_msg}"
        );
        let preserved_dir = staging.path().to_path_buf();
        drop(staging);

        // Critical invariant (Codex Major 1): even AFTER TileStagingDirGuard is dropped,
        // the un-restored backup MUST still exist on disk with intact original bytes.
        assert!(
            preserved_dir.is_dir(),
            "preserved recovery dir {:?} must survive guard drop",
            preserved_dir
        );
        let recovered_files: Vec<Vec<u8>> = fs::read_dir(&preserved_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("batch_bak_0_"))
            .map(|e| fs::read(e.path()).unwrap())
            .collect();
        assert_eq!(
            recovered_files,
            vec![sentinel_a.to_vec()],
            "un-restored backup must survive with original bytes intact"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn unix_anchored_dir_ops_accept_macos_temp_and_reject_symlink_ancestors_and_leaves() {
        let root = std::env::temp_dir().join(format!(
            "eostage_unix_fd_guard_{}_{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        let real_nested = root.join("nested").join("real");
        let created_guard = CreatedDirRollbackGuard::arm_for(&real_nested)
            .expect("arm_for must work via /tmp|/var");
        drop(created_guard);
        assert!(
            !real_nested.exists(),
            "CreatedDirRollbackGuard drop must remove created nested dirs on failure"
        );

        fs::create_dir_all(&root).unwrap();
        // Non-existent nested parent under safe ancestors must succeed preflight without creating dirs.
        assert!(
            preflight_output_target(
                &root.join("brand_new_nested").join("out.tif"),
                &HashSet::new()
            )
            .is_ok(),
            "preflight_output_target must allow non-existent parent dirs before arm_for"
        );
        assert!(
            !root.join("brand_new_nested").exists(),
            "preflight_output_target must not create missing dirs"
        );
        let sym_target_dir = root.join("real_target_dir");
        fs::create_dir_all(&sym_target_dir).unwrap();
        let sym_ancestor = root.join("sym_ancestor");
        std::os::unix::fs::symlink(&sym_target_dir, &sym_ancestor).unwrap();

        // Direct ancestor traversal including `a/sym/../nested` must fail (never collapse `..`).
        let traversed = sym_ancestor.join("..").join("sym_ancestor").join("out.tif");
        let mut protected = HashSet::new();
        protected.insert(root.join("unrelated.tif"));
        let err = preflight_output_target(&traversed, &protected)
            .expect_err("symlinked ancestor with .. traversal must be rejected");
        assert_eq!(err.code(), NativeGisErrorCode::DemReprojectionFailed);

        // Leaf symlink must be rejected by preflight_output_target and verify_xyz_tile_decodable.
        let secret_file = root.join("do_not_overwrite.txt");
        fs::write(&secret_file, b"SECRET_DATA").unwrap();
        let leaf_sym = root.join("leaf_sym.png");
        std::os::unix::fs::symlink(&secret_file, &leaf_sym).unwrap();
        let leaf_err = preflight_output_target(&leaf_sym, &HashSet::new())
            .expect_err("leaf symlink destination must be rejected");
        assert_eq!(leaf_err.code(), NativeGisErrorCode::DemReprojectionFailed);
        assert_eq!(fs::read(&secret_file).unwrap(), b"SECRET_DATA");

        // Direct check via anchored helper:
        let sym_parent_fd = unix_dir_io::open_dir_anchored_nofollow(&root, false, None).unwrap();
        let leaf_chk = unix_dir_io::check_target_not_symlink_or_dir_anchored(
            sym_parent_fd.as_raw_fd(),
            OsStr::new("leaf_sym.png"),
        );
        assert!(leaf_chk.is_err());

        // Major B2 regression: TileStagingDirGuard::drop cleans via pinned dir_fd/parent_fd,
        // NOT pathname remove_dir_all, even if ancestor pathname is renamed + symlink-swapped.
        let swap_parent = root.join("swap_parent");
        fs::create_dir_all(&swap_parent).unwrap();
        let decoy_parent = root.join("decoy_target");
        fs::create_dir_all(&decoy_parent).unwrap();
        let pinned_staging = TileStagingDirGuard::create_in(&swap_parent, "fd_drop").unwrap();
        let stage_name = pinned_staging.dir_name.clone();
        fs::create_dir_all(pinned_staging.path().join("inner")).unwrap();
        fs::write(pinned_staging.path().join("inner").join("tmp.bin"), b"x").unwrap();
        // Create identically named decoy directory in decoy_parent, swap swap_parent -> symlink(decoy_parent)
        let decoy_same_name = decoy_parent.join(&stage_name);
        fs::create_dir_all(&decoy_same_name).unwrap();
        fs::write(decoy_same_name.join("KEEP_ME.txt"), b"DECOY").unwrap();
        let renamed_real_parent = root.join("moved_real_parent");
        fs::rename(&swap_parent, &renamed_real_parent).unwrap();
        std::os::unix::fs::symlink(&decoy_parent, &swap_parent).unwrap();
        let moved_staging_dir = renamed_real_parent.join(&stage_name);
        drop(pinned_staging);
        assert!(
            !moved_staging_dir.exists(),
            "Drop must clean real pinned staging dir via FD even after parent rename"
        );
        assert_eq!(
            fs::read(decoy_same_name.join("KEEP_ME.txt")).unwrap(),
            b"DECOY",
            "Drop must NEVER delete decoy dir at symlinked swapped pathname"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn publish_file_batch_phase1_check_error_rolls_back_prior_backups_and_preserves_on_restore_fail(
    ) {
        let root = std::env::temp_dir().join(format!(
            "eostage_phase1_rollback_{}_{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();

        let target_a = root.join("a.tif");
        let orig_a = b"ORIGINAL_A_MUST_BE_RESTORED_ON_PHASE1_ERR";
        fs::write(&target_a, orig_a).unwrap();
        let target_b = root.join("b.tif");

        // Case 1: Entry 1 fails Phase 1 check AFTER Entry 0 was backed up -> Entry 0 MUST be restored intact.
        {
            let mut staging = TileStagingDirGuard::create_in(&root, "p1_ok_restore").unwrap();
            let staged_a = staging.path().join("staged_a.tif");
            let staged_b = staging.path().join("staged_b.tif");
            fs::write(&staged_a, b"NEW_A").unwrap();
            fs::write(&staged_b, b"NEW_B").unwrap();
            let err = publish_file_batch_atomically_impl(
                &[(staged_a, target_a.clone()), (staged_b, target_b.clone())],
                &mut staging,
                &HashSet::new(),
                Some(BatchPublishTestFault::FailPhase1CheckForEntry(1)),
            )
            .expect_err("Phase 1 check failure on entry 1 must fail");
            assert_eq!(err.code(), NativeGisErrorCode::DemReprojectionFailed);
        }
        assert_eq!(
            fs::read(&target_a).unwrap(),
            orig_a,
            "Phase 1 error after backing up entry 0 must roll back entry 0 to its original path"
        );

        // Case 2: Entry 1 fails Phase 1 check AND restoring Entry 0 fails -> backup MUST survive Drop.
        let mut staging2 = TileStagingDirGuard::create_in(&root, "p1_fail_restore").unwrap();
        let staged_a2 = staging2.path().join("staged_a.tif");
        let staged_b2 = staging2.path().join("staged_b.tif");
        fs::write(&staged_a2, b"NEW_A2").unwrap();
        fs::write(&staged_b2, b"NEW_B2").unwrap();
        let err2 = publish_file_batch_atomically_impl(
            &[(staged_a2, target_a.clone()), (staged_b2, target_b.clone())],
            &mut staging2,
            &HashSet::new(),
            Some(BatchPublishTestFault::FailPhase1CheckAndRestoreForEntry {
                fail_check_idx: 1,
                fail_restore_idx: 0,
            }),
        )
        .expect_err("Phase 1 failure + restore failure must report preserved backup");
        assert!(
            err2.to_string().contains("保留"),
            "must report preserved backup path, got: {err2}"
        );
        let preserved_dir = staging2.path().to_path_buf();
        drop(staging2);
        let kept: Vec<Vec<u8>> = fs::read_dir(&preserved_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("batch_bak_0_"))
            .map(|e| fs::read(e.path()).unwrap())
            .collect();
        assert_eq!(kept, vec![orig_a.to_vec()]);

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn unix_openat_readonly_rejects_fifo_without_blocking() {
        let root = std::env::temp_dir().join(format!(
            "eostage_fifo_guard_{}_{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let fifo_path = root.join("named_pipe.tif");
        let fifo_c = CString::new(fifo_path.to_string_lossy().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);

        let dir_fd = unix_dir_io::open_dir_anchored_nofollow(&root, false, None).unwrap();
        let err =
            unix_dir_io::openat_readonly_nofollow(dir_fd.as_raw_fd(), OsStr::new("named_pipe.tif"))
                .expect_err("FIFO must be rejected non-blockingly by openat_readonly_nofollow");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(
            read_tile_bytes_nofollow_reserved(&fifo_path)
                .expect("FIFO returns Ok(None)")
                .is_none(),
            "read_tile_bytes_nofollow_reserved must return None immediately for a FIFO"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn transcode_xyz_tile_to_png_bytes_converts_jpeg_and_rejects_corrupt_input() {
        let runtime = require_runtime();
        let dir = std::env::temp_dir().join(format!(
            "insar-gis-transcode-png-{}-{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();

        let mut rgb_px = vec![0u8; 256 * 256 * 3];
        for px in rgb_px.as_chunks_mut::<3>().0 {
            px[0] = 42;
            px[1] = 128;
            px[2] = 210;
        }
        let src_png = dir.join("src.png");
        fs::write(
            &src_png,
            encode_test_png_custom(256, 256, 2, None, None, &rgb_px),
        )
        .unwrap();
        let wkt = r#"PROJCS["WGS 84 / Pseudo-Mercator",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Mercator_1SP"],PARAMETER["central_meridian",0],PARAMETER["scale_factor",1],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let gt = [13_050_000.0, 10.0, 0.0, 3_750_000.0, 0.0, -10.0];
        let out_tif = dir.join("tmp.tif");
        let jpg_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, src_png)],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &out_tif,
            "DEFLATE",
            false,
            "jpg",
        )
        .expect("build sample jpeg tile");
        let jpg_bytes = fs::read(jpg_res["exported_extra_path"].as_str().unwrap()).unwrap();
        assert!(jpg_bytes.starts_with(&[0xFF, 0xD8, 0xFF]));

        // Also verify ENVI export via /vsimem/ produces both .bin and .hdr on publish.
        let envi_tif = dir.join("tmp_envi.tif");
        let envi_res = stitch_xyz_tiles_to_geotiff(
            &runtime,
            &[(0, 0, dir.join("src.png"))],
            0,
            0,
            0,
            0,
            gt,
            wkt,
            &envi_tif,
            "DEFLATE",
            false,
            "envi",
        )
        .expect("stitch envi format via /vsimem/");
        let envi_bin = PathBuf::from(envi_res["exported_extra_path"].as_str().unwrap());
        assert!(envi_bin.is_file());
        assert!(envi_bin.with_extension("hdr").is_file());

        let transcoded =
            transcode_xyz_tile_to_png_bytes(&runtime, &jpg_bytes).expect("JPEG -> PNG transcode");
        assert!(transcoded.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(transcoded.reserved_bytes(), transcoded.len() as u64);
        assert!(verify_xyz_tile_decodable_bytes(&runtime, &transcoded).unwrap());
        let (rw, rh, r_rgba) = decode_xyz_tile_rgba_bytes_reserved(&runtime, &transcoded)
            .expect("reserved RGBA decode");
        assert_eq!(r_rgba.len(), (rw as usize) * (rh as usize) * 4);
        assert_eq!(r_rgba.reserved_bytes(), (rw as u64) * (rh as u64) * 4);
        drop(r_rgba);
        drop(transcoded);

        assert!(transcode_xyz_tile_to_png_bytes(&runtime, b"").is_err());
        assert!(transcode_xyz_tile_to_png_bytes(&runtime, b"\x89PNG\r\n\x1a\ncorrupt").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn publish_file_batch_unix_race_protections_never_clobber_external_or_in_place_files() {
        let root = std::env::temp_dir().join(format!(
            "eostage_batch_race_protect_{}_{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();

        let target_a = root.join("race_a.tif");
        let target_b = root.join("race_b.tif");

        // 1. Phase-1 external creation before Phase-1 error: backup must NOT clobber external file.
        fs::write(&target_a, b"ORIG_RACE_A").unwrap();
        let preserved_p1 = {
            let mut st = TileStagingDirGuard::create_in(&root, "race_p1").unwrap();
            let sa = st.path().join("sa.tif");
            let sb = st.path().join("sb.tif");
            fs::write(&sa, b"NEW_SA").unwrap();
            fs::write(&sb, b"NEW_SB").unwrap();
            let err = publish_file_batch_atomically_impl(
                &[(sa, target_a.clone()), (sb, target_b.clone())],
                &mut st,
                &HashSet::new(),
                Some(BatchPublishTestFault::FailPhase1AfterExternalCreate {
                    create_idx: 0,
                    fail_check_idx: 1,
                }),
            )
            .expect_err("Phase-1 rollback collision with external file must preserve backup");
            assert!(err.to_string().contains("保留"));
            st.path().to_path_buf()
        };
        assert_eq!(
            fs::read(&target_a).unwrap(),
            b"CONCURRENT_PHASE1_EXTERNAL_FILE_MUST_SURVIVE"
        );
        assert!(preserved_p1.is_dir());

        // 2. Phase-2 external creation right before move_anchored_noreplace triggers EEXIST & clean rollback.
        fs::write(&target_a, b"ORIG_RACE_A2").unwrap();
        let _ = fs::remove_file(&target_b);
        {
            let mut st = TileStagingDirGuard::create_in(&root, "race_p2_eexist").unwrap();
            let sa = st.path().join("sa.tif");
            let sb = st.path().join("sb.tif");
            fs::write(&sa, b"NEW_SA2").unwrap();
            fs::write(&sb, b"NEW_SB2").unwrap();
            let err = publish_file_batch_atomically_impl(
                &[(sa, target_a.clone()), (sb, target_b.clone())],
                &mut st,
                &HashSet::new(),
                Some(BatchPublishTestFault::FailPhase2BeforeMoveExternalCreate(1)),
            )
            .expect_err("Phase-2 EEXIST against external file must roll back cleanly");
            assert_eq!(err.code(), NativeGisErrorCode::DemReprojectionFailed);
        }
        assert_eq!(fs::read(&target_a).unwrap(), b"ORIG_RACE_A2");
        assert_eq!(
            fs::read(&target_b).unwrap(),
            b"CONCURRENT_PHASE2_RACE_EXTERNAL_FILE"
        );

        // 3. Same-inode in-place modification after commit triggers SHA-256 protection & backup preservation
        // without altering external permissions.
        fs::write(&target_a, b"ORIG_RACE_A3").unwrap();
        let _ = fs::remove_file(&target_b);
        let preserved_p2 = {
            use std::os::unix::fs::PermissionsExt;
            let mut st = TileStagingDirGuard::create_in(&root, "race_p2_inplace").unwrap();
            let sa = st.path().join("sa.tif");
            let sb = st.path().join("sb.tif");
            fs::write(&sa, b"NEW_SA3_DIFFERENT_BYTES").unwrap();
            fs::set_permissions(&sa, fs::Permissions::from_mode(0o640)).unwrap();
            fs::write(&sb, b"NEW_SB3").unwrap();
            let err = publish_file_batch_atomically_impl(
                &[(sa, target_a.clone()), (sb, target_b.clone())],
                &mut st,
                &HashSet::new(),
                Some(BatchPublishTestFault::FailCommitAfterInPlaceModify {
                    modify_idx: 0,
                    fail_idx: 1,
                }),
            )
            .expect_err("In-place modify of committed entry must preserve backup");
            assert!(err.to_string().contains("保留"));
            assert_eq!(
                fs::metadata(&target_a).unwrap().permissions().mode() & 0o777,
                0o640,
                "rollback must never overwrite file permissions"
            );
            st.path().to_path_buf()
        };
        assert!(
            fs::read(&target_a)
                .unwrap()
                .starts_with(b"INPLACE_MODIFIED"),
            "in-place modified destination must remain untouched"
        );
        let recovered: Vec<Vec<u8>> = fs::read_dir(&preserved_p2)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("batch_bak_0_"))
            .map(|e| fs::read(e.path()).unwrap())
            .collect();
        assert_eq!(recovered, vec![b"ORIG_RACE_A3".to_vec()]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn warp_gcj02_tiles_to_wgs84_pixel_rectification_aligns_landmark_within_one_pixel() {
        let z = 14u32;
        let wgs_lon = 117.28_f64;
        let wgs_lat = 31.86_f64;
        let n_tiles = (1u64 << z) as f64;
        let to_tile_f = |lon: f64, lat: f64| -> (f64, f64) {
            let tx_f = (lon + 180.0) / 360.0 * n_tiles;
            let lat_rad = lat.to_radians();
            let ty_f = (1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / std::f64::consts::PI)
                / 2.0
                * n_tiles;
            (tx_f, ty_f)
        };
        let (wgs_tx_f, wgs_ty_f) = to_tile_f(wgs_lon, wgs_lat);
        let wgs_tx = wgs_tx_f.floor() as u32;
        let wgs_ty = wgs_ty_f.floor() as u32;
        let exp_px = (wgs_tx_f - f64::from(wgs_tx)) * 256.0;
        let exp_py = (wgs_ty_f - f64::from(wgs_ty)) * 256.0;

        let (gcj_lon, gcj_lat) = crate::lbs::wgs84_to_gcj02(wgs_lon, wgs_lat);
        let (gcj_tx_f, gcj_ty_f) = to_tile_f(gcj_lon, gcj_lat);
        let gcj_tx = gcj_tx_f.floor() as u32;
        let gcj_ty = gcj_ty_f.floor() as u32;
        let mark_px = ((gcj_tx_f - f64::from(gcj_tx)) * 256.0).floor() as usize;
        let mark_py = ((gcj_ty_f - f64::from(gcj_ty)) * 256.0).floor() as usize;

        let make_tile = |tx: u32, ty: u32| -> std::sync::Arc<ReservedByteBuffer> {
            let mut rgba = vec![0u8; 256 * 256 * 4];
            for px in rgba.as_chunks_mut::<4>().0 {
                px[0] = 10;
                px[1] = 20;
                px[2] = 30;
                px[3] = 255;
            }
            if tx == gcj_tx && ty == gcj_ty {
                let idx = (mark_py.min(255) * 256 + mark_px.min(255)) * 4;
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
            }
            std::sync::Arc::new(ReservedByteBuffer::try_from_vec(rgba).unwrap())
        };
        let mut cache = std::collections::HashMap::new();
        for dx in -1i32..=1 {
            for dy in -1i32..=1 {
                let sx = (gcj_tx as i32 + dx) as u32;
                let sy = (gcj_ty as i32 + dy) as u32;
                cache.insert((sx, sy), make_tile(sx, sy));
            }
        }
        let (warped, has_alpha) =
            warp_gcj02_tiles_to_wgs84_tile_rgba(z, wgs_tx, wgs_ty, 256, |gx, gy| {
                cache.get(&(gx, gy)).map(|b| (256, 256, b.clone()))
            })
            .expect("warp_gcj02 result")
            .expect("warped tile");
        assert_eq!(warped.reserved_bytes(), warped.len() as u64);
        assert!(!has_alpha);
        let png = encode_rgba_png_bytes(256, 256, &warped, has_alpha).unwrap();
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));

        let mut best_sum = 0u16;
        let mut best_x = 0usize;
        let mut best_y = 0usize;
        for py in 0..256usize {
            for px in 0..256usize {
                let i = (py * 256 + px) * 4;
                let lum =
                    u16::from(warped[i]) + u16::from(warped[i + 1]) + u16::from(warped[i + 2]);
                if lum > best_sum {
                    best_sum = lum;
                    best_x = px;
                    best_y = py;
                }
            }
        }
        assert!(best_sum > 100);
        let err_px = (((best_x as f64 + 0.5) - exp_px).powi(2)
            + ((best_y as f64 + 0.5) - exp_py).powi(2))
        .sqrt();
        assert!(
            err_px <= 1.2,
            "rectified landmark must fall within <=1.2px of WGS-84 target, got err={err_px:.2}px"
        );
    }

    #[test]
    fn global_memory_budget_reservation_enforces_caps_and_drops_cleanly() {
        assert!(GlobalMemoryBudgetReservation::try_reserve(
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES + 1,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )
        .is_err());

        let mut r1 = GlobalMemoryBudgetReservation::try_reserve(
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )
        .unwrap();
        let r2 = GlobalMemoryBudgetReservation::try_reserve(
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )
        .unwrap();
        assert!(
            GlobalMemoryBudgetReservation::try_reserve(1, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,)
                .is_err()
        );
        assert_eq!(r1.reserved_bytes(), SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES);
        r1.release_partial(SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES / 2);
        assert_eq!(
            r1.reserved_bytes(),
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES - (SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES / 2)
        );
        let r_half = GlobalMemoryBudgetReservation::try_reserve(
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES / 2,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )
        .expect("partial release should free global headroom immediately");
        drop(r_half);
        drop(r1);
        drop(r2);
        let mut r3 =
            GlobalMemoryBudgetReservation::try_reserve(1024, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES)
                .unwrap();
        assert_eq!(r3.reserved_bytes(), 1024);
        r3.reserve_additional(2048, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES)
            .expect("reserve_additional within cap");
        assert_eq!(r3.reserved_bytes(), 3072);
        assert!(r3
            .reserve_additional(
                SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
                SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES
            )
            .is_err());
        assert_eq!(r3.reserved_bytes(), 3072);
        drop(r3);
        assert_eq!(
            GlobalMemoryBudgetReservation::current_global_reserved_bytes(),
            0
        );

        let mut oversized_cap = Vec::with_capacity(65_536);
        oversized_cap.extend_from_slice(&[42u8; 128]);
        let rb_vec = ReservedByteBuffer::try_from_vec(oversized_cap).unwrap();
        assert_eq!(rb_vec.len(), 128);
        assert_eq!(rb_vec.reserved_bytes(), rb_vec.capacity() as u64);
        assert!(rb_vec.capacity() < 4096);
        drop(rb_vec);

        let payload = vec![7u8; 150 * 1024];
        // Tight peak budget (200 KiB) must reject 128 KiB -> 150 KiB simultaneous realloc peak cleanly.
        assert!(ReservedByteBuffer::read_bounded_with_budget(
            std::io::Cursor::new(&payload),
            256 * 1024,
            200 * 1024,
        )
        .is_err());
        assert_eq!(
            GlobalMemoryBudgetReservation::current_global_reserved_bytes(),
            0
        );

        let rb_read = ReservedByteBuffer::read_bounded_with_budget(
            std::io::Cursor::new(&payload),
            256 * 1024,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )
        .unwrap();
        assert_eq!(rb_read.len(), payload.len());
        assert_eq!(rb_read.reserved_bytes(), rb_read.capacity() as u64);
        assert_eq!(rb_read.capacity(), payload.len());
        drop(rb_read);

        assert!(ReservedByteBuffer::read_bounded_with_budget(
            std::io::Cursor::new(&payload),
            100 * 1024,
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )
        .is_err());
        assert_eq!(
            GlobalMemoryBudgetReservation::current_global_reserved_bytes(),
            0
        );
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn stitch_xyz_tiles_clips_to_aoi_polygon_and_reprojects_to_epsg4326_4490_and_utm() {
        let runtime = require_runtime();
        let dir = std::env::temp_dir().join(format!(
            "insar-gis-xyz-clip-crs-{}",
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let zoom = 13u32;
        let tx = 6763u32;
        let ty = 3316u32;
        let tile_path = dir.join("tile.png");
        let rgba = vec![140u8; 256 * 256 * 4];
        fs::write(&tile_path, encode_rgba_png(256, 256, &rgba).unwrap()).unwrap();

        let origin_shift = 20037508.342789244_f64;
        let n_tiles = (1u64 << zoom) as f64;
        let tile_span = (2.0 * origin_shift) / n_tiles;
        let ul_min_x = -origin_shift + f64::from(tx) * tile_span;
        let ul_max_y = origin_shift - f64::from(ty) * tile_span;
        let px = tile_span / 256.0;
        let gt = [ul_min_x, px, 0.0, ul_max_y, 0.0, -px];
        let epsg3857_wkt = r#"PROJCS["WGS 84 / Pseudo-Mercator",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Mercator_1SP"],PARAMETER["central_meridian",0],PARAMETER["scale_factor",1],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;

        let to_lon = |mx: f64| (mx / origin_shift) * 180.0;
        let to_lat = |my: f64| {
            let rad = (my / origin_shift) * std::f64::consts::PI;
            (2.0 * rad.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees()
        };
        let cx0 = ul_min_x + tile_span * 0.25;
        let cx1 = ul_min_x + tile_span * 0.75;
        let cy0 = ul_max_y - tile_span * 0.75;
        let cy1 = ul_max_y - tile_span * 0.25;
        let rings = vec![vec![
            [to_lon(cx0), to_lat(cy0)],
            [to_lon(cx1), to_lat(cy0)],
            [to_lon(cx1), to_lat(cy1)],
            [to_lon(cx0), to_lat(cy1)],
            [to_lon(cx0), to_lat(cy0)],
        ]];
        let clip_bbox_merc = [cx0, cy0, cx1, cy1];

        let clipped_tif = dir.join("clipped.tif");
        let clip_res = stitch_xyz_tiles_to_geotiff_with_clip(
            &runtime,
            &[(tx, ty, tile_path.clone())],
            tx,
            tx,
            ty,
            ty,
            gt,
            epsg3857_wkt,
            &clipped_tif,
            "DEFLATE",
            false,
            "gtiff",
            Some(&rings),
            Some(clip_bbox_merc),
        )
        .expect("clipped GTiff stitch");
        assert_eq!(clip_res["clipped_to_aoi"], true);
        assert_eq!(clip_res["bands"], 4);
        assert!(clip_res["width"].as_i64().unwrap() < 256);

        let clipped_jpg = dir.join("clipped_jpg.tif");
        let jpg_res = stitch_xyz_tiles_to_geotiff_with_clip(
            &runtime,
            &[(tx, ty, tile_path.clone())],
            tx,
            tx,
            ty,
            ty,
            gt,
            epsg3857_wkt,
            &clipped_jpg,
            "JPEG",
            false,
            "jpg",
            Some(&rings),
            Some(clip_bbox_merc),
        )
        .expect("clipped JPEG stitch");
        assert!(dir.join("clipped_jpg.jpg").is_file());
        assert_eq!(jpg_res["jpeg_alpha_flattened"], true);

        let out_4326 = dir.join("out_4326.tif");
        let res_4326 = stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
            &runtime,
            &[(tx, ty, tile_path)],
            tx,
            tx,
            ty,
            ty,
            gt,
            epsg3857_wkt,
            &out_4326,
            "DEFLATE",
            true,
            "gtiff",
            Some(&rings),
            Some(clip_bbox_merc),
            Some("EPSG:4326"),
        )
        .expect("reproject to EPSG:4326");
        assert_eq!(res_4326["crs"], "EPSG:4326");
        assert_eq!(res_4326["bands"], 4);

        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            GlobalMemoryBudgetReservation::current_global_reserved_bytes(),
            0
        );
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn composite_xyz_tile_overlay_blends_rgba_to_png_and_jpeg() {
        let runtime = require_runtime();
        let mut base_rgba = vec![0u8; 256 * 256 * 4];
        for px in base_rgba.as_chunks_mut::<4>().0 {
            px[2] = 200;
            px[3] = 255;
        }
        let base_png = encode_rgba_png(256, 256, &base_rgba).unwrap();
        let mut ov_rgba = vec![0u8; 256 * 256 * 4];
        for y in 0..128usize {
            for x in 0..256usize {
                let off = (y * 256 + x) * 4;
                ov_rgba[off] = 255;
                ov_rgba[off + 3] = 255;
            }
        }
        let ov_png = encode_rgba_png(256, 256, &ov_rgba).unwrap();
        let blended_png =
            composite_xyz_tile_overlay_bytes(&runtime, &base_png, &ov_png, true).unwrap();
        assert!(blended_png.starts_with(b"\x89PNG"));
        let blended_jpg =
            composite_xyz_tile_overlay_bytes(&runtime, &base_png, &ov_png, false).unwrap();
        assert!(blended_jpg.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert_eq!(
            GlobalMemoryBudgetReservation::current_global_reserved_bytes(),
            0
        );
    }

    #[test]
    fn non_canonical_ipv4_and_vsi_prefixes_are_rejected_by_gdal_url_guard() {
        for bad in [
            "https://0177.0.0.1/secret.tif",
            "https://2130706433/secret.tif",
            "https://0x7f000001/secret.tif",
            "https://127.1/secret.tif",
            "https://[::127.0.0.1]/secret.tif",
            "https://[64:ff9b::169.254.169.254]/secret.tif",
            "https://[2001:2::1]/secret.tif",
            "https://[100:0:0:0:1::1]/secret.tif",
            "https://[fe80::1%25eth0]/a.tif",
            "/vsizip//vsicurl/https://example.com/a.zip/b.tif",
        ] {
            assert!(
                normalize_gdal_source_string(bad).is_err(),
                "must reject {bad}"
            );
        }
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn stitch_xyz_tiles_rejects_non_finite_inverted_and_disjoint_clip_bbox() {
        let runtime = require_runtime();
        let dir = std::env::temp_dir().join(format!(
            "insar_xyz_clip_reject_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let tx = 6763u32;
        let ty = 3356u32;
        let mut rgba = vec![0u8; 256 * 256 * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            px[0] = 64;
            px[1] = 128;
            px[2] = 192;
            px[3] = 255;
        }
        let tile_path = dir.join("tile.png");
        fs::write(&tile_path, encode_rgba_png(256, 256, &rgba).unwrap()).unwrap();
        let epsg3857_wkt = "PROJCS[\"WGS 84 / Pseudo-Mercator\",GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]],PROJECTION[\"Mercator_1SP\"],PARAMETER[\"central_meridian\",0],PARAMETER[\"scale_factor\",1],PARAMETER[\"false_easting\",0],PARAMETER[\"false_northing\",0],UNIT[\"metre\",1],AUTHORITY[\"EPSG\",\"3857\"]]";
        let origin_x = 13040000.0;
        let origin_y = 3740000.0;
        let res = 19.109257;
        let gt = [origin_x, res, 0.0, origin_y, 0.0, -res];
        let tile_specs = vec![(tx, ty, tile_path)];

        for bad_clip in [
            [f64::NAN, 3735108.0, 13044892.0, 3740000.0],
            [13044000.0, 3735108.0, 13040000.0, 3740000.0], // inverted X
            [13040000.0, 3738000.0, 13044892.0, 3738000.0], // zero height
            [13100000.0, 3735108.0, 13110000.0, 3740000.0], // wholly disjoint East
        ] {
            let out_path = dir.join("bad_clip.tif");
            let err = stitch_xyz_tiles_to_geotiff_with_clip_and_crs(
                &runtime,
                &tile_specs,
                tx,
                tx,
                ty,
                ty,
                gt,
                epsg3857_wkt,
                &out_path,
                "DEFLATE",
                true,
                "gtiff",
                None,
                Some(bad_clip),
                None,
            )
            .expect_err("invalid or disjoint clip_bbox must error");
            assert!(
                err.to_string().contains("INVALID_CLIP_BBOX")
                    || err.to_string().contains("DISJOINT_CLIP_BBOX"),
                "unexpected clip error: {err}"
            );
            assert!(
                !out_path.exists(),
                "rejected clip_bbox must not create output file"
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn raster_inspect_and_preview_driver_allowlist_includes_jp2_and_hfa() {
        let names: Vec<String> = raster_inspect_preview_driver_cstrings()
            .into_iter()
            .map(|c| c.into_string().expect("utf-8 driver name"))
            .collect();
        assert_eq!(
            names,
            vec!["GTiff", "JP2OpenJPEG", "HFA", "ENVI", "PNG", "JPEG"]
        );
    }

    #[test]
    fn percentile_stretch_bounds_handles_outliers_and_constant_bands() {
        // 98 values spanning 0..98 plus two extreme outliers (-10000, +10000).
        let mut vals: Vec<f32> = (0..98).map(|v| v as f32).collect();
        vals.push(-10_000.0);
        vals.push(10_000.0);
        vals.push(f32::NAN);
        let (lo, hi) = compute_percentile_stretch_bounds(&vals, |v| v.is_finite());
        assert!((0.0..=3.0).contains(&lo), "expected ~2% quantile, got {lo}");
        assert!(
            (94.0..=98.0).contains(&hi),
            "expected ~98% quantile, got {hi}"
        );

        // Constant raster preserves its actual physical value instead of fabricating (0.0, 1.0).
        let flat = vec![42.0_f32; 64];
        assert_eq!(
            compute_percentile_stretch_bounds(&flat, |v| v.is_finite()),
            (42.0, 42.0)
        );
        // Empty valid mask falls back safely.
        let nans = vec![f32::NAN; 16];
        assert_eq!(
            compute_percentile_stretch_bounds(&nans, |v| v.is_finite()),
            (0.0, 1.0)
        );
    }

    #[test]
    fn sidecar_helpers_detect_prj_aux_ovr_and_reject_symlink_prj() {
        let dir =
            std::env::temp_dir().join(format!("insar-gis-sidecar-helpers-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let tif = dir.join("scene.tif");
        fs::write(&tif, b"placeholder").unwrap();
        assert!(!has_sibling_sidecar(&tif, "prj", false));
        assert!(!has_sibling_sidecar(&tif, "aux.xml", true));
        assert!(read_verified_prj_sidecar(&tif).is_none());

        let prj = dir.join("scene.prj");
        let wkt = "PROJCS[\"WGS 84 / UTM zone 50N\",GEOGCS[\"WGS 84\"]]";
        fs::write(&prj, wkt).unwrap();
        assert!(has_sibling_sidecar(&tif, "prj", false));
        assert_eq!(read_verified_prj_sidecar(&tif).as_deref(), Some(wkt));

        let aux = dir.join("scene.tif.aux.xml");
        fs::write(&aux, b"<PAMDataset/>").unwrap();
        assert!(has_sibling_sidecar(&tif, "aux.xml", true));

        #[cfg(unix)]
        {
            use std::io::Read;
            use std::os::unix::fs::MetadataExt;
            use std::os::unix::io::AsRawFd;

            let ovr = dir.join("scene.tif.ovr");
            fs::write(&ovr, b"original-ovr-bytes").unwrap();
            let (mut vf, ovr_opt) = open_raster_and_optional_ovr_unix(&tif).unwrap();
            let mut ovr_file = ovr_opt.expect("regular non-symlink .ovr sidecar must be opened");
            let orig_raster_ino = vf.metadata().unwrap().ino();
            let orig_ovr_ino = ovr_file.metadata().unwrap().ino();

            // Direct preview path must remain strictly bound to /dev/fd/<fd>, never a pathname.
            assert_eq!(
                unix_fd_dataset_path(&vf).unwrap().to_str().unwrap(),
                format!("/dev/fd/{}", vf.as_raw_fd())
            );
            assert_eq!(
                unix_fd_dataset_path(&ovr_file).unwrap().to_str().unwrap(),
                format!("/dev/fd/{}", ovr_file.as_raw_fd())
            );

            // Symlinked .prj must be rejected by read_verified_prj_sidecar.
            let real_secret = dir.join("secret.txt");
            fs::write(&real_secret, wkt).unwrap();
            fs::remove_file(&prj).unwrap();
            std::os::unix::fs::symlink(&real_secret, &prj).unwrap();
            assert!(
                read_verified_prj_sidecar(&tif).is_none(),
                "symlinked .prj sidecar must be refused"
            );

            // Replacing both raster and .ovr pathnames with symlinks after open must leave
            // both already-verified handles reading strictly from their original inodes.
            let swapped_raster = dir.join("swapped.tif");
            let swapped_ovr = dir.join("swapped.ovr");
            fs::write(&swapped_raster, b"attacker-raster").unwrap();
            fs::write(&swapped_ovr, b"attacker-ovr").unwrap();
            fs::remove_file(&tif).unwrap();
            fs::remove_file(&ovr).unwrap();
            std::os::unix::fs::symlink(&swapped_raster, &tif).unwrap();
            std::os::unix::fs::symlink(&swapped_ovr, &ovr).unwrap();

            assert_eq!(vf.metadata().unwrap().ino(), orig_raster_ino);
            assert_eq!(ovr_file.metadata().unwrap().ino(), orig_ovr_ino);
            let mut raster_bytes = Vec::new();
            let mut ovr_bytes = Vec::new();
            vf.read_to_end(&mut raster_bytes).unwrap();
            ovr_file.read_to_end(&mut ovr_bytes).unwrap();
            assert_eq!(raster_bytes, b"placeholder");
            assert_eq!(ovr_bytes, b"original-ovr-bytes");

            // Symlinked raster or .ovr must be rejected on fresh open.
            assert!(open_raster_and_optional_ovr_unix(&tif).is_none());
            fs::remove_file(&tif).unwrap();
            fs::write(&tif, b"fresh-raster").unwrap();
            let (_vf2, ovr_opt2) = open_raster_and_optional_ovr_unix(&tif).unwrap();
            assert!(
                ovr_opt2.is_none(),
                "symlinked .ovr sidecar must be ignored when opening verified handles"
            );

            // Empty .ovr sidecar must be ignored on fresh open.
            fs::remove_file(&ovr).unwrap();
            fs::write(&ovr, b"").unwrap();
            let (_vf3, ovr_opt3) = open_raster_and_optional_ovr_unix(&tif).unwrap();
            assert!(
                ovr_opt3.is_none(),
                "empty .ovr sidecar must be ignored when opening verified handles"
            );
        }

        assert!(external_ovr_dimensions_compatible(
            4096, 2048, 2048, 1024, 512, 256
        ));
        assert!(external_ovr_dimensions_compatible(
            4001, 2001, 2000, 1000, 512, 256
        ));
        assert!(!external_ovr_dimensions_compatible(
            4096, 2048, 4096, 2048, 512, 256
        ));
        assert!(!external_ovr_dimensions_compatible(
            4096, 2048, 256, 128, 512, 256
        ));
        assert!(!external_ovr_dimensions_compatible(
            4096, 2048, 2048, 2048, 512, 256
        ));
        assert!(!external_ovr_dimensions_compatible(
            4096, 2048, 0, 1024, 512, 256
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn native_prj_sidecar_geotiff_preview_projects_to_wgs84() {
        let runtime = require_runtime();
        let dir = std::env::temp_dir().join(format!(
            "insar-gis-prj-sidecar-preview-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let tif_path = dir.join("utm_no_embedded_crs.tif");
        let prj_path = dir.join("utm_no_embedded_crs.prj");
        let mut tf = [500_000.0_f64, 100.0, 0.0, 3_550_000.0, 0.0, -100.0];
        let utm50n_wkt = r#"PROJCS["WGS 84 / UTM zone 50N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",117],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","32650"]]"#;
        fs::write(&prj_path, utm50n_wkt).unwrap();

        unsafe {
            configure_gdal_runtime_for_source(&runtime, false).unwrap();
            let get_driver = *runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap();
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let set_tf = *runtime
                .gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")
                .unwrap();
            let flush = *runtime
                .gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")
                .unwrap();
            let drv_name = CString::new("GTiff").unwrap();
            let drv = get_driver(drv_name.as_ptr());
            let pc = c_path(&tif_path, NativeGisErrorCode::DemInvalidRaster, "test path").unwrap();
            let ds = create(drv, pc.as_ptr(), 64, 64, 1, GDAL_FLOAT32, std::ptr::null());
            let g = GdalDatasetGuard::new(ds, close);
            set_tf(g.raw(), tf.as_mut_ptr());
            flush(g.raw());
            drop(g);
        }

        let (png, bbox) =
            render_raster_preview_png(&runtime, &tif_path, 64).expect("preview with .prj sidecar");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            (116.5..=117.5).contains(&bbox[0]) && (31.5..=32.5).contains(&bbox[3]),
            "expected UTM 50N meters reprojected to WGS84 near Hefei, got {bbox:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn native_large_geotiff_preview_uses_overview_and_stays_fast() {
        let runtime = require_runtime();
        let dir = std::env::temp_dir().join(format!(
            "insar-gis-large-preview-bench-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let tif_path = dir.join("large_10k.tif");
        let w = 10_000_i32;
        let h = 10_000_i32;
        let mut tf = [116.0, 0.0001, 0.0, 33.0, 0.0, -0.0001];
        let wkt = CString::new(
            r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4326"]]"#,
        )
        .unwrap();

        unsafe {
            configure_gdal_runtime_for_source(&runtime, false).unwrap();
            let get_driver = *runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap();
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let set_proj = *runtime
                .gdal_symbol::<GdalSetProjection>(b"GDALSetProjection\0")
                .unwrap();
            let set_tf = *runtime
                .gdal_symbol::<GdalSetGeoTransform>(b"GDALSetGeoTransform\0")
                .unwrap();
            let build_ov = *runtime
                .gdal_symbol::<GdalBuildOverviews>(b"GDALBuildOverviews\0")
                .unwrap();
            let flush = *runtime
                .gdal_symbol::<GdalFlushCache>(b"GDALFlushCache\0")
                .unwrap();
            let drv_name = CString::new("GTiff").unwrap();
            let drv = get_driver(drv_name.as_ptr());
            let tiled = CString::new("TILED=YES").unwrap();
            let sparse = CString::new("SPARSE_OK=TRUE").unwrap();
            let opts = [tiled.as_ptr(), sparse.as_ptr(), std::ptr::null()];
            let pc = c_path(&tif_path, NativeGisErrorCode::DemInvalidRaster, "test path").unwrap();
            let ds = create(drv, pc.as_ptr(), w, h, 1, GDAL_FLOAT32, opts.as_ptr());
            let g = GdalDatasetGuard::new(ds, close);
            set_proj(g.raw(), wkt.as_ptr());
            set_tf(g.raw(), tf.as_mut_ptr());
            flush(g.raw());
            drop(g);

            // Benchmark WITHOUT overviews first.
            let no_ov_started = std::time::Instant::now();
            let (png_no_ov, bbox_no_ov) =
                render_raster_preview_png(&runtime, &tif_path, 1024).expect("preview without ov");
            let no_ov_elapsed = no_ov_started.elapsed();
            assert!(png_no_ov.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!((bbox_no_ov[0] - 116.0).abs() < 1e-5);

            // Build overviews and benchmark WITH overviews.
            let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0").unwrap();
            let ds_rw = open(
                pc.as_ptr(),
                GDAL_OF_RASTER | 0x01,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            );
            let g_rw = GdalDatasetGuard::new(ds_rw, close);
            let avg = CString::new("AVERAGE").unwrap();
            let levels = [2_i32, 4, 8, 16];
            assert_eq!(
                build_ov(
                    g_rw.raw(),
                    avg.as_ptr(),
                    levels.len() as c_int,
                    levels.as_ptr(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                ),
                0
            );
            flush(g_rw.raw());
            drop(g_rw);

            let ov_started = std::time::Instant::now();
            let (png_ov, bbox_ov) =
                render_raster_preview_png(&runtime, &tif_path, 1024).expect("preview with ov");
            let ov_elapsed = ov_started.elapsed();
            assert!(png_ov.starts_with(b"\x89PNG\r\n\x1a\n"));
            assert!((bbox_ov[0] - 116.0).abs() < 1e-5);
            eprintln!(
                "W1-D large GeoTIFF preview benchmark (10k×10k): no_ov={:?}, with_ov={:?}",
                no_ov_elapsed, ov_elapsed
            );
            assert!(
                ov_elapsed.as_millis() < 200,
                "preview with overview must be < 200ms, got {:?}",
                ov_elapsed
            );
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn infer_single_band_scientific_style_covers_all_physical_domains_and_zero_hillshade() {
        // 1. Signed deformation / velocity / diff / unwrapped phase -> Crameri `roma` with
        //    zero-anchored symmetric [-M, +M], including single-sign and zero-bounded ranges.
        for (stem, desc, vmin, vmax, expected_m) in [
            ("los_velocity_2024", "", -42.5, 18.0, 42.5),
            ("los_velocity_subsidence_bowl", "", -65.0, -1.2, 65.0),
            ("los_velocity_zero_ref", "", -40.0, 0.0, 40.0),
            ("uplift_los_positive", "", 1.5, 28.0, 28.0),
            ("uplift_zero_ref", "", 0.0, 28.0, 28.0),
            ("subsidence_disp_mm", "", -12.0, 35.0, 35.0),
            ("dsm_diff_2020_2024", "", -15.0, 8.0, 15.0),
            ("dsm_diff_glacier_thinning", "", -15.0, -0.5, 15.0),
            ("dem_diff_landslide", "", -22.0, -0.8, 22.0),
            ("surface_anom", "", -3.5, 2.0, 3.5),
            ("model_resid", "", -0.8, 1.2, 1.2),
            ("unwrapped_phase_los", "", -2.5, 2.1, 2.5),
            ("unwrapped_phase_single_sign", "", -22.0, 0.0, 22.0),
        ] {
            let style = infer_single_band_scientific_style(stem, desc, false, vmin, vmax);
            assert_eq!(style.colormap_id, "roma", "{stem}");
            assert!(style.zero_anchored, "{stem} must be zero-anchored");
            assert!((style.stretch_vmin - (-expected_m)).abs() < 1e-9, "{stem}");
            assert!((style.stretch_vmax - expected_m).abs() < 1e-9, "{stem}");
        }

        // 2. Wrapped interferometric phase within [-3.2, 3.2] -> cyclic Crameri `romaO` [-pi, +pi].
        for (stem, desc) in [
            ("wrapped_phase_20240101", ""),
            ("ifg_20240101_20240113", ""),
            ("band1", "wrapped phase (rad)"),
        ] {
            let style = infer_single_band_scientific_style(stem, desc, false, -3.1, 3.1);
            assert_eq!(style.colormap_id, "romaO", "{stem}");
            assert!(!style.zero_anchored, "{stem}");
            assert!((style.stretch_vmin - (-std::f64::consts::PI)).abs() < 1e-9);
            assert!((style.stretch_vmax - std::f64::consts::PI).abs() < 1e-9);
        }

        // 3. Coherence / correlation within [0.0, 1.05] -> sequential Crameri `oslo` [0.0, 1.0].
        for (stem, desc) in [
            ("temporal_coherence", ""),
            ("avgSpatialCoh", ""),
            ("corr_map", ""),
            ("band1", "interferometric coherence"),
        ] {
            let style = infer_single_band_scientific_style(stem, desc, false, 0.05, 0.98);
            assert_eq!(style.colormap_id, "oslo", "{stem}");
            assert!(!style.zero_anchored, "{stem}");
            assert!((style.stretch_vmin - 0.0).abs() < 1e-9);
            assert!((style.stretch_vmax - 1.0).abs() < 1e-9);
        }

        // 4. DEM / Elevation -> pure Crameri hypsometric `batlowW` (single-sign) or `oleron` (topo-bathy),
        //    with ZERO MDOW hillshade.
        for stem in [
            "cop30_dem_hefei",
            "cop90_elevation",
            "SRTMGL1_hgt",
            "NASADEM_tile",
            "AW3D30_dsm",
            "FABDEM_N31E117",
            "ASTER_GDEM_v3",
            "site_dtm",
        ] {
            let land = infer_single_band_scientific_style(stem, "", false, 120.0, 2850.0);
            assert_eq!(land.colormap_id, "batlowW", "{stem} land DEM");
            assert!(!land.zero_anchored);
            assert!((land.stretch_vmin - 120.0).abs() < 1e-9);
            assert!((land.stretch_vmax - 2850.0).abs() < 1e-9);

            let topo_bathy = infer_single_band_scientific_style(stem, "", false, -250.0, 1400.0);
            assert_eq!(topo_bathy.colormap_id, "oleron", "{stem} topo-bathy DEM");
            assert!(topo_bathy.zero_anchored);
            assert!((topo_bathy.stretch_vmin - (-250.0)).abs() < 1e-9);
            assert!((topo_bathy.stretch_vmax - 1400.0).abs() < 1e-9);
        }

        // 5. Vegetation / Water / Slope & Thermal indices -> official Crameri v8.0.1 LUTs.
        let ndvi_signed = infer_single_band_scientific_style("s2_ndvi_2025", "", false, -0.2, 0.88);
        assert_eq!(ndvi_signed.colormap_id, "cork");
        assert!(ndvi_signed.zero_anchored);
        let lai_pos = infer_single_band_scientific_style("modis_lai", "", false, 0.0, 6.2);
        assert_eq!(lai_pos.colormap_id, "glasgow");
        assert!(!lai_pos.zero_anchored);

        let ndwi_signed = infer_single_band_scientific_style("s2_ndwi", "", false, -0.45, 0.62);
        assert_eq!(ndwi_signed.colormap_id, "cork_r");
        assert!(ndwi_signed.zero_anchored);
        let mndwi_pos = infer_single_band_scientific_style("mndwi_lake", "", false, 0.0, 0.75);
        assert_eq!(mndwi_pos.colormap_id, "oslo_r");
        assert!(!mndwi_pos.zero_anchored);

        for stem in [
            "terrain_slope_deg",
            "surface_roughness",
            "landsat_lst",
            "skin_temp",
        ] {
            let thermal = infer_single_band_scientific_style(stem, "", false, 5.0, 48.0);
            assert_eq!(thermal.colormap_id, "lajolla", "{stem}");
            assert!(!thermal.zero_anchored);
        }

        // 6. Default fallback + token-boundary protection (`master` != `aster`, `level` != `vel`).
        for stem in [
            "generic_scalar_grid",
            "master_backscatter",
            "sea_level_index",
        ] {
            let fallback = infer_single_band_scientific_style(stem, "", false, 10.0, 200.0);
            assert_eq!(fallback.colormap_id, "batlow", "{stem}");
            assert!(!fallback.zero_anchored);
            assert!((fallback.stretch_vmin - 10.0).abs() < 1e-9);
            assert!((fallback.stretch_vmax - 200.0).abs() < 1e-9);
        }

        // 7. Every inferred colormap ID must resolve natively inside Crameri v8.0.1 SSOT
        //    (never silently degrading to an unrelated fallback).
        let samples = [
            "roma", "romaO", "oslo", "batlowW", "oleron", "cork", "glasgow", "cork_r", "oslo_r",
            "lajolla", "batlow",
        ];
        for id in samples {
            let resolved = insar_colormap::resolve_colormap_id(Some(id), "bilbao");
            assert_eq!(resolved, id, "{id} must resolve natively in insar-colormap");
        }
    }

    #[test]
    fn render_single_band_crameri_and_gdal_palette_helpers_preserve_exact_physics() {
        // Embedded GDAL palette lookup renders exact RGBA and keeps nodata transparent.
        let palette = vec![[0, 0, 0, 0], [10, 140, 40, 255], [20, 80, 210, 200]];
        let indices = [0, 1, 2, 255, -1];
        let mut pal_rgba = vec![0u8; indices.len() * 4];
        render_palette_indices_rgba(&indices, &palette, Some(255.0), &mut pal_rgba);
        assert_eq!(&pal_rgba[0..4], &[0, 0, 0, 0]);
        assert_eq!(&pal_rgba[4..8], &[10, 140, 40, 255]);
        assert_eq!(&pal_rgba[8..12], &[20, 80, 210, 200]);
        assert_eq!(&pal_rgba[12..16], &[0, 0, 0, 0]);
        assert_eq!(&pal_rgba[16..20], &[0, 0, 0, 0]);

        // Zero-anchored `roma` pins 0.0 to exact LUT midpoint (0.5) and stays opaque (alpha=235).
        let vel_style = infer_single_band_scientific_style("los_vel", "", false, -40.0, 10.0);
        let vel_vals = [-40.0f32, 0.0, 40.0, -9999.0];
        let mut vel_rgba = vec![0u8; vel_vals.len() * 4];
        render_single_band_crameri_rgba(&vel_vals, Some(-9999.0), &vel_style, &mut vel_rgba);
        let roma_lut = insar_colormap::lut_256("roma");
        assert_eq!(
            &vel_rgba[0..3],
            &insar_colormap::sample_lut_rgb(&roma_lut, 0.0)
        );
        assert_eq!(
            &vel_rgba[4..7],
            &insar_colormap::sample_lut_rgb(&roma_lut, 0.5)
        );
        assert_eq!(vel_rgba[7], 235, "0.0 deformation pixel must remain opaque");
        assert_eq!(
            &vel_rgba[8..11],
            &insar_colormap::sample_lut_rgb(&roma_lut, 1.0)
        );
        assert_eq!(vel_rgba[15], 0, "nodata pixel must be transparent");

        // Pure Crameri DEM rendering (`batlowW`) has ZERO MDOW hillshade: identical elevation
        // pixels on a steep ramp produce exact 1D LUT RGB with zero slope/aspect darkening.
        let dem_style = infer_single_band_scientific_style("cop30_dem", "", false, 0.0, 1000.0);
        let dem_vals = [0.0f32, 500.0, 500.0, 1000.0];
        let mut dem_rgba = vec![0u8; dem_vals.len() * 4];
        render_single_band_crameri_rgba(&dem_vals, None, &dem_style, &mut dem_rgba);
        let batlow_w = insar_colormap::lut_256("batlowW");
        assert_eq!(
            &dem_rgba[4..7],
            &insar_colormap::sample_lut_rgb(&batlow_w, 0.5)
        );
        assert_eq!(
            &dem_rgba[4..8],
            &dem_rgba[8..12],
            "DEM preview must be pure hypsometric LUT with zero hillshade modulation"
        );
    }

    #[test]
    fn single_band_scale_offset_calibrates_quantized_rasters_before_domain_inference() {
        // Quantized Int16 coherence (scale=0.001, nodata=-9999) -> physical [0.0, 1.0] -> Crameri `oslo`.
        let raw_coh = [-9999.0f32, 0.0, 450.0, 920.0, 1000.0];
        let phys_coh = apply_single_band_scale_offset(&raw_coh, Some(-9999.0), 0.001, 0.0);
        assert!(
            phys_coh[0].is_nan(),
            "raw nodata must become NaN before scaling"
        );
        let (coh_lo, coh_hi) = compute_percentile_stretch_bounds(&phys_coh, |v| v.is_finite());
        let coh_style =
            infer_single_band_scientific_style("s1_coherence_i16", "", true, coh_lo, coh_hi);
        assert_eq!(coh_style.colormap_id, "oslo");
        assert!((coh_style.stretch_vmin - 0.0).abs() < 1e-6);
        assert!((coh_style.stretch_vmax - 1.0).abs() < 1e-6);

        // Quantized Int16 NDVI (scale=0.0001, nodata=-32768) -> physical [-0.2, 0.85] -> zero-anchored `cork`.
        let raw_ndvi = [-32768.0f32, -2000.0, 0.0, 4500.0, 8500.0];
        let phys_ndvi = apply_single_band_scale_offset(&raw_ndvi, Some(-32768.0), 0.0001, 0.0);
        assert!(phys_ndvi[0].is_nan());
        let (ndvi_lo, ndvi_hi) = compute_percentile_stretch_bounds(&phys_ndvi, |v| v.is_finite());
        let ndvi_style =
            infer_single_band_scientific_style("modis_ndvi_i16", "", true, ndvi_lo, ndvi_hi);
        assert_eq!(ndvi_style.colormap_id, "cork");
        assert!(ndvi_style.zero_anchored);
        assert!(ndvi_style.stretch_vmin < 0.0 && ndvi_style.stretch_vmax > 0.0);

        // Quantized UInt16 Landsat C2 L2 LST (scale=0.00341802, offset=149.0, nodata=0) -> physical Kelvin.
        let raw_lst = [0.0f32, 40000.0, 44000.0, 48000.0];
        let phys_lst = apply_single_band_scale_offset(&raw_lst, Some(0.0), 0.00341802, 149.0);
        assert!(phys_lst[0].is_nan());
        assert!((f64::from(phys_lst[1]) - (40000.0 * 0.00341802 + 149.0)).abs() < 1e-3);
        let (lst_lo, lst_hi) = compute_percentile_stretch_bounds(&phys_lst, |v| v.is_finite());
        let lst_style =
            infer_single_band_scientific_style("landsat_st_b10_lst", "", true, lst_lo, lst_hi);
        assert_eq!(lst_style.colormap_id, "lajolla");
        assert!(lst_style.stretch_vmin > 280.0 && lst_style.stretch_vmax < 320.0);
    }

    #[test]
    fn constant_rasters_preserve_physical_colorbar_bounds_and_safe_rendering() {
        // Constant DEM at 1200.0 m preserves 1200.0 instead of fabricating (0.0, 1.0).
        let raw_dem = [-9999.0_f32, 1200.0, 1200.0, 1200.0];
        let phys_dem = apply_single_band_scale_offset(&raw_dem, Some(-9999.0), 1.0, 0.0);
        let (dem_lo, dem_hi) = compute_percentile_stretch_bounds(&phys_dem, |v| v.is_finite());
        assert_eq!((dem_lo, dem_hi), (1200.0, 1200.0));
        let dem_style =
            infer_single_band_scientific_style("cop30_dem_plateau", "", false, dem_lo, dem_hi);
        assert_eq!(dem_style.colormap_id, "batlowW");
        assert!(!dem_style.zero_anchored);
        assert!((dem_style.stretch_vmin - 1200.0).abs() < 1e-9);
        assert!((dem_style.stretch_vmax - 1200.0).abs() < 1e-9);
        let mut dem_rgba = vec![0u8; phys_dem.len() * 4];
        render_single_band_crameri_rgba(&phys_dem, None, &dem_style, &mut dem_rgba);
        let batlow_w = insar_colormap::lut_256("batlowW");
        assert_eq!(&dem_rgba[0..4], &[0, 0, 0, 0]);
        assert_eq!(
            &dem_rgba[4..7],
            &insar_colormap::sample_lut_rgb(&batlow_w, 0.5)
        );
        assert_eq!(dem_rgba[7], 235);

        // Constant signed LOS velocity at -25.0 preserves symmetric [-25.0, 25.0] scale (not [-1.0, 1.0]).
        let vel_vals = [f32::NAN, -25.0, -25.0, -25.0];
        let (vel_lo, vel_hi) = compute_percentile_stretch_bounds(&vel_vals, |v| v.is_finite());
        assert_eq!((vel_lo, vel_hi), (-25.0, -25.0));
        let vel_style =
            infer_single_band_scientific_style("los_velocity_constant", "", false, vel_lo, vel_hi);
        assert_eq!(vel_style.colormap_id, "roma");
        assert!(vel_style.zero_anchored);
        assert!((vel_style.stretch_vmin - (-25.0)).abs() < 1e-9);
        assert!((vel_style.stretch_vmax - 25.0).abs() < 1e-9);
        let mut vel_rgba = vec![0u8; vel_vals.len() * 4];
        render_single_band_crameri_rgba(&vel_vals, None, &vel_style, &mut vel_rgba);
        let roma = insar_colormap::lut_256("roma");
        assert_eq!(&vel_rgba[0..4], &[0, 0, 0, 0]);
        assert_eq!(&vel_rgba[4..7], &insar_colormap::sample_lut_rgb(&roma, 0.0));
        assert_eq!(vel_rgba[7], 235);

        // All-NoData / empty samples remain safe without panic or NaN.
        let empty_vals: [f32; 4] = [f32::NAN; 4];
        let (empty_lo, empty_hi) =
            compute_percentile_stretch_bounds(&empty_vals, |v| v.is_finite());
        assert_eq!((empty_lo, empty_hi), (0.0, 1.0));
        let empty_style =
            infer_single_band_scientific_style("cop30_dem_empty", "", false, empty_lo, empty_hi);
        assert!(empty_style.stretch_vmin.is_finite() && empty_style.stretch_vmax.is_finite());
        let mut empty_rgba = vec![0u8; empty_vals.len() * 4];
        render_single_band_crameri_rgba(&empty_vals, None, &empty_style, &mut empty_rgba);
        assert!(empty_rgba.iter().all(|&b| b == 0));
    }

    #[test]
    fn staged_gdal_flush_close_sync_rejects_cpl_failures_and_aborts_before_publish() {
        let dir = std::env::temp_dir().join(format!(
            "eostage_gdal_close_check_{}_{}",
            std::process::id(),
            STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let staged_file = dir.join("staged.tif");
        fs::write(&staged_file, b"synthetic-staged-payload").unwrap();

        // 1. Non-zero flush CPLErr rejects AND still invokes close so handles cannot leak.
        let mut closed_on_flush_err = false;
        let err = flush_close_and_sync_staged_dataset_with(
            || {},
            || CPL_CE_FAILURE,
            || {
                closed_on_flush_err = true;
                0
            },
            || (CPL_CE_FAILURE, "No space left on device".to_owned()),
            Some(&staged_file),
            "mosaic_work.tif",
        )
        .expect_err("flush CPLErr must abort before publish");
        assert!(
            closed_on_flush_err,
            "close must still run after flush error"
        );
        assert_eq!(err.code(), NativeGisErrorCode::DemReprojectionFailed);
        assert!(err.to_string().contains("flush"));
        assert!(err.to_string().contains("No space left on device"));

        // 2. Non-zero close CPLErr (e.g., TIFF IFD write failure on ENOSPC) aborts before publish.
        let err = flush_close_and_sync_staged_dataset_with(
            || {},
            || 0,
            || CPL_CE_FAILURE,
            || (0, String::new()),
            Some(&staged_file),
            "mosaic_work.tif",
        )
        .expect_err("close CPLErr must abort before publish");
        assert_eq!(err.code(), NativeGisErrorCode::DemReprojectionFailed);
        assert!(err.to_string().contains("close"));

        // 3. Void-return GDALClose that sets CPLGetLastErrorType >= CE_Failure aborts before publish.
        let mut step = 0usize;
        let err = flush_close_and_sync_staged_dataset_with(
            || {},
            || 0,
            || 0,
            || {
                step += 1;
                if step == 1 {
                    (0, String::new())
                } else {
                    (CPL_CE_FAILURE, "TIFFWriteDirectorySec failed".to_owned())
                }
            },
            Some(&staged_file),
            "mosaic_cog.tif",
        )
        .expect_err("CPLGetLastErrorType >= CE_Failure on close must abort");
        assert!(err.to_string().contains("TIFFWriteDirectorySec failed"));

        // 4. Missing staged file on fsync aborts before publish.
        let missing_path = dir.join("missing.tif");
        let err = flush_close_and_sync_staged_dataset_with(
            || {},
            || 0,
            || 0,
            || (0, String::new()),
            Some(&missing_path),
            "mosaic_work.tif",
        )
        .expect_err("missing staged file must fail sync_all");
        assert_eq!(err.code(), NativeGisErrorCode::DemReprojectionFailed);

        // 5. Healthy flush + close + existing staged file succeeds and syncs cleanly.
        flush_close_and_sync_staged_dataset_with(
            || {},
            || 0,
            || 0,
            || (0, String::new()),
            Some(&staged_file),
            "mosaic_work.tif",
        )
        .expect("healthy flush/close/sync must succeed");

        let _ = fs::remove_dir_all(&dir);
    }
}
