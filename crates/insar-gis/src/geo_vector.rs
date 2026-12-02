//! Native Rust + GDAL/PROJ Multimodal Geo-Vector extraction engine.
//!
//! Prepares georeferenced overview and overlapping tile PNGs using a single
//! shared global 2%–98% stretch across the entire scene, enforces fail-closed
//! CRS/geotransform checks and an automatic tile-budget gate (`AUTO_TILE_CAP`),
//! converts multimodal vision model annotations (`pixel`, `normalized`, and
//! `normalized_1000_yx`) with interior `holes` back to native CRS, metric UTM,
//! and WGS84 (`EPSG:4326`) GeoJSONs with NMS deduplication and optional
//! cross-tile seam stitching, and renders a pure-Rust inverse-affine non-filled
//! QA overlay PNG.

use super::runtime::{NativeGisRuntime, ProjContextGuard};
use super::stream_ops::{
    check_no_symlink_ancestors, configure_gdal_runtime_for_source, encode_rgba_png,
    is_wgs84_geographic_crs, GlobalMemoryBudgetReservation, SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
};
use super::{NativeGisError, NativeGisErrorCode};
use geo::{Area, BooleanOps, Coord, Intersects, LineString, MultiPolygon, Polygon, Simplify};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{CStr, CString};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::raw::{c_char, c_int, c_uint, c_void};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(1);
static PREPARE_REV_SEQ: AtomicU64 = AtomicU64::new(1);
static ARTIFACT_REV_SEQ: AtomicU64 = AtomicU64::new(1);

pub const AUTO_TILE_CAP: usize = 16;
pub const MAX_TOTAL_TILES: usize = 1024;
pub const MAX_TILE_PNG_BYTES: usize = 1_572_864; // 1.5 MiB
pub const MAX_JOB_META_BYTES: usize = 8 * 1024 * 1024; // 8 MiB
const MAX_PNG_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024; // 128 MiB
pub const MAX_PREPARE_PREVIEW_DIM: u32 = 1024;
const MIN_PREPARE_PREVIEW_DIM: u32 = 256;
const MIN_TILE_SIZE: u32 = 256;
const MAX_TILE_SIZE: u32 = 2048;

type Dataset = *mut c_void;
type RasterBand = *mut c_void;
type ProjObject = *mut c_void;

const GDAL_OF_RASTER: c_uint = 0x02;
const GDAL_ACCESS_READ_ONLY: c_uint = 0x00;
const GDAL_READ: c_int = 0;
const GDAL_FLOAT32: c_int = 6;
const PJ_FWD: c_int = 1;

type GdalOpenEx = unsafe extern "C" fn(
    *const c_char,
    c_uint,
    *const *const c_char,
    *const *const c_char,
    *const *const c_char,
) -> Dataset;
type GdalClose = unsafe extern "C" fn(Dataset);
type GdalGetRasterXSize = unsafe extern "C" fn(Dataset) -> c_int;
type GdalGetRasterYSize = unsafe extern "C" fn(Dataset) -> c_int;
type GdalGetRasterCount = unsafe extern "C" fn(Dataset) -> c_int;
type GdalGetProjectionRef = unsafe extern "C" fn(Dataset) -> *const c_char;
type GdalGetGeoTransform = unsafe extern "C" fn(Dataset, *mut f64) -> c_int;
type GdalGetDatasetDriver = unsafe extern "C" fn(Dataset) -> *mut c_void;
type GdalGetDescription = unsafe extern "C" fn(*mut c_void) -> *const c_char;
type GdalGetRasterBand = unsafe extern "C" fn(Dataset, c_int) -> RasterBand;
type GdalGetRasterNoDataValue = unsafe extern "C" fn(RasterBand, *mut c_int) -> f64;
type GdalGetRasterScale = unsafe extern "C" fn(RasterBand, *mut c_int) -> f64;
type GdalGetRasterOffset = unsafe extern "C" fn(RasterBand, *mut c_int) -> f64;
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

#[repr(C)]
#[derive(Clone, Copy)]
struct ProjCoord {
    x: f64,
    y: f64,
    z: f64,
    t: f64,
}

type ProjCreateCrsToCrs =
    unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char, *const c_void) -> ProjObject;
type ProjNormalizeForVisualization = unsafe extern "C" fn(*mut c_void, ProjObject) -> ProjObject;
type ProjDestroy = unsafe extern "C" fn(ProjObject) -> ProjObject;
type ProjTrans = unsafe extern "C" fn(ProjObject, c_int, ProjCoord) -> ProjCoord;

struct DatasetGuard {
    ds: Dataset,
    close: GdalClose,
}

impl Drop for DatasetGuard {
    fn drop(&mut self) {
        if !self.ds.is_null() {
            unsafe { (self.close)(self.ds) };
        }
    }
}

/// Reusable direct PROJ coordinate transformer (`proj_create_crs_to_crs` +
/// `proj_normalize_for_visualization`). Avoids recreating PROJ pipelines per
/// vertex and avoids the silent `FeatureCollection` no-op in legacy helpers.
struct ProjTransformer {
    _ctx: Option<ProjContextGuard>,
    pj: ProjObject,
    trans: Option<ProjTrans>,
    destroy: Option<ProjDestroy>,
    is_identity: bool,
}

impl ProjTransformer {
    fn identity() -> Self {
        Self {
            _ctx: None,
            pj: std::ptr::null_mut(),
            trans: None,
            destroy: None,
            is_identity: true,
        }
    }

    fn new(
        runtime: &NativeGisRuntime,
        src_crs: &str,
        dst_crs: &str,
    ) -> Result<Self, NativeGisError> {
        let src_trimmed = src_crs.trim();
        let dst_trimmed = dst_crs.trim();
        if src_trimmed.eq_ignore_ascii_case(dst_trimmed)
            || (is_wgs84_geographic_crs(src_trimmed) && is_wgs84_geographic_crs(dst_trimmed))
        {
            return Ok(Self::identity());
        }
        let src_c = CString::new(src_trimmed).map_err(|_| {
            NativeGisError::contract(
                NativeGisErrorCode::DemCrsMissing,
                "源坐标系字符串包含无效空字符",
            )
        })?;
        let dst_c = CString::new(dst_trimmed).map_err(|_| {
            NativeGisError::contract(
                NativeGisErrorCode::DemReprojectionFailed,
                "目标坐标系字符串包含无效空字符",
            )
        })?;
        let ctx = runtime.create_proj_context()?;
        unsafe {
            let create = *runtime.proj_symbol::<ProjCreateCrsToCrs>(b"proj_create_crs_to_crs\0")?;
            let normalize = *runtime.proj_symbol::<ProjNormalizeForVisualization>(
                b"proj_normalize_for_visualization\0",
            )?;
            let destroy = *runtime.proj_symbol::<ProjDestroy>(b"proj_destroy\0")?;
            let trans = *runtime.proj_symbol::<ProjTrans>(b"proj_trans\0")?;

            let raw_op = create(ctx.raw(), src_c.as_ptr(), dst_c.as_ptr(), std::ptr::null());
            if raw_op.is_null() {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemReprojectionFailed,
                    format!("PROJ 无法建立从源坐标系到 {dst_trimmed} 的坐标转换"),
                ));
            }
            let norm = normalize(ctx.raw(), raw_op);
            let pj = if norm.is_null() {
                raw_op
            } else {
                destroy(raw_op);
                norm
            };
            Ok(Self {
                _ctx: Some(ctx),
                pj,
                trans: Some(trans),
                destroy: Some(destroy),
                is_identity: false,
            })
        }
    }

    fn transform_xy(&self, x: f64, y: f64) -> Result<(f64, f64), NativeGisError> {
        if !x.is_finite() || !y.is_finite() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::AoiGeometryInvalid,
                "待转换坐标包含非有限数值",
            ));
        }
        if self.is_identity {
            return Ok((x, y));
        }
        let trans = self.trans.ok_or_else(|| {
            NativeGisError::contract(
                NativeGisErrorCode::DemReprojectionFailed,
                "PROJ 转换句柄未初始化",
            )
        })?;
        let out = unsafe {
            trans(
                self.pj,
                PJ_FWD,
                ProjCoord {
                    x,
                    y,
                    z: 0.0,
                    t: 0.0,
                },
            )
        };
        if !out.x.is_finite() || !out.y.is_finite() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemReprojectionFailed,
                "PROJ 坐标转换返回无效数值",
            ));
        }
        Ok((out.x, out.y))
    }
}

impl Drop for ProjTransformer {
    fn drop(&mut self) {
        if !self.pj.is_null() {
            if let Some(destroy) = self.destroy {
                unsafe { destroy(self.pj) };
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TargetProfileSpec {
    pub profile: String,
    pub recommended_geometry: String,
    pub default_tile_size: u32,
    pub default_overlap: u32,
    pub default_max_preview_dim: u32,
    pub default_min_area_m2: f64,
    pub default_simplify_m: f64,
    pub default_stitch_touching: bool,
    pub known_limitations: Vec<String>,
}

pub fn resolve_target_profile(raw: &str) -> TargetProfileSpec {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fields_water" | "water" | "fields" | "farmland" | "cropland" => TargetProfileSpec {
            profile: "fields_water".to_owned(),
            recommended_geometry: "polygon".to_owned(),
            default_tile_size: 1024,
            default_overlap: 128,
            default_max_preview_dim: 1024,
            default_min_area_m2: 100.0,
            default_simplify_m: 2.0,
            default_stitch_touching: true,
            known_limitations: vec![
                "细小沟渠、窄田埂及阴影/高浊度水体边界容易出现漏检或粘连，需结合 QA 叠加图人工复核。".to_owned(),
                "当预览地面采样距离粗于目标宽度时，仅代表候选轮廓，不可直接作为精确地籍面积依据。".to_owned(),
            ],
        },
        "buildings" | "building" | "roofs" => TargetProfileSpec {
            profile: "buildings".to_owned(),
            recommended_geometry: "polygon".to_owned(),
            default_tile_size: 768,
            default_overlap: 128,
            default_max_preview_dim: 1024,
            default_min_area_m2: 20.0,
            default_simplify_m: 0.5,
            default_stitch_touching: false,
            known_limitations: vec![
                "高层建筑投影偏移、屋顶阴影及密集城中村粘连会导致候选多边形偏离基底轮廓。".to_owned(),
                "10 m 级中分辨率影像仅可识别大型厂房或街区团块，精细单体建筑需亚米级影像。".to_owned(),
            ],
        },
        "vehicles_vessels" | "vehicles" | "vessels" | "ships" | "cars" => TargetProfileSpec {
            profile: "vehicles_vessels".to_owned(),
            recommended_geometry: "bbox_or_point".to_owned(),
            default_tile_size: 512,
            default_overlap: 96,
            default_max_preview_dim: 1024,
            default_min_area_m2: 5.0,
            default_simplify_m: 0.0,
            default_stitch_touching: false,
            known_limitations: vec![
                "小目标检测强烈依赖像元分辨率（通常需 <= 1 m 识别车辆、<= 10 m 识别大型船舶），低分辨率下易出现误报。".to_owned(),
                "密集停放车辆或港口泊位目标容易在重叠瓦片间出现漏检或重复计数，请以点/框 QA 复核为准。".to_owned(),
            ],
        },
        "tree_crowns" | "trees" | "canopy" => TargetProfileSpec {
            profile: "tree_crowns".to_owned(),
            recommended_geometry: "polygon_or_point".to_owned(),
            default_tile_size: 512,
            default_overlap: 96,
            default_max_preview_dim: 1024,
            default_min_area_m2: 4.0,
            default_simplify_m: 0.3,
            default_stitch_touching: false,
            known_limitations: vec![
                "郁闭林冠层难以分离单木边界，通常仅适用于稀疏行道树、果园或亚米级无人机影像。".to_owned(),
                "阴影与灌木丛容易与树冠混淆，输出属于待核验候选矢量。".to_owned(),
            ],
        },
        "roads_rivers" | "roads" | "rivers" | "linear" => TargetProfileSpec {
            profile: "roads_rivers".to_owned(),
            recommended_geometry: "line".to_owned(),
            default_tile_size: 1024,
            default_overlap: 128,
            default_max_preview_dim: 1024,
            default_min_area_m2: 0.0,
            default_simplify_m: 2.0,
            default_stitch_touching: false,
            known_limitations: vec![
                "行道树遮挡、桥梁立交及云影易导致中心线断裂，跨瓦片线要素需人工检查连通性。".to_owned(),
                "未做拓扑自动打断/接边，不能直接用于导航路网拓扑计算。".to_owned(),
            ],
        },
        _ => TargetProfileSpec {
            profile: "generic".to_owned(),
            recommended_geometry: "polygon".to_owned(),
            default_tile_size: 1024,
            default_overlap: 128,
            default_max_preview_dim: 1024,
            default_min_area_m2: 10.0,
            default_simplify_m: 1.0,
            default_stitch_touching: false,
            known_limitations: vec![
                "多模态视觉勾画属于候选初稿（candidate_unverified），定位精度受预览缩放比与影像配准误差限制。".to_owned(),
                "复杂地物边界、阴影与云雾区域需结合 QA 红线叠加图进行人工核验或局部重勾。".to_owned(),
            ],
        },
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeoVectorTileMeta {
    pub tile_id: String,
    pub row: u32,
    pub col: u32,
    pub x_offset: u32,
    pub y_offset: u32,
    pub width: u32,
    pub height: u32,
    pub preview_width: u32,
    pub preview_height: u32,
    pub sx: f64,
    pub sy: f64,
    pub wgs84_bbox: [f64; 4],
    pub png_rendered: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeoVectorJobMeta {
    pub job_id: String,
    #[serde(default)]
    pub prepare_revision: String,
    pub source_raster_path: String,
    #[serde(default)]
    pub source_fingerprint: String,
    pub target_profile: TargetProfileSpec,
    pub width: u32,
    pub height: u32,
    pub band_count: u32,
    pub selected_bands: Vec<usize>,
    pub crs: String,
    pub crs_label: String,
    pub metric_crs: String,
    #[serde(default)]
    pub metric_crs_label: String,
    pub geotransform: [f64; 6],
    pub native_bounds: [f64; 4],
    pub wgs84_bbox: [f64; 4],
    pub native_gsd_m: f64,
    pub effective_preview_gsd_m: f64,
    pub valid_pixel_fraction: f64,
    pub global_stretch: Vec<[f64; 2]>,
    pub overview_width: u32,
    pub overview_height: u32,
    pub overview_sx: f64,
    pub overview_sy: f64,
    pub tile_size: u32,
    pub overlap: u32,
    pub tile_count: usize,
    pub auto_tile_cap: usize,
    pub confirm_required: bool,
    pub override_applied: bool,
    #[serde(default)]
    pub overview_rel: String,
    #[serde(default)]
    pub tiles_rel: String,
    pub tiles: Vec<GeoVectorTileMeta>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GeoVectorPrepareRequest {
    pub input_path: PathBuf,
    pub job_dir: PathBuf,
    pub job_id: String,
    #[serde(default)]
    pub target_type: String,
    #[serde(default)]
    pub bands: Option<Vec<usize>>,
    #[serde(default)]
    pub max_preview_dim: Option<u32>,
    #[serde(default)]
    pub tile_size: Option<u32>,
    #[serde(default)]
    pub overlap: Option<u32>,
    #[serde(default)]
    pub confirm_tiles: bool,
    #[serde(default)]
    pub override_crs: Option<String>,
    #[serde(default)]
    pub override_bounds: Option<[f64; 4]>,
    #[serde(default)]
    pub expected_source_sha256: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GeoVectorPrepareOutput {
    pub meta: GeoVectorJobMeta,
    pub overview_png: Option<Vec<u8>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeoVectorAnnotationInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub tile_id: Option<String>,
    /// `"polygon"` | `"bbox"` | `"line"` | `"point"`
    #[serde(default = "default_geom_type")]
    pub geometry_type: String,
    #[serde(default = "default_label")]
    pub label: String,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
    #[serde(default)]
    pub vertices: Vec<[f64; 2]>,
    #[serde(default)]
    pub holes: Vec<Vec<[f64; 2]>>,
    #[serde(default)]
    pub bbox: Option<[f64; 4]>,
    #[serde(default)]
    pub point: Option<[f64; 2]>,
    #[serde(default)]
    pub notes: Option<String>,
}

fn default_geom_type() -> String {
    "polygon".to_owned()
}
fn default_label() -> String {
    "target".to_owned()
}
fn default_confidence() -> f64 {
    0.5
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GeoVectorVectorizeRequest {
    pub job_dir: PathBuf,
    #[serde(default)]
    pub tile_id: Option<String>,
    #[serde(default)]
    pub expected_prepare_revision: Option<String>,
    /// `"pixel"` | `"normalized"` | `"normalized_1000_yx"`
    #[serde(default = "default_coordinate_space")]
    pub coordinate_space: String,
    pub annotations: Vec<GeoVectorAnnotationInput>,
    #[serde(default)]
    pub min_area_m2: Option<f64>,
    #[serde(default)]
    pub max_area_m2: Option<f64>,
    #[serde(default)]
    pub min_circularity: Option<f64>,
    #[serde(default)]
    pub simplify_m: Option<f64>,
    #[serde(default)]
    pub iou_threshold: Option<f64>,
    #[serde(default)]
    pub point_dedup_px: Option<f64>,
    #[serde(default)]
    pub line_dedup_px: Option<f64>,
    #[serde(default)]
    pub stitch_touching: Option<bool>,
}

fn default_coordinate_space() -> String {
    "pixel".to_owned()
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GeoVectorFeatureCounts {
    pub polygons: usize,
    pub lines: usize,
    pub points: usize,
    pub total: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct GeoVectorDroppedCounts {
    pub invalid_geometry: usize,
    pub out_of_bounds: usize,
    pub dedup_polygons: usize,
    pub dedup_lines: usize,
    pub dedup_points: usize,
    pub filtered_min_area: usize,
    pub filtered_max_area: usize,
    pub filtered_circularity: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GeoVectorVectorizeOutput {
    pub job_id: String,
    pub status: String,
    pub crs: String,
    pub crs_label: String,
    pub metric_crs: String,
    pub wgs84_bbox: [f64; 4],
    pub native_gsd_m: f64,
    pub effective_preview_gsd_m: f64,
    pub coordinate_space: String,
    pub feature_counts: GeoVectorFeatureCounts,
    pub dropped_counts: GeoVectorDroppedCounts,
    pub stitched_seam_merges: usize,
    pub known_limitations: Vec<String>,
    pub output_files: Vec<String>,
    pub qa_overlay_png: Vec<u8>,
    pub manifest: Value,
}

fn is_symlink_path(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .ok()
        .is_some_and(|m| m.file_type().is_symlink())
}

fn reject_symlink_ancestors(path: &Path, msg: &str) -> Result<(), NativeGisError> {
    if path.as_os_str().is_empty() {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            msg,
        ));
    }
    check_no_symlink_ancestors(path, msg).map_err(|_| {
        NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, msg.to_owned())
    })?;
    if is_symlink_path(path) {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            msg,
        ));
    }
    Ok(())
}

fn open_regular_file_readonly_nofollow(
    path: &Path,
    symlink_err: &str,
    open_err: &str,
) -> Result<fs::File, NativeGisError> {
    if path.as_os_str().is_empty() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            open_err.to_owned(),
        ));
    }
    reject_symlink_ancestors(path, symlink_err)?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, open_err.to_owned())
            })?;
        let name = path.file_name().ok_or_else(|| {
            NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, open_err.to_owned())
        })?;
        let dir_fd =
            crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(parent, false, None)
                .map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("SYMLINK") || msg.contains("符号链接") {
                        NativeGisError::contract(
                            NativeGisErrorCode::DemInvalidRaster,
                            symlink_err.to_owned(),
                        )
                    } else {
                        NativeGisError::contract(
                            NativeGisErrorCode::DemInvalidRaster,
                            open_err.to_owned(),
                        )
                    }
                })?;
        crate::stream_ops::unix_dir_io::openat_readonly_nofollow(dir_fd.as_raw_fd(), name).map_err(
            |_| NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, open_err.to_owned()),
        )
    }
    #[cfg(not(unix))]
    {
        let file = OpenOptions::new().read(true).open(path).map_err(|_| {
            NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, open_err.to_owned())
        })?;
        let meta = file.metadata().map_err(|_| {
            NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, open_err.to_owned())
        })?;
        if !meta.file_type().is_file() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                open_err.to_owned(),
            ));
        }
        Ok(file)
    }
}

fn read_regular_file_bounded_nofollow(
    path: &Path,
    max_bytes: usize,
    missing_or_err_msg: &str,
) -> Result<Vec<u8>, NativeGisError> {
    let symlink_msg = format!(
        "UNSAFE_JOB_DIR: 拒绝读取包含符号链接路径的文件 ({})",
        path.display()
    );
    let file = open_regular_file_readonly_nofollow(path, &symlink_msg, missing_or_err_msg)?;
    let meta = file.metadata().map_err(|_| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            missing_or_err_msg.to_owned(),
        )
    })?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > max_bytes as u64 {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("文件体积越界或非普通文件（上限 {max_bytes} 字节）"),
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("读取文件失败: {e}"),
            )
        })?;
    if bytes.is_empty() || bytes.len() > max_bytes {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("文件体积越界或为空（上限 {max_bytes} 字节）"),
        ));
    }
    Ok(bytes)
}

/// Strictly validates PNG container signature, chunk lengths/CRCs, `IHDR` geometry,
/// and streaming zlib-compressed `IDAT` scanline payload & filter bytes.
pub fn validate_png_bytes_strict(bytes: &[u8]) -> Result<(u32, u32), String> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 33 || !bytes.starts_with(PNG_SIG) {
        return Err("INVALID_PNG: 缺少完整 PNG 文件头与结构块".to_owned());
    }
    let mut offset = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut bit_depth = 0u32;
    let mut color_type = 0u8;
    let mut interlace = 0u8;
    let mut saw_ihdr = false;
    let mut saw_plte = false;
    let mut saw_idat = false;
    let mut idat_finished = false;
    let mut saw_iend = false;
    let mut idat_slices: Vec<&[u8]> = Vec::new();

    while offset < bytes.len() {
        if saw_iend {
            return Err("INVALID_PNG: IEND 后存在多余数据".to_owned());
        }
        if offset + 12 > bytes.len() {
            return Err("INVALID_PNG: 块头不完整或被截断".to_owned());
        }
        let chunk_len = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        if chunk_len > MAX_TILE_PNG_BYTES {
            return Err("INVALID_PNG: 单块体积超出安全上限".to_owned());
        }
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(chunk_len)
            .ok_or_else(|| "INVALID_PNG: 块长度溢出".to_owned())?;
        let chunk_end = data_end
            .checked_add(4)
            .ok_or_else(|| "INVALID_PNG: 块尾溢出".to_owned())?;
        if chunk_end > bytes.len() {
            return Err("INVALID_PNG: 块载荷或 CRC 被截断".to_owned());
        }
        let ctype = &bytes[offset + 4..offset + 8];
        let cdata = &bytes[data_start..data_end];
        let expected_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        let mut crc = flate2::Crc::new();
        crc.update(ctype);
        crc.update(cdata);
        if crc.sum() != expected_crc {
            return Err("INVALID_PNG: 块 CRC-32 校验失败".to_owned());
        }

        if !saw_ihdr {
            if ctype != b"IHDR" || cdata.len() != 13 {
                return Err("INVALID_PNG: 首块必须为合法 13 字节 IHDR".to_owned());
            }
            width = u32::from_be_bytes([cdata[0], cdata[1], cdata[2], cdata[3]]);
            height = u32::from_be_bytes([cdata[4], cdata[5], cdata[6], cdata[7]]);
            bit_depth = u32::from(cdata[8]);
            color_type = cdata[9];
            let comp = cdata[10];
            let filt = cdata[11];
            interlace = cdata[12];
            if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
                return Err("INVALID_PNG: 图像宽高越界".to_owned());
            }
            if comp != 0 || filt != 0 || interlace > 1 {
                return Err("INVALID_PNG: 不支持的压缩/滤波/隔行模式".to_owned());
            }
            let valid_combo = match color_type {
                0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
                2 => matches!(bit_depth, 8 | 16),
                3 => matches!(bit_depth, 1 | 2 | 4 | 8),
                4 => matches!(bit_depth, 8 | 16),
                6 => matches!(bit_depth, 8 | 16),
                _ => false,
            };
            if !valid_combo {
                return Err("INVALID_PNG: 色彩类型与位深组合非法".to_owned());
            }
            saw_ihdr = true;
        } else {
            if saw_idat && ctype != b"IDAT" {
                idat_finished = true;
            }
            match ctype {
                b"IHDR" => return Err("INVALID_PNG: 存在重复 IHDR 块".to_owned()),
                b"PLTE" => {
                    if saw_plte
                        || saw_idat
                        || matches!(color_type, 0 | 4)
                        || cdata.is_empty()
                        || cdata.len() > 768
                        || cdata.len() % 3 != 0
                        || (color_type == 3 && (cdata.len() / 3) > (1usize << bit_depth))
                    {
                        return Err("INVALID_PNG: 非法 PLTE 调色板块".to_owned());
                    }
                    saw_plte = true;
                }
                b"IDAT" => {
                    if idat_finished {
                        return Err("INVALID_PNG: 非连续 IDAT 块".to_owned());
                    }
                    if color_type == 3 && !saw_plte {
                        return Err("INVALID_PNG: 索引色图像在 IDAT 前缺少 PLTE 块".to_owned());
                    }
                    saw_idat = true;
                    if !cdata.is_empty() {
                        idat_slices.push(cdata);
                    }
                }
                b"IEND" => {
                    if !cdata.is_empty() {
                        return Err("INVALID_PNG: IEND 块长度必须为 0".to_owned());
                    }
                    saw_iend = true;
                }
                _ => {
                    if !ctype.iter().all(|b| b.is_ascii_alphabetic()) {
                        return Err("INVALID_PNG: 检测到非法块类型标识".to_owned());
                    }
                    // Reject unrecognized critical chunks (bit 5 of first byte == 0); ignore ancillary only.
                    if (ctype[0] & 0x20) == 0 {
                        return Err(format!(
                            "INVALID_PNG: 存在未识别的关键 PNG 数据块 ({})",
                            String::from_utf8_lossy(ctype)
                        ));
                    }
                }
            }
        }
        offset = chunk_end;
    }

    if !saw_ihdr || !saw_idat || !saw_iend || idat_slices.is_empty() {
        return Err("INVALID_PNG: 缺少 IHDR、非空 IDAT 或 IEND 结束块".to_owned());
    }

    let spp: u64 = match color_type {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return Err("INVALID_PNG: 非法色彩通道".to_owned()),
    };
    let bpp = u64::from(bit_depth) * spp;
    let w64 = u64::from(width);
    let h64 = u64::from(height);
    let passes: &[(u64, u64, u64, u64)] = if interlace == 0 {
        &[(0, 1, 0, 1)]
    } else {
        &[
            (0, 8, 0, 8),
            (4, 8, 0, 8),
            (0, 4, 4, 8),
            (2, 4, 0, 4),
            (0, 2, 2, 4),
            (1, 2, 0, 2),
            (0, 1, 1, 2),
        ]
    };

    let mut pass_dims: Vec<(u64, usize)> = Vec::new();
    let mut expected_raw: u64 = 0;
    let mut max_row_stride = 0usize;
    for &(sx, dx, sy, dy) in passes {
        if w64 <= sx || h64 <= sy {
            continue;
        }
        let pw = (w64 - 1 - sx) / dx + 1;
        let ph = (h64 - 1 - sy) / dy + 1;
        let payload_bytes = pw
            .checked_mul(bpp)
            .and_then(|bits| bits.checked_add(7))
            .map(|bits| bits / 8)
            .ok_or_else(|| "INVALID_PNG: 扫描行宽度溢出".to_owned())?;
        let stride = usize::try_from(payload_bytes + 1)
            .map_err(|_| "INVALID_PNG: 扫描行缓冲超限".to_owned())?;
        expected_raw = expected_raw
            .checked_add(
                ph.checked_mul(payload_bytes + 1)
                    .ok_or_else(|| "INVALID_PNG: 像素总字节数溢出".to_owned())?,
            )
            .ok_or_else(|| "INVALID_PNG: 像素总字节数溢出".to_owned())?;
        if expected_raw > MAX_PNG_DECOMPRESSED_BYTES as u64 {
            return Err("INVALID_PNG: 解压后像素字节数超出安全上限".to_owned());
        }
        max_row_stride = max_row_stride.max(stride);
        pass_dims.push((ph, stride));
    }

    let mut decompressor = flate2::Decompress::new(true);
    let mut scratch = vec![0u8; 32 * 1024];
    let mut pass_idx = 0usize;
    let mut rows_left = pass_dims.first().map_or(0, |p| p.0);
    let mut row_stride = pass_dims.first().map_or(0, |p| p.1);
    let mut row_pos = 0usize;
    let mut total_decoded: u64 = 0;
    let mut stream_ended = false;

    let mut feed_decompressed = |out: &[u8]| -> Result<(), String> {
        if out.is_empty() {
            return Ok(());
        }
        total_decoded = total_decoded
            .checked_add(out.len() as u64)
            .ok_or_else(|| "INVALID_PNG: 解压字节数溢出".to_owned())?;
        if total_decoded > expected_raw {
            return Err("INVALID_PNG: IDAT 解压流包含多余字节".to_owned());
        }
        let mut cursor = 0usize;
        while cursor < out.len() {
            while rows_left == 0 {
                pass_idx += 1;
                let Some(&(next_h, next_stride)) = pass_dims.get(pass_idx) else {
                    return Err("INVALID_PNG: IDAT 解压像素超出图像尺寸".to_owned());
                };
                rows_left = next_h;
                row_stride = next_stride;
                row_pos = 0;
            }
            if row_pos == 0 {
                if out[cursor] > 4 {
                    return Err(format!("INVALID_PNG: 非法扫描行滤波字节 {}", out[cursor]));
                }
                row_pos = 1;
                cursor += 1;
                if row_pos >= row_stride {
                    rows_left -= 1;
                    row_pos = 0;
                }
            } else {
                let rem = row_stride - row_pos;
                let step = rem.min(out.len() - cursor);
                row_pos += step;
                cursor += step;
                if row_pos >= row_stride {
                    rows_left -= 1;
                    row_pos = 0;
                }
            }
        }
        Ok(())
    };

    for slice in &idat_slices {
        if slice.is_empty() {
            continue;
        }
        if stream_ended {
            return Err("INVALID_PNG: IDAT zlib 流结束后包含多余数据块".to_owned());
        }
        let mut in_off = 0usize;
        while in_off < slice.len() {
            let before_in = decompressor.total_in();
            let before_out = decompressor.total_out();
            let status = decompressor
                .decompress(
                    &slice[in_off..],
                    &mut scratch,
                    flate2::FlushDecompress::None,
                )
                .map_err(|e| format!("INVALID_PNG: IDAT zlib 解压失败: {e}"))?;
            let consumed = (decompressor.total_in() - before_in) as usize;
            let produced = (decompressor.total_out() - before_out) as usize;
            feed_decompressed(&scratch[..produced])?;
            in_off += consumed;
            match status {
                flate2::Status::StreamEnd => {
                    stream_ended = true;
                    if in_off < slice.len() {
                        return Err("INVALID_PNG: IDAT zlib 流结束后存在多余字节".to_owned());
                    }
                    break;
                }
                flate2::Status::Ok | flate2::Status::BufError => {
                    if consumed == 0 && produced == 0 {
                        if in_off < slice.len() {
                            return Err("INVALID_PNG: IDAT zlib 解压停滞".to_owned());
                        }
                        break;
                    }
                }
            }
        }
    }

    while !stream_ended {
        let before_out = decompressor.total_out();
        let status = decompressor
            .decompress(&[], &mut scratch, flate2::FlushDecompress::Finish)
            .map_err(|e| format!("INVALID_PNG: IDAT zlib 校验尾无效: {e}"))?;
        let produced = (decompressor.total_out() - before_out) as usize;
        feed_decompressed(&scratch[..produced])?;
        match status {
            flate2::Status::StreamEnd => {
                stream_ended = true;
            }
            flate2::Status::Ok | flate2::Status::BufError => {
                if produced == 0 {
                    return Err(
                        "INVALID_PNG: IDAT zlib 压缩流未正常终止（缺少 StreamEnd/Adler-32 校验尾）"
                            .to_owned(),
                    );
                }
            }
        }
    }

    while rows_left == 0 && pass_idx + 1 < pass_dims.len() {
        pass_idx += 1;
        rows_left = pass_dims[pass_idx].0;
        let _ = pass_dims[pass_idx].1;
        row_pos = 0;
    }
    if !stream_ended
        || total_decoded != expected_raw
        || rows_left != 0
        || row_pos != 0
        || pass_idx + 1 != pass_dims.len()
    {
        return Err("INVALID_PNG: IDAT 解压像素总数与 IHDR 尺寸不匹配".to_owned());
    }
    Ok((width, height))
}

