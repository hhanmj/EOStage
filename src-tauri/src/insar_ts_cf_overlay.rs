//! Pure-Rust workspace CF-1.8 `.nc` cube discovery and EPSG:3857 Crameri map
//! overlay rendering backed by `insar_download::cf_grid_reader`,
//! `insar_colormap`, and `insar_gis`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use insar_colormap::{
    estimate_robust_insar_bounds, is_zero_anchored, lut_256, resolve_colormap_id, sample_lut_rgb,
    BoundsKind, ZeroAnchoredStretch, DEFAULT_COHERENCE_COLORMAP, DEFAULT_DEFORMATION_COLORMAP,
    DEFAULT_SCALAR_COLORMAP,
};
use insar_download::cf_grid_reader::{
    open_cf_grid_from_workspace_bound_with_deadline, CfGridAxisMeta, CfGridCube, CfGridMetadata,
    CfGridOverlayLayerKind, Deadline, QueryBudget,
};
use insar_gis::{
    encode_rgba_png_bytes, lonlat_to_epsg3857, EPSG3857_MAX_LAT, EPSG3857_ORIGIN_SHIFT,
};
use serde::{Deserialize, Serialize};

use crate::insar_ts_cf_grid::{
    compute_bounds_wgs84_checked, ensure_compatible_los_sign, map_cf_err, native_to_wgs84,
    normalize_look_direction, normalize_los_sign, normalize_orbit_direction,
    validate_cross_system_reference_coords, validate_crs_semantic_consistency,
    CachedCfCrsProjector,
};
use crate::insar_ts_engine::{
    normalize_zero, scrub_host_paths, validate_cf_grid_rel_path, TsEngineError,
};

const MAX_SCAN_DEPTH: usize = 4;
const DEFAULT_SCAN_DEPTH: usize = 3;
const MAX_SCAN_DIR_ENTRIES: usize = 2_000;
const MAX_DISCOVERED_CUBES: usize = 64;
const SCAN_DEADLINE: Duration = Duration::from_secs(5);

const MIN_OVERLAY_DIM: usize = 64;
const MAX_OVERLAY_DIM: usize = 1_024;
const DEFAULT_OVERLAY_DIM: usize = 512;
const MAX_OVERLAY_PIXELS: usize = 1_048_576;
const COLORBAR_STOP_COUNT: usize = 65;

/// Authorized workspace root carrying the Unix `(dev, ino)` captured directly
/// at authorization time so downstream readers never re-stat a pathname.
#[derive(Debug, Clone)]
pub struct AuthorizedWorkspaceRoot {
    pub path: PathBuf,
    #[cfg(unix)]
    pub unix_identity: Option<(u64, u64)>,
}