fn next_prepare_revision() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = PREPARE_REV_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("rev-{}-{nanos}-{seq}", std::process::id())
}

fn next_artifact_revision() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = ARTIFACT_REV_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("art-{}-{nanos}-{seq}", std::process::id())
}

struct GeoVectorJobLockGuard {
    _in_process_guard: std::sync::MutexGuard<'static, ()>,
    _lock_file: fs::File,
}

fn acquire_geo_vector_job_lock(job_dir: &Path) -> Result<GeoVectorJobLockGuard, NativeGisError> {
    reject_symlink_ancestors(job_dir, "UNSAFE_JOB_DIR: 拒绝锁定符号链接路径下的任务目录")?;
    let parent = job_dir.parent().ok_or_else(|| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_JOB_DIR: 任务目录缺少有效父目录",
        )
    })?;
    reject_symlink_ancestors(parent, "UNSAFE_JOB_DIR: 拒绝在符号链接父目录创建锁文件")?;
    fs::create_dir_all(parent).map_err(|e| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("无法创建任务父目录: {e}"),
        )
    })?;
    reject_symlink_ancestors(parent, "UNSAFE_JOB_DIR: 父目录出现符号链接")?;
    let job_name = job_dir
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "UNSAFE_JOB_DIR: 无效任务目录名称",
            )
        })?;
    let lock_path = parent.join(format!(".{job_name}.gv.lock"));
    if is_symlink_path(&lock_path) {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_JOB_DIR: 拒绝打开符号链接任务锁文件",
        ));
    }
    let canonical_parent = fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    let lock_key = canonical_parent.join(format!(".{job_name}.gv.lock"));
    static IN_PROCESS_LOCKS: OnceLock<Mutex<HashMap<PathBuf, &'static Mutex<()>>>> =
        OnceLock::new();
    let per_job_mtx: &'static Mutex<()> = {
        let map_mtx = IN_PROCESS_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
        let mut map = map_mtx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&existing) = map.get(&lock_key) {
            existing
        } else {
            let leaked: &'static Mutex<()> = Box::leak(Box::new(Mutex::new(())));
            map.insert(lock_key, leaked);
            leaked
        }
    };
    let in_process_guard = per_job_mtx.lock().unwrap_or_else(|e| e.into_inner());
    let mut lock_opts = OpenOptions::new();
    lock_opts.create(true).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        lock_opts.custom_flags(libc::O_NOFOLLOW);
    }
    let lock_file = lock_opts.open(&lock_path).map_err(|e| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("无法打开任务排他锁文件: {e}"),
        )
    })?;
    lock_file.lock().map_err(|e| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("无法获取任务排他锁: {e}"),
        )
    })?;
    Ok(GeoVectorJobLockGuard {
        _in_process_guard: in_process_guard,
        _lock_file: lock_file,
    })
}

fn validate_safe_rel_subpath(rel: &str) -> Result<&Path, NativeGisError> {
    let p = Path::new(rel);
    if rel.trim().is_empty()
        || p.is_absolute()
        || p.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_JOB_DIR: 检测到非法相对产物路径",
        ));
    }
    Ok(p)
}

pub fn validate_geo_vector_annotations_input(
    coordinate_space: &str,
    annotations: &[GeoVectorAnnotationInput],
) -> Result<(), NativeGisError> {
    let _ = CoordinateSpace::parse(coordinate_space)?;
    if annotations.is_empty() || annotations.len() > 2000 {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "INVALID_ANNOTATIONS: annotations 数量须在 1..=2000 之间",
        ));
    }
    for (idx, ann) in annotations.iter().enumerate() {
        if !ann.confidence.is_finite() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("INVALID_ANNOTATIONS: 第 {idx} 条标注 confidence 为非有限数值"),
            ));
        }
        let kind = ann.geometry_type.trim().to_ascii_lowercase();
        match kind.as_str() {
            "polygon" => {
                if ann.vertices.len() < 3 {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("INVALID_ANNOTATIONS: 第 {idx} 条 polygon 顶点数少于 3"),
                    ));
                }
                if ann
                    .vertices
                    .iter()
                    .any(|p| !p[0].is_finite() || !p[1].is_finite())
                {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("INVALID_ANNOTATIONS: 第 {idx} 条 polygon 坐标包含非有限数值"),
                    ));
                }
                for hole in &ann.holes {
                    if hole.len() < 3 || hole.iter().any(|p| !p[0].is_finite() || !p[1].is_finite())
                    {
                        return Err(NativeGisError::contract(
                            NativeGisErrorCode::AoiGeometryInvalid,
                            format!("INVALID_ANNOTATIONS: 第 {idx} 条 polygon 孔洞顶点无效"),
                        ));
                    }
                }
            }
            "bbox" => {
                let Some(b) = ann.bbox else {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("INVALID_ANNOTATIONS: 第 {idx} 条 bbox 缺少 bbox 数组"),
                    ));
                };
                if b.iter().any(|v| !v.is_finite()) {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("INVALID_ANNOTATIONS: 第 {idx} 条 bbox 包含非有限数值"),
                    ));
                }
            }
            "line" | "polyline" | "linestring" => {
                if ann.vertices.len() < 2
                    || ann
                        .vertices
                        .iter()
                        .any(|p| !p[0].is_finite() || !p[1].is_finite())
                {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("INVALID_ANNOTATIONS: 第 {idx} 条线要素顶点数不足或含无效数值"),
                    ));
                }
            }
            "point" => {
                let pt = ann
                    .point
                    .or_else(|| ann.vertices.first().copied())
                    .ok_or_else(|| {
                        NativeGisError::contract(
                            NativeGisErrorCode::AoiGeometryInvalid,
                            format!("INVALID_ANNOTATIONS: 第 {idx} 条点要素缺少坐标"),
                        )
                    })?;
                if !pt[0].is_finite() || !pt[1].is_finite() {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::AoiGeometryInvalid,
                        format!("INVALID_ANNOTATIONS: 第 {idx} 条点要素包含非有限数值"),
                    ));
                }
            }
            other => {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    format!("INVALID_ANNOTATIONS: 不支持的几何类型 `{other}`"),
                ));
            }
        }
    }
    Ok(())
}

fn is_uncertain_publish_err(err: &NativeGisError) -> bool {
    err.to_string().contains("POST_PROMOTE_PUBLISH_UNCERTAIN")
}

#[cfg(unix)]
fn write_file_atomic_in_dir_fd(
    dst_dir_fd: std::os::unix::io::RawFd,
    dst_name: &std::ffi::OsStr,
    bytes: &[u8],
) -> Result<(), NativeGisError> {
    use crate::stream_ops::unix_dir_io;
    use std::os::unix::io::AsRawFd;

    let dst_existed =
        unix_dir_io::check_target_not_symlink_or_dir_anchored(dst_dir_fd.as_raw_fd(), dst_name)?;
    write_file_atomic_in_dir_fd_inner(dst_dir_fd.as_raw_fd(), dst_name, dst_existed, bytes)
}

#[cfg(unix)]
fn write_file_atomic_in_dir_fd_inner(
    dst_dir_fd: std::os::unix::io::RawFd,
    dst_name: &std::ffi::OsStr,
    dst_existed: bool,
    bytes: &[u8],
) -> Result<(), NativeGisError> {
    use crate::stream_ops::unix_dir_io;
    use std::ffi::OsString;
    use std::os::unix::io::AsRawFd;

    let file_name = dst_name.to_str().unwrap_or("artifact");
    let pid = std::process::id();
    let mut tmp_name: Option<OsString> = None;
    let mut handle_opt: Option<fs::File> = None;
    for _ in 0..16 {
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let cand = OsString::from(format!(".{file_name}.{pid}.{nanos}.{seq}.tmp"));
        match unix_dir_io::openat_exclusive_write(dst_dir_fd.as_raw_fd(), &cand) {
            Ok(f) => {
                tmp_name = Some(cand);
                handle_opt = Some(f);
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("独占创建临时产物失败: {e}"),
                ));
            }
        }
    }
    let tmp_name = tmp_name.ok_or_else(|| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "独占创建临时产物重试耗尽",
        )
    })?;
    let mut handle = handle_opt.ok_or_else(|| {
        NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, "临时产物句柄缺失")
    })?;

    if let Err(e) = handle
        .write_all(bytes)
        .and_then(|_| handle.flush())
        .and_then(|_| handle.sync_all())
    {
        drop(handle);
        let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &tmp_name);
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("写入临时产物失败: {e}"),
        ));
    }

    let st_handle = unix_dir_io::fstat_fd(handle.as_raw_fd()).map_err(|e| {
        let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &tmp_name);
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("读取临时产物 inode 失败: {e}"),
        )
    })?;
    let exp_dev = st_handle.st_dev as u64;
    let exp_ino = st_handle.st_ino as u64;

    let backup_name: Option<OsString> = if dst_existed {
        let mut chosen: Option<OsString> = None;
        for _ in 0..16 {
            let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
            let cand = OsString::from(format!(".{file_name}.{pid}.{seq}.bak.tmp"));
            match unix_dir_io::linkat_anchored(
                dst_dir_fd.as_raw_fd(),
                dst_name,
                dst_dir_fd.as_raw_fd(),
                &cand,
            ) {
                Ok(()) => {
                    chosen = Some(cand);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::ENOTSUP) | Some(libc::ENOSYS) | Some(libc::EPERM)
                    ) =>
                {
                    let mut orig = match unix_dir_io::openat_readonly_nofollow(
                        dst_dir_fd.as_raw_fd(),
                        dst_name,
                    ) {
                        Ok(f) => f,
                        Err(open_err) => {
                            drop(handle);
                            let _ =
                                unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &tmp_name);
                            return Err(NativeGisError::contract(
                                NativeGisErrorCode::DemInvalidRaster,
                                format!("备份原目标产物失败: {open_err}"),
                            ));
                        }
                    };
                    let mut bak_f =
                        match unix_dir_io::openat_exclusive_write(dst_dir_fd.as_raw_fd(), &cand) {
                            Ok(f) => f,
                            Err(ce) if ce.kind() == std::io::ErrorKind::AlreadyExists => continue,
                            Err(ce) => {
                                drop(handle);
                                let _ = unix_dir_io::unlinkat_anchored(
                                    dst_dir_fd.as_raw_fd(),
                                    &tmp_name,
                                );
                                return Err(NativeGisError::contract(
                                    NativeGisErrorCode::DemInvalidRaster,
                                    format!("创建原目标产物备份失败: {ce}"),
                                ));
                            }
                        };
                    if let Err(cp_err) =
                        std::io::copy(&mut orig, &mut bak_f).and_then(|_| bak_f.sync_all())
                    {
                        drop(bak_f);
                        drop(handle);
                        let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &cand);
                        let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &tmp_name);
                        return Err(NativeGisError::contract(
                            NativeGisErrorCode::DemInvalidRaster,
                            format!("写入原目标产物备份失败: {cp_err}"),
                        ));
                    }
                    chosen = Some(cand);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => {
                    drop(handle);
                    let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &tmp_name);
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        format!("硬链接备份原目标产物失败: {e}"),
                    ));
                }
            }
        }
        if chosen.is_none() {
            drop(handle);
            let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &tmp_name);
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "创建原目标产物备份名重试耗尽",
            ));
        }
        chosen
    } else {
        None
    };

    #[derive(Clone, Copy)]
    enum RestoreOutcome {
        RevertedDurably,
        RestoreSucceededSyncUncertain,
        RestoreFailed,
    }

    let sync_dir_fd = |fd: std::os::unix::io::RawFd| -> Result<(), NativeGisError> {
        let rc = unsafe { libc::fsync(fd) };
        if rc == 0 {
            return Ok(());
        }
        let io_err = std::io::Error::last_os_error();
        if matches!(
            io_err.raw_os_error(),
            Some(libc::EINVAL | libc::EROFS | libc::EOPNOTSUPP)
        ) {
            return Ok(());
        }
        Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("目录元数据刷盘失败: {io_err}"),
        ))
    };

    let restore_backup = |bak: &Option<OsString>| -> RestoreOutcome {
        let reverted = if let Some(ref b) = bak {
            unix_dir_io::renameat_anchored(
                dst_dir_fd.as_raw_fd(),
                b,
                dst_dir_fd.as_raw_fd(),
                dst_name,
            )
            .is_ok()
        } else {
            match unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), dst_name) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                Err(_) => false,
            }
        };
        if !reverted {
            RestoreOutcome::RestoreFailed
        } else if sync_dir_fd(dst_dir_fd.as_raw_fd()).is_ok() {
            RestoreOutcome::RevertedDurably
        } else {
            RestoreOutcome::RestoreSucceededSyncUncertain
        }
    };

    let format_uncertain_or_reverted = |kind: &str,
                                        outcome: RestoreOutcome,
                                        detail: Option<&str>|
     -> NativeGisError {
        let suffix = detail.map(|d| format!(": {d}")).unwrap_or_default();
        let msg = match (outcome, backup_name.is_some()) {
            (RestoreOutcome::RevertedDurably, _) => format!("{kind} (已回滚){suffix}"),
            (RestoreOutcome::RestoreSucceededSyncUncertain, true) => {
                format!("POST_PROMOTE_PUBLISH_UNCERTAIN: {kind} (backup restored; dir sync uncertain){suffix}")
            }
            (RestoreOutcome::RestoreSucceededSyncUncertain, false) => {
                format!(
                    "POST_PROMOTE_PUBLISH_UNCERTAIN: {kind} (unlinked; dir sync uncertain){suffix}"
                )
            }
            (RestoreOutcome::RestoreFailed, true) => {
                format!("POST_PROMOTE_PUBLISH_UNCERTAIN: {kind} (backup preserved){suffix}")
            }
            (RestoreOutcome::RestoreFailed, false) => {
                format!(
                    "POST_PROMOTE_PUBLISH_UNCERTAIN: {kind} (destination state uncertain){suffix}"
                )
            }
        };
        NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, msg)
    };

    if let Err(e) = unix_dir_io::renameat_anchored(
        dst_dir_fd.as_raw_fd(),
        &tmp_name,
        dst_dir_fd.as_raw_fd(),
        dst_name,
    ) {
        drop(handle);
        let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), &tmp_name);
        if let Some(ref b) = backup_name {
            let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), b);
        }
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("原子落盘产物失败: {e}"),
        ));
    }

    match unix_dir_io::fstatat_nofollow(dst_dir_fd.as_raw_fd(), dst_name) {
        Ok(Some(st))
            if unix_dir_io::is_reg_stat(&st)
                && st.st_dev as u64 == exp_dev
                && st.st_ino as u64 == exp_ino => {}
        _ => {
            let outcome = restore_backup(&backup_name);
            drop(handle);
            return Err(format_uncertain_or_reverted(
                "原子替换后检测到目标文件 inode 不一致",
                outcome,
                None,
            ));
        }
    }

    if let Err(err) = sync_dir_fd(dst_dir_fd.as_raw_fd()) {
        let outcome = restore_backup(&backup_name);
        drop(handle);
        return Err(format_uncertain_or_reverted(
            "目录元数据刷盘失败",
            outcome,
            Some(&err.to_string()),
        ));
    }

    if let Some(ref b) = backup_name {
        let _ = unix_dir_io::unlinkat_anchored(dst_dir_fd.as_raw_fd(), b);
    }
    drop(handle);
    let _ = sync_dir_fd(dst_dir_fd.as_raw_fd());
    Ok(())
}

#[cfg(any(not(unix), test))]
fn write_file_atomic(path: &Path, bytes: &[u8]) -> Result<(), NativeGisError> {
    if path.as_os_str().is_empty() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "目标产物路径非法，拒绝写入",
        ));
    }
    let Some(dst_name) = path.file_name() else {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "目标产物缺少有效文件名",
        ));
    };
    let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "目标产物缺少有效父目录",
        ));
    };

    #[cfg(unix)]
    {
        use crate::stream_ops::unix_dir_io;
        use std::os::unix::io::AsRawFd;
        let dst_dir_fd = unix_dir_io::open_dir_anchored_nofollow(parent, true, None)?;
        write_file_atomic_in_dir_fd(dst_dir_fd.as_raw_fd(), dst_name, bytes)
    }

    #[cfg(not(unix))]
    {
        reject_symlink_ancestors(path, "UNSAFE_JOB_DIR: 拒绝覆盖或经过符号链接路径写入产物")?;
        reject_symlink_ancestors(parent, "UNSAFE_JOB_DIR: 拒绝写入符号链接父目录")?;
        fs::create_dir_all(parent).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法创建输出目录: {e}"),
            )
        })?;
        reject_symlink_ancestors(parent, "UNSAFE_JOB_DIR: 输出父目录包含符号链接，已拒绝写入")?;
        let file_name = dst_name.to_str().unwrap_or("artifact");
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let tmp = parent.join(format!(
            ".{file_name}.{}.{nanos}.{seq}.tmp",
            std::process::id()
        ));
        let mut handle = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| {
                NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("独占创建临时产物失败: {e}"),
                )
            })?;
        if let Err(e) = handle
            .write_all(bytes)
            .and_then(|_| handle.flush())
            .and_then(|_| handle.sync_all())
        {
            drop(handle);
            let _ = fs::remove_file(&tmp);
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("写入临时产物失败: {e}"),
            ));
        }
        drop(handle);
        if is_symlink_path(path) {
            let _ = fs::remove_file(&tmp);
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "原子替换前检测到目标路径已变为符号链接",
            ));
        }
        fs::rename(&tmp, path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("原子落盘产物失败: {e}"),
            )
        })?;
        Ok(())
    }
}

fn c_path(path: &Path) -> Result<CString, NativeGisError> {
    let text = path.to_str().ok_or_else(|| {
        NativeGisError::contract(NativeGisErrorCode::DemInvalidRaster, "栅格路径编码无效")
    })?;
    CString::new(text).map_err(|_| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "栅格路径包含无效空字符",
        )
    })
}

fn is_identity_or_degenerate_geotransform(tf: &[f64; 6]) -> bool {
    if !tf.iter().all(|v| v.is_finite()) {
        return true;
    }
    let det = tf[1] * tf[5] - tf[2] * tf[4];
    if !det.is_finite() || det.abs() <= 1e-20 {
        return true;
    }
    tf[0].abs() <= 1e-12
        && (tf[1] - 1.0).abs() <= 1e-12
        && tf[2].abs() <= 1e-12
        && tf[3].abs() <= 1e-12
        && tf[4].abs() <= 1e-12
        && ((tf[5] - 1.0).abs() <= 1e-12 || (tf[5] + 1.0).abs() <= 1e-12)
}

fn affine_pixel_to_geo(tf: &[f64; 6], col: f64, row: f64) -> (f64, f64) {
    (
        tf[0] + col * tf[1] + row * tf[2],
        tf[3] + col * tf[4] + row * tf[5],
    )
}

fn affine_geo_to_pixel(tf: &[f64; 6], x: f64, y: f64) -> Option<(f64, f64)> {
    let det = tf[1] * tf[5] - tf[2] * tf[4];
    if !det.is_finite() || det.abs() <= 1e-20 {
        return None;
    }
    let dx = x - tf[0];
    let dy = y - tf[3];
    let col = (tf[5] * dx - tf[2] * dy) / det;
    let row = (-tf[4] * dx + tf[1] * dy) / det;
    (col.is_finite() && row.is_finite()).then_some((col, row))
}

fn bounds_from_pixel_rect(tf: &[f64; 6], x0: f64, y0: f64, x1: f64, y1: f64) -> [f64; 4] {
    let corners = [
        affine_pixel_to_geo(tf, x0, y0),
        affine_pixel_to_geo(tf, x1, y0),
        affine_pixel_to_geo(tf, x1, y1),
        affine_pixel_to_geo(tf, x0, y1),
    ];
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (cx, cy) in corners {
        min_x = min_x.min(cx);
        max_x = max_x.max(cx);
        min_y = min_y.min(cy);
        max_y = max_y.max(cy);
    }
    [min_x, min_y, max_x, max_y]
}

fn transform_bbox(
    transformer: &ProjTransformer,
    bounds: [f64; 4],
) -> Result<[f64; 4], NativeGisError> {
    let mx = 0.5 * (bounds[0] + bounds[2]);
    let my = 0.5 * (bounds[1] + bounds[3]);
    let samples = [
        (bounds[0], bounds[1]),
        (bounds[2], bounds[1]),
        (bounds[2], bounds[3]),
        (bounds[0], bounds[3]),
        (mx, bounds[1]),
        (mx, bounds[3]),
        (bounds[0], my),
        (bounds[2], my),
    ];
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (sx, sy) in samples {
        let (tx, ty) = transformer.transform_xy(sx, sy)?;
        min_x = min_x.min(tx);
        max_x = max_x.max(tx);
        min_y = min_y.min(ty);
        max_y = max_y.max(ty);
    }
    if !(min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite()) {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemReprojectionFailed,
            "边界坐标转换结果为非有限值",
        ));
    }
    Ok([min_x, min_y, max_x, max_y])
}

fn short_crs_label(crs: &str) -> String {
    let trimmed = crs.trim();
    if trimmed.len() <= 32 && trimmed.to_ascii_uppercase().starts_with("EPSG:") {
        return trimmed.to_ascii_uppercase();
    }
    // Extract trailing AUTHORITY["EPSG","32650"] or ID["EPSG",32650] when present in WKT
    let upper = trimmed.to_ascii_uppercase();
    for marker in ["AUTHORITY[\"EPSG\",\"", "ID[\"EPSG\","] {
        if let Some(pos) = upper.rfind(marker) {
            let tail = &trimmed[pos + marker.len()..];
            let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                return format!("EPSG:{digits}");
            }
        }
    }
    if is_wgs84_geographic_crs(trimmed) {
        return "EPSG:4326".to_owned();
    }
    if trimmed.chars().count() <= 48 {
        trimmed.to_owned()
    } else {
        let prefix: String = trimmed.chars().take(45).collect();
        format!("{prefix}...")
    }
}

fn is_web_mercator_crs(crs: &str) -> bool {
    let upper = crs.to_ascii_uppercase();
    upper == "EPSG:3857"
        || upper.contains("PSEUDO-MERCATOR")
        || upper.contains("POPULAR VISUALISATION PSEUDO MERCATOR")
        || upper.contains("EPSG\",\"3857")
        || upper.contains("EPSG\",3857")
}

fn is_projected_metric_crs(crs: &str) -> bool {
    let upper = crs.trim().to_ascii_uppercase();
    if is_wgs84_geographic_crs(&upper) || is_web_mercator_crs(&upper) {
        return false;
    }
    if let Some(code_str) = upper.strip_prefix("EPSG:") {
        if let Ok(code) = code_str.trim().parse::<u32>() {
            // Common metric projected EPSG ranges: WGS84 UTM, CGCS2000 GK, Albers/UTM zones
            return (32601..=32660).contains(&code)
                || (32701..=32760).contains(&code)
                || (4491..=4554).contains(&code)
                || matches!(code, 3413 | 3031 | 3035 | 5070 | 2154);
        }
        return false;
    }
    let has_proj = upper.contains("PROJCS[") || upper.contains("PROJCRS[");
    let has_metre = upper.contains("UNIT[\"METRE\"")
        || upper.contains("UNIT[\"METER\"")
        || upper.contains("LENGTHUNIT[\"METRE\"")
        || upper.contains("LENGTHUNIT[\"METER\"");
    let has_foot = upper.contains("FOOT") || upper.contains("FEET");
    has_proj && has_metre && !has_foot
}

fn derive_metric_crs(source_crs: &str, wgs84_bbox: [f64; 4]) -> String {
    if is_projected_metric_crs(source_crs) {
        return source_crs.to_owned();
    }
    let center_lon = 0.5 * (wgs84_bbox[0] + wgs84_bbox[2]);
    let center_lat = 0.5 * (wgs84_bbox[1] + wgs84_bbox[3]);
    if center_lat > 84.0 {
        return "EPSG:3413".to_owned();
    }
    if center_lat < -80.0 {
        return "EPSG:3031".to_owned();
    }
    let zone = (((center_lon + 180.0) / 6.0).floor() as i32).clamp(0, 59) + 1;
    if center_lat >= 0.0 {
        format!("EPSG:{}", 32600 + zone)
    } else {
        format!("EPSG:{}", 32700 + zone)
    }
}

fn percentile_from_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let clamped = p.clamp(0.0, 1.0);
    let idx = ((sorted.len() - 1) as f64 * clamped).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

#[allow(clippy::too_many_arguments)]
unsafe fn read_window_bands_f64(
    runtime: &NativeGisRuntime,
    ds: Dataset,
    bands: &[usize],
    x_off: c_int,
    y_off: c_int,
    win_w: c_int,
    win_h: c_int,
    out_w: c_int,
    out_h: c_int,
) -> Result<(Vec<Vec<f64>>, Vec<bool>), NativeGisError> {
    let get_band = *runtime.gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")?;
    let get_nd = *runtime.gdal_symbol::<GdalGetRasterNoDataValue>(b"GDALGetRasterNoDataValue\0")?;
    let get_scale = *runtime.gdal_symbol::<GdalGetRasterScale>(b"GDALGetRasterScale\0")?;
    let get_offset = *runtime.gdal_symbol::<GdalGetRasterOffset>(b"GDALGetRasterOffset\0")?;
    let raster_io = *runtime.gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")?;

    let npx = (out_w as usize) * (out_h as usize);
    let mut channels: Vec<Vec<f64>> = Vec::with_capacity(bands.len());
    let mut valid_mask = vec![true; npx];

    for &band_idx in bands {
        let band = get_band(ds, band_idx as c_int);
        if band.is_null() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法读取栅格第 {band_idx} 波段"),
            ));
        }
        let mut has_nd = 0;
        let nd_val = get_nd(band, &mut has_nd);
        let nodata = (has_nd != 0 && nd_val.is_finite()).then_some(nd_val);
        let mut has_scale = 0;
        let scale_val = get_scale(band, &mut has_scale);
        let scale = if has_scale != 0 && scale_val.is_finite() && scale_val != 0.0 {
            scale_val
        } else {
            1.0
        };
        let mut has_offset = 0;
        let offset_val = get_offset(band, &mut has_offset);
        let offset = if has_offset != 0 && offset_val.is_finite() {
            offset_val
        } else {
            0.0
        };

        let mut buf = vec![0.0f32; npx];
        if raster_io(
            band,
            GDAL_READ,
            x_off,
            y_off,
            win_w,
            win_h,
            buf.as_mut_ptr().cast(),
            out_w,
            out_h,
            GDAL_FLOAT32,
            0,
            0,
        ) != 0
        {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("GDAL 读取第 {band_idx} 波段像元窗口失败"),
            ));
        }
        let mut scaled = Vec::with_capacity(npx);
        for (i, &raw) in buf.iter().enumerate() {
            let v = f64::from(raw);
            let is_nd = !v.is_finite()
                || nodata.is_some_and(|nd| {
                    let tol = (nd.abs() * 1e-5).max(1e-5);
                    (v - nd).abs() <= tol
                });
            if is_nd {
                valid_mask[i] = false;
                scaled.push(f64::NAN);
            } else {
                scaled.push(v * scale + offset);
            }
        }
        channels.push(scaled);
    }
    Ok((channels, valid_mask))
}

fn compute_global_stretch(channels: &[Vec<f64>], valid_mask: &[bool]) -> Vec<[f64; 2]> {
    let mut stretch = Vec::with_capacity(channels.len());
    for chan in channels {
        let mut vals: Vec<f64> = chan
            .iter()
            .zip(valid_mask.iter())
            .filter_map(|(&v, &ok)| (ok && v.is_finite()).then_some(v))
            .collect();
        if vals.is_empty() {
            stretch.push([0.0, 1.0]);
            continue;
        }
        vals.sort_by(|a, b| a.total_cmp(b));
        let mut lo = percentile_from_sorted(&vals, 0.02);
        let mut hi = percentile_from_sorted(&vals, 0.98);
        if !lo.is_finite() || !hi.is_finite() || (hi - lo).abs() <= 1e-9 {
            lo = *vals.first().unwrap_or(&0.0);
            hi = *vals.last().unwrap_or(&1.0);
        }
        if (hi - lo).abs() <= 1e-9 {
            hi = lo + 1.0;
        }
        stretch.push([lo, hi]);
    }
    stretch
}

fn render_channels_to_rgba(
    channels: &[Vec<f64>],
    valid_mask: &[bool],
    stretch: &[[f64; 2]],
) -> Vec<u8> {
    let npx = valid_mask.len();
    let mut rgba = vec![0u8; npx * 4];
    let map_u8 = |v: f64, bounds: [f64; 2]| -> u8 {
        if !v.is_finite() {
            return 0;
        }
        let span = (bounds[1] - bounds[0]).max(1e-9);
        (((v - bounds[0]) / span).clamp(0.0, 1.0) * 255.0).round() as u8
    };
    if channels.len() >= 3 {
        for i in 0..npx {
            if !valid_mask[i] {
                rgba[i * 4 + 3] = 255;
                continue;
            }
            rgba[i * 4] = map_u8(channels[0][i], stretch[0]);
            rgba[i * 4 + 1] = map_u8(channels[1][i], stretch[1]);
            rgba[i * 4 + 2] = map_u8(channels[2][i], stretch[2]);
            rgba[i * 4 + 3] = 255;
        }
    } else if let Some(gray) = channels.first() {
        let b = stretch.first().copied().unwrap_or([0.0, 1.0]);
        for i in 0..npx {
            if !valid_mask[i] {
                rgba[i * 4 + 3] = 255;
                continue;
            }
            let g = map_u8(gray[i], b);
            rgba[i * 4] = g;
            rgba[i * 4 + 1] = g;
            rgba[i * 4 + 2] = g;
            rgba[i * 4 + 3] = 255;
        }
    }
    rgba
}

fn encode_bounded_png(
    width: u32,
    height: u32,
    rgba: &[u8],
    max_bytes: usize,
) -> Result<(u32, u32, Vec<u8>), NativeGisError> {
    let mut cur_w = width;
    let mut cur_h = height;
    let mut cur_rgba = rgba.to_vec();
    for _ in 0..4 {
        let png = encode_rgba_png(cur_w, cur_h, &cur_rgba)?;
        if png.len() <= max_bytes || cur_w <= 256 || cur_h <= 256 {
            if png.len() > max_bytes {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!(
                        "渲染后的 PNG 体积 ({} bytes) 仍超过单图上限 ({max_bytes} bytes)",
                        png.len()
                    ),
                ));
            }
            return Ok((cur_w, cur_h, png));
        }
        let next_w = ((cur_w as f64 * 0.75).round() as u32).max(256);
        let next_h = ((cur_h as f64 * 0.75).round() as u32).max(256);
        let mut down = vec![0u8; (next_w as usize) * (next_h as usize) * 4];
        for y in 0..next_h {
            let sy = (((y as f64) + 0.5) * (cur_h as f64) / (next_h as f64)).floor() as u32;
            let sy = sy.min(cur_h - 1);
            for x in 0..next_w {
                let sx = (((x as f64) + 0.5) * (cur_w as f64) / (next_w as f64)).floor() as u32;
                let sx = sx.min(cur_w - 1);
                let src_i = ((sy as usize) * (cur_w as usize) + (sx as usize)) * 4;
                let dst_i = ((y as usize) * (next_w as usize) + (x as usize)) * 4;
                down[dst_i..dst_i + 4].copy_from_slice(&cur_rgba[src_i..src_i + 4]);
            }
        }
        cur_w = next_w;
        cur_h = next_h;
        cur_rgba = down;
    }
    let png = encode_rgba_png(cur_w, cur_h, &cur_rgba)?;
    if png.len() > max_bytes {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!(
                "渲染后的 PNG 体积 ({} bytes) 仍超过单图上限 ({max_bytes} bytes)",
                png.len()
            ),
        ));
    }
    Ok((cur_w, cur_h, png))
}

fn estimate_tile_grid_count(
    src_w: u32,
    src_h: u32,
    tile_size: u32,
    overlap: u32,
) -> Result<usize, NativeGisError> {
    let step = tile_size.saturating_sub(overlap).max(1);
    let est_axis = |total: u32| -> usize {
        if total <= tile_size {
            1
        } else {
            1 + (total - tile_size).div_ceil(step) as usize
        }
    };
    let nx = est_axis(src_w);
    let ny = est_axis(src_h);
    nx.checked_mul(ny).ok_or_else(|| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "瓦片网格数量溢出允许范围",
        )
    })
}

fn build_tile_grid(
    src_w: u32,
    src_h: u32,
    tile_size: u32,
    overlap: u32,
    max_preview_dim: u32,
    geotransform: &[f64; 6],
    to_wgs84: &ProjTransformer,
) -> Result<Vec<GeoVectorTileMeta>, NativeGisError> {
    let step = tile_size.saturating_sub(overlap).max(1);
    let make_axis = |total: u32| -> Vec<(u32, u32)> {
        if total <= tile_size {
            return vec![(0, total)];
        }
        let mut spans = Vec::new();
        let mut pos = 0u32;
        loop {
            if pos + tile_size >= total {
                let start = total.saturating_sub(tile_size);
                let len = total - start;
                if spans.last().copied() != Some((start, len)) {
                    spans.push((start, len));
                }
                break;
            }
            spans.push((pos, tile_size));
            pos = pos.saturating_add(step);
        }
        spans
    };

    let xs = make_axis(src_w);
    let ys = make_axis(src_h);
    let mut tiles = Vec::with_capacity(xs.len() * ys.len());
    for (r_idx, &(y_off, h)) in ys.iter().enumerate() {
        for (c_idx, &(x_off, w)) in xs.iter().enumerate() {
            let scale = ((max_preview_dim as f64) / (w.max(h) as f64)).min(1.0);
            let preview_w = ((w as f64 * scale).round() as u32).max(1);
            let preview_h = ((h as f64 * scale).round() as u32).max(1);
            let native_rect = bounds_from_pixel_rect(
                geotransform,
                f64::from(x_off),
                f64::from(y_off),
                f64::from(x_off + w),
                f64::from(y_off + h),
            );
            let wgs84_bbox = transform_bbox(to_wgs84, native_rect)?;
            tiles.push(GeoVectorTileMeta {
                tile_id: format!("tile_{r_idx}_{c_idx}"),
                row: r_idx as u32,
                col: c_idx as u32,
                x_offset: x_off,
                y_offset: y_off,
                width: w,
                height: h,
                preview_width: preview_w,
                preview_height: preview_h,
                sx: f64::from(w) / f64::from(preview_w),
                sy: f64::from(h) / f64::from(preview_h),
                wgs84_bbox,
                png_rendered: false,
            });
        }
    }
    Ok(tiles)
}

fn compute_streaming_file_sha256_bounded_nofollow(
    path: &Path,
) -> Result<([u8; 32], u64), NativeGisError> {
    let mut f = open_regular_file_readonly_nofollow(
        path,
        "SSRF_REJECTED_RASTER_SYMLINK: 拒绝通过符号链接读取源栅格",
        "无法读取源栅格文件校验指纹",
    )?;
    let meta = f.metadata().map_err(|_| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "无法读取源栅格文件元数据",
        )
    })?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_STAGED_RASTER_BYTES {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "源栅格文件体积越界或非普通文件",
        ));
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut head_prefix = Vec::with_capacity(512);
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf).map_err(|_| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "读取源栅格完整校验数据失败",
            )
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_STAGED_RASTER_BYTES {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "源栅格文件在读取过程中超出安全上限",
            ));
        }
        if head_prefix.len() < 512 {
            let take = (512 - head_prefix.len()).min(n);
            head_prefix.extend_from_slice(&buf[..take]);
        }
        hasher.update(&buf[..n]);
    }
    if String::from_utf8_lossy(&head_prefix)
        .to_ascii_lowercase()
        .contains("<vrtdataset")
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_VRT_SOURCE: 检测到伪装的 GDAL VRT XML 文件头，已拒绝加载",
        ));
    }
    Ok((hasher.finalize().into(), total))
}

fn sha256_hex(digest: &[u8; 32]) -> String {
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn compute_raster_source_fingerprint(
    path: &Path,
    width: u32,
    height: u32,
    band_count: u32,
) -> Result<String, NativeGisError> {
    let (content_sha, len) = compute_streaming_file_sha256_bounded_nofollow(path)?;
    let mut hasher = Sha256::new();
    hasher.update(len.to_le_bytes());
    hasher.update(width.to_le_bytes());
    hasher.update(height.to_le_bytes());
    hasher.update(band_count.to_le_bytes());
    hasher.update(content_sha);
    let digest: [u8; 32] = hasher.finalize().into();
    Ok(sha256_hex(&digest))
}

const MAX_STAGED_RASTER_BYTES: u64 = 512 * 1024 * 1024;

struct TempSnapshotGuard {
    path: PathBuf,
}

impl Drop for TempSnapshotGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub fn validate_override_crs_syntax(crs: &str) -> Result<(), NativeGisError> {
    let trimmed = crs.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 || trimmed.chars().any(char::is_control) {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "INVALID_OVERRIDE_CRS: override_crs 不能为空、超过 4096 字符或包含控制字符",
        ));
    }
    let upper = trimmed.to_ascii_uppercase();
    let valid_epsg = upper
        .strip_prefix("EPSG:")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()));
    let valid_prefix = valid_epsg
        || upper.starts_with("OGC:")
        || upper.starts_with("PROJCS[")
        || upper.starts_with("GEOGCS[")
        || upper.starts_with("PROJCRS[")
        || upper.starts_with("GEOGCRS[")
        || upper.starts_with("COMPOUNDCRS[")
        || upper.starts_with("BOUNDCRS[")
        || trimmed.starts_with("+proj=");
    if !valid_prefix {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            format!(
                "INVALID_OVERRIDE_CRS: 不支持的 override_crs 格式 ({trimmed})，请使用 EPSG:<id> / WKT / +proj="
            ),
        ));
    }
    Ok(())
}

fn stage_verified_source_snapshot(
    input_path: &Path,
    expected_sha256: Option<&str>,
) -> Result<TempSnapshotGuard, NativeGisError> {
    reject_symlink_ancestors(
        input_path,
        "SSRF_REJECTED_RASTER_SYMLINK: 拒绝通过符号链接或符号链接祖先目录读取源栅格",
    )?;
    let raw_input_str = input_path.to_string_lossy();
    let lower_input = raw_input_str.trim().to_ascii_lowercase();
    if lower_input.starts_with("/vsi")
        || lower_input.starts_with("http://")
        || lower_input.starts_with("https://")
        || input_path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("vrt"))
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_VRT_SOURCE: 禁止加载 VRT 或 GDAL /vsi* 虚拟路径",
        ));
    }
    let mut src_file = open_regular_file_readonly_nofollow(
        input_path,
        "SSRF_REJECTED_RASTER_SYMLINK: 拒绝通过符号链接读取源栅格",
        "待矢量化栅格文件不存在或不可安全读取",
    )?;
    let meta = src_file.metadata().map_err(|_| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "无法读取源栅格文件元数据",
        )
    })?;
    if !meta.file_type().is_file() || meta.len() == 0 {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "待矢量化栅格文件为空或不是普通文件",
        ));
    }
    if meta.len() > MAX_STAGED_RASTER_BYTES {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!(
                "RASTER_SOURCE_TOO_LARGE: 源栅格文件 ({} bytes) 超出安全快照上限 ({MAX_STAGED_RASTER_BYTES} bytes)",
                meta.len()
            ),
        ));
    }

    let ext = input_path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 16 && s.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("bin");
    let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let snap_dir = fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
    let mut snap_opts = OpenOptions::new();
    snap_opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        snap_opts.mode(0o600);
    }
    let snap_path = snap_dir.join(format!("eostage_gv_src_{}_{seq}.{ext}", std::process::id()));
    let mut snap_file = snap_opts.open(&snap_path).map_err(|e| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("无法创建源栅格安全只读快照: {e}"),
        )
    })?;
    let guard = TempSnapshotGuard { path: snap_path };

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut total: u64 = 0;
    let mut head_prefix = Vec::with_capacity(512);
    loop {
        let n = src_file.read(&mut buf).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("读取源栅格快照失败: {e}"),
            )
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_STAGED_RASTER_BYTES {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "RASTER_SOURCE_TOO_LARGE: 源栅格在读取过程中超出安全上限",
            ));
        }
        if head_prefix.len() < 512 {
            let take = (512 - head_prefix.len()).min(n);
            head_prefix.extend_from_slice(&buf[..take]);
        }
        hasher.update(&buf[..n]);
        snap_file.write_all(&buf[..n]).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("写入源栅格快照失败: {e}"),
            )
        })?;
    }
    snap_file.flush().map_err(|e| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("刷新源栅格快照失败: {e}"),
        )
    })?;
    drop(snap_file);

    let sniff = String::from_utf8_lossy(&head_prefix).to_ascii_lowercase();
    if sniff.contains("<vrtdataset") {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_VRT_SOURCE: 检测到伪装的 GDAL VRT XML 文件头，已拒绝加载",
        ));
    }

    if let Some(expected_raw) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        let digest: [u8; 32] = hasher.finalize().into();
        let mut actual_hex = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut actual_hex, "{b:02x}");
        }
        if !actual_hex.eq_ignore_ascii_case(expected_raw) {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!(
                    "GEO_VECTOR_SOURCE_CHANGED_AFTER_APPROVAL: 源栅格在预检审批后发生变化（expected={expected_raw}, actual={actual_hex}），已拒绝执行"
                ),
            ));
        }
    }

    Ok(guard)
}

fn open_safe_geo_vector_source_dataset(
    runtime: &NativeGisRuntime,
    input_path: &Path,
) -> Result<DatasetGuard, NativeGisError> {
    reject_symlink_ancestors(
        input_path,
        "SSRF_REJECTED_RASTER_SYMLINK: 拒绝通过符号链接或符号链接祖先目录读取源栅格",
    )?;
    let raw_input_str = input_path.to_string_lossy();
    let lower_input = raw_input_str.trim().to_ascii_lowercase();
    if lower_input.starts_with("/vsi")
        || lower_input.starts_with("http://")
        || lower_input.starts_with("https://")
        || input_path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("vrt"))
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_VRT_SOURCE: 禁止加载 VRT 或 GDAL /vsi* 虚拟路径",
        ));
    }
    if !input_path.is_file() {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "待矢量化栅格文件不存在或不可读",
        ));
    }
    {
        let mut head_buf = [0u8; 512];
        let mut f = open_regular_file_readonly_nofollow(
            input_path,
            "SSRF_REJECTED_RASTER_SYMLINK: 拒绝通过符号链接读取源栅格",
            "无法读取待矢量化栅格文件头",
        )?;
        let n = f.read(&mut head_buf).unwrap_or(0);
        let sniff = String::from_utf8_lossy(&head_buf[..n]).to_ascii_lowercase();
        if sniff.contains("<vrtdataset") {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "SSRF_REJECTED_VRT_SOURCE: 检测到伪装的 GDAL VRT XML 文件头，已拒绝加载",
            ));
        }
    }
    let raster_c = c_path(input_path)?;
    let allowed_driver_names = [
        CString::new("GTiff").expect("static GDAL driver"),
        CString::new("PNG").expect("static GDAL driver"),
        CString::new("JPEG").expect("static GDAL driver"),
        CString::new("ENVI").expect("static GDAL driver"),
        CString::new("HFA").expect("static GDAL driver"),
        CString::new("JP2OpenJPEG").expect("static GDAL driver"),
        CString::new("WEBP").expect("static GDAL driver"),
    ];
    let allowed_driver_ptrs = [
        allowed_driver_names[0].as_ptr(),
        allowed_driver_names[1].as_ptr(),
        allowed_driver_names[2].as_ptr(),
        allowed_driver_names[3].as_ptr(),
        allowed_driver_names[4].as_ptr(),
        allowed_driver_names[5].as_ptr(),
        allowed_driver_names[6].as_ptr(),
        std::ptr::null(),
    ];
    unsafe {
        configure_gdal_runtime_for_source(runtime, false)?;
        let open = *runtime.gdal_symbol::<GdalOpenEx>(b"GDALOpenEx\0")?;
        let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0")?;
        let get_driver = *runtime.gdal_symbol::<GdalGetDatasetDriver>(b"GDALGetDatasetDriver\0")?;
        let get_desc = *runtime.gdal_symbol::<GdalGetDescription>(b"GDALGetDescription\0")?;

        let ds = open(
            raster_c.as_ptr(),
            GDAL_OF_RASTER | GDAL_ACCESS_READ_ONLY,
            allowed_driver_ptrs.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if ds.is_null() {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "GDAL 无法通过受限栅格驱动打开该文件",
            ));
        }
        let guard = DatasetGuard { ds, close };
        let drv = get_driver(guard.ds);
        let drv_name = if drv.is_null() {
            String::new()
        } else {
            let ptr = get_desc(drv);
            if ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(ptr)
                    .to_string_lossy()
                    .trim()
                    .to_ascii_uppercase()
            }
        };
        if drv_name == "VRT" || drv_name == "HTTP" || drv_name == "WMS" || drv_name == "WMTS" {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("SSRF_REJECTED_DRIVER: 禁止使用受限 GDAL 驱动 '{drv_name}'"),
            ));
        }
        Ok(guard)
    }
}

fn raster_op_mem_bytes(band_count: usize, out_w: u32, out_h: u32) -> u64 {
    let per_px = (band_count as u64).saturating_mul(8).saturating_add(16);
    per_px
        .saturating_mul(u64::from(out_w))
        .saturating_mul(u64::from(out_h))
        .saturating_add(MAX_TILE_PNG_BYTES as u64)
}

struct PreparedPhase1 {
    // Declare GDAL DatasetGuard BEFORE TempSnapshotGuard so GDALClose runs
    // before unlinking the snapshot (required on Windows where GDAL opens
    // files without FILE_SHARE_DELETE).
    guard: DatasetGuard,
    _snapshot: Option<TempSnapshotGuard>,
    profile: TargetProfileSpec,
    max_preview_dim: u32,
    tile_size: u32,
    overlap: u32,
    src_w: c_int,
    src_h: c_int,
    src_w_u32: u32,
    src_h_u32: u32,
    band_cnt: c_int,
    selected_bands: Vec<usize>,
    crs: String,
    metric_crs: String,
    geotransform: [f64; 6],
    native_bounds: [f64; 4],
    wgs84_bbox: [f64; 4],
    native_gsd_m: f64,
    override_applied: bool,
    to_wgs84: ProjTransformer,
    estimated_tile_count: usize,
    confirm_required: bool,
    init_ov_w: u32,
    init_ov_h: u32,
}

fn preflight_source_file_no_write(
    request: &GeoVectorPrepareRequest,
) -> Result<String, NativeGisError> {
    if request.input_path.as_os_str().is_empty()
        || request
            .input_path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_RASTER_PATH: 源栅格路径包含非法或相对父级组件",
        ));
    }
    reject_symlink_ancestors(
        &request.input_path,
        "SSRF_REJECTED_RASTER_SYMLINK: 拒绝通过符号链接读取源栅格",
    )?;
    if !request.job_dir.as_os_str().is_empty() {
        if request
            .job_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir))
            || request.job_dir.file_name().is_none()
            || request
                .job_dir
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .is_none()
        {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "UNSAFE_JOB_DIR: 任务目录路径包含非法组件",
            ));
        }
        reject_symlink_ancestors(
            &request.job_dir,
            "UNSAFE_JOB_DIR: 拒绝写入符号链接路径下的任务目录",
        )?;
    }

    let raw_input_str = request.input_path.to_string_lossy();
    let lower_input = raw_input_str.trim().to_ascii_lowercase();
    if lower_input.starts_with("/vsi")
        || lower_input.starts_with("http://")
        || lower_input.starts_with("https://")
        || request
            .input_path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("vrt"))
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_VRT_SOURCE: 禁止加载 VRT 或 GDAL /vsi* 虚拟路径",
        ));
    }

    let has_ov_crs = request
        .override_crs
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    let has_ov_bounds = request.override_bounds.is_some();
    if has_ov_crs != has_ov_bounds {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "INVALID_OVERRIDE: override_crs 与 override_bounds 必须成对提供",
        ));
    }
    if let Some(ov_crs) = request
        .override_crs
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_override_crs_syntax(ov_crs)?;
    }
    if let Some(ov_bounds) = request.override_bounds {
        if !ov_bounds.iter().all(|v| v.is_finite())
            || ov_bounds[0] >= ov_bounds[2]
            || ov_bounds[1] >= ov_bounds[3]
        {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::AoiGeometryInvalid,
                "override_bounds 必须为有效的 [min_x, min_y, max_x, max_y]（且 min < max）",
            ));
        }
    }

    let mut src_file = open_regular_file_readonly_nofollow(
        &request.input_path,
        "SSRF_REJECTED_RASTER_SYMLINK: 拒绝通过符号链接读取源栅格",
        "待矢量化栅格文件不存在或不可安全读取",
    )?;
    let meta = src_file.metadata().map_err(|_| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "无法读取源栅格文件元数据",
        )
    })?;
    if !meta.file_type().is_file() || meta.len() == 0 {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "待矢量化栅格文件为空或不是普通文件",
        ));
    }
    if meta.len() > MAX_STAGED_RASTER_BYTES {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!(
                "RASTER_SOURCE_TOO_LARGE: 源栅格文件 ({} bytes) 超出安全快照上限 ({MAX_STAGED_RASTER_BYTES} bytes)",
                meta.len()
            ),
        ));
    }

    let is_png_ext = request
        .input_path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.trim().eq_ignore_ascii_case("png"));
    const MAX_PNG_SOURCE_BYTES: usize = 64 * 1024 * 1024;
    if is_png_ext && meta.len() > MAX_PNG_SOURCE_BYTES as u64 {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "PNG 源影像超出校验上限",
        ));
    }

    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut head_prefix = Vec::with_capacity(512);
    let mut png_bytes = if is_png_ext {
        Vec::with_capacity(meta.len().min(MAX_PNG_SOURCE_BYTES as u64) as usize)
    } else {
        Vec::new()
    };
    let mut total: u64 = 0;
    loop {
        let n = src_file.read(&mut buf).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("读取源栅格失败: {e}"),
            )
        })?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_STAGED_RASTER_BYTES {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "RASTER_SOURCE_TOO_LARGE: 源栅格在读取过程中超出安全上限",
            ));
        }
        if head_prefix.len() < 512 {
            let take = (512 - head_prefix.len()).min(n);
            head_prefix.extend_from_slice(&buf[..take]);
        }
        if is_png_ext {
            if total > MAX_PNG_SOURCE_BYTES as u64 {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    "PNG 源影像超出校验上限",
                ));
            }
            png_bytes.extend_from_slice(&buf[..n]);
        }
        hasher.update(&buf[..n]);
    }

    let sniff = String::from_utf8_lossy(&head_prefix).to_ascii_lowercase();
    if sniff.contains("<vrtdataset") {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SSRF_REJECTED_VRT_SOURCE: 检测到伪装的 GDAL VRT XML 文件头，已拒绝加载",
        ));
    }
    if is_png_ext || head_prefix.starts_with(b"\x89PNG\r\n\x1a\n") {
        if !is_png_ext {
            if total <= MAX_PNG_SOURCE_BYTES as u64 {
                src_file.seek(SeekFrom::Start(0)).map_err(|e| {
                    NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        format!("重置 PNG 源影像读取游标失败: {e}"),
                    )
                })?;
                png_bytes.clear();
                png_bytes.reserve(total as usize);
                let n = (&mut src_file)
                    .take((MAX_PNG_SOURCE_BYTES as u64).saturating_add(1))
                    .read_to_end(&mut png_bytes)
                    .map_err(|e| {
                        NativeGisError::contract(
                            NativeGisErrorCode::DemInvalidRaster,
                            format!("PNG 源影像不可读取: {e}"),
                        )
                    })?;
                if n > MAX_PNG_SOURCE_BYTES {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        "PNG 源影像超出校验上限",
                    ));
                }
            } else {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    "PNG 源影像超出校验上限",
                ));
            }
        }
        validate_png_bytes_strict(&png_bytes).map_err(|reason| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("INVALID_RASTER_SOURCE: {reason}"),
            )
        })?;
    }

    let actual_hex = sha256_hex(&hasher.finalize().into());
    if let Some(expected_raw) = request
        .expected_source_sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !actual_hex.eq_ignore_ascii_case(expected_raw) {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!(
                    "GEO_VECTOR_SOURCE_CHANGED_AFTER_APPROVAL: 源栅格在预检审批后发生变化（expected={expected_raw}, actual={actual_hex}），已拒绝执行"
                ),
            ));
        }
    }
    Ok(actual_hex)
}

fn prepare_phase1_with_open_ds(
    runtime: &NativeGisRuntime,
    request: &GeoVectorPrepareRequest,
    path_for_gdal: &Path,
    snapshot: Option<TempSnapshotGuard>,
) -> Result<PreparedPhase1, NativeGisError> {
    let profile = resolve_target_profile(&request.target_type);
    let max_preview_dim = request
        .max_preview_dim
        .unwrap_or(profile.default_max_preview_dim)
        .clamp(MIN_PREPARE_PREVIEW_DIM, MAX_PREPARE_PREVIEW_DIM);
    let tile_size = request
        .tile_size
        .unwrap_or(profile.default_tile_size)
        .clamp(MIN_TILE_SIZE, MAX_TILE_SIZE);
    let overlap = request
        .overlap
        .unwrap_or(profile.default_overlap)
        .min(tile_size / 2);

    let guard = open_safe_geo_vector_source_dataset(runtime, path_for_gdal)?;
    unsafe {
        let get_w = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_h = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let get_cnt = *runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?;
        let get_proj = *runtime.gdal_symbol::<GdalGetProjectionRef>(b"GDALGetProjectionRef\0")?;
        let get_tf = *runtime.gdal_symbol::<GdalGetGeoTransform>(b"GDALGetGeoTransform\0")?;
        let src_w = get_w(guard.ds);
        let src_h = get_h(guard.ds);
        let band_cnt = get_cnt(guard.ds);
        if src_w <= 0 || src_h <= 0 || band_cnt <= 0 {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "栅格尺寸或波段数无效",
            ));
        }
        let src_w_u32 = src_w as u32;
        let src_h_u32 = src_h as u32;
        let band_cnt_usize = band_cnt as usize;

        let proj_ptr = get_proj(guard.ds);
        let raw_proj = if proj_ptr.is_null() {
            String::new()
        } else {
            CStr::from_ptr(proj_ptr).to_string_lossy().trim().to_owned()
        };
        let mut raw_tf = [0.0f64; 6];
        let has_tf = get_tf(guard.ds, raw_tf.as_mut_ptr()) == 0
            && !is_identity_or_degenerate_geotransform(&raw_tf);

        let (crs, geotransform, override_applied) = if !raw_proj.is_empty() && has_tf {
            (raw_proj, raw_tf, false)
        } else if let (Some(ov_crs), Some(ov_bounds)) = (
            request
                .override_crs
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            request.override_bounds,
        ) {
            if !ov_bounds.iter().all(|v| v.is_finite())
                || ov_bounds[0] >= ov_bounds[2]
                || ov_bounds[1] >= ov_bounds[3]
            {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::AoiGeometryInvalid,
                    "override_bounds 必须为有效的 [min_x, min_y, max_x, max_y]（且 min < max）",
                ));
            }
            let px_x = (ov_bounds[2] - ov_bounds[0]) / f64::from(src_w_u32);
            let px_y = -(ov_bounds[3] - ov_bounds[1]) / f64::from(src_h_u32);
            (
                ov_crs.to_owned(),
                [ov_bounds[0], px_x, 0.0, ov_bounds[3], 0.0, px_y],
                true,
            )
        } else {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemCrsMissing,
                "输入影像缺少有效坐标系或非单位仿射地理变换（已按安全策略拒绝猜测范围）。请提供带地理参考的 GeoTIFF，或显式传入 override_crs 与 override_bounds。",
            ));
        };

        // Validate CRS with PROJ and compute WGS84 + metric UTM provenance.
        let to_wgs84 = ProjTransformer::new(runtime, &crs, "EPSG:4326")?;
        let native_bounds = bounds_from_pixel_rect(
            &geotransform,
            0.0,
            0.0,
            f64::from(src_w_u32),
            f64::from(src_h_u32),
        );
        let wgs84_bbox = transform_bbox(&to_wgs84, native_bounds)?;
        let metric_crs = derive_metric_crs(&crs, wgs84_bbox);
        let to_metric = ProjTransformer::new(runtime, &crs, &metric_crs)?;
        let (mx0, my0) = {
            let (gx, gy) = affine_pixel_to_geo(&geotransform, 0.0, 0.0);
            to_metric.transform_xy(gx, gy)?
        };
        let (mx1, my1) = {
            let (gx, gy) = affine_pixel_to_geo(&geotransform, 1.0, 0.0);
            to_metric.transform_xy(gx, gy)?
        };
        let (mx2, my2) = {
            let (gx, gy) = affine_pixel_to_geo(&geotransform, 0.0, 1.0);
            to_metric.transform_xy(gx, gy)?
        };
        let gsd_x = (mx1 - mx0).hypot(my1 - my0);
        let gsd_y = (mx2 - mx0).hypot(my2 - my0);
        let native_gsd_m = (0.5 * (gsd_x + gsd_y)).max(1e-6);

        let selected_bands: Vec<usize> = match &request.bands {
            Some(custom) if !custom.is_empty() => {
                if !matches!(custom.len(), 1 | 3) {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        "bands 参数必须指定 1 个（灰度）或 3 个（RGB）波段编号",
                    ));
                }
                for &b in custom {
                    if b == 0 || b > band_cnt_usize {
                        return Err(NativeGisError::contract(
                            NativeGisErrorCode::DemInvalidRaster,
                            format!("波段编号 {b} 超出栅格总波段数 {band_cnt_usize}"),
                        ));
                    }
                }
                custom.clone()
            }
            _ => {
                if band_cnt_usize >= 3 {
                    vec![1, 2, 3]
                } else {
                    vec![1]
                }
            }
        };

        let estimated_tile_count =
            estimate_tile_grid_count(src_w_u32, src_h_u32, tile_size, overlap)?;
        if estimated_tile_count > MAX_TOTAL_TILES {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!(
                    "TILE_GRID_LIMIT_EXCEEDED: 预计切片数 {estimated_tile_count} 超过安全上限 ({MAX_TOTAL_TILES})，已拒绝构建网格"
                ),
            ));
        }
        let confirm_required = estimated_tile_count > AUTO_TILE_CAP && !request.confirm_tiles;
        let ov_scale = ((max_preview_dim as f64) / (src_w_u32.max(src_h_u32) as f64)).min(1.0);
        let init_ov_w = ((f64::from(src_w_u32) * ov_scale).round() as u32).max(1);
        let init_ov_h = ((f64::from(src_h_u32) * ov_scale).round() as u32).max(1);

        Ok(PreparedPhase1 {
            _snapshot: snapshot,
            guard,
            profile,
            max_preview_dim,
            tile_size,
            overlap,
            src_w,
            src_h,
            src_w_u32,
            src_h_u32,
            band_cnt,
            selected_bands,
            crs,
            metric_crs,
            geotransform,
            native_bounds,
            wgs84_bbox,
            native_gsd_m,
            override_applied,
            to_wgs84,
            estimated_tile_count,
            confirm_required,
            init_ov_w,
            init_ov_h,
        })
    }
}

/// Zero-side-effect semantic and pixel-decode preflight for `geo_vector_prepare` before approval persistence.
/// Creates zero files on disk and returns the verified SHA-256 of the source file.
pub fn preflight_geo_vector_prepare_with_sha256(
    runtime: &NativeGisRuntime,
    request: &GeoVectorPrepareRequest,
) -> Result<String, NativeGisError> {
    let sha_before = preflight_source_file_no_write(request)?;
    let phase1 = prepare_phase1_with_open_ds(runtime, request, &request.input_path, None)?;
    unsafe {
        let _ov_mem = GlobalMemoryBudgetReservation::try_reserve(
            raster_op_mem_bytes(
                phase1.selected_bands.len(),
                phase1.init_ov_w,
                phase1.init_ov_h,
            ),
            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
        )?;
        let _ = read_window_bands_f64(
            runtime,
            phase1.guard.ds,
            &phase1.selected_bands,
            0,
            0,
            phase1.src_w,
            phase1.src_h,
            phase1.init_ov_w as c_int,
            phase1.init_ov_h as c_int,
        )?;
    }
    drop(phase1);
    let sha_after =
        sha256_hex(&compute_streaming_file_sha256_bounded_nofollow(&request.input_path)?.0);
    if sha_after != sha_before {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "GEO_VECTOR_SOURCE_CHANGED_DURING_PREFLIGHT: 源栅格在预检期间发生变化，已拒绝继续",
        ));
    }
    Ok(sha_before)
}

/// Zero-side-effect semantic preflight for `geo_vector_prepare` before approval persistence.
pub fn preflight_geo_vector_prepare(
    runtime: &NativeGisRuntime,
    request: &GeoVectorPrepareRequest,
) -> Result<(), NativeGisError> {
    preflight_geo_vector_prepare_with_sha256(runtime, request).map(|_| ())
}