impl AuthorizedWorkspaceRoot {
    pub fn expected_unix_identity(&self) -> Option<(u64, u64)> {
        #[cfg(unix)]
        {
            self.unix_identity
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    #[cfg(test)]
    pub(crate) fn from_path_for_test(path: PathBuf) -> Self {
        #[cfg(unix)]
        let unix_identity = {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(&path)
                .ok()
                .map(|m| (m.dev(), m.ino()))
        };
        Self {
            path,
            #[cfg(unix)]
            unix_identity,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListCfGridsRequest {
    #[serde(default)]
    pub max_depth: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CfGridAvailableLayers {
    pub velocity: bool,
    pub velocity_var: Option<String>,
    pub cum_disp: bool,
    pub temp_coh: bool,
    pub dem_height: bool,
    pub valid_mask: bool,
    pub velocity_std: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CfGridRenderableLayers {
    pub velocity: bool,
    pub cum_disp: bool,
    pub temp_coh: bool,
    pub dem_height: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CfGridDiscoveryEntry {
    pub rel_path: String,
    pub display_name: String,
    pub file_size_bytes: u64,
    pub grid_shape: [usize; 2],
    pub n_epochs: usize,
    pub crs_epsg: Option<i64>,
    pub crs_is_geographic: bool,
    pub bounds_wgs84: Option<[f64; 4]>,
    pub available_layers: CfGridAvailableLayers,
    pub renderable_layers: CfGridRenderableLayers,
    pub dates: Vec<String>,
    pub reference_date: String,
    pub orbit_direction: String,
    pub look_direction: String,
    pub wavelength_m: f64,
    pub los_sign: String,
    pub reference_row: Option<i64>,
    pub reference_col: Option<i64>,
    pub reference_lat: Option<f64>,
    pub reference_lon: Option<f64>,
    pub compatible: bool,
    pub warning_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ListCfGridsResponse {
    pub entries: Vec<CfGridDiscoveryEntry>,
    pub truncated: bool,
    pub scanned_entries: usize,
    pub rejected_count: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CfGridRenderLayer {
    Velocity,
    CumDisp,
    TempCoh,
    DemHeight,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderCfGridOverlayRequest {
    pub cf_grid_rel_path: String,
    pub layer: CfGridRenderLayer,
    #[serde(default)]
    pub epoch_date: Option<String>,
    #[serde(default)]
    pub min_coherence: Option<f64>,
    #[serde(default)]
    pub use_valid_mask: Option<bool>,
    #[serde(default)]
    pub vabs_override: Option<f64>,
    #[serde(default)]
    pub max_dim: Option<usize>,
    #[serde(default)]
    pub colormap_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ColorbarStop {
    pub position: f64,
    pub value: f64,
    pub hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RenderCfGridOverlayResponse {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    pub bounds_wgs84: [f64; 4],
    pub corners_wgs84: [[f64; 2]; 4],
    pub layer_used: CfGridRenderLayer,
    pub source_var: String,
    pub epoch_date: Option<String>,
    pub units_display: String,
    pub colormap_id: String,
    pub zero_anchored: bool,
    pub vmin: f64,
    pub vmax: f64,
    pub p95_abs: Option<f64>,
    pub valid_pixels: usize,
    pub total_pixels: usize,
    pub coherence_filter_applied: Option<f64>,
    pub valid_mask_applied: bool,
    pub crs_epsg: Option<i64>,
    pub los_sign: String,
    pub reference_date: String,
    pub reference_lat: Option<f64>,
    pub reference_lon: Option<f64>,
    pub dates: Vec<String>,
    pub colorbar_stops: Vec<ColorbarStop>,
    pub palette_hex: Vec<String>,
}

fn evaluate_renderable_layers(
    meta: &CfGridMetadata,
    crs_and_bounds_ok: bool,
    sign_ok: bool,
) -> CfGridRenderableLayers {
    if !crs_and_bounds_ok {
        return CfGridRenderableLayers {
            velocity: false,
            cum_disp: false,
            temp_coh: false,
            dem_height: false,
        };
    }
    CfGridRenderableLayers {
        velocity: sign_ok && meta.layers.velocity,
        cum_disp: sign_ok && meta.axes.n_time > 0,
        temp_coh: meta.layers.temp_coh,
        dem_height: meta.layers.dem_height,
    }
}

fn should_skip_dir_name(name: &str) -> bool {
    name.is_empty()
        || name.starts_with('.')
        || name == "node_modules"
        || name == "__pycache__"
        || name == "target"
}

fn sanitize_display_name(rel_path: &str) -> String {
    let stem = Path::new(rel_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("cf_grid");
    let cleaned = scrub_host_paths(stem);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "cf_grid".to_owned()
    } else {
        trimmed.chars().take(128).collect()
    }
}

fn normalize_epoch_yyyymmdd(raw: &str) -> Result<String, TsEngineError> {
    let trimmed = raw.trim();
    let digits = if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        trimmed.to_owned()
    } else if trimmed.len() == 10 {
        let bytes = trimmed.as_bytes();
        if bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[..4].iter().all(|b| b.is_ascii_digit())
            && bytes[5..7].iter().all(|b| b.is_ascii_digit())
            && bytes[8..10].iter().all(|b| b.is_ascii_digit())
        {
            format!("{}{}{}", &trimmed[..4], &trimmed[5..7], &trimmed[8..10])
        } else {
            return Err(TsEngineError::new(
                "INVALID_EPOCH_DATE",
                "epoch_date must use YYYYMMDD or YYYY-MM-DD format",
            ));
        }
    } else {
        return Err(TsEngineError::new(
            "INVALID_EPOCH_DATE",
            "epoch_date must use YYYYMMDD or YYYY-MM-DD format",
        ));
    };
    let year: i32 = digits[..4]
        .parse()
        .map_err(|_| TsEngineError::new("INVALID_EPOCH_DATE", "epoch_date year is invalid"))?;
    let month: u32 = digits[4..6]
        .parse()
        .map_err(|_| TsEngineError::new("INVALID_EPOCH_DATE", "epoch_date month is invalid"))?;
    let day: u32 = digits[6..8]
        .parse()
        .map_err(|_| TsEngineError::new("INVALID_EPOCH_DATE", "epoch_date day is invalid"))?;
    if !(1900..=2100).contains(&year) || chrono::NaiveDate::from_ymd_opt(year, month, day).is_none()
    {
        return Err(TsEngineError::new(
            "INVALID_EPOCH_DATE",
            "epoch_date is not a valid calendar date",
        ));
    }
    Ok(digits)
}

fn validate_colormap_override(
    raw: Option<&str>,
    default_id: &str,
) -> Result<String, TsEngineError> {
    let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(default_id.to_owned());
    };
    let probe_a = resolve_colormap_id(Some(candidate), "roma");
    let probe_b = resolve_colormap_id(Some(candidate), "batlow");
    if probe_a != probe_b {
        return Err(TsEngineError::new(
            "INVALID_COLORMAP",
            "colormap_override is not a recognized scientific colormap identifier",
        ));
    }
    Ok(probe_a)
}

fn epsg3857_to_wgs84(mx: f64, my: f64) -> Option<(f64, f64)> {
    if !mx.is_finite() || !my.is_finite() {
        return None;
    }
    let lon = (mx / EPSG3857_ORIGIN_SHIFT) * 180.0;
    let lat_rad = 2.0 * (my / EPSG3857_ORIGIN_SHIFT * PI).exp().atan() - PI * 0.5;
    let lat = lat_rad.to_degrees();
    if lon.is_finite() && lat.is_finite() {
        Some((lon, lat))
    } else {
        None
    }
}

fn rgb_to_hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn resolve_reference_lat_lon(
    cube: &CfGridCube,
    axes: &CfGridAxisMeta,
) -> (Option<i64>, Option<i64>, Option<f64>, Option<f64>) {
    let root = &cube.metadata().root;
    let ref_rc = cube.resolve_ref_row_col();
    let (lat, lon) = match ref_rc {
        Some((ry, rx))
            if ry >= 0 && rx >= 0 && (ry as usize) < axes.n_rows && (rx as usize) < axes.n_cols =>
        {
            match native_to_wgs84(
                axes,
                axes.x_centers[rx as usize],
                axes.y_centers[ry as usize],
            ) {
                Ok((la, lo)) if la.is_finite() && lo.is_finite() => (Some(la), Some(lo)),
                _ => (
                    root.reference_lat.filter(|v| v.is_finite()),
                    root.reference_lon.filter(|v| v.is_finite()),
                ),
            }
        }
        _ => (
            root.reference_lat.filter(|v| v.is_finite()),
            root.reference_lon.filter(|v| v.is_finite()),
        ),
    };
    (ref_rc.map(|(r, _)| r), ref_rc.map(|(_, c)| c), lat, lon)
}

fn finite_zero(v: f64, fallback: f64) -> f64 {
    if v.is_finite() {
        normalize_zero(v)
    } else {
        normalize_zero(fallback)
    }
}

fn percentile_abs_sorted(abs_vals: &mut [f64], pct: f64) -> Option<f64> {
    if abs_vals.is_empty() {
        return None;
    }
    abs_vals.sort_by(f64::total_cmp);
    let val = insar_colormap::percentile_sorted(abs_vals, pct);
    val.is_finite().then_some(normalize_zero(val))
}

fn is_nc_filename(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("nc"))
}

type NcScanResult = (Vec<(String, u64)>, usize, bool);

/// Root-anchored no-follow Unix BFS yielding `(rel_posix_path, file_size_bytes)`
/// strictly using `openat(..., O_NOFOLLOW | O_DIRECTORY | O_CLOEXEC)` + `fdopendir`.
#[cfg(unix)]
fn collect_nc_files_bounded(
    ws: &AuthorizedWorkspaceRoot,
    max_depth: usize,
    deadline: &Deadline,
) -> Result<NcScanResult, TsEngineError> {
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;

    struct DirGuard(*mut libc::DIR);
    impl Drop for DirGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    libc::closedir(self.0);
                }
            }
        }
    }

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            if self.0 >= 0 {
                unsafe {
                    libc::close(self.0);
                }
            }
        }
    }

    fn fstat_dev_ino(fd: libc::c_int) -> Option<(u64, u64, bool)> {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut st) } != 0 {
            return None;
        }
        let is_dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
        #[allow(clippy::unnecessary_cast)]
        Some((st.st_dev as u64, st.st_ino as u64, is_dir))
    }

    let root_cstr = CString::new(ws.path.as_os_str().as_bytes()).map_err(|_| {
        TsEngineError::new("INV-BOUNDS-007", "workspace root contains invalid NUL byte")
    })?;
    let root_fd = unsafe {
        libc::open(
            root_cstr.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(TsEngineError::new(
            "CF_GRID_SCAN_FAILED",
            "failed to open authorized workspace directory without following symlinks",
        ));
    }
    let root_guard = FdGuard(root_fd);
    let Some((root_dev, root_ino, root_is_dir)) = fstat_dev_ino(root_guard.0) else {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "failed to inspect authorized workspace directory identity",
        ));
    };
    if !root_is_dir {
        return Err(TsEngineError::new(
            "INV-BOUNDS-007",
            "authorized workspace root is not a directory",
        ));
    }
    if let Some((exp_dev, exp_ino)) = ws.unix_identity {
        if (root_dev, root_ino) != (exp_dev, exp_ino) {
            return Err(TsEngineError::new(
                "INV-BOUNDS-007",
                "workspace root identity changed after authorization",
            ));
        }
    }

    // Queue holds (relative_path_segments, depth). Each directory is reopened
    // strictly from `root_guard.0` using component-by-component `openat`.
    let mut visited_dirs: HashSet<(u64, u64)> = HashSet::new();
    visited_dirs.insert((root_dev, root_ino));
    let mut queue: VecDeque<(Vec<String>, usize)> = VecDeque::new();
    queue.push_back((Vec::new(), 0));

    let mut found: Vec<(String, u64)> = Vec::new();
    let mut scanned_entries = 0usize;
    let mut truncated = false;

    while let Some((rel_segs, depth)) = queue.pop_front() {
        if deadline.check().is_err()
            || scanned_entries >= MAX_SCAN_DIR_ENTRIES
            || found.len() >= MAX_DISCOVERED_CUBES
        {
            truncated = true;
            break;
        }

        // Descend from the verified root fd via `openat(..., O_NOFOLLOW)`.
        let fd_to_transfer: FdGuard = if rel_segs.is_empty() {
            let dup = unsafe { libc::fcntl(root_guard.0, libc::F_DUPFD_CLOEXEC, 0) };
            if dup < 0 {
                truncated = true;
                break;
            }
            FdGuard(dup)
        } else {
            let mut cur_fd = unsafe { libc::fcntl(root_guard.0, libc::F_DUPFD_CLOEXEC, 0) };
            if cur_fd < 0 {
                truncated = true;
                break;
            }
            let mut failed = false;
            for seg in &rel_segs {
                let Ok(seg_cstr) = CString::new(seg.as_bytes()) else {
                    failed = true;
                    break;
                };
                let next_fd = unsafe {
                    libc::openat(
                        cur_fd,
                        seg_cstr.as_ptr(),
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                };
                unsafe {
                    libc::close(cur_fd);
                }
                if next_fd < 0 {
                    // Symlink (ELOOP), race, or permission error: skip safely.
                    failed = true;
                    cur_fd = -1;
                    break;
                }
                cur_fd = next_fd;
            }
            if failed || cur_fd < 0 {
                continue;
            }
            let Some((dev, ino, is_dir)) = fstat_dev_ino(cur_fd) else {
                unsafe {
                    libc::close(cur_fd);
                }
                continue;
            };
            if !is_dir || !visited_dirs.insert((dev, ino)) {
                unsafe {
                    libc::close(cur_fd);
                }
                continue;
            }
            FdGuard(cur_fd)
        };
        let raw_fd = fd_to_transfer.0;
        let dir_ptr = unsafe { libc::fdopendir(raw_fd) };
        if dir_ptr.is_null() {
            // `fd_to_transfer` drops here and closes `raw_fd`.
            drop(fd_to_transfer);
            continue;
        }
        // `closedir` now owns `raw_fd`; prevent double-close.
        std::mem::forget(fd_to_transfer);
        let dir_guard = DirGuard(dir_ptr);

        // Also grab a dirfd for `fstatat(..., AT_SYMLINK_NOFOLLOW)` on entries.
        let stat_dir_fd = unsafe { libc::dirfd(dir_guard.0) };
        let mut child_dirs: Vec<String> = Vec::new();
        let mut child_files: Vec<(String, u64)> = Vec::new();

        loop {
            if deadline.check().is_err() || scanned_entries >= MAX_SCAN_DIR_ENTRIES {
                truncated = true;
                break;
            }
            let ent = unsafe { libc::readdir(dir_guard.0) };
            if ent.is_null() {
                break;
            }
            let name_bytes = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()).to_bytes() };
            if name_bytes == b"." || name_bytes == b".." {
                continue;
            }
            scanned_entries += 1;
            let Ok(name_str) = std::str::from_utf8(name_bytes) else {
                continue;
            };
            let Ok(name_cstr) = CString::new(name_bytes) else {
                continue;
            };
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            if unsafe {
                libc::fstatat(
                    stat_dir_fd,
                    name_cstr.as_ptr(),
                    &mut st,
                    libc::AT_SYMLINK_NOFOLLOW,
                )
            } != 0
            {
                continue;
            }
            let ftype = st.st_mode & libc::S_IFMT;
            if ftype == libc::S_IFLNK {
                continue;
            }
            if ftype == libc::S_IFDIR {
                if depth < max_depth && !should_skip_dir_name(name_str) {
                    child_dirs.push(name_str.to_owned());
                }
            } else if ftype == libc::S_IFREG && is_nc_filename(name_str) {
                child_files.push((name_str.to_owned(), st.st_size.max(0) as u64));
            }
        }
        child_dirs.sort();
        child_files.sort_by(|a, b| a.0.cmp(&b.0));

        for (file_name, size) in child_files {
            if found.len() >= MAX_DISCOVERED_CUBES {
                truncated = true;
                break;
            }
            let mut path_segs = rel_segs.clone();
            path_segs.push(file_name);
            found.push((path_segs.join("/"), size));
        }
        for dir_name in child_dirs {
            let mut next_segs = rel_segs.clone();
            next_segs.push(dir_name);
            queue.push_back((next_segs, depth + 1));
        }
    }