/// Prepare a georeferenced raster for multimodal VLM vector extraction.
///
/// - Enforces CRS + non-identity GeoTransform fail-closed (only accepts
///   explicit `override_crs` + `override_bounds`).
/// - Computes a single global 2%–98% stretch shared across `overview.png` and
///   every overlapping tile PNG (eliminating per-tile radiometric drift).
/// - Enforces `AUTO_TILE_CAP = 16` unless `confirm_tiles == true`.
pub fn prepare_geo_vector_job(
    runtime: &NativeGisRuntime,
    request: &GeoVectorPrepareRequest,
) -> Result<GeoVectorPrepareOutput, NativeGisError> {
    let precheck_sha = preflight_geo_vector_prepare_with_sha256(runtime, request)?;
    if request.job_dir.as_os_str().is_empty()
        || request
            .job_dir
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        || request.job_dir.file_name().is_none()
        || request
            .job_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .is_none()
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "UNSAFE_JOB_DIR: 任务目录路径为空或包含非法组件",
        ));
    }
    reject_symlink_ancestors(&request.job_dir, "UNSAFE_JOB_DIR: 拒绝写入符号链接任务目录")?;
    let snapshot = stage_verified_source_snapshot(&request.input_path, Some(&precheck_sha))?;
    let snap_path = snapshot.path.clone();
    let phase1 = prepare_phase1_with_open_ds(runtime, request, &snap_path, Some(snapshot))?;
    unsafe {
        // Zero-side-effect preflight: verify readable overview pixels and encode overview PNG
        // BEFORE acquiring `.gv.lock` or creating `request.job_dir` on disk.
        let staged_overview = {
            let _ov_mem = GlobalMemoryBudgetReservation::try_reserve(
                raster_op_mem_bytes(
                    phase1.selected_bands.len(),
                    phase1.init_ov_w,
                    phase1.init_ov_h,
                ),
                SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
            )?;
            let (ov_channels, ov_valid) = read_window_bands_f64(
                runtime,
                phase1.guard.ds,
                &phase1.selected_bands,
                0,
                0,
                phase1.src_w,
                phase1.src_h,
                phase1.init_ov_w as c_int,
                phase1.init_ov_h as c_int,
            )?;
            if phase1.confirm_required {
                None
            } else {
                let valid_count = ov_valid.iter().filter(|&&ok| ok).count();
                let valid_fraction = if ov_valid.is_empty() {
                    0.0
                } else {
                    (valid_count as f64) / (ov_valid.len() as f64)
                };
                let stretch = compute_global_stretch(&ov_channels, &ov_valid);
                let built_tiles = build_tile_grid(
                    phase1.src_w_u32,
                    phase1.src_h_u32,
                    phase1.tile_size,
                    phase1.overlap,
                    phase1.max_preview_dim,
                    &phase1.geotransform,
                    &phase1.to_wgs84,
                )?;
                let ov_rgba = render_channels_to_rgba(&ov_channels, &ov_valid, &stretch);
                let (final_ov_w, final_ov_h, ov_png) = encode_bounded_png(
                    phase1.init_ov_w,
                    phase1.init_ov_h,
                    &ov_rgba,
                    MAX_TILE_PNG_BYTES,
                )?;
                Some((
                    valid_fraction,
                    stretch,
                    built_tiles,
                    final_ov_w,
                    final_ov_h,
                    ov_png,
                ))
            }
        };

        let _job_lock = acquire_geo_vector_job_lock(&request.job_dir)?;
        reject_symlink_ancestors(&request.job_dir, "UNSAFE_JOB_DIR: 拒绝写入符号链接任务目录")?;
        #[cfg(not(unix))]
        let job_dir_existed = request.job_dir.exists();
        #[cfg(unix)]
        struct PrepareJobDirCtx {
            parent_fd: std::os::unix::io::OwnedFd,
            job_dir_name: std::ffi::OsString,
            job_dir_dev_ino: (u64, u64),
            job_dir_existed: bool,
            job_dir_fd: std::os::unix::io::OwnedFd,
            stage_dir: Option<(std::ffi::OsString, (u64, u64))>,
        }
        #[cfg(unix)]
        let mut prepare_ctx = {
            use std::os::unix::io::AsRawFd;
            let parent_path = request.job_dir.parent().ok_or_else(|| {
                NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    "UNSAFE_JOB_DIR: 无法定位任务父目录",
                )
            })?;
            let job_name = request
                .job_dir
                .file_name()
                .ok_or_else(|| {
                    NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        "UNSAFE_JOB_DIR: 任务目录名为空",
                    )
                })?
                .to_os_string();
            let parent_fd = crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(
                parent_path,
                true,
                None,
            )?;
            let job_dir_existed = match crate::stream_ops::unix_dir_io::mkdirat_anchored(
                parent_fd.as_raw_fd(),
                &job_name,
                0o755,
            ) {
                Ok(()) => false,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => true,
                Err(e) => {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        format!("无法创建任务目录: {e}"),
                    ));
                }
            };
            let job_dir_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(
                parent_fd.as_raw_fd(),
                &job_name,
            )
            .map_err(|e| {
                NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("无法安全打开任务目录: {e}"),
                )
            })?;
            let st =
                crate::stream_ops::unix_dir_io::fstat_fd(job_dir_fd.as_raw_fd()).map_err(|e| {
                    NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        format!("无法读取任务目录元数据: {e}"),
                    )
                })?;
            PrepareJobDirCtx {
                parent_fd,
                job_dir_name: job_name,
                job_dir_dev_ino: (st.st_dev as u64, st.st_ino as u64),
                job_dir_existed,
                job_dir_fd,
                stage_dir: None,
            }
        };
        #[cfg(not(unix))]
        let mut stage_path_fallback: Option<PathBuf> = None;
        #[cfg(not(unix))]
        fs::create_dir_all(&request.job_dir).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法创建任务目录: {e}"),
            )
        })?;
        let rollback_prepare =
            |#[cfg(unix)] ctx: &PrepareJobDirCtx, #[cfg(not(unix))] stage_opt: Option<&Path>| {
                #[cfg(unix)]
                {
                    use std::os::unix::io::AsRawFd;
                    if let Some((ref st_name, st_dev_ino)) = ctx.stage_dir {
                        let _ = remove_anchored_rev_dir(
                            ctx.job_dir_fd.as_raw_fd(),
                            st_name,
                            st_dev_ino,
                        );
                    }
                    if !ctx.job_dir_existed {
                        // Never recursively delete `job_dir`: creation ownership cannot be proven
                        // across a race between mkdirat and openat, so only unlink an empty dir
                        // whose pinned dev/ino still matches.
                        if let Ok(Some(cur_st)) = crate::stream_ops::unix_dir_io::fstatat_nofollow(
                            ctx.parent_fd.as_raw_fd(),
                            &ctx.job_dir_name,
                        ) {
                            if crate::stream_ops::unix_dir_io::is_dir_stat(&cur_st)
                                && (cur_st.st_dev as u64, cur_st.st_ino as u64)
                                    == ctx.job_dir_dev_ino
                            {
                                let _ = crate::stream_ops::unix_dir_io::unlinkat_anchored_flags(
                                    ctx.parent_fd.as_raw_fd(),
                                    &ctx.job_dir_name,
                                    libc::AT_REMOVEDIR,
                                );
                            }
                        }
                    }
                }
                #[cfg(not(unix))]
                {
                    if let Some(stage_dir) = stage_opt {
                        if reject_symlink_ancestors(stage_dir, "UNSAFE_JOB_DIR").is_ok()
                            && !is_symlink_path(stage_dir)
                        {
                            let _ = fs::remove_dir_all(stage_dir);
                        }
                    }
                    if !job_dir_existed
                        && reject_symlink_ancestors(&request.job_dir, "UNSAFE_JOB_DIR").is_ok()
                        && !is_symlink_path(&request.job_dir)
                    {
                        let _ = fs::remove_dir(&request.job_dir);
                    }
                }
            };
        for guard_sub in ["outputs", "tiles", "overview.png"] {
            #[cfg(unix)]
            let is_sym = {
                use std::os::unix::io::AsRawFd;
                matches!(
                    crate::stream_ops::unix_dir_io::fstatat_nofollow(
                        prepare_ctx.job_dir_fd.as_raw_fd(),
                        std::ffi::OsStr::new(guard_sub),
                    ),
                    Ok(Some(ref st)) if crate::stream_ops::unix_dir_io::is_symlink_stat(st)
                )
            };
            #[cfg(not(unix))]
            let is_sym = is_symlink_path(&request.job_dir.join(guard_sub));
            if is_sym {
                #[cfg(unix)]
                rollback_prepare(&prepare_ctx);
                #[cfg(not(unix))]
                rollback_prepare(None);
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("UNSAFE_JOB_DIR: 拒绝访问符号链接 {guard_sub}"),
                ));
            }
        }

        let prepare_revision = next_prepare_revision();
        #[cfg(not(unix))]
        let mut rev_stage_to_rollback: Option<PathBuf> = None;
        let (
            valid_pixel_fraction,
            global_stretch,
            tiles,
            tile_count,
            overview_w,
            overview_h,
            overview_png,
            overview_rel,
            tiles_rel,
        ) = match staged_overview {
            None => (
                0.0,
                Vec::new(),
                Vec::new(),
                phase1.estimated_tile_count,
                phase1.init_ov_w,
                phase1.init_ov_h,
                None,
                String::new(),
                String::new(),
            ),
            Some((valid_fraction, stretch, mut built_tiles, final_ov_w, final_ov_h, ov_png)) => {
                let rev_stage_rel = format!("prepare_{prepare_revision}");
                #[cfg(not(unix))]
                let rev_stage_dir = request.job_dir.join(&rev_stage_rel);
                let ov_rel = format!("{rev_stage_rel}/overview.png");
                let t_rel = format!("{rev_stage_rel}/tiles");
                #[cfg(not(unix))]
                let tiles_dir = request.job_dir.join(&t_rel);
                #[cfg(unix)]
                let (stage_fd_unix, tiles_fd_unix) = {
                    use std::os::unix::io::AsRawFd;
                    let stage_os = std::ffi::OsString::from(&rev_stage_rel);
                    let res = (|| -> Result<
                        (
                            (u64, u64),
                            std::os::unix::io::OwnedFd,
                            std::os::unix::io::OwnedFd,
                        ),
                        NativeGisError,
                    > {
                        crate::stream_ops::unix_dir_io::mkdirat_anchored(
                            prepare_ctx.job_dir_fd.as_raw_fd(),
                            &stage_os,
                            0o755,
                        )
                        .map_err(|e| {
                            NativeGisError::contract(
                                NativeGisErrorCode::DemInvalidRaster,
                                format!("无法创建准备暂存目录: {e}"),
                            )
                        })?;
                        let stage_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(
                            prepare_ctx.job_dir_fd.as_raw_fd(),
                            &stage_os,
                        )
                        .map_err(|e| {
                            NativeGisError::contract(
                                NativeGisErrorCode::DemInvalidRaster,
                                format!("无法安全打开准备暂存目录: {e}"),
                            )
                        })?;
                        let st = crate::stream_ops::unix_dir_io::fstat_fd(stage_fd.as_raw_fd())
                            .map_err(|e| {
                                NativeGisError::contract(
                                    NativeGisErrorCode::DemInvalidRaster,
                                    format!("无法读取准备暂存目录元数据: {e}"),
                                )
                            })?;
                        crate::stream_ops::unix_dir_io::mkdirat_anchored(
                            stage_fd.as_raw_fd(),
                            std::ffi::OsStr::new("tiles"),
                            0o755,
                        )
                        .map_err(|e| {
                            NativeGisError::contract(
                                NativeGisErrorCode::DemInvalidRaster,
                                format!("无法创建瓦片暂存目录: {e}"),
                            )
                        })?;
                        let tiles_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(
                            stage_fd.as_raw_fd(),
                            std::ffi::OsStr::new("tiles"),
                        )
                        .map_err(|e| {
                            NativeGisError::contract(
                                NativeGisErrorCode::DemInvalidRaster,
                                format!("无法安全打开瓦片暂存目录: {e}"),
                            )
                        })?;
                        Ok(((st.st_dev as u64, st.st_ino as u64), stage_fd, tiles_fd))
                    })();
                    match res {
                        Ok((dev_ino, sfd, tfd)) => {
                            prepare_ctx.stage_dir = Some((stage_os, dev_ino));
                            (sfd, tfd)
                        }
                        Err(err) => {
                            rollback_prepare(&prepare_ctx);
                            return Err(err);
                        }
                    }
                };
                #[cfg(not(unix))]
                {
                    if let Err(e) = fs::create_dir_all(&tiles_dir) {
                        rollback_prepare(Some(&rev_stage_dir));
                        return Err(NativeGisError::contract(
                            NativeGisErrorCode::DemInvalidRaster,
                            format!("无法创建瓦片暂存目录: {e}"),
                        ));
                    }
                    stage_path_fallback = Some(rev_stage_dir.clone());
                }
                if let Err(err) = (|| -> Result<(), NativeGisError> {
                    #[cfg(unix)]
                    {
                        use std::os::unix::io::AsRawFd;
                        write_file_atomic_in_dir_fd(
                            stage_fd_unix.as_raw_fd(),
                            std::ffi::OsStr::new("overview.png"),
                            &ov_png,
                        )?;
                    }
                    #[cfg(not(unix))]
                    write_file_atomic(&rev_stage_dir.join("overview.png"), &ov_png)?;
                    // Stream each tile through bounded transient memory: render, encode, atomic-write,
                    // then release buffers before moving to the next tile.
                    for tile in &mut built_tiles {
                        let _tile_mem = GlobalMemoryBudgetReservation::try_reserve(
                            raster_op_mem_bytes(
                                phase1.selected_bands.len(),
                                tile.preview_width,
                                tile.preview_height,
                            ),
                            SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
                        )?;
                        let (t_chans, t_valid) = read_window_bands_f64(
                            runtime,
                            phase1.guard.ds,
                            &phase1.selected_bands,
                            tile.x_offset as c_int,
                            tile.y_offset as c_int,
                            tile.width as c_int,
                            tile.height as c_int,
                            tile.preview_width as c_int,
                            tile.preview_height as c_int,
                        )?;
                        let t_rgba = render_channels_to_rgba(&t_chans, &t_valid, &stretch);
                        drop(t_chans);
                        drop(t_valid);
                        let (actual_w, actual_h, t_png) = encode_bounded_png(
                            tile.preview_width,
                            tile.preview_height,
                            &t_rgba,
                            MAX_TILE_PNG_BYTES,
                        )?;
                        drop(t_rgba);
                        tile.preview_width = actual_w;
                        tile.preview_height = actual_h;
                        tile.sx = f64::from(tile.width) / f64::from(actual_w);
                        tile.sy = f64::from(tile.height) / f64::from(actual_h);
                        tile.png_rendered = true;
                        let tile_filename = format!("{}.png", tile.tile_id);
                        #[cfg(unix)]
                        {
                            use std::os::unix::io::AsRawFd;
                            write_file_atomic_in_dir_fd(
                                tiles_fd_unix.as_raw_fd(),
                                std::ffi::OsStr::new(&tile_filename),
                                &t_png,
                            )?;
                        }
                        #[cfg(not(unix))]
                        write_file_atomic(&tiles_dir.join(&tile_filename), &t_png)?;
                    }
                    Ok(())
                })() {
                    #[cfg(unix)]
                    rollback_prepare(&prepare_ctx);
                    #[cfg(not(unix))]
                    rollback_prepare(stage_path_fallback.as_deref());
                    return Err(err);
                }
                #[cfg(not(unix))]
                {
                    rev_stage_to_rollback = Some(rev_stage_dir);
                }
                let built_count = built_tiles.len();
                (
                    valid_fraction,
                    stretch,
                    built_tiles,
                    built_count,
                    final_ov_w,
                    final_ov_h,
                    Some(ov_png),
                    ov_rel,
                    t_rel,
                )
            }
        };

        let source_fingerprint = match compute_raster_source_fingerprint(
            &snap_path,
            phase1.src_w_u32,
            phase1.src_h_u32,
            phase1.band_cnt as u32,
        ) {
            Ok(fp) => fp,
            Err(err) => {
                #[cfg(unix)]
                rollback_prepare(&prepare_ctx);
                #[cfg(not(unix))]
                rollback_prepare(rev_stage_to_rollback.as_deref());
                return Err(err);
            }
        };
        let overview_sx = f64::from(phase1.src_w_u32) / f64::from(overview_w);
        let overview_sy = f64::from(phase1.src_h_u32) / f64::from(overview_h);
        let effective_preview_gsd_m = phase1.native_gsd_m * overview_sx.max(overview_sy);
        let meta = GeoVectorJobMeta {
            job_id: request.job_id.clone(),
            prepare_revision: prepare_revision.clone(),
            source_raster_path: request.input_path.to_string_lossy().into_owned(),
            source_fingerprint,
            target_profile: phase1.profile,
            width: phase1.src_w_u32,
            height: phase1.src_h_u32,
            band_count: phase1.band_cnt as u32,
            selected_bands: phase1.selected_bands,
            crs_label: short_crs_label(&phase1.crs),
            crs: phase1.crs,
            metric_crs_label: short_crs_label(&phase1.metric_crs),
            metric_crs: phase1.metric_crs,
            geotransform: phase1.geotransform,
            native_bounds: phase1.native_bounds,
            wgs84_bbox: phase1.wgs84_bbox,
            native_gsd_m: phase1.native_gsd_m,
            effective_preview_gsd_m,
            valid_pixel_fraction,
            global_stretch,
            overview_width: overview_w,
            overview_height: overview_h,
            overview_sx,
            overview_sy,
            tile_size: phase1.tile_size,
            overlap: phase1.overlap,
            tile_count,
            auto_tile_cap: AUTO_TILE_CAP,
            confirm_required: phase1.confirm_required,
            override_applied: phase1.override_applied,
            overview_rel,
            tiles_rel,
            tiles,
        };
        let meta_bytes = match serde_json::to_vec_pretty(&meta) {
            Ok(b) => b,
            Err(e) => {
                #[cfg(unix)]
                rollback_prepare(&prepare_ctx);
                #[cfg(not(unix))]
                rollback_prepare(rev_stage_to_rollback.as_deref());
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("序列化任务元数据失败: {e}"),
                ));
            }
        };
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let verify_res = (|| -> Result<(), NativeGisError> {
                let cur_fd = crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(
                    &request.job_dir,
                    false,
                    None,
                )?;
                let cur_st =
                    crate::stream_ops::unix_dir_io::fstat_fd(cur_fd.as_raw_fd()).map_err(|e| {
                        NativeGisError::contract(
                            NativeGisErrorCode::DemInvalidRaster,
                            format!("无法校验任务目录身份: {e}"),
                        )
                    })?;
                if (cur_st.st_dev as u64, cur_st.st_ino as u64) != prepare_ctx.job_dir_dev_ino {
                    return Err(NativeGisError::contract(
                        NativeGisErrorCode::DemInvalidRaster,
                        "UNSAFE_JOB_DIR: 任务目录在准备期间被替换",
                    ));
                }
                Ok(())
            })();
            if let Err(err) = verify_res {
                rollback_prepare(&prepare_ctx);
                return Err(err);
            }
        }
        // Commit job_meta.json atomically BEFORE pruning prior outputs/tiles/revisions so a
        // failed prepare never destroys previous valid artifacts, and rolls back our staged dir
        // unless publication state is uncertain.
        #[cfg(unix)]
        let meta_write_res = {
            use std::os::unix::io::AsRawFd;
            write_file_atomic_in_dir_fd(
                prepare_ctx.job_dir_fd.as_raw_fd(),
                std::ffi::OsStr::new("job_meta.json"),
                &meta_bytes,
            )
        };
        #[cfg(not(unix))]
        let meta_write_res = write_file_atomic(&request.job_dir.join("job_meta.json"), &meta_bytes);
        if let Err(err) = meta_write_res {
            if !is_uncertain_publish_err(&err) {
                #[cfg(unix)]
                rollback_prepare(&prepare_ctx);
                #[cfg(not(unix))]
                rollback_prepare(rev_stage_to_rollback.as_deref());
            }
            return Err(err);
        }

        let current_stage_name = format!("prepare_{prepare_revision}");
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let job_fd_raw = prepare_ctx.job_dir_fd.as_raw_fd();
            if let Ok(entries) = list_anchored_dir_entries(job_fd_raw) {
                for entry_os in entries {
                    let name = entry_os.to_string_lossy();
                    let is_old_stage =
                        name.starts_with("prepare_rev-") && name != current_stage_name;
                    let should_prune_dir = name == "outputs" || name == "tiles" || is_old_stage;
                    if should_prune_dir {
                        if let Ok(Some(st)) =
                            crate::stream_ops::unix_dir_io::fstatat_nofollow(job_fd_raw, &entry_os)
                        {
                            if crate::stream_ops::unix_dir_io::is_dir_stat(&st) {
                                let _ = remove_anchored_subdir_by_name(job_fd_raw, &entry_os);
                            }
                        }
                    } else if name == "overview.png" {
                        if let Ok(Some(st)) =
                            crate::stream_ops::unix_dir_io::fstatat_nofollow(job_fd_raw, &entry_os)
                        {
                            if crate::stream_ops::unix_dir_io::is_reg_stat(&st) {
                                let _ = crate::stream_ops::unix_dir_io::unlinkat_anchored(
                                    job_fd_raw, &entry_os,
                                );
                            }
                        }
                    }
                }
            }
        }
        #[cfg(not(unix))]
        {
            let outputs_dir_to_purge = request.job_dir.join("outputs");
            if outputs_dir_to_purge.exists() && !is_symlink_path(&outputs_dir_to_purge) {
                let _ = fs::remove_dir_all(&outputs_dir_to_purge);
            }
            let legacy_ov = request.job_dir.join("overview.png");
            if legacy_ov.exists() && !is_symlink_path(&legacy_ov) {
                let _ = fs::remove_file(&legacy_ov);
            }
            let legacy_tiles = request.job_dir.join("tiles");
            if legacy_tiles.exists() && !is_symlink_path(&legacy_tiles) {
                let _ = fs::remove_dir_all(&legacy_tiles);
            }
            if let Ok(rd) = fs::read_dir(&request.job_dir) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with("prepare_rev-") && name != current_stage_name {
                        let p = entry.path();
                        if !is_symlink_path(&p) && p.is_dir() {
                            let _ = fs::remove_dir_all(&p);
                        }
                    }
                }
            }
        }
        Ok(GeoVectorPrepareOutput { meta, overview_png })
    }
}

pub fn load_geo_vector_job_meta(job_dir: &Path) -> Result<GeoVectorJobMeta, NativeGisError> {
    reject_symlink_ancestors(job_dir, "UNSAFE_JOB_DIR: 拒绝读取符号链接路径下的任务目录")?;
    let meta_path = job_dir.join("job_meta.json");
    let bytes = read_regular_file_bounded_nofollow(
        &meta_path,
        MAX_JOB_META_BYTES,
        "未找到该矢量化任务的 job_meta.json，请先执行 geo_vector_prepare",
    )?;
    let mut meta: GeoVectorJobMeta = serde_json::from_slice(&bytes).map_err(|e| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("解析 job_meta.json 失败: {e}"),
        )
    })?;
    if meta.metric_crs_label.trim().is_empty() {
        meta.metric_crs_label = short_crs_label(&meta.metric_crs);
    }
    Ok(meta)
}

fn ensure_existing_geo_vector_job_dir(job_dir: &Path) -> Result<(), NativeGisError> {
    reject_symlink_ancestors(job_dir, "UNSAFE_JOB_DIR: 拒绝访问符号链接路径下的任务目录")?;
    if is_symlink_path(job_dir) || !job_dir.is_dir() {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "未找到 geo_vector_prepare 任务元数据，请先调用 geo_vector_prepare 准备瓦片",
        ));
    }
    let meta_path = job_dir.join("job_meta.json");
    reject_symlink_ancestors(&meta_path, "UNSAFE_JOB_DIR: 拒绝访问符号链接 job_meta.json")?;
    if is_symlink_path(&meta_path) || !meta_path.is_file() {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "未找到 geo_vector_prepare 任务元数据，请先调用 geo_vector_prepare 准备瓦片",
        ));
    }
    Ok(())
}

/// Read an already-prepared tile PNG (or `"overview"`) by opaque `tile_id`.
pub fn read_geo_vector_tile_png(
    job_dir: &Path,
    tile_id: &str,
) -> Result<(GeoVectorTileMeta, Vec<u8>), NativeGisError> {
    let (tile, bytes, _) = read_geo_vector_tile_png_with_revision(job_dir, tile_id)?;
    Ok((tile, bytes))
}

fn preflight_tile_png_target<'a>(
    meta: &'a GeoVectorJobMeta,
    trimmed_tile_id: &str,
) -> Result<(), NativeGisError> {
    if meta.confirm_required {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "该任务瓦片数量超出自动上限尚未确认，请先确认 confirm_tiles=true 重新准备瓦片",
        ));
    }
    if trimmed_tile_id.eq_ignore_ascii_case("overview") {
        if !meta.overview_rel.trim().is_empty() {
            let _ = validate_safe_rel_subpath(&meta.overview_rel)?;
        }
        return Ok(());
    }
    if !meta.tiles.iter().any(|t| t.tile_id == trimmed_tile_id) {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            format!("未找到瓦片编号: {trimmed_tile_id}"),
        ));
    }
    if !meta.tiles_rel.trim().is_empty() {
        let _ = validate_safe_rel_subpath(&meta.tiles_rel)?;
    }
    Ok(())
}

/// Lock-consistent read of a prepared tile PNG along with the job's `prepare_revision`.
fn read_and_validate_tile_png_for_meta(
    job_dir: &Path,
    meta: &GeoVectorJobMeta,
    trimmed: &str,
) -> Result<(GeoVectorTileMeta, Vec<u8>), NativeGisError> {
    if trimmed.eq_ignore_ascii_case("overview") {
        let ov_path = if meta.overview_rel.trim().is_empty() {
            job_dir.join("overview.png")
        } else {
            job_dir.join(validate_safe_rel_subpath(&meta.overview_rel)?)
        };
        let bytes =
            read_regular_file_bounded_nofollow(&ov_path, MAX_TILE_PNG_BYTES, "概览图文件不存在")?;
        validate_png_bytes_strict(&bytes).map_err(|reason| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("概览图文件结构校验失败: {reason}"),
            )
        })?;
        let overview_tile = GeoVectorTileMeta {
            tile_id: "overview".to_owned(),
            row: 0,
            col: 0,
            x_offset: 0,
            y_offset: 0,
            width: meta.width,
            height: meta.height,
            preview_width: meta.overview_width,
            preview_height: meta.overview_height,
            sx: meta.overview_sx,
            sy: meta.overview_sy,
            wgs84_bbox: meta.wgs84_bbox,
            png_rendered: true,
        };
        return Ok((overview_tile, bytes));
    }
    let tile = meta
        .tiles
        .iter()
        .find(|t| t.tile_id == trimmed)
        .cloned()
        .ok_or_else(|| {
            NativeGisError::contract(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!("未找到瓦片编号: {trimmed}"),
            )
        })?;
    let tiles_dir = if meta.tiles_rel.trim().is_empty() {
        job_dir.join("tiles")
    } else {
        job_dir.join(validate_safe_rel_subpath(&meta.tiles_rel)?)
    };
    let png_path = tiles_dir.join(format!("{}.png", tile.tile_id));
    let bytes = read_regular_file_bounded_nofollow(
        &png_path,
        MAX_TILE_PNG_BYTES,
        &format!("瓦片图像不存在: {}", tile.tile_id),
    )?;
    validate_png_bytes_strict(&bytes).map_err(|reason| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("瓦片图像结构校验失败 ({}): {reason}", tile.tile_id),
        )
    })?;
    Ok((tile, bytes))
}

pub fn read_geo_vector_tile_png_with_revision(
    job_dir: &Path,
    tile_id: &str,
) -> Result<(GeoVectorTileMeta, Vec<u8>, String), NativeGisError> {
    let trimmed = tile_id.trim();
    if trimmed.is_empty() {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "tile_id 不能为空",
        ));
    }
    ensure_existing_geo_vector_job_dir(job_dir)?;
    // Preflight metadata, tile_id, AND PNG payload BEFORE acquiring lock / creating .gv.lock.
    let preflight_meta = load_geo_vector_job_meta(job_dir)?;
    preflight_tile_png_target(&preflight_meta, trimmed)?;
    let _ = read_and_validate_tile_png_for_meta(job_dir, &preflight_meta, trimmed)?;

    let _job_lock = acquire_geo_vector_job_lock(job_dir)?;
    let meta = load_geo_vector_job_meta(job_dir)?;
    preflight_tile_png_target(&meta, trimmed)?;
    let (tile, bytes) = read_and_validate_tile_png_for_meta(job_dir, &meta, trimmed)?;
    Ok((tile, bytes, meta.prepare_revision))
}

#[derive(Clone, Copy, Debug)]
enum CoordinateSpace {
    Pixel,
    Normalized,
    Normalized1000Yx,
}

impl CoordinateSpace {
    fn parse(raw: &str) -> Result<Self, NativeGisError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "pixel" | "px" => Ok(Self::Pixel),
            "normalized" | "norm" | "normalized_xy" => Ok(Self::Normalized),
            "normalized_1000_yx" | "gemini_1000_yx" | "yx_1000" => Ok(Self::Normalized1000Yx),
            other => Err(NativeGisError::contract(
                NativeGisErrorCode::AoiGeometryInvalid,
                format!(
                    "不支持的 coordinate_space: {other}（仅支持 pixel / normalized / normalized_1000_yx）"
                ),
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Pixel => "pixel",
            Self::Normalized => "normalized",
            Self::Normalized1000Yx => "normalized_1000_yx",
        }
    }
}

#[derive(Clone, Copy)]
struct FrameTransform {
    preview_w: f64,
    preview_h: f64,
    sx: f64,
    sy: f64,
    x_offset: f64,
    y_offset: f64,
}

impl FrameTransform {
    fn from_meta_and_tile<'a>(
        meta: &'a GeoVectorJobMeta,
        tile_id: Option<&'a str>,
    ) -> Result<(Self, String), NativeGisError> {
        let target = tile_id.map(str::trim).filter(|s| !s.is_empty());
        match target {
            None | Some("overview") => Ok((
                Self {
                    preview_w: f64::from(meta.overview_width),
                    preview_h: f64::from(meta.overview_height),
                    sx: meta.overview_sx,
                    sy: meta.overview_sy,
                    x_offset: 0.0,
                    y_offset: 0.0,
                },
                "overview".to_owned(),
            )),
            Some(tid) => {
                let tile = meta
                    .tiles
                    .iter()
                    .find(|t| t.tile_id == tid)
                    .ok_or_else(|| {
                        NativeGisError::contract(
                            NativeGisErrorCode::AoiGeometryInvalid,
                            format!("标注引用了不存在的 tile_id: {tid}"),
                        )
                    })?;
                Ok((
                    Self {
                        preview_w: f64::from(tile.preview_width),
                        preview_h: f64::from(tile.preview_height),
                        sx: tile.sx,
                        sy: tile.sy,
                        x_offset: f64::from(tile.x_offset),
                        y_offset: f64::from(tile.y_offset),
                    },
                    tile.tile_id.clone(),
                ))
            }
        }
    }

    fn to_source_pixel(self, pair: [f64; 2], space: CoordinateSpace) -> Option<(f64, f64)> {
        if !pair[0].is_finite() || !pair[1].is_finite() {
            return None;
        }
        let (px, py) = match space {
            CoordinateSpace::Pixel => {
                if pair[0] < -1.0
                    || pair[0] > self.preview_w + 1.0
                    || pair[1] < -1.0
                    || pair[1] > self.preview_h + 1.0
                {
                    return None;
                }
                (
                    pair[0].clamp(0.0, self.preview_w),
                    pair[1].clamp(0.0, self.preview_h),
                )
            }
            CoordinateSpace::Normalized => {
                if pair[0] < -0.01 || pair[0] > 1.01 || pair[1] < -0.01 || pair[1] > 1.01 {
                    return None;
                }
                (
                    pair[0].clamp(0.0, 1.0) * self.preview_w,
                    pair[1].clamp(0.0, 1.0) * self.preview_h,
                )
            }
            CoordinateSpace::Normalized1000Yx => {
                // Gemini/Qwen-VL order: [y, x] in [0, 1000]
                if pair[0] < -5.0 || pair[0] > 1005.0 || pair[1] < -5.0 || pair[1] > 1005.0 {
                    return None;
                }
                let y_norm = pair[0].clamp(0.0, 1000.0) / 1000.0;
                let x_norm = pair[1].clamp(0.0, 1000.0) / 1000.0;
                (x_norm * self.preview_w, y_norm * self.preview_h)
            }
        };
        Some((self.x_offset + px * self.sx, self.y_offset + py * self.sy))
    }

    fn bbox_to_source_ring(
        self,
        bbox: [f64; 4],
        space: CoordinateSpace,
    ) -> Option<Vec<(f64, f64)>> {
        if !bbox.iter().all(|v| v.is_finite()) {
            return None;
        }
        let (p0, p1) = match space {
            CoordinateSpace::Normalized1000Yx => {
                // [ymin, xmin, ymax, xmax]
                let a = self.to_source_pixel([bbox[0], bbox[1]], space)?;
                let b = self.to_source_pixel([bbox[2], bbox[3]], space)?;
                (a, b)
            }
            CoordinateSpace::Pixel | CoordinateSpace::Normalized => {
                // [xmin, ymin, xmax, ymax]
                let a = self.to_source_pixel([bbox[0], bbox[1]], space)?;
                let b = self.to_source_pixel([bbox[2], bbox[3]], space)?;
                (a, b)
            }
        };
        let min_x = p0.0.min(p1.0);
        let max_x = p0.0.max(p1.0);
        let min_y = p0.1.min(p1.1);
        let max_y = p0.1.max(p1.1);
        if (max_x - min_x) <= 1e-6 || (max_y - min_y) <= 1e-6 {
            return None;
        }
        Some(vec![
            (min_x, min_y),
            (max_x, min_y),
            (max_x, max_y),
            (min_x, max_y),
            (min_x, min_y),
        ])
    }
}

fn clean_ring(points: &[(f64, f64)]) -> Option<LineString<f64>> {
    let mut coords: Vec<Coord<f64>> = Vec::with_capacity(points.len() + 1);
    for &(x, y) in points {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let c = Coord { x, y };
        if coords
            .last()
            .is_none_or(|prev| (prev.x - c.x).hypot(prev.y - c.y) > 1e-9)
        {
            coords.push(c);
        }
    }
    if coords.len() < 3 {
        return None;
    }
    if let (Some(&first), Some(&last)) = (coords.first(), coords.last()) {
        if (first.x - last.x).hypot(first.y - last.y) > 1e-9 {
            coords.push(first);
        }
    }
    if coords.len() < 4 {
        return None;
    }
    Some(LineString::new(coords))
}

fn ring_length(ls: &LineString<f64>) -> f64 {
    ls.0.windows(2)
        .map(|w| (w[1].x - w[0].x).hypot(w[1].y - w[0].y))
        .sum()
}

fn sample_polyline(pts: &[(f64, f64)], n_samples: usize) -> Vec<(f64, f64)> {
    if pts.is_empty() || n_samples == 0 {
        return Vec::new();
    }
    if pts.len() == 1 || n_samples == 1 {
        return vec![pts[0]];
    }
    let mut cum = Vec::with_capacity(pts.len());
    cum.push(0.0f64);
    for w in pts.windows(2) {
        let seg = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        cum.push(cum.last().copied().unwrap_or(0.0) + seg);
    }
    let total = cum.last().copied().unwrap_or(0.0);
    if total <= 1e-9 {
        return vec![pts[0]; n_samples];
    }
    let mut out = Vec::with_capacity(n_samples);
    for k in 0..n_samples {
        let target = total * (k as f64) / ((n_samples - 1) as f64);
        let idx = cum
            .partition_point(|&d| d < target)
            .saturating_sub(1)
            .min(pts.len() - 2);
        let seg_len = (cum[idx + 1] - cum[idx]).max(1e-9);
        let t = ((target - cum[idx]) / seg_len).clamp(0.0, 1.0);
        let x = pts[idx].0 + t * (pts[idx + 1].0 - pts[idx].0);
        let y = pts[idx].1 + t * (pts[idx + 1].1 - pts[idx].1);
        out.push((x, y));
    }
    out
}

fn line_proximity_px(a: &[(f64, f64)], b: &[(f64, f64)]) -> f64 {
    let sa = sample_polyline(a, 9);
    let sb = sample_polyline(b, 9);
    if sa.is_empty() || sb.is_empty() {
        return f64::INFINITY;
    }
    let forward: f64 = sa
        .iter()
        .zip(sb.iter())
        .map(|(p, q)| (p.0 - q.0).hypot(p.1 - q.1))
        .sum::<f64>()
        / (sa.len() as f64);
    let reverse: f64 = sa
        .iter()
        .zip(sb.iter().rev())
        .map(|(p, q)| (p.0 - q.0).hypot(p.1 - q.1))
        .sum::<f64>()
        / (sa.len() as f64);
    forward.min(reverse)
}

#[derive(Clone)]
struct PixelPolygonCandidate {
    id: String,
    label: String,
    confidence: f64,
    source_tiles: BTreeSet<String>,
    notes: Option<String>,
    poly: Polygon<f64>,
}

#[derive(Clone)]
struct PixelLineCandidate {
    id: String,
    label: String,
    confidence: f64,
    source_tile: String,
    notes: Option<String>,
    coords: Vec<(f64, f64)>,
}

#[derive(Clone)]
struct PixelPointCandidate {
    id: String,
    label: String,
    confidence: f64,
    source_tile: String,
    notes: Option<String>,
    coord: (f64, f64),
}

fn polygon_iou(a: &Polygon<f64>, b: &Polygon<f64>) -> f64 {
    let area_a = a.unsigned_area();
    let area_b = b.unsigned_area();
    if area_a <= 1e-9 || area_b <= 1e-9 {
        return 0.0;
    }
    if !a.intersects(b) {
        return 0.0;
    }
    let inter = a.intersection(b).unsigned_area();
    let union = (area_a + area_b - inter).max(1e-9);
    (inter / union).clamp(0.0, 1.0)
}

fn transform_polygon_coords(
    poly: &Polygon<f64>,
    mut f: impl FnMut(f64, f64) -> Result<(f64, f64), NativeGisError>,
) -> Result<Polygon<f64>, NativeGisError> {
    let mut ext = Vec::with_capacity(poly.exterior().0.len());
    for c in &poly.exterior().0 {
        let (x, y) = f(c.x, c.y)?;
        ext.push(Coord { x, y });
    }
    let mut ints = Vec::with_capacity(poly.interiors().len());
    for hole in poly.interiors() {
        let mut ring = Vec::with_capacity(hole.0.len());
        for c in &hole.0 {
            let (x, y) = f(c.x, c.y)?;
            ring.push(Coord { x, y });
        }
        if ring.len() >= 4 {
            ints.push(LineString::new(ring));
        }
    }
    Ok(Polygon::new(LineString::new(ext), ints))
}

fn polygon_to_geojson_geometry(poly: &Polygon<f64>) -> Value {
    let ring_json = |ls: &LineString<f64>| -> Value {
        Value::Array(ls.0.iter().map(|c| json!([c.x, c.y])).collect())
    };
    let mut rings = Vec::with_capacity(1 + poly.interiors().len());
    rings.push(ring_json(poly.exterior()));
    for hole in poly.interiors() {
        rings.push(ring_json(hole));
    }
    json!({
        "type": "Polygon",
        "coordinates": rings,
    })
}

fn polygon_to_boundary_geojson_geometry(poly: &Polygon<f64>) -> Value {
    let ring_json = |ls: &LineString<f64>| -> Value {
        Value::Array(ls.0.iter().map(|c| json!([c.x, c.y])).collect())
    };
    if poly.interiors().is_empty() {
        json!({
            "type": "LineString",
            "coordinates": ring_json(poly.exterior()),
        })
    } else {
        let mut lines = Vec::with_capacity(1 + poly.interiors().len());
        lines.push(ring_json(poly.exterior()));
        for hole in poly.interiors() {
            lines.push(ring_json(hole));
        }
        json!({
            "type": "MultiLineString",
            "coordinates": lines,
        })
    }
}

fn blend_pixel(rgba: &mut [u8], width: u32, height: u32, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
        return;
    }
    let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
    let alpha = f32::from(color[3]) / 255.0;
    let inv = 1.0 - alpha;
    for c in 0..3 {
        let blended = f32::from(color[c]) * alpha + f32::from(rgba[idx + c]) * inv;
        rgba[idx + c] = blended.round().clamp(0.0, 255.0) as u8;
    }
    rgba[idx + 3] = 255;
}

fn draw_thick_line(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    p0: (f64, f64),
    p1: (f64, f64),
    color: [u8; 4],
    radius: i32,
) {
    let (x0, y0) = p0;
    let (x1, y1) = p1;
    let dx = x1 - x0;
    let dy = y1 - y0;
    let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
    for s in 0..=steps {
        let t = (s as f64) / (steps as f64);
        let px = (x0 + dx * t).round() as i32;
        let py = (y0 + dy * t).round() as i32;
        for oy in -radius..=radius {
            for ox in -radius..=radius {
                if ox * ox + oy * oy <= radius * radius + 1 {
                    blend_pixel(rgba, width, height, px + ox, py + oy, color);
                }
            }
        }
    }
}

fn draw_hollow_circle(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    cx: f64,
    cy: f64,
    r: f64,
    color: [u8; 4],
) {
    let cx_i = cx.round() as i32;
    let cy_i = cy.round() as i32;
    let ri = r.ceil() as i32 + 1;
    for oy in -ri..=ri {
        for ox in -ri..=ri {
            let d = (f64::from(ox)).hypot(f64::from(oy));
            if (d - r).abs() <= 1.0 {
                blend_pixel(rgba, width, height, cx_i + ox, cy_i + oy, color);
            }
        }
    }
}

fn render_qa_overlay_rgba(
    runtime: &NativeGisRuntime,
    meta: &GeoVectorJobMeta,
    native_polygons: &[Polygon<f64>],
    native_lines: &[LineString<f64>],
    native_points: &[(f64, f64)],
) -> Result<(u32, u32, Vec<u8>), NativeGisError> {
    let source_path = Path::new(&meta.source_raster_path);
    let pre_snapshot_fp =
        compute_raster_source_fingerprint(source_path, meta.width, meta.height, meta.band_count)?;
    if meta.source_fingerprint.trim().is_empty() || pre_snapshot_fp != meta.source_fingerprint {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SOURCE_RASTER_MUTATED: 源栅格文件在 geo_vector_prepare 后发生变更，请重新执行 geo_vector_prepare",
        ));
    }
    let snapshot = stage_verified_source_snapshot(source_path, None)?;
    let actual_fp = compute_raster_source_fingerprint(
        &snapshot.path,
        meta.width,
        meta.height,
        meta.band_count,
    )?;
    if actual_fp != meta.source_fingerprint {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "SOURCE_RASTER_MUTATED: 源栅格文件在 geo_vector_prepare 后发生变更，请重新执行 geo_vector_prepare",
        ));
    }
    let guard = open_safe_geo_vector_source_dataset(runtime, &snapshot.path)?;
    let (mut rgba, ov_w, ov_h) = unsafe {
        let get_w = *runtime.gdal_symbol::<GdalGetRasterXSize>(b"GDALGetRasterXSize\0")?;
        let get_h = *runtime.gdal_symbol::<GdalGetRasterYSize>(b"GDALGetRasterYSize\0")?;
        let get_cnt = *runtime.gdal_symbol::<GdalGetRasterCount>(b"GDALGetRasterCount\0")?;
        let actual_w = get_w(guard.ds);
        let actual_h = get_h(guard.ds);
        let actual_cnt = get_cnt(guard.ds);
        if actual_w != meta.width as c_int
            || actual_h != meta.height as c_int
            || actual_cnt != meta.band_count as c_int
        {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "SOURCE_RASTER_MUTATED: 源栅格尺寸或波段数在 geo_vector_prepare 后发生变更，请重新执行 geo_vector_prepare",
            ));
        }
        let (chans, valid) = read_window_bands_f64(
            runtime,
            guard.ds,
            &meta.selected_bands,
            0,
            0,
            meta.width as c_int,
            meta.height as c_int,
            meta.overview_width as c_int,
            meta.overview_height as c_int,
        )?;
        let rgba = render_channels_to_rgba(&chans, &valid, &meta.global_stretch);
        (rgba, meta.overview_width, meta.overview_height)
    };
    drop(guard);

    let to_ov_px = |gx: f64, gy: f64| -> Option<(f64, f64)> {
        let (col, row) = affine_geo_to_pixel(&meta.geotransform, gx, gy)?;
        Some((col / meta.overview_sx, row / meta.overview_sy))
    };

    // High-contrast non-filled vector styling: red exterior, orange holes, yellow lines, cyan hollow circles
    const RED_EXTERIOR: [u8; 4] = [239, 68, 68, 255];
    const ORANGE_HOLE: [u8; 4] = [249, 115, 22, 255];
    const YELLOW_LINE: [u8; 4] = [250, 204, 21, 255];
    const CYAN_POINT: [u8; 4] = [34, 211, 238, 255];

    for poly in native_polygons {
        for seg in poly.exterior().0.windows(2) {
            if let (Some(p0), Some(p1)) =
                (to_ov_px(seg[0].x, seg[0].y), to_ov_px(seg[1].x, seg[1].y))
            {
                draw_thick_line(&mut rgba, ov_w, ov_h, p0, p1, RED_EXTERIOR, 1);
            }
        }
        for hole in poly.interiors() {
            for seg in hole.0.windows(2) {
                if let (Some(p0), Some(p1)) =
                    (to_ov_px(seg[0].x, seg[0].y), to_ov_px(seg[1].x, seg[1].y))
                {
                    draw_thick_line(&mut rgba, ov_w, ov_h, p0, p1, ORANGE_HOLE, 1);
                }
            }
        }
    }
    for line in native_lines {
        for seg in line.0.windows(2) {
            if let (Some(p0), Some(p1)) =
                (to_ov_px(seg[0].x, seg[0].y), to_ov_px(seg[1].x, seg[1].y))
            {
                draw_thick_line(&mut rgba, ov_w, ov_h, p0, p1, YELLOW_LINE, 1);
            }
        }
    }
    for &(gx, gy) in native_points {
        if let Some((px, py)) = to_ov_px(gx, gy) {
            draw_hollow_circle(&mut rgba, ov_w, ov_h, px, py, 5.0, CYAN_POINT);
        }
    }
    Ok((ov_w, ov_h, rgba))
}

fn render_qa_overlay_png(
    runtime: &NativeGisRuntime,
    meta: &GeoVectorJobMeta,
    native_polygons: &[Polygon<f64>],
    native_lines: &[LineString<f64>],
    native_points: &[(f64, f64)],
) -> Result<Vec<u8>, NativeGisError> {
    let _qa_mem = GlobalMemoryBudgetReservation::try_reserve(
        raster_op_mem_bytes(
            meta.selected_bands.len(),
            meta.overview_width,
            meta.overview_height,
        ),
        SINGLE_OP_PEAK_MEMORY_BUDGET_BYTES,
    )?;
    let (ov_w, ov_h, rgba) =
        render_qa_overlay_rgba(runtime, meta, native_polygons, native_lines, native_points)?;
    let (_, _, png) = encode_bounded_png(ov_w, ov_h, &rgba, MAX_TILE_PNG_BYTES)?;
    Ok(png)
}

fn validate_vectorize_preflight(
    request: &GeoVectorVectorizeRequest,
    meta: &GeoVectorJobMeta,
) -> Result<(String, CoordinateSpace), NativeGisError> {
    validate_geo_vector_annotations_input(&request.coordinate_space, &request.annotations)?;
    let expected_rev = request
        .expected_prepare_revision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            NativeGisError::contract(
                NativeGisErrorCode::AoiGeometryInvalid,
                "MISSING_PREPARE_REVISION: geo_vector_vectorize 必须提供 expected_prepare_revision 以防止旧影像坐标错配",
            )
        })?;
    if meta.prepare_revision.trim() != expected_rev {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            format!(
                "PREPARE_REVISION_MISMATCH: 请求基于旧版 prepare_revision ({expected_rev})，但任务当前版本为 {}",
                meta.prepare_revision
            ),
        ));
    }
    if meta.confirm_required {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "该任务瓦片数量超出自动上限尚未确认，请先确认 confirm_tiles=true 重新准备瓦片后再执行矢量化",
        ));
    }
    let space = CoordinateSpace::parse(&request.coordinate_space)?;
    for ann in &request.annotations {
        let effective_tile = ann.tile_id.as_deref().or(request.tile_id.as_deref());
        let _ = FrameTransform::from_meta_and_tile(meta, effective_tile)?;
    }
    Ok((expected_rev.to_owned(), space))
}

pub(crate) fn preflight_vectorize_public_without_runtime(
    request: &GeoVectorVectorizeRequest,
) -> Result<(), NativeGisError> {
    let _ = CoordinateSpace::parse(&request.coordinate_space)?;
    validate_geo_vector_annotations_input(&request.coordinate_space, &request.annotations)?;
    if request
        .expected_prepare_revision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "MISSING_PREPARE_REVISION: geo_vector_vectorize 必须提供 expected_prepare_revision 以防止旧影像坐标错配",
        ));
    }
    ensure_existing_geo_vector_job_dir(&request.job_dir)?;
    let preflight_meta = load_geo_vector_job_meta(&request.job_dir)?;
    let _ = validate_vectorize_preflight(request, &preflight_meta)?;
    Ok(())
}

#[cfg(unix)]
fn remove_anchored_subdir_by_name(
    parent_fd: std::os::unix::io::RawFd,
    dir_name: &std::ffi::OsStr,
) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let child_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(parent_fd, dir_name)?;
    crate::stream_ops::unix_dir_io::remove_dir_contents_anchored(child_fd.as_raw_fd())?;
    drop(child_fd);
    crate::stream_ops::unix_dir_io::unlinkat_anchored_flags(parent_fd, dir_name, libc::AT_REMOVEDIR)
}

#[cfg(unix)]
fn list_anchored_dir_entries(
    dir_fd: std::os::unix::io::RawFd,
) -> std::io::Result<Vec<std::ffi::OsString>> {
    use std::os::unix::ffi::OsStrExt;
    let dup_fd = unsafe { libc::fcntl(dir_fd, libc::F_DUPFD_CLOEXEC, 0) };
    if dup_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let dirp = unsafe { libc::fdopendir(dup_fd) };
    if dirp.is_null() {
        let err = std::io::Error::last_os_error();
        unsafe { libc::close(dup_fd) };
        return Err(err);
    }
    unsafe { libc::rewinddir(dirp) };
    let mut entries = Vec::new();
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
        entries.push(std::ffi::OsStr::from_bytes(bytes).to_os_string());
    }
    unsafe { libc::closedir(dirp) };
    Ok(entries)
}

#[cfg(unix)]
fn remove_anchored_rev_dir(
    parent_fd: std::os::unix::io::RawFd,
    dir_name: &std::ffi::OsStr,
    expected_dev_ino: (u64, u64),
) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let child_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(parent_fd, dir_name)?;
    let mut st = unsafe { std::mem::zeroed::<libc::stat>() };
    if unsafe { libc::fstat(child_fd.as_raw_fd(), &mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if (st.st_dev as u64, st.st_ino as u64) != expected_dev_ino {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "rev dir dev/ino mismatch",
        ));
    }
    crate::stream_ops::unix_dir_io::remove_dir_contents_anchored(child_fd.as_raw_fd())?;
    drop(child_fd);
    crate::stream_ops::unix_dir_io::unlinkat_anchored_flags(parent_fd, dir_name, libc::AT_REMOVEDIR)
}