    Ok((found, scanned_entries, truncated))
}

/// Windows directory traversal uses path-based `std::fs::read_dir` after
/// pre-checks (`FILE_ATTRIBUTE_REPARSE_POINT`, canonical workspace-root prefix
/// verification, and a visited canonical-directory `HashSet`). This is weaker
/// than Unix `openat(O_NOFOLLOW | O_DIRECTORY)` handle-anchored enumeration
/// under a concurrently mutating filesystem. Actual `.nc` file-open security is
/// enforced independently by `open_cf_grid_from_workspace_bound_with_deadline`
/// (`FILE_SHARE_READ | FILE_FLAG_OPEN_REPARSE_POINT` plus pre/post `file_status`).
#[cfg(not(unix))]
fn collect_nc_files_bounded(
    ws: &AuthorizedWorkspaceRoot,
    max_depth: usize,
    deadline: &Deadline,
) -> Result<NcScanResult, TsEngineError> {
    use std::fs;
    #[cfg(windows)]
    fn is_reparse_point(meta: &fs::Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    fn is_reparse_point(meta: &fs::Metadata) -> bool {
        meta.file_type().is_symlink()
    }

    // Win32 `std::fs::read_dir` has no POSIX `fdopendir` equivalent; enforce
    // reparse-point rejection, canonical prefix confinement, and cycle tracking.
    // File opens remain guarded by `open_cf_grid_from_workspace_bound_with_deadline`.
    let canonical_root = fs::canonicalize(&ws.path).map_err(|_| {
        TsEngineError::new(
            "CF_GRID_SCAN_FAILED",
            "failed to canonicalize authorized workspace directory",
        )
    })?;
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    visited_dirs.insert(canonical_root.clone());
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((PathBuf::new(), 0));
    let mut found: Vec<(String, u64)> = Vec::new();
    let mut scanned_entries = 0usize;
    let mut truncated = false;

    while let Some((rel_dir, depth)) = queue.pop_front() {
        if deadline.check().is_err()
            || scanned_entries >= MAX_SCAN_DIR_ENTRIES
            || found.len() >= MAX_DISCOVERED_CUBES
        {
            truncated = true;
            break;
        }
        let abs_dir = if rel_dir.as_os_str().is_empty() {
            ws.path.clone()
        } else {
            ws.path.join(&rel_dir)
        };
        if let Ok(meta) = fs::symlink_metadata(&abs_dir) {
            if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_dir() {
                continue;
            }
        } else {
            continue;
        }
        if !rel_dir.as_os_str().is_empty() {
            let Ok(canon_dir) = fs::canonicalize(&abs_dir) else {
                continue;
            };
            if !canon_dir.starts_with(&canonical_root) || !visited_dirs.insert(canon_dir) {
                continue;
            }
        }
        let read_dir = match fs::read_dir(&abs_dir) {
            Ok(rd) => rd,
            Err(_) if rel_dir.as_os_str().is_empty() => {
                return Err(TsEngineError::new(
                    "CF_GRID_SCAN_FAILED",
                    "failed to read authorized workspace directory",
                ));
            }
            Err(_) => continue,
        };
        let mut child_dirs: Vec<String> = Vec::new();
        let mut child_files: Vec<(String, u64)> = Vec::new();
        for item_res in read_dir {
            if deadline.check().is_err() || scanned_entries >= MAX_SCAN_DIR_ENTRIES {
                truncated = true;
                break;
            }
            scanned_entries += 1;
            let Ok(dir_entry) = item_res else { continue };
            let Ok(meta) = fs::symlink_metadata(dir_entry.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                continue;
            }
            let file_name = dir_entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if meta.is_dir() {
                if depth < max_depth && !should_skip_dir_name(name_str) {
                    child_dirs.push(name_str.to_owned());
                }
            } else if meta.is_file() && is_nc_filename(name_str) {
                child_files.push((name_str.to_owned(), meta.len()));
            }
        }
        child_dirs.sort();
        child_files.sort_by(|a, b| a.0.cmp(&b.0));
        for (name, size) in child_files {
            if found.len() >= MAX_DISCOVERED_CUBES {
                truncated = true;
                break;
            }
            let rel_posix = rel_dir
                .join(&name)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            found.push((rel_posix, size));
        }
        for name in child_dirs {
            queue.push_back((rel_dir.join(&name), depth + 1));
        }
    }
    Ok((found, scanned_entries, truncated))
}

/// Discovers validated `insarcube-cf18-1.0` `.nc` data cubes inside an
/// authorized workspace root using a bounded root-anchored no-follow BFS.
pub fn list_cf_grids_in_workspace(
    workspace_root: &AuthorizedWorkspaceRoot,
    request: &ListCfGridsRequest,
) -> Result<ListCfGridsResponse, TsEngineError> {
    let max_depth = request
        .max_depth
        .unwrap_or(DEFAULT_SCAN_DEPTH)
        .clamp(1, MAX_SCAN_DEPTH);
    let scan_deadline = Deadline::from_duration(SCAN_DEADLINE).map_err(map_cf_err)?;
    let (candidates, scanned_entries, mut truncated) =
        collect_nc_files_bounded(workspace_root, max_depth, &scan_deadline)?;

    let expected_identity = workspace_root.expected_unix_identity();
    let mut entries: Vec<CfGridDiscoveryEntry> = Vec::new();
    let mut rejected_count = 0usize;

    for (rel_posix, file_size_bytes) in candidates {
        if scan_deadline.check().is_err() || entries.len() >= MAX_DISCOVERED_CUBES {
            truncated = true;
            break;
        }
        if validate_cf_grid_rel_path(&workspace_root.path, &rel_posix).is_err() {
            rejected_count += 1;
            continue;
        }
        let cube = match open_cf_grid_from_workspace_bound_with_deadline(
            &workspace_root.path,
            &rel_posix,
            expected_identity,
            &scan_deadline,
        ) {
            Ok(c) => c,
            Err(err) => {
                if err.code == "CF_GRID_TIMEOUT" || scan_deadline.check().is_err() {
                    truncated = true;
                    break;
                }
                rejected_count += 1;
                continue;
            }
        };
        let meta = cube.metadata();
        let axes = &meta.axes;
        let root = &meta.root;

        let mut warning_code: Option<String> = None;
        let mut crs_and_bounds_ok = true;
        let mut sign_ok = true;

        if let Err(err) = validate_crs_semantic_consistency(axes) {
            crs_and_bounds_ok = false;
            warning_code = Some(err.code);
        } else if let Err(err) = validate_cross_system_reference_coords(root, axes) {
            crs_and_bounds_ok = false;
            warning_code = Some(err.code);
        } else if !root.wavelength_m.is_finite() || root.wavelength_m <= 0.0 {
            crs_and_bounds_ok = false;
            warning_code = Some("CF_GRID_INVALID_METADATA".to_owned());
        }

        let bounds_wgs84 = if crs_and_bounds_ok {
            match compute_bounds_wgs84_checked(axes) {
                Ok(b) => {
                    if b[1] < -EPSG3857_MAX_LAT || b[3] > EPSG3857_MAX_LAT {
                        crs_and_bounds_ok = false;
                        warning_code = Some("CF_GRID_OUT_OF_MERCATOR_RANGE".to_owned());
                    }
                    Some(b)
                }
                Err(err) => {
                    crs_and_bounds_ok = false;
                    warning_code = Some(err.code);
                    None
                }
            }
        } else {
            None
        };

        if let Err(err) = ensure_compatible_los_sign(&root.los_sign) {
            sign_ok = false;
            if warning_code.is_none() {
                warning_code = Some(err.code);
            }
        }

        let renderable_layers = evaluate_renderable_layers(meta, crs_and_bounds_ok, sign_ok);
        let compatible = crs_and_bounds_ok && sign_ok;

        let (ref_row, ref_col, ref_lat, ref_lon) = if crs_and_bounds_ok {
            resolve_reference_lat_lon(&cube, axes)
        } else {
            (None, None, None, None)
        };

        let display_name = sanitize_display_name(&rel_posix);
        entries.push(CfGridDiscoveryEntry {
            rel_path: rel_posix,
            display_name,
            file_size_bytes,
            grid_shape: [axes.n_rows, axes.n_cols],
            n_epochs: axes.n_time,
            crs_epsg: axes.crs.epsg_code,
            crs_is_geographic: axes.crs.is_geographic,
            bounds_wgs84,
            available_layers: CfGridAvailableLayers {
                velocity: meta.layers.velocity,
                velocity_var: meta.layers.velocity_var.clone(),
                cum_disp: axes.n_time > 0,
                temp_coh: meta.layers.temp_coh,
                dem_height: meta.layers.dem_height,
                valid_mask: meta.layers.valid_mask,
                velocity_std: meta.layers.velocity_std,
            },
            renderable_layers,
            dates: axes.dates_yyyymmdd.clone(),
            reference_date: root.reference_date_yyyymmdd.clone(),
            orbit_direction: normalize_orbit_direction(&root.orbit_direction),
            look_direction: normalize_look_direction(&root.look_direction),
            wavelength_m: finite_zero(root.wavelength_m, 0.0),
            los_sign: normalize_los_sign(&root.los_sign),
            reference_row: ref_row,
            reference_col: ref_col,
            reference_lat: ref_lat,
            reference_lon: ref_lon,
            compatible,
            warning_code,
        });
    }

    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    if scan_deadline.check().is_err() {
        truncated = true;
    }
    Ok(ListCfGridsResponse {
        entries,
        truncated,
        scanned_entries,
        rejected_count,
    })
}

fn validate_render_bounds_and_dimensions(
    axes: &CfGridAxisMeta,
    max_dim: usize,
) -> Result<([f64; 4], [f64; 4], u32, u32), TsEngineError> {
    let bounds = compute_bounds_wgs84_checked(axes)?;
    let [west, south, east, north] = bounds;
    if !(bounds.iter().all(|v| v.is_finite()) && west < east && south < north) {
        return Err(TsEngineError::new(
            "CF_GRID_INVALID_BOUNDS",
            "cube WGS84 bounds are invalid or degenerate",
        ));
    }
    if south < -EPSG3857_MAX_LAT || north > EPSG3857_MAX_LAT {
        return Err(TsEngineError::new(
            "CF_GRID_OUT_OF_MERCATOR_RANGE",
            "cube latitude range exceeds Web Mercator (EPSG:3857) projection domain",
        ));
    }
    let sw = lonlat_to_epsg3857(west, south);
    let ne = lonlat_to_epsg3857(east, north);
    let mx_min = sw[0];
    let my_min = sw[1];
    let mx_max = ne[0];
    let my_max = ne[1];
    let mx_span = mx_max - mx_min;
    let my_span = my_max - my_min;
    if ![mx_min, my_min, mx_max, my_max, mx_span, my_span]
        .iter()
        .all(|v| v.is_finite())
        || mx_span <= 0.0
        || my_span <= 0.0
    {
        return Err(TsEngineError::new(
            "CF_GRID_OUT_OF_MERCATOR_RANGE",
            "cube Web Mercator extent is invalid or degenerate",
        ));
    }

    let (width, height) = if mx_span >= my_span {
        let w = max_dim as u32;
        let h = ((max_dim as f64) * (my_span / mx_span))
            .round()
            .clamp(1.0, max_dim as f64) as u32;
        (w, h)
    } else {
        let h = max_dim as u32;
        let w = ((max_dim as f64) * (mx_span / my_span))
            .round()
            .clamp(1.0, max_dim as f64) as u32;
        (w, h)
    };
    let pixel_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| {
            TsEngineError::new("CF_GRID_BUDGET_EXCEEDED", "overlay dimensions overflow")
        })?;
    if pixel_count == 0 || pixel_count > MAX_OVERLAY_PIXELS {
        return Err(TsEngineError::new(
            "CF_GRID_BUDGET_EXCEEDED",
            "overlay pixel count exceeds safety cap",
        ));
    }

    Ok((bounds, [mx_min, my_min, mx_max, my_max], width, height))
}