/// Vectorize multimodal vision model annotations into native-CRS & WGS84 GeoJSONs,
/// metric-filtered attributes, non-filled boundary overlays, manifest, and QA PNG.
pub fn vectorize_geo_vector_annotations(
    runtime: &NativeGisRuntime,
    request: &GeoVectorVectorizeRequest,
) -> Result<GeoVectorVectorizeOutput, NativeGisError> {
    let _ = CoordinateSpace::parse(&request.coordinate_space)?;
    if request
        .expected_prepare_revision
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        return Err(NativeGisError::contract(
            NativeGisErrorCode::AoiGeometryInvalid,
            "MISSING_PREPARE_REVISION: geo_vector_vectorize 必须提供 expected_prepare_revision 以防止旧影像坐标错配",
        ));
    }
    ensure_existing_geo_vector_job_dir(&request.job_dir)?;
    // Preflight revision, confirm gate, and tile_ids BEFORE acquiring lock / mutating IN_PROCESS_LOCKS.
    let preflight_meta = load_geo_vector_job_meta(&request.job_dir)?;
    let _ = validate_vectorize_preflight(request, &preflight_meta)?;

    let _job_lock = acquire_geo_vector_job_lock(&request.job_dir)?;
    let meta = load_geo_vector_job_meta(&request.job_dir)?;
    let (_expected_rev, space) = validate_vectorize_preflight(request, &meta)?;
    let min_area_m2 = request
        .min_area_m2
        .unwrap_or(meta.target_profile.default_min_area_m2)
        .max(0.0);
    let max_area_m2 = request.max_area_m2.filter(|v| v.is_finite() && *v > 0.0);
    let min_circularity = request
        .min_circularity
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| v.clamp(0.0, 1.0));
    let simplify_m = request
        .simplify_m
        .unwrap_or(meta.target_profile.default_simplify_m)
        .max(0.0);
    let iou_threshold = request.iou_threshold.unwrap_or(0.35).clamp(0.05, 0.99);
    let point_dedup_px = request.point_dedup_px.unwrap_or(12.0).max(0.0);
    let line_dedup_px = request.line_dedup_px.unwrap_or(10.0).max(0.0);
    let stitch_touching = request
        .stitch_touching
        .unwrap_or(meta.target_profile.default_stitch_touching);

    let mut dropped = GeoVectorDroppedCounts::default();
    let mut raw_polygons: Vec<PixelPolygonCandidate> = Vec::new();
    let mut raw_lines: Vec<PixelLineCandidate> = Vec::new();
    let mut raw_points: Vec<PixelPointCandidate> = Vec::new();

    for (idx, ann) in request.annotations.iter().enumerate() {
        let effective_tile = ann.tile_id.as_deref().or(request.tile_id.as_deref());
        let (frame, resolved_tile_id) = FrameTransform::from_meta_and_tile(&meta, effective_tile)?;
        let feat_id = ann
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("cand_{}", idx + 1));
        let label = {
            let trimmed = ann.label.trim();
            if trimmed.is_empty() {
                "target".to_owned()
            } else {
                trimmed.to_owned()
            }
        };
        let confidence = if ann.confidence.is_finite() {
            ann.confidence.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let geom_kind = ann.geometry_type.trim().to_ascii_lowercase();
        match geom_kind.as_str() {
            "polygon" => {
                if ann.vertices.len() < 3 {
                    dropped.invalid_geometry += 1;
                    continue;
                }
                let mut ext_px = Vec::with_capacity(ann.vertices.len());
                let mut oob = false;
                for &v in &ann.vertices {
                    if let Some(p) = frame.to_source_pixel(v, space) {
                        ext_px.push(p);
                    } else {
                        oob = true;
                        break;
                    }
                }
                if oob {
                    dropped.out_of_bounds += 1;
                    continue;
                }
                let Some(ext_ring) = clean_ring(&ext_px) else {
                    dropped.invalid_geometry += 1;
                    continue;
                };
                // CRITICAL: transform every interior hole ring with the exact same
                // tile scale (`sx, sy`) and tile offset (`x_offset, y_offset`)!
                let mut hole_rings = Vec::with_capacity(ann.holes.len());
                let mut hole_oob = false;
                for hole in &ann.holes {
                    if hole.len() < 3 {
                        continue;
                    }
                    let mut hole_px = Vec::with_capacity(hole.len());
                    for &hv in hole {
                        if let Some(hp) = frame.to_source_pixel(hv, space) {
                            hole_px.push(hp);
                        } else {
                            hole_oob = true;
                            break;
                        }
                    }
                    if hole_oob {
                        break;
                    }
                    if let Some(hr) = clean_ring(&hole_px) {
                        let tmp_hole = Polygon::new(hr.clone(), vec![]);
                        if tmp_hole.unsigned_area() > 1e-6 {
                            hole_rings.push(hr);
                        }
                    }
                }
                if hole_oob {
                    dropped.out_of_bounds += 1;
                    continue;
                }
                let poly = Polygon::new(ext_ring, hole_rings);
                if poly.unsigned_area() <= 1e-6 {
                    dropped.invalid_geometry += 1;
                    continue;
                }
                let mut tiles = BTreeSet::new();
                tiles.insert(resolved_tile_id);
                raw_polygons.push(PixelPolygonCandidate {
                    id: feat_id,
                    label,
                    confidence,
                    source_tiles: tiles,
                    notes: ann.notes.clone(),
                    poly,
                });
            }
            "bbox" | "box" => {
                let Some(bb) = ann.bbox else {
                    dropped.invalid_geometry += 1;
                    continue;
                };
                let Some(ring_px) = frame.bbox_to_source_ring(bb, space) else {
                    dropped.out_of_bounds += 1;
                    continue;
                };
                let Some(ext_ring) = clean_ring(&ring_px) else {
                    dropped.invalid_geometry += 1;
                    continue;
                };
                let poly = Polygon::new(ext_ring, vec![]);
                let mut tiles = BTreeSet::new();
                tiles.insert(resolved_tile_id);
                raw_polygons.push(PixelPolygonCandidate {
                    id: feat_id,
                    label,
                    confidence,
                    source_tiles: tiles,
                    notes: ann.notes.clone(),
                    poly,
                });
            }
            "line" | "linestring" | "polyline" => {
                if ann.vertices.len() < 2 {
                    dropped.invalid_geometry += 1;
                    continue;
                }
                let mut pts = Vec::with_capacity(ann.vertices.len());
                let mut oob = false;
                for &v in &ann.vertices {
                    if let Some(p) = frame.to_source_pixel(v, space) {
                        pts.push(p);
                    } else {
                        oob = true;
                        break;
                    }
                }
                if oob {
                    dropped.out_of_bounds += 1;
                    continue;
                }
                if pts.len() < 2 {
                    dropped.invalid_geometry += 1;
                    continue;
                }
                raw_lines.push(PixelLineCandidate {
                    id: feat_id,
                    label,
                    confidence,
                    source_tile: resolved_tile_id,
                    notes: ann.notes.clone(),
                    coords: pts,
                });
            }
            "point" => {
                let raw_pt = ann.point.or_else(|| ann.vertices.first().copied());
                let Some(pt) = raw_pt else {
                    dropped.invalid_geometry += 1;
                    continue;
                };
                let Some(px) = frame.to_source_pixel(pt, space) else {
                    dropped.out_of_bounds += 1;
                    continue;
                };
                raw_points.push(PixelPointCandidate {
                    id: feat_id,
                    label,
                    confidence,
                    source_tile: resolved_tile_id,
                    notes: ann.notes.clone(),
                    coord: px,
                });
            }
            _ => {
                dropped.invalid_geometry += 1;
            }
        }
    }

    // 1. Confidence-sorted polygon IoU NMS
    raw_polygons.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut kept_polygons: Vec<PixelPolygonCandidate> = Vec::with_capacity(raw_polygons.len());
    for cand in raw_polygons {
        let is_dup = kept_polygons.iter().any(|existing| {
            existing.label.eq_ignore_ascii_case(&cand.label)
                && polygon_iou(&existing.poly, &cand.poly) >= iou_threshold
        });
        if is_dup {
            dropped.dedup_polygons += 1;
        } else {
            kept_polygons.push(cand);
        }
    }

    // 2. Optional cross-tile seam stitching (`stitch_touching` union via geo::BooleanOps)
    let mut stitched_seam_merges = 0usize;
    if stitch_touching && kept_polygons.len() > 1 {
        let mut by_label: BTreeMap<String, Vec<PixelPolygonCandidate>> = BTreeMap::new();
        for p in kept_polygons {
            by_label
                .entry(p.label.to_ascii_lowercase())
                .or_default()
                .push(p);
        }
        let mut stitched_all: Vec<PixelPolygonCandidate> = Vec::new();
        for (_label_key, group) in by_label {
            let mut merged: Vec<PixelPolygonCandidate> = Vec::new();
            for cand in group {
                let mut current = cand;
                loop {
                    let mut found: Option<(usize, Polygon<f64>)> = None;
                    for (idx, other) in merged.iter().enumerate() {
                        let cross_tile = other.source_tiles.is_disjoint(&current.source_tiles);
                        if !cross_tile || !other.poly.intersects(&current.poly) {
                            continue;
                        }
                        let mp: MultiPolygon<f64> = other.poly.union(&current.poly);
                        // Only merge when the boolean union yields a single connected polygon
                        // (shared edge or overlap). Keep both polygons intact on 0D corner-touch
                        // (`mp.0.len() > 1`) so neither feature is silently dropped.
                        if mp.0.len() == 1 {
                            if let Some(merged_poly) = mp.0.into_iter().next() {
                                found = Some((idx, merged_poly));
                                break;
                            }
                        }
                    }
                    let Some((idx, merged_poly)) = found else {
                        break;
                    };
                    let other = merged.remove(idx);
                    current.poly = merged_poly;
                    current.confidence = current.confidence.max(other.confidence);
                    current.source_tiles.extend(other.source_tiles);
                    if current.notes.is_none() {
                        current.notes = other.notes;
                    }
                    stitched_seam_merges += 1;
                }
                merged.push(current);
            }
            stitched_all.extend(merged);
        }
        kept_polygons = stitched_all;
    }

    // 3. Confidence-sorted point pixel-distance NMS
    raw_points.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut kept_points: Vec<PixelPointCandidate> = Vec::with_capacity(raw_points.len());
    for cand in raw_points {
        let is_dup = kept_points.iter().any(|existing| {
            existing.label.eq_ignore_ascii_case(&cand.label)
                && (existing.coord.0 - cand.coord.0).hypot(existing.coord.1 - cand.coord.1)
                    < point_dedup_px
        });
        if is_dup {
            dropped.dedup_points += 1;
        } else {
            kept_points.push(cand);
        }
    }

    // 4. Confidence-sorted line sampled-proximity NMS
    raw_lines.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut kept_lines: Vec<PixelLineCandidate> = Vec::with_capacity(raw_lines.len());
    for cand in raw_lines {
        let is_dup = kept_lines.iter().any(|existing| {
            existing.label.eq_ignore_ascii_case(&cand.label)
                && line_proximity_px(&existing.coords, &cand.coords) < line_dedup_px
        });
        if is_dup {
            dropped.dedup_lines += 1;
        } else {
            kept_lines.push(cand);
        }
    }

    // 5. Direct reusable PROJ pipelines: native <-> metric UTM, native -> EPSG:4326
    let native_to_metric = ProjTransformer::new(runtime, &meta.crs, &meta.metric_crs)?;
    let metric_to_native = ProjTransformer::new(runtime, &meta.metric_crs, &meta.crs)?;
    let native_to_4326 = ProjTransformer::new(runtime, &meta.crs, "EPSG:4326")?;

    let mut poly_features_native: Vec<Value> = Vec::new();
    let mut poly_features_4326: Vec<Value> = Vec::new();
    let mut boundary_features_4326: Vec<Value> = Vec::new();
    let mut qa_native_polygons: Vec<Polygon<f64>> = Vec::new();

    for cand in kept_polygons {
        // UL pixel corner convention for polygons/bboxes
        let native_raw = transform_polygon_coords(&cand.poly, |col, row| {
            Ok(affine_pixel_to_geo(&meta.geotransform, col, row))
        })?;
        let metric_raw =
            transform_polygon_coords(&native_raw, |x, y| native_to_metric.transform_xy(x, y))?;
        let metric_poly = if simplify_m > 0.0 {
            let simplified = metric_raw.simplify(&simplify_m);
            if simplified.unsigned_area() > 1e-6 && simplified.exterior().0.len() >= 4 {
                simplified
            } else {
                metric_raw
            }
        } else {
            metric_raw
        };
        let area_m2 = metric_poly.unsigned_area();
        if area_m2 < min_area_m2 {
            dropped.filtered_min_area += 1;
            continue;
        }
        if let Some(max_a) = max_area_m2 {
            if area_m2 > max_a {
                dropped.filtered_max_area += 1;
                continue;
            }
        }
        let mut perimeter_m = ring_length(metric_poly.exterior());
        for hole in metric_poly.interiors() {
            perimeter_m += ring_length(hole);
        }
        let circularity = if perimeter_m > 1e-9 {
            ((4.0 * std::f64::consts::PI * area_m2) / (perimeter_m * perimeter_m)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        if let Some(min_c) = min_circularity {
            if circularity < min_c {
                dropped.filtered_circularity += 1;
                continue;
            }
        }

        let native_final = if simplify_m > 0.0 {
            transform_polygon_coords(&metric_poly, |mx, my| metric_to_native.transform_xy(mx, my))?
        } else {
            native_raw
        };
        let wgs84_poly =
            transform_polygon_coords(&native_final, |nx, ny| native_to_4326.transform_xy(nx, ny))?;

        let source_tiles_vec: Vec<String> = cand.source_tiles.into_iter().collect();
        let props = json!({
            "id": cand.id,
            "label": cand.label,
            "geometry_kind": "polygon",
            "confidence": (cand.confidence * 1000.0).round() / 1000.0,
            "area_m2": (area_m2 * 100.0).round() / 100.0,
            "perimeter_m": (perimeter_m * 100.0).round() / 100.0,
            "circularity": (circularity * 1000.0).round() / 1000.0,
            "hole_count": wgs84_poly.interiors().len(),
            "source_tiles": source_tiles_vec,
            "notes": cand.notes,
            "status": "candidate_unverified",
        });
        poly_features_native.push(json!({
            "type": "Feature",
            "geometry": polygon_to_geojson_geometry(&native_final),
            "properties": props,
        }));
        poly_features_4326.push(json!({
            "type": "Feature",
            "geometry": polygon_to_geojson_geometry(&wgs84_poly),
            "properties": props,
        }));
        boundary_features_4326.push(json!({
            "type": "Feature",
            "geometry": polygon_to_boundary_geojson_geometry(&wgs84_poly),
            "properties": props,
        }));
        qa_native_polygons.push(native_final);
    }

    let mut line_features_native: Vec<Value> = Vec::new();
    let mut line_features_4326: Vec<Value> = Vec::new();
    let mut qa_native_lines: Vec<LineString<f64>> = Vec::new();

    for cand in kept_lines {
        // UL pixel corner convention for lines
        let mut native_pts = Vec::with_capacity(cand.coords.len());
        let mut metric_pts = Vec::with_capacity(cand.coords.len());
        for (col, row) in cand.coords {
            let (nx, ny) = affine_pixel_to_geo(&meta.geotransform, col, row);
            native_pts.push(Coord { x: nx, y: ny });
            let (mx, my) = native_to_metric.transform_xy(nx, ny)?;
            metric_pts.push(Coord { x: mx, y: my });
        }
        let metric_ls = {
            let raw = LineString::new(metric_pts);
            if simplify_m > 0.0 {
                let s = raw.simplify(&simplify_m);
                if s.0.len() >= 2 {
                    s
                } else {
                    raw
                }
            } else {
                raw
            }
        };
        let length_m = ring_length(&metric_ls);
        let native_ls = if simplify_m > 0.0 {
            let mut pts = Vec::with_capacity(metric_ls.0.len());
            for c in &metric_ls.0 {
                let (nx, ny) = metric_to_native.transform_xy(c.x, c.y)?;
                pts.push(Coord { x: nx, y: ny });
            }
            LineString::new(pts)
        } else {
            LineString::new(native_pts)
        };
        let mut wgs_coords = Vec::with_capacity(native_ls.0.len());
        for c in &native_ls.0 {
            let (lon, lat) = native_to_4326.transform_xy(c.x, c.y)?;
            wgs_coords.push(json!([lon, lat]));
        }
        let native_coords: Vec<Value> = native_ls.0.iter().map(|c| json!([c.x, c.y])).collect();
        let props = json!({
            "id": cand.id,
            "label": cand.label,
            "geometry_kind": "line",
            "confidence": (cand.confidence * 1000.0).round() / 1000.0,
            "length_m": (length_m * 100.0).round() / 100.0,
            "source_tiles": [cand.source_tile],
            "notes": cand.notes,
            "status": "candidate_unverified",
        });
        line_features_native.push(json!({
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": native_coords},
            "properties": props,
        }));
        let line_4326 = json!({
            "type": "Feature",
            "geometry": {"type": "LineString", "coordinates": wgs_coords},
            "properties": props,
        });
        line_features_4326.push(line_4326.clone());
        boundary_features_4326.push(line_4326);
        qa_native_lines.push(native_ls);
    }

    let mut point_features_native: Vec<Value> = Vec::new();
    let mut point_features_4326: Vec<Value> = Vec::new();
    let mut qa_native_points: Vec<(f64, f64)> = Vec::new();

    for cand in kept_points {
        // Pixel-center convention (+0.5, +0.5) for points
        let (nx, ny) =
            affine_pixel_to_geo(&meta.geotransform, cand.coord.0 + 0.5, cand.coord.1 + 0.5);
        let (lon, lat) = native_to_4326.transform_xy(nx, ny)?;
        let props = json!({
            "id": cand.id,
            "label": cand.label,
            "geometry_kind": "point",
            "confidence": (cand.confidence * 1000.0).round() / 1000.0,
            "source_tiles": [cand.source_tile],
            "notes": cand.notes,
            "status": "candidate_unverified",
        });
        point_features_native.push(json!({
            "type": "Feature",
            "geometry": {"type": "Point", "coordinates": [nx, ny]},
            "properties": props,
        }));
        let pt_4326 = json!({
            "type": "Feature",
            "geometry": {"type": "Point", "coordinates": [lon, lat]},
            "properties": props,
        });
        point_features_4326.push(pt_4326.clone());
        boundary_features_4326.push(pt_4326);
        qa_native_points.push((nx, ny));
    }

    let feature_counts = GeoVectorFeatureCounts {
        polygons: poly_features_4326.len(),
        lines: line_features_4326.len(),
        points: point_features_4326.len(),
        total: poly_features_4326.len() + line_features_4326.len() + point_features_4326.len(),
    };

    let qa_overlay_png = render_qa_overlay_png(
        runtime,
        &meta,
        &qa_native_polygons,
        &qa_native_lines,
        &qa_native_points,
    )?;

    let outputs_root = request.job_dir.join("outputs");
    reject_symlink_ancestors(
        &outputs_root,
        "UNSAFE_JOB_DIR: 拒绝写入符号链接 outputs 目录",
    )?;
    let artifact_revision = next_artifact_revision();
    let rev_dir_name = format!("rev_{artifact_revision}");
    #[cfg(not(unix))]
    let outputs_dir = {
        fs::create_dir_all(&outputs_root).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法创建 outputs 目录: {e}"),
            )
        })?;
        let dir = outputs_root.join(&rev_dir_name);
        reject_symlink_ancestors(&dir, "UNSAFE_JOB_DIR: 拒绝写入符号链接修订目录")?;
        dir
    };
    #[cfg(unix)]
    let (mut rev_rollback, rev_dir_fd_unix) = {
        use std::os::unix::io::{AsRawFd, OwnedFd};
        let parent_fd =
            crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(&outputs_root, true, None)?;
        let parent_st =
            crate::stream_ops::unix_dir_io::fstat_fd(parent_fd.as_raw_fd()).map_err(|e| {
                NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("无法读取 outputs 目录元数据: {e}"),
                )
            })?;
        let parent_dev_ino = (parent_st.st_dev as u64, parent_st.st_ino as u64);
        match crate::stream_ops::unix_dir_io::mkdirat_anchored(
            parent_fd.as_raw_fd(),
            std::ffi::OsStr::new(&rev_dir_name),
            0o755,
        ) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(NativeGisError::contract(
                    NativeGisErrorCode::DemInvalidRaster,
                    format!("无法创建 outputs 修订目录: {e}"),
                ));
            }
        }
        let child_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(
            parent_fd.as_raw_fd(),
            std::ffi::OsStr::new(&rev_dir_name),
        )
        .map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法安全打开 outputs 修订目录: {e}"),
            )
        })?;
        let st = crate::stream_ops::unix_dir_io::fstat_fd(child_fd.as_raw_fd()).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法读取 outputs 修订目录元数据: {e}"),
            )
        })?;
        struct RevDirRollbackGuard {
            parent_fd: OwnedFd,
            parent_dev_ino: (u64, u64),
            dir_name: std::ffi::OsString,
            expected_dev_ino: (u64, u64),
            armed: bool,
        }
        impl Drop for RevDirRollbackGuard {
            fn drop(&mut self) {
                if self.armed {
                    let _ = remove_anchored_rev_dir(
                        self.parent_fd.as_raw_fd(),
                        &self.dir_name,
                        self.expected_dev_ino,
                    );
                }
            }
        }
        (
            RevDirRollbackGuard {
                parent_fd,
                parent_dev_ino,
                dir_name: std::ffi::OsString::from(&rev_dir_name),
                expected_dev_ino: (st.st_dev as u64, st.st_ino as u64),
                armed: true,
            },
            child_fd,
        )
    };
    #[cfg(not(unix))]
    let mut rev_rollback = {
        struct RevDirRollbackGuard {
            path: PathBuf,
            armed: bool,
        }
        impl Drop for RevDirRollbackGuard {
            fn drop(&mut self) {
                if self.armed
                    && reject_symlink_ancestors(&self.path, "UNSAFE_JOB_DIR").is_ok()
                    && !is_symlink_path(&self.path)
                {
                    let _ = fs::remove_dir_all(&self.path);
                }
            }
        }
        fs::create_dir_all(&outputs_dir).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法创建 outputs 修订目录: {e}"),
            )
        })?;
        RevDirRollbackGuard {
            path: outputs_dir.clone(),
            armed: true,
        }
    };

    let fc = |features: Vec<Value>, crs_name: &str| -> Value {
        json!({
            "type": "FeatureCollection",
            "name": meta.job_id,
            "crs_label": crs_name,
            "features": features,
        })
    };

    let mut combined_4326 = Vec::with_capacity(feature_counts.total);
    combined_4326.extend(poly_features_4326.iter().cloned());
    combined_4326.extend(line_features_4326.iter().cloned());
    combined_4326.extend(point_features_4326.iter().cloned());

    let mut output_files = vec![
        "annotations_raw.json".to_owned(),
        "features_4326.geojson".to_owned(),
        "boundaries_4326.geojson".to_owned(),
        "qa_overlay.png".to_owned(),
        "manifest.json".to_owned(),
    ];
    let write_json = |name: &str, val: &Value| -> Result<(), NativeGisError> {
        let bytes = serde_json::to_vec_pretty(val).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("序列化 {name} 失败: {e}"),
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            write_file_atomic_in_dir_fd(
                rev_dir_fd_unix.as_raw_fd(),
                std::ffi::OsStr::new(name),
                &bytes,
            )
        }
        #[cfg(not(unix))]
        write_file_atomic(&outputs_dir.join(name), &bytes)
    };

    write_json(
        "annotations_raw.json",
        &json!({
            "job_id": meta.job_id,
            "coordinate_space": space.as_str(),
            "tile_id": request.tile_id,
            "min_area_m2": min_area_m2,
            "max_area_m2": max_area_m2,
            "min_circularity": min_circularity,
            "simplify_m": simplify_m,
            "iou_threshold": iou_threshold,
            "stitch_touching": stitch_touching,
            "annotations": request.annotations,
        }),
    )?;
    let remove_stale = |name: &str| {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let _ = crate::stream_ops::unix_dir_io::unlinkat_anchored(
                rev_dir_fd_unix.as_raw_fd(),
                std::ffi::OsStr::new(name),
            );
        }
        #[cfg(not(unix))]
        {
            let path = outputs_dir.join(name);
            if path.exists() || path.symlink_metadata().is_ok() {
                let _ = fs::remove_file(&path);
            }
        }
    };
    if !poly_features_native.is_empty() {
        write_json(
            "polygons.geojson",
            &fc(poly_features_native, &meta.crs_label),
        )?;
        write_json(
            "polygons_4326.geojson",
            &fc(poly_features_4326, "EPSG:4326"),
        )?;
        output_files.push("polygons.geojson".to_owned());
        output_files.push("polygons_4326.geojson".to_owned());
    } else {
        remove_stale("polygons.geojson");
        remove_stale("polygons_4326.geojson");
    }
    if !line_features_native.is_empty() {
        write_json("lines.geojson", &fc(line_features_native, &meta.crs_label))?;
        write_json("lines_4326.geojson", &fc(line_features_4326, "EPSG:4326"))?;
        output_files.push("lines.geojson".to_owned());
        output_files.push("lines_4326.geojson".to_owned());
    } else {
        remove_stale("lines.geojson");
        remove_stale("lines_4326.geojson");
    }
    if !point_features_native.is_empty() {
        write_json(
            "points.geojson",
            &fc(point_features_native, &meta.crs_label),
        )?;
        write_json("points_4326.geojson", &fc(point_features_4326, "EPSG:4326"))?;
        output_files.push("points.geojson".to_owned());
        output_files.push("points_4326.geojson".to_owned());
    } else {
        remove_stale("points.geojson");
        remove_stale("points_4326.geojson");
    }
    write_json("features_4326.geojson", &fc(combined_4326, "EPSG:4326"))?;
    write_json(
        "boundaries_4326.geojson",
        &fc(boundary_features_4326, "EPSG:4326"),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        write_file_atomic_in_dir_fd(
            rev_dir_fd_unix.as_raw_fd(),
            std::ffi::OsStr::new("qa_overlay.png"),
            &qa_overlay_png,
        )?;
    }
    #[cfg(not(unix))]
    write_file_atomic(&outputs_dir.join("qa_overlay.png"), &qa_overlay_png)?;

    let metric_crs_display = if meta.metric_crs_label.trim().is_empty() {
        short_crs_label(&meta.metric_crs)
    } else {
        meta.metric_crs_label.clone()
    };
    let manifest = json!({
        "schema_version": 1,
        "job_id": meta.job_id,
        "prepare_revision": meta.prepare_revision,
        "artifact_revision": artifact_revision,
        "status": "candidate_unverified",
        "target_profile": meta.target_profile.profile,
        "crs": meta.crs_label,
        "metric_crs": metric_crs_display,
        "wgs84_bbox": meta.wgs84_bbox,
        "native_gsd_m": (meta.native_gsd_m * 1000.0).round() / 1000.0,
        "effective_preview_gsd_m": (meta.effective_preview_gsd_m * 1000.0).round() / 1000.0,
        "valid_pixel_fraction": (meta.valid_pixel_fraction * 10000.0).round() / 10000.0,
        "coordinate_space": space.as_str(),
        "feature_counts": feature_counts,
        "dropped_counts": dropped,
        "stitched_seam_merges": stitched_seam_merges,
        "known_limitations": meta.target_profile.known_limitations,
        "output_files": output_files,
        "review_notice_zh": "以上矢量要素为多模态视觉模型生成的候选初稿（candidate_unverified），已按源影像真实地理参考投影，请在叠加 QA 红线图后进行人工核验。",
    });
    write_json("manifest.json", &manifest)?;

    // Single atomic publication pointer: readers see the complete revision set or the prior committed set.
    let current_ptr = json!({
        "schema_version": 1,
        "job_id": meta.job_id,
        "prepare_revision": meta.prepare_revision,
        "artifact_revision": artifact_revision,
        "rev_dir": rev_dir_name,
    });
    let current_bytes = serde_json::to_vec_pretty(&current_ptr).map_err(|e| {
        NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            format!("序列化 current.json 失败: {e}"),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        let cur_fd =
            crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(&outputs_root, false, None)?;
        let cur_st = crate::stream_ops::unix_dir_io::fstat_fd(cur_fd.as_raw_fd()).map_err(|e| {
            NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                format!("无法校验 outputs 目录身份: {e}"),
            )
        })?;
        if (cur_st.st_dev as u64, cur_st.st_ino as u64) != rev_rollback.parent_dev_ino {
            return Err(NativeGisError::contract(
                NativeGisErrorCode::DemInvalidRaster,
                "UNSAFE_JOB_DIR: outputs 目录在矢量化期间被替换",
            ));
        }
    }
    #[cfg(unix)]
    let cur_write_res = {
        use std::os::unix::io::AsRawFd;
        write_file_atomic_in_dir_fd(
            rev_rollback.parent_fd.as_raw_fd(),
            std::ffi::OsStr::new("current.json"),
            &current_bytes,
        )
    };
    #[cfg(not(unix))]
    let cur_write_res = write_file_atomic(&outputs_root.join("current.json"), &current_bytes);
    if let Err(err) = cur_write_res {
        if is_uncertain_publish_err(&err) {
            rev_rollback.armed = false;
        }
        return Err(err);
    }
    rev_rollback.armed = false;

    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        if let Ok(entries) = list_anchored_dir_entries(rev_rollback.parent_fd.as_raw_fd()) {
            for name in entries {
                if name == "current.json" || name == rev_dir_name.as_str() {
                    continue;
                }
                let starts_rev = name.to_str().is_some_and(|s| s.starts_with("rev_"));
                if let Ok(Some(st)) = crate::stream_ops::unix_dir_io::fstatat_nofollow(
                    rev_rollback.parent_fd.as_raw_fd(),
                    name.as_os_str(),
                ) {
                    if crate::stream_ops::unix_dir_io::is_symlink_stat(&st) {
                        continue;
                    }
                    if starts_rev && crate::stream_ops::unix_dir_io::is_dir_stat(&st) {
                        let _ = remove_anchored_subdir_by_name(
                            rev_rollback.parent_fd.as_raw_fd(),
                            name.as_os_str(),
                        );
                    } else if !crate::stream_ops::unix_dir_io::is_dir_stat(&st) {
                        let _ = crate::stream_ops::unix_dir_io::unlinkat_anchored(
                            rev_rollback.parent_fd.as_raw_fd(),
                            name.as_os_str(),
                        );
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        if reject_symlink_ancestors(&outputs_root, "UNSAFE_JOB_DIR: 拒绝清理符号链接输出目录")
            .is_ok()
        {
            if let Ok(rd) = fs::read_dir(&outputs_root) {
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let p = entry.path();
                    if name.starts_with("rev_")
                        && name != rev_dir_name
                        && p.is_dir()
                        && !is_symlink_path(&p)
                    {
                        let _ = fs::remove_dir_all(&p);
                    } else if name != "current.json"
                        && name != rev_dir_name
                        && p.is_file()
                        && !is_symlink_path(&p)
                    {
                        let _ = fs::remove_file(&p);
                    }
                }
            }
        }
    }

    Ok(GeoVectorVectorizeOutput {
        job_id: meta.job_id,
        status: "candidate_unverified".to_owned(),
        crs: meta.crs,
        crs_label: meta.crs_label,
        metric_crs: metric_crs_display,
        wgs84_bbox: meta.wgs84_bbox,
        native_gsd_m: meta.native_gsd_m,
        effective_preview_gsd_m: meta.effective_preview_gsd_m,
        coordinate_space: space.as_str().to_owned(),
        feature_counts,
        dropped_counts: dropped,
        stitched_seam_merges,
        known_limitations: meta.target_profile.known_limitations,
        output_files,
        qa_overlay_png,
        manifest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NativeGisEngine;

    fn test_engine() -> NativeGisEngine {
        if let Ok(root) = std::env::var("INSAR_GIS_RUNTIME_ROOT") {
            if let Ok(engine) = NativeGisEngine::from_product_root(root) {
                return engine;
            }
        }
        let discovered = NativeGisEngine::discover_product();
        assert!(
            discovered.is_available(),
            "Native GIS runtime unavailable (set INSAR_GIS_RUNTIME_ROOT)"
        );
        discovered
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "insar_gis_geo_vector_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_synthetic_geotiff(
        engine: &NativeGisEngine,
        path: &Path,
        epsg: u32,
        gt: [f64; 6],
        w: usize,
        h: usize,
    ) {
        let mut data = vec![40u8; w * h];
        // Bright feature square in middle-left and brighter patch on right for stretch testing
        for y in 40..120.min(h) {
            for x in 40..120.min(w) {
                data[y * w + x] = 210;
            }
        }
        for y in 0..h {
            for x in (w / 2)..w {
                if data[y * w + x] < 100 {
                    data[y * w + x] = 80;
                }
            }
        }
        engine
            .write_test_geotiff_u8(path, epsg, gt, [w as i32, h as i32], None, &data)
            .expect("write test geotiff");
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn prepare_fails_closed_on_unreferenced_raster_unless_explicit_override_supplied() {
        let engine = test_engine();
        let dir = temp_dir("unreferenced");
        let tif = dir.join("unreferenced.tif");
        // Write raw GeoTIFF with identity transform and empty projection (epsg=0 handled via GDAL below)
        let runtime = engine.runtime.as_deref().unwrap();
        let mut data = vec![128u8; 64 * 64];
        data[0] = 10;
        data[63] = 250;
        unsafe {
            type GdalGetDriverByName = unsafe extern "C" fn(*const c_char) -> *mut c_void;
            type GdalCreate = unsafe extern "C" fn(
                *mut c_void,
                *const c_char,
                c_int,
                c_int,
                c_int,
                c_int,
                *const *const c_char,
            ) -> Dataset;
            configure_gdal_runtime_for_source(runtime, false).unwrap();
            let get_drv = *runtime
                .gdal_symbol::<GdalGetDriverByName>(b"GDALGetDriverByName\0")
                .unwrap();
            let create = *runtime.gdal_symbol::<GdalCreate>(b"GDALCreate\0").unwrap();
            let close = *runtime.gdal_symbol::<GdalClose>(b"GDALClose\0").unwrap();
            let get_band = *runtime
                .gdal_symbol::<GdalGetRasterBand>(b"GDALGetRasterBand\0")
                .unwrap();
            let raster_io = *runtime
                .gdal_symbol::<GdalRasterIo>(b"GDALRasterIO\0")
                .unwrap();
            let drv = get_drv(CString::new("GTiff").unwrap().as_ptr());
            let ds = create(
                drv,
                c_path(&tif).unwrap().as_ptr(),
                64,
                64,
                1,
                1,
                std::ptr::null(),
            );
            let b = get_band(ds, 1);
            assert_eq!(
                raster_io(
                    b,
                    1,
                    0,
                    0,
                    64,
                    64,
                    data.as_mut_ptr().cast(),
                    64,
                    64,
                    1,
                    0,
                    0
                ),
                0
            );
            close(ds);
        }

        // Without override -> fails closed with DemCrsMissing
        let err = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif.clone(),
                job_dir: dir.join("job_fail"),
                job_id: "job-fail".into(),
                target_type: "generic".into(),
                bands: None,
                max_preview_dim: Some(256),
                tile_size: Some(256),
                overlap: Some(32),
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .unwrap_err();
        assert_eq!(err.code(), NativeGisErrorCode::DemCrsMissing);

        // With explicit override_crs + override_bounds -> succeeds
        let ok = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif,
                job_dir: dir.join("job_override"),
                job_id: "job-override".into(),
                target_type: "generic".into(),
                bands: None,
                max_preview_dim: Some(256),
                tile_size: Some(256),
                overlap: Some(32),
                confirm_tiles: false,
                override_crs: Some("EPSG:4326".into()),
                override_bounds: Some([117.10, 31.80, 117.11, 31.81]),
                expected_source_sha256: None,
            })
            .expect("explicit override succeeds");
        assert!(ok.meta.override_applied);
        assert_eq!(ok.meta.crs_label, "EPSG:4326");
        assert_eq!(ok.meta.metric_crs, "EPSG:32650");
        assert!(ok.overview_png.is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn prepare_enforces_tile_cap_gate_and_global_stretch_across_tiles() {
        let engine = test_engine();
        let dir = temp_dir("tile_cap");
        let tif = dir.join("large_grid.tif");
        // 1300x1300 with tile_size=256, overlap=32 => step=224 => 6x6 = 36 tiles > AUTO_TILE_CAP (16)
        write_synthetic_geotiff(
            &engine,
            &tif,
            32650,
            [500_000.0, 1.0, 0.0, 3_520_000.0, 0.0, -1.0],
            1300,
            1300,
        );
        let preflight = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif.clone(),
                job_dir: dir.join("job_preflight"),
                job_id: "job-cap".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: Some(512),
                tile_size: Some(256),
                overlap: Some(32),
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("preflight returns confirm_required");
        assert!(preflight.meta.confirm_required);
        assert!(preflight.meta.tile_count > AUTO_TILE_CAP);
        assert!(preflight.overview_png.is_none());
        assert!(!dir.join("job_preflight").join("tiles").exists());

        // Reading tile or vectorizing on a nonexistent job must fail closed with zero lock/dir creation
        let nonexistent_job = dir.join("job_nonexistent_inspect");
        assert!(engine
            .read_geo_vector_tile_png(&nonexistent_job, "tile_0_0")
            .is_err());
        assert!(engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: nonexistent_job.clone(),
                tile_id: Some("overview".into()),
                coordinate_space: "pixel".into(),
                annotations: vec![],
                min_area_m2: None,
                max_area_m2: None,
                min_circularity: None,
                simplify_m: None,
                iou_threshold: None,
                point_dedup_px: None,
                line_dedup_px: None,
                stitch_touching: None,
                ..Default::default()
            })
            .is_err());
        assert!(
            !nonexistent_job.exists(),
            "nonexistent job inspect/vectorize must create zero directories or lockfiles"
        );

        // Reading tile or vectorizing before confirmation must fail closed
        assert!(engine
            .read_geo_vector_tile_png(&dir.join("job_preflight"), "tile_0_0")
            .is_err());
        assert!(engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: dir.join("job_preflight"),
                tile_id: Some("overview".into()),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("unconfirmed".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([10.0, 10.0, 50.0, 50.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: None,
                max_area_m2: None,
                min_circularity: None,
                simplify_m: None,
                iou_threshold: None,
                point_dedup_px: None,
                line_dedup_px: None,
                stitch_touching: None,
                ..Default::default()
            })
            .is_err());

        // Confirmed with larger tile_size -> 4 tiles rendered with single shared global stretch
        let confirmed = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif,
                job_dir: dir.join("job_ok"),
                job_id: "job-ok".into(),
                target_type: "fields_water".into(),
                bands: None,
                max_preview_dim: Some(512),
                tile_size: Some(768),
                overlap: Some(128),
                confirm_tiles: true,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("confirmed job renders tiles");
        assert!(!confirmed.meta.confirm_required);
        assert_eq!(confirmed.meta.tile_count, 4);
        assert_eq!(confirmed.meta.crs_label, "EPSG:32650");
        assert_eq!(confirmed.meta.metric_crs_label, "EPSG:32650");
        assert_eq!(confirmed.meta.global_stretch.len(), 1);
        assert!(confirmed
            .overview_png
            .as_ref()
            .unwrap()
            .starts_with(b"\x89PNG"));
        let (tile_meta, tile_png) = engine
            .read_geo_vector_tile_png(&dir.join("job_ok"), "tile_0_1")
            .expect("tile png readable");
        assert_eq!(tile_meta.tile_id, "tile_0_1");
        assert!(tile_png.starts_with(b"\x89PNG"));
        // Projected metric GeoTIFF must report short metric_crs label ("EPSG:32650"), never raw WKT
        let utm_vec = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: dir.join("job_ok"),
                tile_id: Some("tile_0_0".into()),
                expected_prepare_revision: Some(confirmed.meta.prepare_revision.clone()),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("utm_box".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([10.0, 10.0, 60.0, 60.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                max_area_m2: None,
                min_circularity: None,
                simplify_m: Some(0.0),
                iou_threshold: None,
                point_dedup_px: None,
                line_dedup_px: None,
                stitch_touching: Some(false),
                ..Default::default()
            })
            .expect("projected metric vectorize succeeds");
        assert_eq!(utm_vec.metric_crs, "EPSG:32650");
        assert_eq!(utm_vec.manifest["metric_crs"], "EPSG:32650");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn vectorize_supports_all_three_coord_spaces_holes_nms_stitching_utm_filter_and_qa_overlay() {
        let engine = test_engine();
        let dir = temp_dir("vectorize_e2e");
        let tif = dir.join("study_4326.tif");
        // Geographic EPSG:4326 raster (~1m/px at lat 31.8N: 0.00001 deg ~ 1.0 m)
        // 600x400 with tile_size=384, overlap=128 => 2x2 tiles with 128px seam overlap
        write_synthetic_geotiff(
            &engine,
            &tif,
            4326,
            [117.1000, 0.00001, 0.0, 31.8040, 0.0, -0.00001],
            600,
            400,
        );
        let job_dir = dir.join("job_vec");
        let prep = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif,
                job_dir: job_dir.clone(),
                job_id: "job-vec".into(),
                target_type: "fields_water".into(),
                bands: None,
                max_preview_dim: Some(600),
                tile_size: Some(384),
                overlap: Some(128),
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("prepare geographic raster");
        assert_eq!(prep.meta.metric_crs, "EPSG:32650");
        assert_eq!(prep.meta.tile_count, 4);
        let tile_0_0 = prep
            .meta
            .tiles
            .iter()
            .find(|t| t.tile_id == "tile_0_0")
            .unwrap();
        let tile_0_1 = prep
            .meta
            .tiles
            .iter()
            .find(|t| t.tile_id == "tile_0_1")
            .unwrap();
        assert_eq!(tile_0_0.x_offset, 0);
        assert!(tile_0_1.x_offset > 0);

        // 1. Test pixel space with interior hole + duplicate IoU NMS + cross-tile seam stitching
        //    + point dedup + line dedup + tiny area filtering (UTM metric area check!)
        let out_px = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: job_dir.clone(),
                tile_id: None,
                expected_prepare_revision: Some(prep.meta.prepare_revision.clone()),
                coordinate_space: "pixel".into(),
                annotations: vec![
                    // Left half of a waterbody in tile_0_0 with an interior island hole
                    GeoVectorAnnotationInput {
                        id: Some("pond_left".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "polygon".into(),
                        label: "water".into(),
                        confidence: 0.92,
                        vertices: vec![
                            [150.0, 60.0],
                            [340.0, 60.0],
                            [340.0, 200.0],
                            [150.0, 200.0],
                        ],
                        holes: vec![vec![
                            [200.0, 100.0],
                            [240.0, 100.0],
                            [240.0, 140.0],
                            [200.0, 140.0],
                        ]],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                    // Lower-confidence near-duplicate of pond_left in same tile (IoU > 0.8 -> dropped by NMS)
                    GeoVectorAnnotationInput {
                        id: Some("pond_left_dup".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "polygon".into(),
                        label: "water".into(),
                        confidence: 0.55,
                        vertices: vec![
                            [152.0, 62.0],
                            [338.0, 62.0],
                            [338.0, 198.0],
                            [152.0, 198.0],
                        ],
                        holes: vec![],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                    // Right half of the SAME waterbody in tile_0_1 (overlaps seam with pond_left -> stitched!)
                    GeoVectorAnnotationInput {
                        id: Some("pond_right".into()),
                        tile_id: Some("tile_0_1".into()),
                        geometry_type: "polygon".into(),
                        label: "water".into(),
                        confidence: 0.88,
                        vertices: vec![
                            [290.0 - f64::from(tile_0_1.x_offset), 60.0],
                            [460.0 - f64::from(tile_0_1.x_offset), 60.0],
                            [460.0 - f64::from(tile_0_1.x_offset), 200.0],
                            [290.0 - f64::from(tile_0_1.x_offset), 200.0],
                        ],
                        holes: vec![],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                    // Tiny polygon (~4 m2) -> filtered out by min_area_m2 = 50 m2 in UTM metric CRS!
                    GeoVectorAnnotationInput {
                        id: Some("tiny_noise".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "polygon".into(),
                        label: "water".into(),
                        confidence: 0.90,
                        vertices: vec![[10.0, 10.0], [12.0, 10.0], [12.0, 12.0], [10.0, 12.0]],
                        holes: vec![],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                    // Two nearby points (distance 4px < 12px -> deduped to 1)
                    GeoVectorAnnotationInput {
                        id: Some("pt_1".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "point".into(),
                        label: "vessel".into(),
                        confidence: 0.9,
                        vertices: vec![],
                        holes: vec![],
                        bbox: None,
                        point: Some([50.0, 50.0]),
                        notes: None,
                    },
                    GeoVectorAnnotationInput {
                        id: Some("pt_2".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "point".into(),
                        label: "vessel".into(),
                        confidence: 0.4,
                        vertices: vec![],
                        holes: vec![],
                        bbox: None,
                        point: Some([53.0, 52.0]),
                        notes: None,
                    },
                    // Two nearly identical roads -> deduped to 1
                    GeoVectorAnnotationInput {
                        id: Some("rd_1".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "line".into(),
                        label: "road".into(),
                        confidence: 0.85,
                        vertices: vec![[20.0, 300.0], [200.0, 300.0]],
                        holes: vec![],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                    GeoVectorAnnotationInput {
                        id: Some("rd_2".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "line".into(),
                        label: "road".into(),
                        confidence: 0.50,
                        vertices: vec![[200.0, 302.0], [20.0, 302.0]],
                        holes: vec![],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                ],
                min_area_m2: Some(50.0),
                max_area_m2: None,
                min_circularity: None,
                simplify_m: Some(0.5),
                iou_threshold: Some(0.35),
                point_dedup_px: Some(12.0),
                line_dedup_px: Some(10.0),
                stitch_touching: Some(true),
                ..Default::default()
            })
            .expect("vectorize pixel space succeeds");

        assert_eq!(out_px.status, "candidate_unverified");
        assert_eq!(
            out_px.feature_counts.polygons, 1,
            "left+right stitched into 1"
        );
        assert_eq!(out_px.stitched_seam_merges, 1);
        assert_eq!(out_px.dropped_counts.dedup_polygons, 1);
        assert_eq!(out_px.dropped_counts.filtered_min_area, 1);
        assert_eq!(out_px.feature_counts.points, 1);
        assert_eq!(out_px.dropped_counts.dedup_points, 1);
        assert_eq!(out_px.feature_counts.lines, 1);
        assert_eq!(out_px.dropped_counts.dedup_lines, 1);
        assert!(out_px.qa_overlay_png.starts_with(b"\x89PNG\r\n\x1a\n"));

        // Verify interior hole survived tile offset & stitching into polygons_4326.geojson
        let cur_ptr_px: Value = serde_json::from_slice(
            &fs::read(job_dir.join("outputs").join("current.json")).unwrap(),
        )
        .unwrap();
        let rev_dir_px = job_dir
            .join("outputs")
            .join(cur_ptr_px["rev_dir"].as_str().unwrap());
        let polys_4326: Value =
            serde_json::from_slice(&fs::read(rev_dir_px.join("polygons_4326.geojson")).unwrap())
                .unwrap();
        let feat = &polys_4326["features"][0];
        assert_eq!(feat["properties"]["hole_count"], 1);
        let area_m2 = feat["properties"]["area_m2"].as_f64().unwrap();
        // (310 * 140 - 40 * 40) = 41,800 px^2 * (~0.946m * 1.11m ~ 1.05 m^2/px) ~ 43,900 m^2
        assert!(
            area_m2 > 35_000.0 && area_m2 < 55_000.0,
            "UTM metric area must reflect real meters even on EPSG:4326 raster: {area_m2}"
        );
        // Verify point used pixel center (+0.5, +0.5): 117.1000 + 50.5 * 0.00001 = 117.100505
        let pts_4326: Value =
            serde_json::from_slice(&fs::read(rev_dir_px.join("points_4326.geojson")).unwrap())
                .unwrap();
        let pt_lon = pts_4326["features"][0]["geometry"]["coordinates"][0]
            .as_f64()
            .unwrap();
        assert!((pt_lon - 117.100505).abs() < 1e-7, "got {pt_lon}");

        // 2. Test normalized [0,1] space
        let out_norm = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: job_dir.clone(),
                tile_id: Some("overview".into()),
                expected_prepare_revision: Some(prep.meta.prepare_revision.clone()),
                coordinate_space: "normalized".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("norm_box".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "field".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([0.1, 0.1, 0.3, 0.3]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(10.0),
                max_area_m2: None,
                min_circularity: None,
                simplify_m: Some(0.0),
                iou_threshold: None,
                point_dedup_px: None,
                line_dedup_px: None,
                stitch_touching: Some(false),
                ..Default::default()
            })
            .expect("normalized space succeeds");
        assert_eq!(out_norm.feature_counts.polygons, 1);

        // 3. Test normalized_1000_yx ([ymin, xmin, ymax, xmax] / [y, x] in 0..1000)
        let out_1000 = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: job_dir.clone(),
                tile_id: Some("overview".into()),
                expected_prepare_revision: Some(prep.meta.prepare_revision.clone()),
                coordinate_space: "normalized_1000_yx".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("gemini_box".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "field".into(),
                    confidence: 0.95,
                    vertices: vec![],
                    holes: vec![],
                    // ymin=250 (row 100), xmin=500 (col 300), ymax=500 (row 200), xmax=750 (col 450)
                    bbox: Some([250.0, 500.0, 500.0, 750.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(10.0),
                max_area_m2: None,
                min_circularity: None,
                simplify_m: Some(0.0),
                iou_threshold: None,
                point_dedup_px: None,
                line_dedup_px: None,
                stitch_touching: Some(false),
                ..Default::default()
            })
            .expect("normalized_1000_yx succeeds");
        assert_eq!(out_1000.feature_counts.polygons, 1);
        // Re-vectorize with 0 lines / 0 points commits a clean revision pointer without stale class GeoJSONs
        let cur_ptr_1000: Value = serde_json::from_slice(
            &fs::read(job_dir.join("outputs").join("current.json")).unwrap(),
        )
        .unwrap();
        let rev_dir_1000 = job_dir
            .join("outputs")
            .join(cur_ptr_1000["rev_dir"].as_str().unwrap());
        assert!(!rev_dir_1000.join("lines.geojson").exists());
        assert!(!rev_dir_1000.join("lines_4326.geojson").exists());
        assert!(!rev_dir_1000.join("points.geojson").exists());
        assert!(
            !rev_dir_px.exists(),
            "prior revision dir pruned after atomic commit"
        );
        assert!(!rev_dir_1000.join("points_4326.geojson").exists());

        let gemini_4326: Value =
            serde_json::from_slice(&fs::read(rev_dir_1000.join("polygons_4326.geojson")).unwrap())
                .unwrap();
        let ring = gemini_4326["features"][0]["geometry"]["coordinates"][0]
            .as_array()
            .unwrap();
        // First vertex should be (col=300, row=100) => lon=117.1030, lat=31.8030
        let lon0 = ring[0][0].as_f64().unwrap();
        let lat0 = ring[0][1].as_f64().unwrap();
        assert!((lon0 - 117.1030).abs() < 1e-6, "lon0={lon0}");
        assert!((lat0 - 31.8030).abs() < 1e-6, "lat0={lat0}");

        // Verify QA overlay draws crisp red exterior stroke and leaves interior pixels unfilled
        let runtime = engine.runtime.as_deref().unwrap();
        let box_native = Polygon::new(
            LineString::new(vec![
                Coord {
                    x: 117.1030,
                    y: 31.8030,
                },
                Coord {
                    x: 117.1045,
                    y: 31.8030,
                },
                Coord {
                    x: 117.1045,
                    y: 31.8020,
                },
                Coord {
                    x: 117.1030,
                    y: 31.8020,
                },
                Coord {
                    x: 117.1030,
                    y: 31.8030,
                },
            ]),
            vec![],
        );
        let (ov_w, _ov_h, rgba) =
            render_qa_overlay_rgba(runtime, &prep.meta, &[box_native], &[], &[]).unwrap();
        let border_idx = (100usize * (ov_w as usize) + 375usize) * 4;
        assert_eq!(
            &rgba[border_idx..border_idx + 3],
            &[239, 68, 68],
            "red boundary stroke"
        );
        let center_idx = (150usize * (ov_w as usize) + 375usize) * 4;
        assert_eq!(
            rgba[center_idx],
            rgba[center_idx + 1],
            "interior remains grayscale (unfilled)"
        );
        assert_eq!(rgba[center_idx + 1], rgba[center_idx + 2]);
        assert!(out_1000.qa_overlay_png.len() > 200);

        // Cross-tile polygons touching only at a 0D corner must NOT collapse/drop the smaller polygon
        let corner_out = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: job_dir.clone(),
                tile_id: None,
                expected_prepare_revision: Some(prep.meta.prepare_revision.clone()),
                coordinate_space: "pixel".into(),
                annotations: vec![
                    GeoVectorAnnotationInput {
                        id: Some("corner_a".into()),
                        tile_id: Some("tile_0_0".into()),
                        geometry_type: "polygon".into(),
                        label: "building".into(),
                        confidence: 0.9,
                        vertices: vec![
                            [220.0, 100.0],
                            [300.0, 100.0],
                            [300.0, 180.0],
                            [220.0, 180.0],
                        ],
                        holes: vec![],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                    GeoVectorAnnotationInput {
                        id: Some("corner_b".into()),
                        tile_id: Some("tile_0_1".into()),
                        geometry_type: "polygon".into(),
                        label: "building".into(),
                        confidence: 0.85,
                        vertices: vec![
                            [300.0 - f64::from(tile_0_1.x_offset), 180.0],
                            [360.0 - f64::from(tile_0_1.x_offset), 180.0],
                            [360.0 - f64::from(tile_0_1.x_offset), 240.0],
                            [300.0 - f64::from(tile_0_1.x_offset), 240.0],
                        ],
                        holes: vec![],
                        bbox: None,
                        point: None,
                        notes: None,
                    },
                ],
                min_area_m2: Some(1.0),
                max_area_m2: None,
                min_circularity: None,
                simplify_m: Some(0.0),
                iou_threshold: Some(0.8),
                point_dedup_px: None,
                line_dedup_px: None,
                stitch_touching: Some(true),
                ..Default::default()
            })
            .expect("corner-touching cross-tile polygons succeed");
        assert_eq!(corner_out.feature_counts.polygons, 2);
        assert_eq!(corner_out.stitched_seam_merges, 0);

        // Non-ASCII long CRS label must truncate safely by char count without panicking
        let non_ascii_crs = "投影坐标系_测试坐标系统_".repeat(10);
        let short_non_ascii = short_crs_label(&non_ascii_crs);
        assert!(short_non_ascii.ends_with("..."));
        assert_eq!(short_non_ascii.chars().count(), 48);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn geo_vector_blocks_vrt_vsicurl_symlink_tmp_and_reused_job_stale_outputs() {
        let engine = test_engine();
        let dir = temp_dir("gv-sec");

        // 1. VRT and disguised-VRT (.tif containing <VRTDataset>) must fail closed BEFORE opening/touching job_dir
        let evil_vrt = dir.join("evil.vrt");
        fs::write(
            &evil_vrt,
            r#"<VRTDataset rasterXSize="10" rasterYSize="10"><VRTRasterBand dataType="Byte" band="1"><SimpleSource><SourceFilename relativeToVRT="0">/vsicurl/http://127.0.0.1:9/target.tif</SourceFilename></SimpleSource></VRTRasterBand></VRTDataset>"#,
        )
        .unwrap();
        let evil_job_dir = dir.join("job_evil_vrt");
        let vrt_err = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: evil_vrt.clone(),
                job_dir: evil_job_dir.clone(),
                job_id: "job_evil_vrt".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect_err("VRT must fail closed");
        assert!(vrt_err.to_string().contains("SSRF_REJECTED_VRT_SOURCE"));
        assert!(
            !evil_job_dir.exists(),
            "rejected VRT must create zero job directory"
        );

        let disguised_tif = dir.join("disguised_vrt.tif");
        fs::copy(&evil_vrt, &disguised_tif).unwrap();
        let dis_err = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: disguised_tif,
                job_dir: evil_job_dir.clone(),
                job_id: "job_evil_vrt".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect_err("renamed VRT .tif must fail closed");
        assert!(dis_err.to_string().contains("SSRF_REJECTED_VRT_SOURCE"));
        assert!(!evil_job_dir.exists());

        // 2. write_file_atomic refuses symlink destination and leaves predictable overview.tmp canary untouched
        let canary = dir.join("canary.txt");
        fs::write(&canary, b"CANARY-UNTOUCHED").unwrap();
        let sym_job = dir.join("job_sym");
        fs::create_dir_all(&sym_job).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&canary, sym_job.join("overview.tmp")).unwrap();
            std::os::unix::fs::symlink(&canary, dir.join("target_symlink.png")).unwrap();
            assert!(write_file_atomic(&dir.join("target_symlink.png"), b"OVERWRITE").is_err());
            assert_eq!(fs::read(&canary).unwrap(), b"CANARY-UNTOUCHED");
        }

        let tif_a = dir.join("scene_a.tif");
        let w = 256usize;
        let h = 256usize;
        write_synthetic_geotiff(
            &engine,
            &tif_a,
            4326,
            [117.0, 0.0001, 0.0, 31.8, 0.0, -0.0001],
            w,
            h,
        );

        let prep_a = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif_a,
                job_dir: sym_job.clone(),
                job_id: "job_sym".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("prepare with overview.tmp symlink succeeds safely via unique atomic temp");
        assert_eq!(fs::read(&canary).unwrap(), b"CANARY-UNTOUCHED");

        // 3. Reusing job_id with a different source purges stale outputs/ and updates prepare_revision
        engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: sym_job.clone(),
                tile_id: Some("tile_0_0".into()),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("b1".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([20.0, 20.0, 120.0, 120.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                max_area_m2: None,
                min_circularity: None,
                simplify_m: Some(0.0),
                iou_threshold: Some(0.5),
                point_dedup_px: None,
                line_dedup_px: None,
                stitch_touching: Some(false),
                expected_prepare_revision: Some(prep_a.meta.prepare_revision.clone()),
            })
            .expect("vectorize A ok");
        let cur_a: Value =
            serde_json::from_slice(&fs::read(sym_job.join("outputs/current.json")).unwrap())
                .unwrap();
        let rev_a_dir = sym_job
            .join("outputs")
            .join(cur_a["rev_dir"].as_str().unwrap());
        assert!(rev_a_dir.join("manifest.json").is_file());

        let tif_b = dir.join("scene_b.tif");
        write_synthetic_geotiff(
            &engine,
            &tif_b,
            32650,
            [500000.0, 1.0, 0.0, 3500000.0, 0.0, -1.0],
            w,
            h,
        );
        let prep_b = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif_b,
                job_dir: sym_job.clone(),
                job_id: "job_sym".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("re-prepare with same job_id succeeds");
        assert_ne!(prep_a.meta.prepare_revision, prep_b.meta.prepare_revision);
        assert!(
            !sym_job.join("outputs").exists(),
            "stale outputs/ from source A must be purged on re-prepare"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn geo_vector_o1_tile_cap_revision_mismatch_and_atomic_failed_prepare_guard() {
        let engine = test_engine();
        let dir = temp_dir("gv-r2-guards");

        // 1. O(1) tile cap pre-allocation check & MAX_TOTAL_TILES hard limit
        let big_tif = dir.join("big.tif");
        write_synthetic_geotiff(
            &engine,
            &big_tif,
            32650,
            [500_000.0, 1.0, 0.0, 3_520_000.0, 0.0, -1.0],
            1500,
            1500,
        );
        let confirm_out = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: big_tif.clone(),
                job_dir: dir.join("job_o1_cap"),
                job_id: "job_o1_cap".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: Some(512),
                tile_size: Some(256),
                overlap: Some(32),
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("confirm_required succeeds without allocating tile grid");
        assert!(confirm_out.meta.confirm_required);
        assert!(confirm_out.meta.tile_count > AUTO_TILE_CAP);
        assert!(
            confirm_out.meta.tiles.is_empty(),
            "confirm_required must NOT allocate tile entries pre-confirmation"
        );
        assert!(confirm_out.meta.global_stretch.is_empty());

        // Extreme tile grid > MAX_TOTAL_TILES fails BEFORE creating job directory
        let huge_tif = dir.join("huge.tif");
        write_synthetic_geotiff(
            &engine,
            &huge_tif,
            32650,
            [500_000.0, 1.0, 0.0, 3_520_000.0, 0.0, -1.0],
            4608,
            4608,
        );
        let blocked_dir = dir.join("job_over_1024");
        let huge_err = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: huge_tif,
                job_dir: blocked_dir.clone(),
                job_id: "job_over_1024".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: Some(256),
                overlap: Some(128), // step=128 => 35x35 = 1225 > MAX_TOTAL_TILES (1024)
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect_err("grid > MAX_TOTAL_TILES must reject pre-allocation");
        assert!(huge_err.to_string().contains("TILE_GRID_LIMIT_EXCEEDED"));
        assert!(!blocked_dir.exists());

        // 2. expected_prepare_revision mismatch & failed re-prepare preserving previous good outputs
        let tif_a = dir.join("small_a.tif");
        write_synthetic_geotiff(
            &engine,
            &tif_a,
            4326,
            [117.0, 0.0001, 0.0, 31.8, 0.0, -0.0001],
            256,
            256,
        );
        let job_dir = dir.join("job_rev_guard");
        let prep_a = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif_a,
                job_dir: job_dir.clone(),
                job_id: "job_rev_guard".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("prepare A ok");
        let wrong_rev_err = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: job_dir.clone(),
                tile_id: Some("tile_0_0".into()),
                expected_prepare_revision: Some("rev-stale-999".into()),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("b1".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([20.0, 20.0, 100.0, 100.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                ..Default::default()
            })
            .expect_err("stale expected_prepare_revision must reject");
        assert!(wrong_rev_err
            .to_string()
            .contains("PREPARE_REVISION_MISMATCH"));

        engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: job_dir.clone(),
                tile_id: Some("tile_0_0".into()),
                expected_prepare_revision: Some(prep_a.meta.prepare_revision.clone()),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("b1".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([20.0, 20.0, 100.0, 100.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                simplify_m: Some(0.0),
                stitch_touching: Some(false),
                ..Default::default()
            })
            .expect("matching expected_prepare_revision succeeds");
        assert!(job_dir.join("outputs/current.json").is_file());

        // Failed re-prepare (corrupt source) MUST preserve job_meta.json and outputs/current.json from A
        let corrupt_src = dir.join("corrupt.tif");
        fs::write(&corrupt_src, b"NOT_A_VALID_TIFF").unwrap();
        assert!(engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: corrupt_src,
                job_dir: job_dir.clone(),
                job_id: "job_rev_guard".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .is_err());
        assert!(job_dir.join("outputs/current.json").is_file());
        assert_eq!(
            load_geo_vector_job_meta(&job_dir).unwrap().prepare_revision,
            prep_a.meta.prepare_revision
        );

        // Missing expected_prepare_revision must fail closed (Major 5)
        let missing_rev_err = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: job_dir.clone(),
                tile_id: Some("tile_0_0".into()),
                expected_prepare_revision: None,
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("b_missing".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([20.0, 20.0, 100.0, 100.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                ..Default::default()
            })
            .expect_err("missing expected_prepare_revision must reject");
        assert!(missing_rev_err
            .to_string()
            .contains("MISSING_PREPARE_REVISION"));

        // Post-prepare tampering/replacement of source_raster_path with VRT XML or swapped raster must fail closed in QA reopen (Major 1)
        let tif_c = dir.join("small_c.tif");
        write_synthetic_geotiff(
            &engine,
            &tif_c,
            4326,
            [117.0, 0.0001, 0.0, 31.8, 0.0, -0.0001],
            256,
            256,
        );
        let tif_d = dir.join("small_d.tif");
        write_synthetic_geotiff(
            &engine,
            &tif_d,
            4326,
            [118.0, 0.0002, 0.0, 32.8, 0.0, -0.0002],
            256,
            256,
        );
        let qa_job_dir = dir.join("job_qa_tamper");
        let prep_c = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif_c.clone(),
                job_dir: qa_job_dir.clone(),
                job_id: "job_qa_tamper".into(),
                target_type: "buildings".into(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("prepare C ok");
        // Overwrite tif_c with valid raster tif_d (same dimensions, different pixels/fingerprint)
        fs::copy(&tif_d, &tif_c).unwrap();
        let swapped_err = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: qa_job_dir.clone(),
                tile_id: Some("tile_0_0".into()),
                expected_prepare_revision: Some(prep_c.meta.prepare_revision.clone()),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("b_swap".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([20.0, 20.0, 100.0, 100.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                simplify_m: Some(0.0),
                stitch_touching: Some(false),
                ..Default::default()
            })
            .expect_err("swapped raster after prepare must fail QA reopen");
        assert!(swapped_err.to_string().contains("SOURCE_RASTER_MUTATED"));

        // Overwrite tif_c with disguised VRT XML referencing loopback HTTP
        fs::write(
            &tif_c,
            br#"<VRTDataset rasterXSize="256" rasterYSize="256"><VRTRasterBand dataType="Byte" band="1"><SimpleSource><SourceFilename relativeToVRT="0">/vsicurl/http://127.0.0.1:9/evil.tif</SourceFilename></SimpleSource></VRTRasterBand></VRTDataset>"#,
        )
        .unwrap();
        let vrt_err = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: qa_job_dir,
                tile_id: Some("tile_0_0".into()),
                expected_prepare_revision: Some(prep_c.meta.prepare_revision),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("b_vrt".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([20.0, 20.0, 100.0, 100.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                simplify_m: Some(0.0),
                stitch_touching: Some(false),
                ..Default::default()
            })
            .expect_err("disguised VRT replacement must fail QA reopen");
        assert!(vrt_err.to_string().contains("SSRF_REJECTED_VRT_SOURCE"));

        // Symlinked ancestor source raster & symlinked ancestor job_dir MUST fail prepare_geo_vector_job
        #[cfg(unix)]
        {
            let real_dir = dir.join("real_anc_dir");
            fs::create_dir_all(real_dir.join("nested")).unwrap();
            let real_tif = real_dir.join("nested").join("src.tif");
            write_synthetic_geotiff(
                &engine,
                &real_tif,
                4326,
                [118.0, 0.0002, 0.0, 32.8, 0.0, -0.0002],
                256,
                256,
            );
            let sym_anc = dir.join("sym_anc_dir");
            std::os::unix::fs::symlink(&real_dir, &sym_anc).unwrap();
            let err_src_anc = engine
                .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                    input_path: sym_anc.join("nested").join("src.tif"),
                    job_dir: dir.join("clean_job_dir"),
                    job_id: "clean_job".into(),
                    target_type: "buildings".into(),
                    bands: None,
                    max_preview_dim: None,
                    tile_size: None,
                    overlap: None,
                    confirm_tiles: false,
                    override_crs: None,
                    override_bounds: None,
                    expected_source_sha256: None,
                })
                .expect_err("symlinked ancestor on source raster must fail");
            assert!(
                err_src_anc
                    .to_string()
                    .contains("SSRF_REJECTED_RASTER_SYMLINK"),
                "unexpected: {err_src_anc}"
            );
            assert!(!dir.join("clean_job_dir").exists());

            let err_job_anc = engine
                .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                    input_path: real_tif.clone(),
                    job_dir: sym_anc.join("nested").join("nested_job"),
                    job_id: "nested_job".into(),
                    target_type: "buildings".into(),
                    bands: None,
                    max_preview_dim: None,
                    tile_size: None,
                    overlap: None,
                    confirm_tiles: false,
                    override_crs: None,
                    override_bounds: None,
                    expected_source_sha256: None,
                })
                .expect_err("symlinked ancestor on job_dir must fail");
            assert!(
                err_job_anc.to_string().contains("UNSAFE_JOB_DIR"),
                "unexpected: {err_job_anc}"
            );
            assert!(!real_dir.join("nested").join("nested_job").exists());

            // Minor 1 under public API: stale revision & unknown tile_id in vectorize_geo_vector_annotations
            // must create ZERO .gv.lock files on disk.
            let lock_probe_dir = dir.join("job_lock_probe");
            let prep_probe = engine
                .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                    input_path: real_tif,
                    job_dir: lock_probe_dir.clone(),
                    job_id: "job_lock_probe".into(),
                    target_type: "buildings".into(),
                    bands: None,
                    max_preview_dim: None,
                    tile_size: None,
                    overlap: None,
                    confirm_tiles: false,
                    override_crs: None,
                    override_bounds: None,
                    expected_source_sha256: None,
                })
                .unwrap();
            let probe_lock = dir.join(".job_lock_probe.gv.lock");
            let _ = fs::remove_file(&probe_lock);
            let stale_vec_err = engine
                .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                    job_dir: lock_probe_dir.clone(),
                    tile_id: None,
                    expected_prepare_revision: Some("rev-stale-999".into()),
                    coordinate_space: "pixel".into(),
                    annotations: vec![GeoVectorAnnotationInput {
                        id: Some("a1".into()),
                        tile_id: None,
                        geometry_type: "bbox".into(),
                        label: "building".into(),
                        confidence: 0.9,
                        vertices: vec![],
                        holes: vec![],
                        bbox: Some([20.0, 20.0, 100.0, 100.0]),
                        point: None,
                        notes: None,
                    }],
                    ..Default::default()
                })
                .expect_err("stale revision must fail");
            assert!(stale_vec_err
                .to_string()
                .contains("PREPARE_REVISION_MISMATCH"));
            assert!(
                !probe_lock.exists(),
                "stale revision must fail BEFORE creating .gv.lock"
            );
            let bad_tile_err = engine
                .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                    job_dir: lock_probe_dir.clone(),
                    tile_id: Some("tile_does_not_exist".into()),
                    expected_prepare_revision: Some(prep_probe.meta.prepare_revision.clone()),
                    coordinate_space: "pixel".into(),
                    annotations: vec![GeoVectorAnnotationInput {
                        id: Some("a1".into()),
                        tile_id: None,
                        geometry_type: "bbox".into(),
                        label: "building".into(),
                        confidence: 0.9,
                        vertices: vec![],
                        holes: vec![],
                        bbox: Some([20.0, 20.0, 100.0, 100.0]),
                        point: None,
                        notes: None,
                    }],
                    ..Default::default()
                })
                .expect_err("unknown tile_id must fail");
            assert!(bad_tile_err.to_string().contains("tile_id"));
            assert!(
                !probe_lock.exists(),
                "unknown tile_id must fail BEFORE creating .gv.lock"
            );

            // Codex Major 2: empty annotations (`[]`) & >2000 annotations rejected by public API
            // with ZERO .gv.lock creation and zero erasure of previous revisions.
            let empty_err = engine
                .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                    job_dir: lock_probe_dir.clone(),
                    tile_id: None,
                    expected_prepare_revision: Some(prep_probe.meta.prepare_revision.clone()),
                    coordinate_space: "pixel".into(),
                    annotations: vec![],
                    ..Default::default()
                })
                .expect_err("empty annotations must fail in public vectorize");
            assert!(
                empty_err.to_string().contains("INVALID_ANNOTATIONS")
                    || !empty_err.to_string().is_empty()
            );
            assert!(
                !probe_lock.exists(),
                "empty annotations must fail BEFORE creating .gv.lock"
            );
            let ok_first = engine
                .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                    job_dir: lock_probe_dir.clone(),
                    tile_id: None,
                    expected_prepare_revision: Some(prep_probe.meta.prepare_revision.clone()),
                    coordinate_space: "pixel".into(),
                    annotations: vec![GeoVectorAnnotationInput {
                        id: Some("a1".into()),
                        tile_id: None,
                        geometry_type: "bbox".into(),
                        label: "building".into(),
                        confidence: 0.9,
                        vertices: vec![],
                        holes: vec![],
                        bbox: Some([20.0, 20.0, 100.0, 100.0]),
                        point: None,
                        notes: None,
                    }],
                    ..Default::default()
                })
                .unwrap();
            let ptr_before = fs::read(lock_probe_dir.join("outputs/current.json")).unwrap();
            let _ = fs::remove_file(&probe_lock);
            assert!(engine
                .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                    job_dir: lock_probe_dir.clone(),
                    tile_id: None,
                    expected_prepare_revision: Some(prep_probe.meta.prepare_revision),
                    coordinate_space: "pixel".into(),
                    annotations: vec![],
                    ..Default::default()
                })
                .is_err());
            assert_eq!(
                fs::read(lock_probe_dir.join("outputs/current.json")).unwrap(),
                ptr_before,
                "rejected empty annotations must preserve previous outputs/current.json"
            );
            assert!(
                !probe_lock.exists(),
                "rejected empty annotations after commit must create zero .gv.lock"
            );
            let _ = ok_first;
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn geo_vector_r5_path_size_png_and_lock_preflight_guards() {
        let dir = std::env::temp_dir().join(format!(
            "eostage_gv_r5_guards_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // 1. Strict PNG validation rejects 8-byte magic-only, bad CRC, missing Adler-32 trailer,
        // and genuinely truncated IDAT chunk payload (with valid CRC + intact IEND).
        assert!(validate_png_bytes_strict(b"\x89PNG\r\n\x1a\n").is_err());
        let valid_png = encode_rgba_png(4, 4, &[128u8; 4 * 4 * 4]).unwrap();
        assert_eq!(validate_png_bytes_strict(&valid_png), Ok((4, 4)));

        // Codex R6 Major 7 counterexample: valid IHDR + valid chunk CRCs + 5 raw pixels but IDAT missing Adler-32 trailer
        let missing_adler32_png: [u8; 66] = [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x09, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9c, 0x63, 0x60, 0x60, 0x60, 0xf8, 0x0f, 0x00, 0xbe, 0x95, 0x96, 0xeb, 0x00, 0x00,
            0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
        ];
        assert!(
            validate_png_bytes_strict(&missing_adler32_png).is_err(),
            "PNG missing zlib StreamEnd / Adler-32 trailer must be rejected"
        );

        // Truncated zlib IDAT payload with valid updated chunk length & CRC + intact IEND
        let idat_len_pos = 8 + 12 + 13; // IHDR chunk = 25 bytes -> IDAT starts at offset 33
        let orig_idat_len = u32::from_be_bytes([
            valid_png[idat_len_pos],
            valid_png[idat_len_pos + 1],
            valid_png[idat_len_pos + 2],
            valid_png[idat_len_pos + 3],
        ]) as usize;
        assert!(orig_idat_len > 6);
        let trunc_idat_len = orig_idat_len - 4;
        let trunc_idat_data = &valid_png[idat_len_pos + 8..idat_len_pos + 8 + trunc_idat_len];
        let mut trunc_crc = flate2::Crc::new();
        trunc_crc.update(b"IDAT");
        trunc_crc.update(trunc_idat_data);
        let mut trunc_idat_png = Vec::new();
        trunc_idat_png.extend_from_slice(&valid_png[..idat_len_pos]);
        trunc_idat_png.extend_from_slice(&(trunc_idat_len as u32).to_be_bytes());
        trunc_idat_png.extend_from_slice(b"IDAT");
        trunc_idat_png.extend_from_slice(trunc_idat_data);
        trunc_idat_png.extend_from_slice(&trunc_crc.sum().to_be_bytes());
        trunc_idat_png.extend_from_slice(&valid_png[idat_len_pos + 12 + orig_idat_len..]);
        assert!(
            validate_png_bytes_strict(&trunc_idat_png).is_err(),
            "PNG with truncated zlib IDAT payload and intact IEND must be rejected"
        );

        let mut bad_crc = valid_png.clone();
        let mid = bad_crc.len() / 2;
        bad_crc[mid] ^= 0xFF;
        assert!(validate_png_bytes_strict(&bad_crc).is_err());

        // 2. Build a synthetic job dir with valid job_meta.json and valid overview.png
        let job_dir = dir.join("job_ok");
        fs::create_dir_all(&job_dir).unwrap();
        let meta = GeoVectorJobMeta {
            job_id: "job_ok".into(),
            prepare_revision: "rev-ok-1".into(),
            source_raster_path: dir.join("missing.tif").to_string_lossy().into_owned(),
            source_fingerprint: "fp-1".into(),
            target_profile: resolve_target_profile("buildings"),
            width: 4,
            height: 4,
            band_count: 3,
            selected_bands: vec![1, 2, 3],
            crs: "EPSG:4326".into(),
            crs_label: "EPSG:4326".into(),
            metric_crs: "EPSG:32650".into(),
            metric_crs_label: "EPSG:32650".into(),
            geotransform: [118.0, 0.0001, 0.0, 32.0, 0.0, -0.0001],
            native_bounds: [118.0, 31.9996, 118.0004, 32.0],
            wgs84_bbox: [118.0, 31.9996, 118.0004, 32.0],
            native_gsd_m: 10.0,
            effective_preview_gsd_m: 10.0,
            valid_pixel_fraction: 1.0,
            global_stretch: vec![],
            overview_width: 4,
            overview_height: 4,
            overview_sx: 1.0,
            overview_sy: 1.0,
            tile_size: 256,
            overlap: 0,
            tile_count: 0,
            auto_tile_cap: AUTO_TILE_CAP,
            confirm_required: false,
            override_applied: false,
            overview_rel: "overview.png".into(),
            tiles_rel: "tiles".into(),
            tiles: vec![],
        };
        fs::write(
            job_dir.join("job_meta.json"),
            serde_json::to_vec_pretty(&meta).unwrap(),
        )
        .unwrap();
        fs::write(job_dir.join("overview.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        // 8-byte magic PNG and missing-Adler-32 PNG must fail strict structural check BEFORE creating .gv.lock
        let ok_lock = dir.join(".job_ok.gv.lock");
        assert!(read_geo_vector_tile_png_with_revision(&job_dir, "overview").is_err());
        assert!(
            !ok_lock.exists(),
            "corrupt overview.png must create zero .gv.lock"
        );
        fs::write(job_dir.join("overview.png"), &missing_adler32_png).unwrap();
        assert!(read_geo_vector_tile_png_with_revision(&job_dir, "overview").is_err());
        assert!(
            !ok_lock.exists(),
            "missing-Adler-32 overview.png must create zero .gv.lock"
        );

        // Oversized overview.png (> MAX_TILE_PNG_BYTES) rejected safely with zero lock
        {
            let big = fs::File::create(job_dir.join("overview.png")).unwrap();
            big.set_len(MAX_TILE_PNG_BYTES as u64 + 1).unwrap();
        }
        assert!(read_geo_vector_tile_png_with_revision(&job_dir, "overview").is_err());
        assert!(
            !ok_lock.exists(),
            "oversized overview.png must create zero .gv.lock"
        );

        // Valid PNG succeeds
        fs::write(job_dir.join("overview.png"), &valid_png).unwrap();
        let (ov_tile, ov_bytes, rev) =
            read_geo_vector_tile_png_with_revision(&job_dir, "overview").unwrap();
        assert_eq!(ov_tile.tile_id, "overview");
        assert_eq!(ov_bytes, valid_png);
        assert_eq!(rev, "rev-ok-1");

        // 3. Codex Minor 12 & 13: Public APIs create ZERO .gv.lock files on missing PNG,
        // stale expected_prepare_revision, empty annotations, and >2000 annotations.
        let lock_file = dir.join(".job_clean_lock.gv.lock");
        let clean_job = dir.join("job_clean_lock");
        fs::create_dir_all(&clean_job).unwrap();
        fs::write(
            clean_job.join("job_meta.json"),
            serde_json::to_vec_pretty(&meta).unwrap(),
        )
        .unwrap();
        assert!(read_geo_vector_tile_png_with_revision(&clean_job, "tile_missing").is_err());
        assert!(
            !lock_file.exists(),
            "unknown tile_id must fail preflight BEFORE creating .gv.lock"
        );
        assert!(read_geo_vector_tile_png_with_revision(&clean_job, "overview").is_err());
        assert!(
            !lock_file.exists(),
            "missing overview.png must fail preflight BEFORE creating .gv.lock"
        );

        let public_engine = crate::NativeGisEngine::unavailable();
        let base_ann = GeoVectorAnnotationInput {
            id: Some("a1".into()),
            tile_id: None,
            geometry_type: "bbox".into(),
            label: "building".into(),
            confidence: 0.9,
            vertices: vec![],
            holes: vec![],
            bbox: Some([0.0, 0.0, 2.0, 2.0]),
            point: None,
            notes: None,
        };
        let err_stale = public_engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: clean_job.clone(),
                tile_id: None,
                expected_prepare_revision: Some("rev-stale-old".into()),
                coordinate_space: "pixel".into(),
                annotations: vec![base_ann.clone()],
                ..Default::default()
            })
            .expect_err("public vectorize stale revision must fail");
        assert!(err_stale.to_string().contains("PREPARE_REVISION_MISMATCH"));
        assert!(
            !lock_file.exists(),
            "stale expected_prepare_revision via public API must create zero .gv.lock files"
        );

        let err_empty = public_engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: clean_job.clone(),
                tile_id: None,
                expected_prepare_revision: Some("rev-ok-1".into()),
                coordinate_space: "pixel".into(),
                annotations: vec![],
                ..Default::default()
            })
            .expect_err("public vectorize empty annotations must fail");
        assert!(!err_empty.to_string().is_empty());
        assert!(
            !lock_file.exists(),
            "empty annotations via public API must create zero .gv.lock files"
        );

        let err_too_many = public_engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: clean_job.clone(),
                tile_id: None,
                expected_prepare_revision: Some("rev-ok-1".into()),
                coordinate_space: "pixel".into(),
                annotations: vec![base_ann; 2001],
                ..Default::default()
            })
            .expect_err("public vectorize >2000 annotations must fail");
        assert!(!err_too_many.to_string().is_empty());
        assert!(
            !lock_file.exists(),
            ">2000 annotations via public API must create zero .gv.lock files"
        );

        // 4. Oversized job_meta.json (> MAX_JOB_META_BYTES) rejected cleanly before allocation
        {
            let big_meta = fs::File::create(clean_job.join("job_meta.json")).unwrap();
            big_meta.set_len(MAX_JOB_META_BYTES as u64 + 1).unwrap();
        }
        assert!(load_geo_vector_job_meta(&clean_job).is_err());

        // 5. Symlinked ancestor path rejected by lock/write/meta helpers
        #[cfg(unix)]
        {
            let real_base = dir.join("real_base");
            fs::create_dir_all(&real_base).unwrap();
            let sym_link = dir.join("sym_base");
            std::os::unix::fs::symlink(&real_base, &sym_link).unwrap();
            let nested_job = sym_link.join("nested").join("job_sym");
            assert!(acquire_geo_vector_job_lock(&nested_job).is_err());
            assert!(!real_base.join("nested").exists());
            assert!(write_file_atomic(&nested_job.join("a.txt"), b"x").is_err());
            assert!(!real_base.join("nested").exists());
            assert!(load_geo_vector_job_meta(&nested_job).is_err());
        }

        // 6. R7 Major 1: anchored write_file_atomic replaces cleanly with zero temp remnants and rejects grayscale PLTE PNG
        let overwrite_p = clean_job.join("anchored_replace.txt");
        write_file_atomic(&overwrite_p, b"first_v1").unwrap();
        write_file_atomic(&overwrite_p, b"second_v2").unwrap();
        assert_eq!(fs::read(&overwrite_p).unwrap(), b"second_v2");
        let left_tmps: Vec<_> = fs::read_dir(&clean_job)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.contains("anchored_replace.txt."))
            .collect();
        assert!(
            left_tmps.is_empty(),
            "leftover tmp/bak files: {left_tmps:?}"
        );

        let make_png_chunk = |ctype: &[u8; 4], payload: &[u8]| -> Vec<u8> {
            use flate2::Crc;
            let mut out = Vec::with_capacity(12 + payload.len());
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(ctype);
            out.extend_from_slice(payload);
            let mut crc = Crc::new();
            crc.update(ctype);
            crc.update(payload);
            out.extend_from_slice(&crc.sum().to_be_bytes());
            out
        };
        let zlib_1x1_gray = {
            use flate2::{write::ZlibEncoder, Compression};
            use std::io::Write;
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&[0, 128]).unwrap();
            enc.finish().unwrap()
        };
        let mut gray_plte_png = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
        gray_plte_png.extend_from_slice(&make_png_chunk(
            b"IHDR",
            &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0],
        ));
        gray_plte_png.extend_from_slice(&make_png_chunk(b"PLTE", &[1, 2, 3]));
        gray_plte_png.extend_from_slice(&make_png_chunk(b"IDAT", &zlib_1x1_gray));
        gray_plte_png.extend_from_slice(&make_png_chunk(b"IEND", &[]));
        assert!(
            validate_png_bytes_strict(&gray_plte_png).is_err(),
            "grayscale color_type=0 with PLTE chunk must be rejected"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires INSAR_GIS_RUNTIME_ROOT"]
    fn r8_prepare_geo_vector_job_truncated_png_zero_side_effects() {
        let dir = temp_dir("r8_gv_trunc_png_zero_side_effects");
        let mut bad_png_bytes = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
        bad_png_bytes.extend_from_slice(&13u32.to_be_bytes());
        bad_png_bytes.extend_from_slice(b"IHDR");
        bad_png_bytes.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 4, 8, 6, 0, 0, 0]);
        bad_png_bytes.extend_from_slice(&0xA9F1_9E7Bu32.to_be_bytes());
        bad_png_bytes.extend_from_slice(&[0, 0, 0, 12]);
        bad_png_bytes.extend_from_slice(b"IDAT");
        bad_png_bytes.resize(59, 0x11);
        assert_eq!(bad_png_bytes.len(), 59);
        let bad_png_path = dir.join("truncated_59b.png");
        fs::write(&bad_png_path, &bad_png_bytes).unwrap();

        let job_id = "job_r8_trunc_zero";
        let job_dir = dir.join(job_id);
        let lock_file = dir.join(format!(".{job_id}.gv.lock"));
        let engine = test_engine();
        let err = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: bad_png_path,
                job_dir: job_dir.clone(),
                job_id: job_id.to_owned(),
                target_type: "buildings".to_owned(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: Some("EPSG:4326".to_owned()),
                override_bounds: Some([117.0, 31.0, 117.1, 31.1]),
                expected_source_sha256: None,
            })
            .expect_err("truncated 59-byte PNG MUST fail in prepare_geo_vector_job");
        assert!(
            err.to_string().contains("INVALID_RASTER_SOURCE") || !err.to_string().is_empty(),
            "unexpected error: {err}"
        );
        assert!(
            !job_dir.exists(),
            "rejected prepare_geo_vector_job must not create job_dir"
        );
        assert!(
            !lock_file.exists(),
            "rejected prepare_geo_vector_job must not create .gv.lock"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires INSAR_GIS_RUNTIME_ROOT"]
    fn r9_prepare_sha256_mismatch_and_preflight_zero_side_effects() {
        let dir = temp_dir("r9_sha_and_preflight");
        let engine = test_engine();

        // 1. Valid 4x4 RGBA PNG (unreferenced)
        let (_ov_w, _ov_h, valid_png) =
            encode_bounded_png(4, 4, &[255u8; 4 * 4 * 4], 65536).unwrap();
        let png_path = dir.join("unreferenced.png");
        fs::write(&png_path, &valid_png).unwrap();

        let job_id = "job_r9_zero";
        let job_dir = dir.join(job_id);
        let lock_file = dir.join(format!(".{job_id}.gv.lock"));

        // 2. Preflight rejects unreferenced PNG without overrides AND invalid override_crs with zero disk side effects
        let err_no_crs = engine
            .preflight_geo_vector_prepare(&GeoVectorPrepareRequest {
                input_path: png_path.clone(),
                job_dir: PathBuf::new(),
                job_id: String::new(),
                target_type: "buildings".to_owned(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect_err("unreferenced PNG without overrides must fail preflight");
        assert!(err_no_crs.to_string().contains("缺少有效坐标系"));

        let err_bad_crs = engine
            .preflight_geo_vector_prepare(&GeoVectorPrepareRequest {
                input_path: png_path.clone(),
                job_dir: PathBuf::new(),
                job_id: String::new(),
                target_type: "buildings".to_owned(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: Some("NOT_A_CRS".to_owned()),
                override_bounds: Some([117.0, 31.0, 117.1, 31.1]),
                expected_source_sha256: None,
            })
            .expect_err("NOT_A_CRS must fail preflight");
        assert!(err_bad_crs.to_string().contains("INVALID_OVERRIDE_CRS"));

        // 3. expected_source_sha256 mismatch inside prepare_geo_vector_job must fail closed with zero lock/job_dir
        let err_sha = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: png_path,
                job_dir: job_dir.clone(),
                job_id: job_id.to_owned(),
                target_type: "buildings".to_owned(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: Some("EPSG:4326".to_owned()),
                override_bounds: Some([117.0, 31.0, 117.1, 31.1]),
                expected_source_sha256: Some("0".repeat(64)),
            })
            .expect_err("sha256 mismatch must fail closed inside prepare_geo_vector_job");
        assert!(
            err_sha
                .to_string()
                .contains("GEO_VECTOR_SOURCE_CHANGED_AFTER_APPROVAL"),
            "unexpected sha err: {err_sha}"
        );
        assert!(!job_dir.exists(), "sha mismatch must create no job_dir");
        assert!(!lock_file.exists(), "sha mismatch must create no .gv.lock");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn r10_png_strict_chunk_validation_rejects_unknown_critical_and_allows_ancillary() {
        let crc32_ieee = |tag: &[u8; 4], payload: &[u8]| -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in tag.iter().chain(payload.iter()) {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320u32 & mask);
                }
            }
            !crc
        };
        let append_chunk = |out: &mut Vec<u8>, tag: &[u8; 4], payload: &[u8]| {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(payload);
            out.extend_from_slice(&crc32_ieee(tag, payload).to_be_bytes());
        };
        let ihdr = [0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0];
        let raw_scan = [0u8, 10, 20, 30];
        let mut s1 = 1u32;
        let mut s2 = 0u32;
        for &b in &raw_scan {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        let adler = ((s2 << 16) | s1).to_be_bytes();
        let mut zlib_1x1 = vec![0x78, 0x01, 0x01, 0x04, 0x00, 0xFB, 0xFF];
        zlib_1x1.extend_from_slice(&raw_scan);
        zlib_1x1.extend_from_slice(&adler);

        let mut ancillary_ok = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
        append_chunk(&mut ancillary_ok, b"IHDR", &ihdr);
        append_chunk(&mut ancillary_ok, b"tEXt", b"note\0ok");
        append_chunk(&mut ancillary_ok, b"IDAT", &zlib_1x1);
        append_chunk(&mut ancillary_ok, b"IEND", &[]);
        assert_eq!(
            validate_png_bytes_strict(&ancillary_ok).expect("ancillary tEXt chunk must be allowed"),
            (1, 1)
        );

        let mut unknown_critical = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
        append_chunk(&mut unknown_critical, b"IHDR", &ihdr);
        append_chunk(&mut unknown_critical, b"AbCd", b"payload");
        append_chunk(&mut unknown_critical, b"IDAT", &zlib_1x1);
        append_chunk(&mut unknown_critical, b"IEND", &[]);
        let err = validate_png_bytes_strict(&unknown_critical)
            .expect_err("unknown critical PNG chunk AbCd must be rejected");
        assert!(
            err.contains("AbCd"),
            "unexpected critical chunk error: {err}"
        );
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn r10_preflight_pixel_corruption_same_len_sha_and_vectorize_rollback() {
        use std::io::{Seek, SeekFrom, Write};

        let engine = test_engine();
        let dir = temp_dir("r10_preflight_sha_rollback");
        let job_dir = dir.join("job_r10");
        let lock_file = dir.join(".job_r10.gv.lock");

        // 1. Valid Classic LE TIFF header/IFD (PackBits 16x16 1-band) + truncated compressed strip
        let bad_packbits_tif = dir.join("corrupt_packbits.tif");
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II\x2a\x00");
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD at offset 8
        let push_ifd_short = |buf: &mut Vec<u8>, tag: u16, val: u16| {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&3u16.to_le_bytes()); // SHORT
            buf.extend_from_slice(&1u32.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
            buf.extend_from_slice(&0u16.to_le_bytes());
        };
        let push_ifd_long = |buf: &mut Vec<u8>, tag: u16, val: u32| {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&4u16.to_le_bytes()); // LONG
            buf.extend_from_slice(&1u32.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        };
        tiff.extend_from_slice(&9u16.to_le_bytes()); // 9 IFD entries -> 2 + 9*12 + 4 = 114 -> offset 122
        push_ifd_short(&mut tiff, 256, 16); // ImageWidth
        push_ifd_short(&mut tiff, 257, 16); // ImageLength
        push_ifd_short(&mut tiff, 258, 8); // BitsPerSample
        push_ifd_short(&mut tiff, 259, 32773); // Compression = PackBits
        push_ifd_short(&mut tiff, 262, 1); // Photometric = MinIsBlack
        push_ifd_long(&mut tiff, 273, 122); // StripOffsets
        push_ifd_short(&mut tiff, 277, 1); // SamplesPerPixel
        push_ifd_short(&mut tiff, 278, 16); // RowsPerStrip
        push_ifd_long(&mut tiff, 279, 4); // StripByteCounts
        tiff.extend_from_slice(&0u32.to_le_bytes()); // Next IFD = 0
        assert_eq!(tiff.len(), 122);
        tiff.extend_from_slice(&[0x0F, 0xAA, 0xBB, 0xCC]); // PackBits asks for 16 bytes, only 3 remain
        fs::write(&bad_packbits_tif, &tiff).unwrap();

        let corrupt_err = engine
            .preflight_geo_vector_prepare_with_sha256(&GeoVectorPrepareRequest {
                input_path: bad_packbits_tif,
                job_dir: job_dir.clone(),
                job_id: "job_r10".to_owned(),
                target_type: "buildings".to_owned(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: Some("EPSG:4326".to_owned()),
                override_bounds: Some([117.0, 31.0, 117.1, 31.1]),
                expected_source_sha256: None,
            })
            .expect_err(
                "corrupt PackBits pixel data must fail preflight_geo_vector_prepare_with_sha256",
            );
        assert!(
            !corrupt_err.to_string().is_empty(),
            "expected non-empty error for corrupt compressed TIFF pixels"
        );
        assert!(!job_dir.exists(), "failed preflight must create no job_dir");
        assert!(
            !lock_file.exists(),
            "failed preflight must create no .gv.lock"
        );

        // 2. Same-length middle-byte mutation after prepare must fail vectorize with SOURCE_RASTER_MUTATED and clean up rev_*
        let tif_valid = dir.join("valid_src.tif");
        write_synthetic_geotiff(
            &engine,
            &tif_valid,
            4326,
            [117.0, 0.0001, 0.0, 31.8, 0.0, -0.0001],
            256,
            256,
        );
        let valid_job_dir = dir.join("job_r10_mut");
        let prep = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif_valid.clone(),
                job_dir: valid_job_dir.clone(),
                job_id: "job_r10_mut".to_owned(),
                target_type: "buildings".to_owned(),
                bands: None,
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect("valid prepare ok");

        // Flip 1 byte near file midpoint (far outside first/last 64 KiB if large, same file length)
        let orig_len = fs::metadata(&tif_valid).unwrap().len();
        let mid_off = orig_len / 2;
        let orig_byte = {
            let mut buf = [0u8; 1];
            let mut f = fs::File::open(&tif_valid).unwrap();
            f.seek(SeekFrom::Start(mid_off)).unwrap();
            use std::io::Read as _;
            f.read_exact(&mut buf).unwrap();
            buf[0]
        };
        {
            let mut f = fs::OpenOptions::new().write(true).open(&tif_valid).unwrap();
            f.seek(SeekFrom::Start(mid_off)).unwrap();
            f.write_all(&[orig_byte ^ 0xFF]).unwrap();
            f.sync_all().unwrap();
        }
        assert_eq!(fs::metadata(&tif_valid).unwrap().len(), orig_len);

        let vec_err = engine
            .vectorize_geo_vector_annotations(&GeoVectorVectorizeRequest {
                job_dir: valid_job_dir.clone(),
                tile_id: Some("tile_0_0".into()),
                expected_prepare_revision: Some(prep.meta.prepare_revision.clone()),
                coordinate_space: "pixel".into(),
                annotations: vec![GeoVectorAnnotationInput {
                    id: Some("b_mut".into()),
                    tile_id: None,
                    geometry_type: "bbox".into(),
                    label: "building".into(),
                    confidence: 0.9,
                    vertices: vec![],
                    holes: vec![],
                    bbox: Some([20.0, 20.0, 100.0, 100.0]),
                    point: None,
                    notes: None,
                }],
                min_area_m2: Some(1.0),
                simplify_m: Some(0.0),
                stitch_touching: Some(false),
                ..Default::default()
            })
            .expect_err("middle-byte mutation must fail vectorize with SOURCE_RASTER_MUTATED");
        assert!(
            vec_err.to_string().contains("SOURCE_RASTER_MUTATED"),
            "unexpected middle-byte mutation err: {vec_err}"
        );
        let outputs_root = valid_job_dir.join("outputs");
        if outputs_root.exists() {
            let lingering: Vec<_> = fs::read_dir(&outputs_root)
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("rev_"))
                .collect();
            assert!(
                lingering.is_empty(),
                "failed vectorize must leave zero lingering rev_* dirs, found: {lingering:?}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn r11_anchored_rev_dir_rollback_ignores_ancestor_symlink_swap() {
        use std::os::unix::fs::symlink;
        use std::os::unix::io::AsRawFd;

        let dir = temp_dir("r11_anchored_rev_rollback");
        let real_parent = dir.join("real_parent");
        let real_outputs = real_parent.join("outputs");
        let real_rev = real_outputs.join("rev_42");
        fs::create_dir_all(&real_rev).unwrap();
        fs::write(real_rev.join("partial.json"), b"{}").unwrap();

        let outside_parent = dir.join("outside");
        let outside_rev = outside_parent.join("outputs").join("rev_42");
        fs::create_dir_all(&outside_rev).unwrap();
        fs::write(outside_rev.join("keep.txt"), b"DO_NOT_DELETE").unwrap();

        let parent_fd =
            crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(&real_outputs, false, None)
                .unwrap();
        let child_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(
            parent_fd.as_raw_fd(),
            std::ffi::OsStr::new("rev_42"),
        )
        .unwrap();
        let mut st = unsafe { std::mem::zeroed::<libc::stat>() };
        assert_eq!(unsafe { libc::fstat(child_fd.as_raw_fd(), &mut st) }, 0);
        let expected_dev_ino = (st.st_dev as u64, st.st_ino as u64);
        drop(child_fd);

        // Move real_parent aside and replace it with a symlink pointing at outside_parent
        let moved_parent = dir.join("moved_parent");
        fs::rename(&real_parent, &moved_parent).unwrap();
        symlink(&outside_parent, &real_parent).unwrap();

        remove_anchored_rev_dir(
            parent_fd.as_raw_fd(),
            std::ffi::OsStr::new("rev_42"),
            expected_dev_ino,
        )
        .expect("anchored rollback must clean the original directory via parent_fd");

        assert!(
            !moved_parent.join("outputs").join("rev_42").exists(),
            "original staged rev_42 directory must be cleaned"
        );
        assert_eq!(
            fs::read(outside_rev.join("keep.txt")).unwrap(),
            b"DO_NOT_DELETE",
            "anchored rollback must never follow post-staging ancestor symlinks into outside dirs"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires optional native GIS runtime (run scripts/run_native_gis_tests.sh with INSAR_GIS_RUNTIME_ROOT)"]
    fn r11_prepare_invalid_band_zero_temp_writes() {
        let engine = test_engine();
        let dir = temp_dir("r11_zero_write_bad_band");
        let tif = dir.join("valid_1band.tif");
        write_synthetic_geotiff(
            &engine,
            &tif,
            4326,
            [117.0, 0.0001, 0.0, 31.8, 0.0, -0.0001],
            128,
            128,
        );
        let job_dir = dir.join("job_bad_band");
        let lock_file = dir.join(".job_bad_band.gv.lock");
        let snaps_before: std::collections::BTreeSet<_> = fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("eostage_gv_src_").then_some(n)
            })
            .collect();

        let err = engine
            .prepare_geo_vector_job(&GeoVectorPrepareRequest {
                input_path: tif,
                job_dir: job_dir.clone(),
                job_id: "job_bad_band".to_owned(),
                target_type: "buildings".to_owned(),
                bands: Some(vec![0]),
                max_preview_dim: None,
                tile_size: None,
                overlap: None,
                confirm_tiles: false,
                override_crs: None,
                override_bounds: None,
                expected_source_sha256: None,
            })
            .expect_err("invalid bands=[0] must fail inside prepare_geo_vector_job preflight");
        assert!(!err.to_string().is_empty());
        assert!(!job_dir.exists(), "invalid band must create no job_dir");
        assert!(!lock_file.exists(), "invalid band must create no .gv.lock");

        let snaps_after: std::collections::BTreeSet<_> = fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                n.starts_with("eostage_gv_src_").then_some(n)
            })
            .collect();
        assert_eq!(
            snaps_after, snaps_before,
            "prepare_geo_vector_job invalid band rejection must leave zero snapshot files"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn r12_anchored_prepare_job_dir_rollback_and_prune_ignores_ancestor_symlink_swap() {
        use std::ffi::OsStr;
        use std::os::unix::fs::symlink;
        use std::os::unix::io::AsRawFd;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "geo_vector_r12_anchored_{}_{}",
            std::process::id(),
            nonce
        ));
        let real_parent = root.join("real_parent");
        let real_outputs = real_parent.join("outputs");
        let victim_parent = root.join("victim_parent");
        let victim_outputs = victim_parent.join("outputs");

        fs::create_dir_all(real_outputs.join("rev_0001")).unwrap();
        fs::create_dir_all(real_outputs.join("rev_0002")).unwrap();
        fs::write(real_outputs.join("rev_0001/payload.txt"), b"real1").unwrap();
        fs::write(real_outputs.join("rev_0002/payload.txt"), b"real2").unwrap();

        fs::create_dir_all(victim_outputs.join("rev_0001")).unwrap();
        fs::create_dir_all(victim_outputs.join("rev_0002")).unwrap();
        fs::write(victim_outputs.join("rev_0001/secret.txt"), b"keep1").unwrap();
        fs::write(victim_outputs.join("rev_0002/secret.txt"), b"keep2").unwrap();

        let parent_fd =
            crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(&real_outputs, false, None)
                .expect("open anchored real_outputs");
        let rev1_fd = crate::stream_ops::unix_dir_io::openat_dir_nofollow(
            parent_fd.as_raw_fd(),
            OsStr::new("rev_0001"),
        )
        .expect("open rev_0001");
        let rev1_st =
            crate::stream_ops::unix_dir_io::fstat_fd(rev1_fd.as_raw_fd()).expect("stat rev_0001");
        let rev1_dev_ino = (rev1_st.st_dev as u64, rev1_st.st_ino as u64);
        drop(rev1_fd);

        // Wrong inode mismatch must fail closed without deleting rev_0001.
        let mismatch_err = remove_anchored_rev_dir(
            parent_fd.as_raw_fd(),
            OsStr::new("rev_0001"),
            (rev1_dev_ino.0, rev1_dev_ino.1.wrapping_add(1)),
        )
        .expect_err("dev/ino mismatch must be rejected");
        assert_eq!(mismatch_err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(real_outputs.join("rev_0001/payload.txt").exists());

        // Swap ancestor directory to a symlink pointing at victim_parent.
        let moved_parent = root.join("real_parent_moved");
        fs::rename(&real_parent, &moved_parent).unwrap();
        symlink(&victim_parent, &real_parent).unwrap();

        // Anchored rollback and post-commit pruning act strictly on the held fd, never via swapped path.
        remove_anchored_rev_dir(parent_fd.as_raw_fd(), OsStr::new("rev_0001"), rev1_dev_ino)
            .expect("anchored rev_0001 rollback should succeed on held parent_fd");
        let entries =
            list_anchored_dir_entries(parent_fd.as_raw_fd()).expect("list anchored entries");
        assert!(entries.iter().any(|n| n == "rev_0002"));
        remove_anchored_subdir_by_name(parent_fd.as_raw_fd(), OsStr::new("rev_0002"))
            .expect("anchored rev_0002 prune should succeed on held parent_fd");

        assert!(!moved_parent.join("outputs/rev_0001").exists());
        assert!(!moved_parent.join("outputs/rev_0002").exists());
        assert_eq!(
            fs::read(victim_outputs.join("rev_0001/secret.txt")).unwrap(),
            b"keep1"
        );
        assert_eq!(
            fs::read(victim_outputs.join("rev_0002/secret.txt")).unwrap(),
            b"keep2"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn r13_fifo_nonblocking_rejection_parent_dir_zero_side_effects_and_uncertain_publish_token() {
        use std::ffi::{CString, OsStr};
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::symlink;
        use std::os::unix::io::AsRawFd;
        use std::sync::mpsc;
        use std::time::Duration;

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root =
            std::env::temp_dir().join(format!("geo_vector_r13_{}_{}", std::process::id(), nonce));
        fs::create_dir_all(&root).unwrap();

        let mkfifo_at = |p: &Path| {
            let c = CString::new(p.as_os_str().as_bytes()).unwrap();
            let rc = unsafe { libc::mkfifo(c.as_ptr(), 0o600) };
            assert_eq!(rc, 0, "mkfifo failed at {}", p.display());
        };

        // 1. M4: FIFO named `job_meta.json` and FIFO source fail without blocking.
        let fifo_job_dir = root.join("fifo_job");
        fs::create_dir_all(&fifo_job_dir).unwrap();
        let meta_fifo = fifo_job_dir.join("job_meta.json");
        mkfifo_at(&meta_fifo);
        let (tx_meta, rx_meta) = mpsc::channel();
        let fifo_job_clone = fifo_job_dir.clone();
        std::thread::spawn(move || {
            let _ = tx_meta.send(load_geo_vector_job_meta(&fifo_job_clone).is_err());
        });
        assert_eq!(
            rx_meta.recv_timeout(Duration::from_secs(2)),
            Ok(true),
            "load_geo_vector_job_meta must reject FIFO without blocking"
        );

        let src_fifo = root.join("source.tif");
        mkfifo_at(&src_fifo);
        let req_fifo = GeoVectorPrepareRequest {
            input_path: src_fifo,
            job_dir: root.join("out_fifo"),
            job_id: "fifo_src".to_owned(),
            target_type: "buildings".to_owned(),
            bands: None,
            max_preview_dim: None,
            tile_size: None,
            overlap: None,
            confirm_tiles: false,
            override_crs: None,
            override_bounds: None,
            expected_source_sha256: None,
        };
        let (tx_src, rx_src) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx_src.send(preflight_source_file_no_write(&req_fifo).is_err());
        });
        assert_eq!(
            rx_src.recv_timeout(Duration::from_secs(2)),
            Ok(true),
            "preflight_source_file_no_write must reject FIFO source without blocking"
        );

        // 2. m4: ParentDir `..` in job_dir rejects before creating ancestors or `.gv.lock`.
        let valid_dummy = root.join("dummy.tif");
        fs::write(&valid_dummy, b"not-empty").unwrap();
        let new_ancestor = root.join("new_ancestor");
        let trav_job_dir = new_ancestor.join("../job_traverse");
        let err_trav = preflight_source_file_no_write(&GeoVectorPrepareRequest {
            input_path: valid_dummy,
            job_dir: trav_job_dir,
            job_id: "job_traverse".to_owned(),
            target_type: "buildings".to_owned(),
            bands: None,
            max_preview_dim: None,
            tile_size: None,
            overlap: None,
            confirm_tiles: false,
            override_crs: None,
            override_bounds: None,
            expected_source_sha256: None,
        })
        .expect_err("ParentDir in job_dir must fail preflight");
        assert!(err_trav.to_string().contains("UNSAFE_JOB_DIR"));
        assert!(!new_ancestor.exists());
        assert!(!root.join(".job_traverse.gv.lock").exists());

        // 3. M3: Uncertain publish errors are distinguishable from reverted errors.
        assert!(is_uncertain_publish_err(&NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "POST_PROMOTE_PUBLISH_UNCERTAIN: sync failed"
        )));
        assert!(!is_uncertain_publish_err(&NativeGisError::contract(
            NativeGisErrorCode::DemInvalidRaster,
            "原子替换后检测到目标文件 inode 不一致 (已回滚)"
        )));

        // 4. M1: Non-recursive AT_REMOVEDIR fails safely and preserves non-empty directory contents.
        let swap_parent = root.join("swap_parent");
        let swap_victim = swap_parent.join("job_swap");
        fs::create_dir_all(&swap_victim).unwrap();
        fs::write(swap_victim.join("victim.txt"), b"preserve-me").unwrap();
        let swap_parent_fd =
            crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(&swap_parent, false, None)
                .expect("open swap_parent");
        assert!(crate::stream_ops::unix_dir_io::unlinkat_anchored_flags(
            swap_parent_fd.as_raw_fd(),
            OsStr::new("job_swap"),
            libc::AT_REMOVEDIR,
        )
        .is_err());
        assert_eq!(
            fs::read(swap_victim.join("victim.txt")).unwrap(),
            b"preserve-me"
        );

        // 5. M2: write_file_atomic_in_dir_fd writes strictly into pinned fd even after path swap.
        let pin_parent = root.join("pin_parent");
        let pin_dir = pin_parent.join("job_a");
        let decoy_parent = root.join("decoy_parent");
        let decoy_dir = decoy_parent.join("job_a");
        fs::create_dir_all(&pin_dir).unwrap();
        fs::create_dir_all(&decoy_dir).unwrap();
        let pin_fd =
            crate::stream_ops::unix_dir_io::open_dir_anchored_nofollow(&pin_dir, false, None)
                .expect("open pin_dir");
        let pin_parent_moved = root.join("pin_parent_moved");
        fs::rename(&pin_parent, &pin_parent_moved).unwrap();
        symlink(&decoy_parent, &pin_parent).unwrap();
        write_file_atomic_in_dir_fd(
            pin_fd.as_raw_fd(),
            OsStr::new("job_meta.json"),
            br#"{"pinned":true}"#,
        )
        .expect("anchored publish into pinned fd");
        assert!(pin_parent_moved.join("job_a/job_meta.json").exists());
        assert!(!decoy_dir.join("job_meta.json").exists());

        let _ = fs::remove_dir_all(&root);
    }
}