/// Renders a validated CF-1.8 `.nc` cube layer into an EPSG:3857-warped RGBA
/// PNG data URL colored with Crameri v8.0.1 SSOT colormaps.
pub fn render_cf_grid_overlay_in_workspace(
    workspace_root: &AuthorizedWorkspaceRoot,
    request: &RenderCfGridOverlayRequest,
) -> Result<RenderCfGridOverlayResponse, TsEngineError> {
    if let Some(min_coh) = request.min_coherence {
        if !min_coh.is_finite() || !(0.0..=1.0).contains(&min_coh) {
            return Err(TsEngineError::new(
                "INVALID_FILTER_PARAM",
                "min_coherence must be a finite value within [0.0, 1.0]",
            ));
        }
    }
    if let Some(vabs) = request.vabs_override {
        if !vabs.is_finite() || vabs <= 0.0 {
            return Err(TsEngineError::new(
                "INVALID_STRETCH_PARAM",
                "vabs_override must be a finite positive value",
            ));
        }
    }
    let rel_trimmed = request.cf_grid_rel_path.trim();
    if rel_trimmed.is_empty() {
        return Err(TsEngineError::new(
            "INVALID_SOURCE_SELECTOR",
            "cf_grid_rel_path must not be empty",
        ));
    }

    let (default_cmap, units_display, is_deformation) = match request.layer {
        CfGridRenderLayer::Velocity => (DEFAULT_DEFORMATION_COLORMAP, "mm/yr", true),
        CfGridRenderLayer::CumDisp => (DEFAULT_DEFORMATION_COLORMAP, "mm", true),
        CfGridRenderLayer::TempCoh => (DEFAULT_COHERENCE_COLORMAP, "1", false),
        CfGridRenderLayer::DemHeight => (DEFAULT_SCALAR_COLORMAP, "m", false),
    };
    let colormap_id =
        validate_colormap_override(request.colormap_override.as_deref(), default_cmap)?;
    let max_dim = request
        .max_dim
        .unwrap_or(DEFAULT_OVERLAY_DIM)
        .clamp(MIN_OVERLAY_DIM, MAX_OVERLAY_DIM);

    let _resolved = validate_cf_grid_rel_path(&workspace_root.path, rel_trimmed)?;
    let deadline = Deadline::new_query().map_err(map_cf_err)?;
    let mut budget = QueryBudget::new();
    let cube = open_cf_grid_from_workspace_bound_with_deadline(
        &workspace_root.path,
        rel_trimmed,
        workspace_root.expected_unix_identity(),
        &deadline,
    )
    .map_err(map_cf_err)?;

    let meta = cube.metadata();
    let axes = &meta.axes;
    let root = &meta.root;
    validate_crs_semantic_consistency(axes)?;
    validate_cross_system_reference_coords(root, axes)?;

    if is_deformation {
        ensure_compatible_los_sign(&root.los_sign)?;
    }

    // Fail closed when caller explicitly requests positive coherence filtering
    // on a cube that has no `temp_coh` dataset.
    if let Some(min_coh) = request.min_coherence {
        if min_coh > 0.0 && !meta.layers.temp_coh {
            return Err(TsEngineError::new(
                "CF_GRID_COHERENCE_UNAVAILABLE",
                "min_coherence > 0 requested but CF-1.8 cube does not contain temp_coh",
            ));
        }
    }

    let (reader_layer, source_var, epoch_date, unit_scale) = match request.layer {
        CfGridRenderLayer::Velocity => {
            let var = meta.layers.velocity_var.clone().ok_or_else(|| {
                TsEngineError::new(
                    "CF_GRID_LAYER_MISSING",
                    "CF-1.8 cube does not contain a velocity layer",
                )
            })?;
            (CfGridOverlayLayerKind::Velocity, var, None, 1_000.0)
        }
        CfGridRenderLayer::CumDisp => {
            if axes.n_time == 0 {
                return Err(TsEngineError::new(
                    "CF_GRID_LAYER_MISSING",
                    "CF-1.8 cube does not contain any time epochs",
                ));
            }
            let (epoch_idx, resolved_date) = match request
                .epoch_date
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(raw_date) => {
                    let norm = normalize_epoch_yyyymmdd(raw_date)?;
                    let idx = axes
                        .dates_yyyymmdd
                        .iter()
                        .position(|d| d == &norm)
                        .ok_or_else(|| {
                            TsEngineError::new(
                                "INVALID_EPOCH_DATE",
                                format!("epoch_date '{norm}' is not present in CF-1.8 cube"),
                            )
                        })?;
                    (idx, norm)
                }
                None => {
                    let last = axes.n_time - 1;
                    (last, axes.dates_yyyymmdd[last].clone())
                }
            };
            (
                CfGridOverlayLayerKind::CumDisp { epoch_idx },
                "cum_disp".to_owned(),
                Some(resolved_date),
                1_000.0,
            )
        }
        CfGridRenderLayer::TempCoh => {
            if !meta.layers.temp_coh {
                return Err(TsEngineError::new(
                    "CF_GRID_LAYER_MISSING",
                    "CF-1.8 cube does not contain a temp_coh layer",
                ));
            }
            (
                CfGridOverlayLayerKind::TempCoh,
                "temp_coh".to_owned(),
                None,
                1.0,
            )
        }
        CfGridRenderLayer::DemHeight => {
            if !meta.layers.dem_height {
                return Err(TsEngineError::new(
                    "CF_GRID_LAYER_MISSING",
                    "CF-1.8 cube does not contain a dem_height layer",
                ));
            }
            (
                CfGridOverlayLayerKind::DemHeight,
                "dem_height".to_owned(),
                None,
                1.0,
            )
        }
    };

    let (bounds_wgs84, merc_bounds, width, height) =
        validate_render_bounds_and_dimensions(axes, max_dim)?;
    let projector = CachedCfCrsProjector::from_axes(axes)?;
    let [west, south, east, north] = bounds_wgs84;
    let [mx_min, my_min, mx_max, my_max] = merc_bounds;
    let mx_span = mx_max - mx_min;
    let my_span = my_max - my_min;
    let w_usize = width as usize;
    let h_usize = height as usize;
    let total_out_pixels = w_usize * h_usize;

    let mut unique_coords: Vec<(usize, usize)> = Vec::new();
    let mut coord_index: HashMap<(usize, usize), u32> = HashMap::new();
    let mut pixel_to_unique: Vec<u32> = vec![u32::MAX; total_out_pixels];

    for py in 0..h_usize {
        if py % 32 == 0 {
            deadline.check().map_err(map_cf_err)?;
        }
        let my = my_max - ((py as f64 + 0.5) / height as f64) * my_span;
        let row_offset = py * w_usize;
        for px in 0..w_usize {
            let mx = mx_min + ((px as f64 + 0.5) / width as f64) * mx_span;
            let Some((lon, lat)) = epsg3857_to_wgs84(mx, my) else {
                continue;
            };
            let Some((nx, ny)) = projector.wgs84_to_native(lat, lon)? else {
                continue;
            };
            let Some(rc) = axes.native_xy_to_row_col(nx, ny) else {
                continue;
            };
            let idx = match coord_index.get(&rc) {
                Some(&existing) => existing,
                None => {
                    let next_idx = u32::try_from(unique_coords.len()).map_err(|_| {
                        TsEngineError::new("CF_GRID_BUDGET_EXCEEDED", "unique cell index overflow")
                    })?;
                    unique_coords.push(rc);
                    coord_index.insert(rc, next_idx);
                    next_idx
                }
            };
            pixel_to_unique[row_offset + px] = idx;
        }
    }

    let valid_mask_applied = request.use_valid_mask.unwrap_or(true) && meta.layers.valid_mask;
    let coherence_filter_applied = request
        .min_coherence
        .filter(|&v| v > 0.0 && meta.layers.temp_coh);
    let need_coh = coherence_filter_applied.is_some();
    let batch = cube
        .read_layer_2d_with_budget(
            reader_layer,
            &unique_coords,
            valid_mask_applied,
            need_coh,
            &deadline,
            &mut budget,
        )
        .map_err(map_cf_err)?;

    deadline.check().map_err(map_cf_err)?;
    let mut cell_values: Vec<Option<f64>> = Vec::with_capacity(unique_coords.len());
    let mut valid_samples: Vec<f64> = Vec::with_capacity(unique_coords.len());
    let mut valid_pixels = 0usize;

    for i in 0..unique_coords.len() {
        let mask_ok = batch.valid_mask.as_ref().is_none_or(|m| m[i]);
        if !mask_ok {
            cell_values.push(None);
            continue;
        }
        if let (Some(min_coh), Some(ref coh_vec)) = (coherence_filter_applied, &batch.temp_coh) {
            let coh_ok = coh_vec[i].is_some_and(|c| c.is_finite() && c >= min_coh);
            if !coh_ok {
                cell_values.push(None);
                continue;
            }
        }
        let val_opt = batch.values[i]
            .map(|v| v * unit_scale)
            .filter(|v| v.is_finite())
            .map(normalize_zero);
        if let Some(v) = val_opt {
            valid_samples.push(v);
            valid_pixels += 1;
        }
        cell_values.push(val_opt);
    }

    deadline.check().map_err(map_cf_err)?;
    let stretch = match request.layer {
        CfGridRenderLayer::Velocity => {
            if let Some(vabs) = request.vabs_override {
                ZeroAnchoredStretch::symmetric(vabs)
            } else {
                let est = estimate_robust_insar_bounds(&valid_samples, BoundsKind::VelocityMmYr);
                ZeroAnchoredStretch::symmetric(est.vabs_auto)
            }
        }
        CfGridRenderLayer::CumDisp => {
            if let Some(vabs) = request.vabs_override {
                ZeroAnchoredStretch::symmetric(vabs)
            } else {
                let est = estimate_robust_insar_bounds(&valid_samples, BoundsKind::DisplacementMm);
                ZeroAnchoredStretch::symmetric(est.vabs_auto)
            }
        }
        CfGridRenderLayer::TempCoh => ZeroAnchoredStretch::linear(0.0, 1.0),
        CfGridRenderLayer::DemHeight => {
            let mut min_v = f64::INFINITY;
            let mut max_v = f64::NEG_INFINITY;
            for &v in &valid_samples {
                if v < min_v {
                    min_v = v;
                }
                if v > max_v {
                    max_v = v;
                }
            }
            if min_v.is_finite() && max_v.is_finite() {
                if max_v > min_v {
                    ZeroAnchoredStretch::linear(min_v, max_v)
                } else {
                    ZeroAnchoredStretch::linear(min_v, min_v + 1.0)
                }
            } else {
                ZeroAnchoredStretch::linear(0.0, 1.0)
            }
        }
    };

    let mut abs_samples: Vec<f64> = valid_samples.iter().map(|v| v.abs()).collect();
    let p95_abs = percentile_abs_sorted(&mut abs_samples, 95.0);

    deadline.check().map_err(map_cf_err)?;
    let lut = lut_256(&colormap_id);
    let mut rgba: Vec<u8> = vec![0u8; total_out_pixels * 4];
    for (px_idx, &u_idx) in pixel_to_unique.iter().enumerate() {
        if u_idx == u32::MAX {
            continue;
        }
        let Some(val) = cell_values[u_idx as usize] else {
            continue;
        };
        let u = stretch.normalize(val);
        let [r, g, b] = sample_lut_rgb(&lut, u);
        let off = px_idx * 4;
        rgba[off] = r;
        rgba[off + 1] = g;
        rgba[off + 2] = b;
        rgba[off + 3] = 255;
    }

    deadline.check().map_err(map_cf_err)?;
    let png_bytes = encode_rgba_png_bytes(width, height, &rgba, true).map_err(|e| {
        TsEngineError::new(
            "CF_GRID_PNG_ENCODE_FAILED",
            scrub_host_paths(&e.to_string()),
        )
    })?;
    let data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&png_bytes)
    );

    let mut colorbar_stops: Vec<ColorbarStop> = Vec::with_capacity(COLORBAR_STOP_COUNT);
    let mut palette_hex: Vec<String> = Vec::with_capacity(COLORBAR_STOP_COUNT);
    for i in 0..COLORBAR_STOP_COUNT {
        let pos = i as f64 / (COLORBAR_STOP_COUNT - 1) as f64;
        let value = finite_zero(stretch.value_at_u(pos), 0.0);
        let hex = rgb_to_hex(sample_lut_rgb(&lut, pos));
        colorbar_stops.push(ColorbarStop {
            position: pos,
            value,
            hex: hex.clone(),
        });
        palette_hex.push(hex);
    }

    let (_, _, ref_lat, ref_lon) = resolve_reference_lat_lon(&cube, axes);
    let corners_wgs84 = [[west, north], [east, north], [east, south], [west, south]];

    let vmin = finite_zero(stretch.vmin, -2.0);
    let vmax = finite_zero(stretch.vmax, 2.0);
    let zero_anchored = stretch.zero_anchored && is_zero_anchored(&colormap_id);

    deadline.check().map_err(map_cf_err)?;
    Ok(RenderCfGridOverlayResponse {
        data_url,
        width,
        height,
        bounds_wgs84,
        corners_wgs84,
        layer_used: request.layer,
        source_var,
        epoch_date,
        units_display: units_display.to_owned(),
        colormap_id,
        zero_anchored,
        vmin,
        vmax,
        p95_abs,
        valid_pixels,
        total_pixels: unique_coords.len(),
        coherence_filter_applied,
        valid_mask_applied,
        crs_epsg: axes.crs.epsg_code,
        los_sign: normalize_los_sign(&root.los_sign),
        reference_date: root.reference_date_yyyymmdd.clone(),
        reference_lat: ref_lat,
        reference_lon: ref_lon,
        dates: axes.dates_yyyymmdd.clone(),
        colorbar_stops,
        palette_hex,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::UNIX_EPOCH;

    struct TestWs(PathBuf);

    impl TestWs {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "eostage_cf_overlay_{label}_{}_{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).expect("create test workspace");
            let canon = fs::canonicalize(&dir).unwrap_or(dir);
            Self(canon)
        }

        fn authorized(&self) -> AuthorizedWorkspaceRoot {
            AuthorizedWorkspaceRoot::from_path_for_test(self.0.clone())
        }
    }

    impl std::ops::Deref for TestWs {
        type Target = Path;
        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl Drop for TestWs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn copy_golden(ws: &Path, name: &str) {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("crates")
            .join("insar-download")
            .join("tests")
            .join("fixtures")
            .join("insarcube")
            .join(name);
        fs::copy(src, ws.join(name)).expect("copy golden fixture");
    }

    fn decode_rgba_png(data_url: &str) -> (u32, u32, Vec<u8>) {
        let b64 = data_url
            .strip_prefix("data:image/png;base64,")
            .expect("PNG data URL prefix");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .expect("valid base64 PNG");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");

        let mut pos = 8usize;
        let mut width = 0u32;
        let mut height = 0u32;
        let mut color_type = 0u8;
        let mut idat = Vec::new();
        while pos + 8 <= bytes.len() {
            let len =
                u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
                    as usize;
            let tag = &bytes[pos + 4..pos + 8];
            let data = &bytes[pos + 8..pos + 8 + len];
            match tag {
                b"IHDR" => {
                    width = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                    height = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
                    color_type = data[9];
                }
                b"IDAT" => idat.extend_from_slice(data),
                b"IEND" => break,
                _ => {}
            }
            pos += 12 + len;
        }
        assert_eq!(color_type, 6, "PNG must be RGBA color type 6");
        let mut decoder = flate2::read::ZlibDecoder::new(&idat[..]);
        let mut raw = Vec::new();
        std::io::Read::read_to_end(&mut decoder, &mut raw).expect("zlib decode");
        let stride = (width as usize) * 4;
        let mut rgba = vec![0u8; stride * (height as usize)];
        for y in 0..height as usize {
            let row_start = y * (1 + stride);
            let filter = raw[row_start];
            assert_eq!(filter, 0, "expected filter 0 scanline");
            rgba[y * stride..(y + 1) * stride]
                .copy_from_slice(&raw[row_start + 1..row_start + 1 + stride]);
        }
        (width, height, rgba)
    }

    #[test]
    fn list_and_render_golden_wgs84_and_utm_overlays() {
        let _guard = insar_download::HDF5_TEST_LOCK.lock().expect("lock");
        insar_download::establish_hdf5_plugin_isolation().expect("plugin isolation");

        let ws = TestWs::new("golden_render");
        copy_golden(&ws, "golden_wgs84_i16.nc");
        copy_golden(&ws, "golden_utm_i32.nc");
        fs::write(ws.join("corrupt.nc"), b"not an hdf5 file").expect("write corrupt");

        let auth = ws.authorized();
        let listed = list_cf_grids_in_workspace(&auth, &ListCfGridsRequest { max_depth: Some(2) })
            .expect("list must succeed");
        assert_eq!(listed.entries.len(), 2);
        assert_eq!(listed.rejected_count, 1);
        assert!(!listed.truncated);
        assert_eq!(listed.entries[0].rel_path, "golden_utm_i32.nc");
        assert_eq!(listed.entries[1].rel_path, "golden_wgs84_i16.nc");
        assert!(listed.entries[0].compatible);
        assert!(listed.entries[1].compatible);
        assert!(listed.entries[0].renderable_layers.velocity);
        assert!(!listed.entries[0].renderable_layers.temp_coh);
        assert!(listed.entries[1].renderable_layers.temp_coh);

        // Render WGS84 velocity (roma, zero-anchored, 65-stop exact LUT legend).
        let vel = render_cf_grid_overlay_in_workspace(
            &auth,
            &RenderCfGridOverlayRequest {
                cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                layer: CfGridRenderLayer::Velocity,
                epoch_date: None,
                min_coherence: None,
                use_valid_mask: Some(true),
                vabs_override: None,
                max_dim: Some(80),
                colormap_override: None,
            },
        )
        .expect("render wgs84 vel");
        assert_eq!(vel.colormap_id, "roma");
        assert!(vel.zero_anchored);
        assert!(vel.valid_mask_applied);
        assert_eq!(vel.coherence_filter_applied, None);
        assert_eq!(vel.source_var, "vel_sbas");
        assert_eq!(vel.units_display, "mm/yr");
        assert_eq!(vel.colorbar_stops.len(), 65);
        assert_eq!(vel.palette_hex.len(), 65);
        assert_eq!(vel.valid_pixels, 79);
        assert_eq!(vel.total_pixels, 80);
        assert!(vel.vmin.is_finite() && vel.vmax.is_finite() && vel.vmin == -vel.vmax);
        assert_eq!(vel.colorbar_stops[32].value, 0.0);
        assert_eq!(
            vel.colorbar_stops[32].hex,
            rgb_to_hex(sample_lut_rgb(&lut_256("roma"), 0.5))
        );

        let (w, h, rgba) = decode_rgba_png(&vel.data_url);
        assert_eq!(w, vel.width);
        assert_eq!(h, vel.height);
        assert!(w <= 80 && h <= 80);
        assert_eq!(rgba[3], 0, "masked (0,0) pixel must be transparent");
        let rx = ((0.35 * w as f64) as usize).min(w as usize - 1);
        let ry = ((0.31 * h as f64) as usize).min(h as usize - 1);
        let roff = (ry * w as usize + rx) * 4;
        assert_eq!(rgba[roff + 3], 255, "reference pixel must remain opaque");
        let center_rgb = sample_lut_rgb(&lut_256("roma"), 0.5);
        assert_eq!(&rgba[roff..roff + 3], &center_rgb);

        // Render WGS84 temp_coh (oslo) and dem_height (batlow).
        let coh = render_cf_grid_overlay_in_workspace(
            &auth,
            &RenderCfGridOverlayRequest {
                cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                layer: CfGridRenderLayer::TempCoh,
                epoch_date: None,
                min_coherence: None,
                use_valid_mask: Some(true),
                vabs_override: None,
                max_dim: Some(64),
                colormap_override: None,
            },
        )
        .expect("render temp_coh");
        assert_eq!(coh.colormap_id, "oslo");
        assert!(!coh.zero_anchored);
        assert_eq!(coh.vmin, 0.0);
        assert_eq!(coh.vmax, 1.0);

        let dem = render_cf_grid_overlay_in_workspace(
            &auth,
            &RenderCfGridOverlayRequest {
                cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                layer: CfGridRenderLayer::DemHeight,
                epoch_date: None,
                min_coherence: None,
                use_valid_mask: Some(true),
                vabs_override: None,
                max_dim: Some(64),
                colormap_override: None,
            },
        )
        .expect("render dem_height");
        assert_eq!(dem.colormap_id, "batlow");
        assert_eq!(dem.units_display, "m");

        // Render projected UTM EPSG:32648 extreme ±12,000 mm cum_disp.
        let utm = render_cf_grid_overlay_in_workspace(
            &auth,
            &RenderCfGridOverlayRequest {
                cf_grid_rel_path: "golden_utm_i32.nc".to_owned(),
                layer: CfGridRenderLayer::CumDisp,
                epoch_date: None,
                min_coherence: None,
                use_valid_mask: Some(true),
                vabs_override: None,
                max_dim: Some(64),
                colormap_override: None,
            },
        )
        .expect("render utm cum_disp");
        assert_eq!(utm.crs_epsg, Some(32648));
        assert_eq!(utm.colormap_id, "roma");
        assert!(!utm.valid_mask_applied);
        assert!(utm.vmax >= 12_000.0 && utm.vmin.is_finite());
        assert!(utm.bounds_wgs84.iter().all(|v| v.is_finite()));

        // Missing companion temp_coh on UTM cube must fail closed.
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "golden_utm_i32.nc".to_owned(),
                    layer: CfGridRenderLayer::TempCoh,
                    epoch_date: None,
                    min_coherence: None,
                    use_valid_mask: None,
                    vabs_override: None,
                    max_dim: Some(64),
                    colormap_override: None,
                },
            )
            .expect_err("missing temp_coh must fail")
            .code,
            "CF_GRID_LAYER_MISSING"
        );

        // Explicit min_coherence > 0 on cube without temp_coh must fail closed.
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "golden_utm_i32.nc".to_owned(),
                    layer: CfGridRenderLayer::Velocity,
                    epoch_date: None,
                    min_coherence: Some(0.5),
                    use_valid_mask: None,
                    vabs_override: None,
                    max_dim: Some(64),
                    colormap_override: None,
                },
            )
            .expect_err("missing temp_coh filter must fail closed")
            .code,
            "CF_GRID_COHERENCE_UNAVAILABLE"
        );
    }

    #[test]
    fn negative_validation_security_enum_normalization_and_all_masked_finite_json() {
        let _guard = insar_download::HDF5_TEST_LOCK.lock().expect("lock");
        insar_download::establish_hdf5_plugin_isolation().expect("plugin isolation");

        let ws = TestWs::new("negative");
        copy_golden(&ws, "golden_wgs84_i16.nc");
        let away_path = ws.join("away.nc");
        insar_download::cf_grid_reader::test_support::write_away_los_wgs84_cube(&away_path);

        let auth = ws.authorized();

        // Discovery reports sign-dependent layers non-renderable on away-LOS cubes.
        let listed = list_cf_grids_in_workspace(&auth, &ListCfGridsRequest { max_depth: Some(2) })
            .expect("list");
        let away_entry = listed
            .entries
            .iter()
            .find(|e| e.rel_path == "away.nc")
            .expect("away entry");
        assert!(!away_entry.compatible);
        assert!(!away_entry.renderable_layers.velocity);
        assert!(!away_entry.renderable_layers.cum_disp);
        assert_eq!(away_entry.los_sign, "positive_away_from_satellite");

        // Enum normalizers never echo arbitrary strings.
        assert_eq!(normalize_orbit_direction("bad\nval"), "UNKNOWN");
        assert_eq!(normalize_look_direction("sideways"), "UNKNOWN");
        assert_eq!(normalize_los_sign("invented_sign"), "unknown");

        // Wrong LOS sign rejected on deformation layers.
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "away.nc".to_owned(),
                    layer: CfGridRenderLayer::Velocity,
                    epoch_date: None,
                    min_coherence: None,
                    use_valid_mask: None,
                    vabs_override: None,
                    max_dim: Some(64),
                    colormap_override: None,
                },
            )
            .expect_err("away LOS sign must fail")
            .code,
            "INV-SIGN-001"
        );

        // Invalid filter / stretch / colormap / epoch / traversal fail closed.
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                    layer: CfGridRenderLayer::Velocity,
                    epoch_date: None,
                    min_coherence: Some(1.5),
                    use_valid_mask: None,
                    vabs_override: None,
                    max_dim: Some(64),
                    colormap_override: None,
                },
            )
            .expect_err("bad coh")
            .code,
            "INVALID_FILTER_PARAM"
        );
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                    layer: CfGridRenderLayer::Velocity,
                    epoch_date: None,
                    min_coherence: None,
                    use_valid_mask: None,
                    vabs_override: Some(-5.0),
                    max_dim: Some(64),
                    colormap_override: None,
                },
            )
            .expect_err("bad vabs")
            .code,
            "INVALID_STRETCH_PARAM"
        );
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                    layer: CfGridRenderLayer::Velocity,
                    epoch_date: None,
                    min_coherence: None,
                    use_valid_mask: None,
                    vabs_override: None,
                    max_dim: Some(64),
                    colormap_override: Some("not_a_colormap_xyz".to_owned()),
                },
            )
            .expect_err("bad cmap")
            .code,
            "INVALID_COLORMAP"
        );
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                    layer: CfGridRenderLayer::CumDisp,
                    epoch_date: Some("2099-01-01".to_owned()),
                    min_coherence: None,
                    use_valid_mask: None,
                    vabs_override: None,
                    max_dim: Some(64),
                    colormap_override: None,
                },
            )
            .expect_err("missing epoch")
            .code,
            "INVALID_EPOCH_DATE"
        );
        assert_eq!(
            render_cf_grid_overlay_in_workspace(
                &auth,
                &RenderCfGridOverlayRequest {
                    cf_grid_rel_path: "../escape.nc".to_owned(),
                    layer: CfGridRenderLayer::Velocity,
                    epoch_date: None,
                    min_coherence: None,
                    use_valid_mask: None,
                    vabs_override: None,
                    max_dim: Some(64),
                    colormap_override: None,
                },
            )
            .expect_err("traversal must fail")
            .code,
            "INV-BOUNDS-007"
        );

        // min_coherence == 1.0 masking out every pixel still produces valid finite JSON.
        let empty = render_cf_grid_overlay_in_workspace(
            &auth,
            &RenderCfGridOverlayRequest {
                cf_grid_rel_path: "golden_wgs84_i16.nc".to_owned(),
                layer: CfGridRenderLayer::Velocity,
                epoch_date: None,
                min_coherence: Some(1.0),
                use_valid_mask: Some(true),
                vabs_override: None,
                max_dim: Some(64),
                colormap_override: None,
            },
        )
        .expect("all-masked overlay must succeed with finite stats");
        assert!(empty.vmin.is_finite() && empty.vmax.is_finite());
        assert_eq!(empty.coherence_filter_applied, Some(1.0));
        assert!(empty.colorbar_stops.iter().all(|s| s.value.is_finite()));
        assert!(empty.p95_abs.is_none_or(|v| v.is_finite()));

        #[cfg(unix)]
        {
            // Symlinked file AND symlinked directory are skipped cleanly by openat BFS.
            let link_path = ws.join("symlink_cube.nc");
            std::os::unix::fs::symlink(ws.join("golden_wgs84_i16.nc"), &link_path)
                .expect("create file symlink");
            let ext = TestWs::new("ext_dir");
            copy_golden(&ext, "golden_wgs84_i16.nc");
            std::os::unix::fs::symlink(&*ext, ws.join("linked_dir")).expect("create dir symlink");

            let listed_sym =
                list_cf_grids_in_workspace(&auth, &ListCfGridsRequest { max_depth: Some(3) })
                    .expect("list skips symlinks");
            assert!(
                listed_sym
                    .entries
                    .iter()
                    .all(|e| e.rel_path != "symlink_cube.nc"
                        && !e.rel_path.starts_with("linked_dir/"))
            );

            assert_eq!(
                render_cf_grid_overlay_in_workspace(
                    &auth,
                    &RenderCfGridOverlayRequest {
                        cf_grid_rel_path: "symlink_cube.nc".to_owned(),
                        layer: CfGridRenderLayer::Velocity,
                        epoch_date: None,
                        min_coherence: None,
                        use_valid_mask: None,
                        vabs_override: None,
                        max_dim: Some(64),
                        colormap_override: None,
                    },
                )
                .expect_err("symlink render must fail")
                .code,
                "INV-BOUNDS-007"
            );

            // Changed root identity fails closed immediately.
            let tampered = AuthorizedWorkspaceRoot {
                path: ws.0.clone(),
                unix_identity: Some((0, 0)),
            };
            assert_eq!(
                list_cf_grids_in_workspace(&tampered, &ListCfGridsRequest { max_depth: Some(2) })
                    .expect_err("identity mismatch must fail")
                    .code,
                "INV-BOUNDS-007"
            );
        }
    }

    #[test]
    fn projected_perimeter_bounds_captures_albers_apex_and_rejects_antimeridian() {
        let make_albers_axes = |xmin: f64, ymin: f64, xmax: f64, ymax: f64| {
            CfGridAxisMeta {
            n_time: 1,
            n_rows: 2,
            n_cols: 2,
            x_centers: vec![xmin + 0.25 * (xmax - xmin), xmin + 0.75 * (xmax - xmin)],
            y_centers: vec![ymin + 0.25 * (ymax - ymin), ymin + 0.75 * (ymax - ymin)],
            dx: 0.5 * (xmax - xmin),
            dy: -0.5 * (ymax - ymin),
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: insar_download::cf_grid_reader::CfGridCrs {
                is_geographic: false,
                epsg_code: Some(5070),
                crs_wkt: Some(
                    r#"PROJCS["NAD83 / Conus Albers",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#.to_owned(),
                ),
                spatial_ref: None,
                geotransform: [xmin, 0.5 * (xmax - xmin), 0.0, ymax, 0.0, -0.5 * (ymax - ymin)],
            },
        }
        };

        // Symmetric extent straddling central meridian (-96 deg): curved northern
        // apex at x=0 is strictly north of both top corners.
        let axes = make_albers_axes(-2_000_000.0, 1_500_000.0, 2_000_000.0, 2_500_000.0);
        let bounds = compute_bounds_wgs84_checked(&axes).expect("albers bounds");
        let (corner_lat, _) = native_to_wgs84(&axes, -2_000_000.0, 2_500_000.0).expect("corner");
        assert!(
            bounds[3] > corner_lat + 0.5,
            "perimeter north ({}) must exceed corner lat ({}) for curved Albers top edge",
            bounds[3],
            corner_lat
        );

        // Extremely wide extent spanning > 180 deg rejected cleanly.
        let wide_geo = CfGridAxisMeta {
            n_time: 1,
            n_rows: 2,
            n_cols: 2,
            x_centers: vec![-170.0, 170.0],
            y_centers: vec![10.0, 20.0],
            dx: 100.0,
            dy: -10.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: insar_download::cf_grid_reader::CfGridCrs {
                is_geographic: false,
                epsg_code: Some(4326),
                crs_wkt: None,
                spatial_ref: None,
                geotransform: [-170.0, 100.0, 0.0, 20.0, 0.0, -10.0],
            },
        };
        assert!(compute_bounds_wgs84_checked(&wide_geo).is_err());
    }

    #[test]
    fn enum_normalization_and_cached_crs_and_polar_discovery_parity() {
        // Shared enum normalizers strictly allowlist all CF metadata fields.
        assert_eq!(normalize_orbit_direction("ascending"), "ASCENDING");
        assert_eq!(normalize_orbit_direction("descending"), "DESCENDING");
        assert_eq!(normalize_orbit_direction("EVIL/PATH/INJECT"), "UNKNOWN");
        assert_eq!(normalize_look_direction("left"), "LEFT");
        assert_eq!(normalize_look_direction("right"), "RIGHT");
        assert_eq!(normalize_look_direction("arbitrary"), "UNKNOWN");
        assert_eq!(
            normalize_los_sign("positive_toward_satellite"),
            "positive_toward_satellite"
        );
        assert_eq!(
            normalize_los_sign("positive_away_from_satellite"),
            "positive_away_from_satellite"
        );
        assert_eq!(normalize_los_sign("secret_value"), "unknown");

        // CachedCfCrsProjector parses UTM EPSG:32648 once via ParsedCrs and roundtrips cleanly.
        let utm_axes = CfGridAxisMeta {
            n_time: 1,
            n_rows: 2,
            n_cols: 2,
            x_centers: vec![309_000.0, 310_000.0],
            y_centers: vec![3_430_000.0, 3_431_000.0],
            dx: 1_000.0,
            dy: -1_000.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: insar_download::cf_grid_reader::CfGridCrs {
                is_geographic: false,
                epsg_code: Some(32648),
                crs_wkt: None,
                spatial_ref: None,
                geotransform: [308_500.0, 1_000.0, 0.0, 3_431_500.0, 0.0, -1_000.0],
            },
        };
        let proj = CachedCfCrsProjector::from_axes(&utm_axes).expect("build cached projector");
        let (lat, lon) = native_to_wgs84(&utm_axes, 309_500.0, 3_430_500.0).expect("to wgs84");
        let (nx, ny) = proj
            .wgs84_to_native(lat, lon)
            .expect("from wgs84")
            .expect("in domain");
        assert!((nx - 309_500.0).abs() < 1.0);
        assert!((ny - 3_430_500.0).abs() < 1.0);

        // Polar cube (> 85.051129 deg) fails Mercator render validation with exact code.
        let polar_axes = CfGridAxisMeta {
            n_time: 1,
            n_rows: 2,
            n_cols: 2,
            x_centers: vec![10.0, 11.0],
            y_centers: vec![86.5, 87.5],
            dx: 1.0,
            dy: -1.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: insar_download::cf_grid_reader::CfGridCrs {
                is_geographic: true,
                epsg_code: Some(4326),
                crs_wkt: None,
                spatial_ref: None,
                geotransform: [9.5, 1.0, 0.0, 88.0, 0.0, -1.0],
            },
        };
        let err = validate_render_bounds_and_dimensions(&polar_axes, 256)
            .expect_err("polar cube must be rejected by Mercator bounds");
        assert_eq!(err.code, "CF_GRID_OUT_OF_MERCATOR_RANGE");
    }

    #[test]
    fn discovery_mercator_range_gate_and_enum_normalization_parity() {
        let _guard = insar_download::HDF5_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        insar_download::establish_hdf5_process_isolation().expect("plugin isolation");

        let ws = TestWs::new("polar_parity");
        insar_download::cf_grid_reader::test_support::write_polar_wgs84_cube(
            &ws.join("polar_untrusted.nc"),
        );
        let ws_auth = ws.authorized();

        let listed =
            list_cf_grids_in_workspace(&ws_auth, &ListCfGridsRequest { max_depth: Some(2) })
                .expect("list cf grids");
        assert_eq!(listed.entries.len(), 1);
        let entry = &listed.entries[0];
        assert_eq!(entry.rel_path, "polar_untrusted.nc");
        assert_eq!(entry.orbit_direction, "UNKNOWN");
        assert_eq!(entry.look_direction, "UNKNOWN");
        assert_eq!(entry.los_sign, "unknown");
        assert!(!entry.compatible);
        assert_eq!(
            entry.warning_code.as_deref(),
            Some("CF_GRID_OUT_OF_MERCATOR_RANGE")
        );
        assert!(!entry.renderable_layers.velocity);
        assert!(!entry.renderable_layers.cum_disp);
        assert!(!entry.renderable_layers.temp_coh);
        assert!(!entry.renderable_layers.dem_height);
    }
}
