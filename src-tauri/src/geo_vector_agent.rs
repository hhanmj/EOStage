//! Agent extension tool handlers and opaque UI artifact loader for
//! Multimodal Geo-Vector extraction (`geo_vector_prepare`,
//! `geo_vector_inspect_tile`, `geo_vector_vectorize`, `geo_vector_artifact_get`).
//!
//! Security & privacy invariants:
//! - Strict opaque IDs (`[A-Za-z0-9_-]{1,64}`) and symlink containment under
//!   `<app_data_dir>/geo_vector_jobs/<job_id>/`.
//! - NEVER falls back to Session auto-injected `bbox` for georeferencing.
//! - Runs `sanitize_for_agent_trace` FIRST, then attaches `_vision_images` AFTER
//!   so `TurnDispatcher::handle` strips raw base64 before `trace.jsonl` while
//!   routing validated images into bounded `[host-vision]` messages.
//! - UI artifact loader omits `output_path` / `downloaded_file` / `downloaded_path`
//!   so read queries never trigger bogus download-task records or leak paths.

use base64::Engine as _;
use insar_gis::{
    load_geo_vector_job_meta, validate_geo_vector_annotations_input, validate_png_bytes_strict,
    GeoVectorAnnotationInput, GeoVectorPrepareRequest, GeoVectorVectorizeRequest,
    MAX_TILE_PNG_BYTES,
};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static GEO_VECTOR_JOB_SEQ: AtomicU64 = AtomicU64::new(1);

const ALLOWED_RASTER_EXTS: &[&str] = &["tif", "tiff", "img", "png", "jpg", "jpeg"];

pub(crate) fn is_valid_opaque_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 64
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn next_job_id() -> String {
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let seq = GEO_VECTOR_JOB_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("gv-{ts_ms}-{seq}")
}

fn is_symlink_path(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .ok()
        .is_some_and(|m| m.file_type().is_symlink())
}

fn resolve_contained_job_dir(app_data_dir: &Path, job_id: &str) -> Result<PathBuf, String> {
    if !is_valid_opaque_id(job_id) {
        return Err("INVALID_JOB_ID: job_id 仅允许 1..=64 位字母、数字、下划线或连字符".to_owned());
    }
    crate::geodata_tools::check_no_symlink_ancestors_io(app_data_dir, "UNSAFE_JOB_DIR")?;
    if is_symlink_path(app_data_dir) {
        return Err("UNSAFE_JOB_DIR: 拒绝访问符号链接应用数据目录".to_owned());
    }
    let jobs_root = app_data_dir.join("geo_vector_jobs");
    crate::geodata_tools::check_no_symlink_ancestors_io(&jobs_root, "UNSAFE_JOB_DIR")?;
    if is_symlink_path(&jobs_root) {
        return Err("UNSAFE_JOB_DIR: 拒绝访问符号链接 geo_vector_jobs 目录".to_owned());
    }
    let job_dir = jobs_root.join(job_id.trim());
    crate::geodata_tools::check_no_symlink_ancestors_io(&job_dir, "UNSAFE_JOB_DIR")?;
    if is_symlink_path(&job_dir)
        || is_symlink_path(&job_dir.join("job_meta.json"))
        || is_symlink_path(&job_dir.join("tiles"))
        || is_symlink_path(&job_dir.join("outputs"))
    {
        return Err("UNSAFE_JOB_DIR: 拒绝访问符号链接任务目录或子目录".to_owned());
    }
    Ok(job_dir)
}

fn validate_raster_file_path(path: &Path) -> Result<PathBuf, String> {
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("UNSAFE_RASTER_PATH: 拒绝包含上级目录跳转的栅格路径".to_owned());
    }
    let raw_lower = path.to_string_lossy().trim().to_ascii_lowercase();
    if raw_lower.starts_with("/vsi")
        || raw_lower.starts_with("http://")
        || raw_lower.starts_with("https://")
    {
        return Err("SSRF_REJECTED_VRT_SOURCE: 禁止传递远程或 /vsi* 虚拟文件系统路径".to_owned());
    }
    crate::geodata_tools::check_no_symlink_ancestors_io(path, "UNSAFE_RASTER_PATH")?;
    if is_symlink_path(path) {
        return Err("UNSAFE_RASTER_PATH: 拒绝通过符号链接读取源栅格".to_owned());
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !ALLOWED_RASTER_EXTS.contains(&ext.as_str()) {
        return Err(format!(
            "UNSUPPORTED_RASTER_FORMAT: 不支持的影像扩展名 .{ext}（仅支持 GeoTIFF/IMG/PNG/JPEG）"
        ));
    }
    if !path.is_file() {
        return Err("RASTER_NOT_FOUND: 指定的源栅格文件不存在或不可读".to_owned());
    }
    Ok(path.to_path_buf())
}

fn resolve_gis_output_file(
    app_data_dir: &Path,
    default_output_root: Option<&str>,
    gis_output_name: &str,
) -> Result<PathBuf, String> {
    let trimmed = gis_output_name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains("..")
    {
        return Err(
            "INVALID_GIS_OUTPUT_NAME: gis_output_name 必须为纯文件名（不能包含目录分隔符）"
                .to_owned(),
        );
    }
    let mut dirs = Vec::new();
    if let Some(root) = default_output_root
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .filter(|p| {
            p.is_absolute()
                && !p.components().any(|c| matches!(c, Component::ParentDir))
                && !is_symlink_path(p)
        })
    {
        let d = root.join("gis_outputs");
        if !is_symlink_path(&d) {
            dirs.push(d);
        }
    }
    let app_gis = app_data_dir.join("gis_outputs");
    if !is_symlink_path(&app_gis) {
        dirs.push(app_gis);
    }
    for dir in dirs {
        let candidate = dir.join(trimmed);
        if candidate.is_file() {
            return validate_raster_file_path(&candidate);
        }
    }
    Err(format!(
        "GIS_OUTPUT_NOT_FOUND: 在受控 gis_outputs 目录中未找到影像文件 {trimmed}"
    ))
}

fn resolve_prepare_source_path(
    app_data_dir: &Path,
    default_output_root: Option<&str>,
    input: &Value,
    existing_job_dir: Option<&Path>,
    session_id: Option<&str>,
) -> Result<PathBuf, String> {
    if let Some(art_id) = input
        .get("gee_artifact_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !is_valid_opaque_id(art_id) {
            return Err("INVALID_GEE_ARTIFACT_ID: gee_artifact_id 格式无效".to_owned());
        }
        // Agent sessions store GEE artifacts strictly under sessions/{sid}/artifacts;
        // resolve them through the session-scoped store with NO global fallback.
        let rec = match session_id {
            Some(sid) if crate::gee_cloud_suite::is_safe_artifact_segment(sid) => {
                crate::gee_cloud_suite::load_session_gee_artifact(app_data_dir, sid, art_id)?
            }
            Some(_) => return Err("GEE_ARTIFACT_INVALID_SESSION_ID".to_owned()),
            None => crate::gee_cloud_suite::load_gee_artifact(app_data_dir, art_id)?,
        };
        let out_path = rec
            .output_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!(
                    "GEE_ARTIFACT_NO_LOCAL_RASTER: 图层 {art_id} 仅有云端预览图、尚未下载到本地 GeoTIFF；请先执行分块下载后再矢量化"
                )
            })?;
        return validate_raster_file_path(Path::new(out_path));
    }
    if let Some(name) = input
        .get("gis_output_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return resolve_gis_output_file(app_data_dir, default_output_root, name);
    }
    if let Some(host_resolved) = input
        .get("_resolved_host_input_path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return validate_raster_file_path(Path::new(host_resolved));
    }
    // Security invariant: NEVER accept arbitrary model-supplied `input_path`
    // outside opaque references (`gee_artifact_id`, `gis_output_name`, host-only
    // `_resolved_host_input_path` from user text, or existing `job_meta.json`).
    if let Some(dir) = existing_job_dir {
        if let Ok(meta) = load_geo_vector_job_meta(dir) {
            return validate_raster_file_path(Path::new(&meta.source_raster_path));
        }
    }
    Err("MISSING_RASTER_SOURCE: 请指定 gee_artifact_id（已下载的 GEE 影像编号）、gis_output_name（gis_outputs 目录中的影像文件名），或在用户消息包含单个本地栅格路径时传入 source_ref=\"message_file\"".to_owned())
}

fn attach_vision_image(safe_summary: &mut Value, png_bytes: &[u8], caption: String) {
    if png_bytes.is_empty() || png_bytes.len() > MAX_TILE_PNG_BYTES {
        return;
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    if let Some(obj) = safe_summary.as_object_mut() {
        obj.insert(
            "_vision_images".to_owned(),
            json!([
                {
                    "mime_type": "image/png",
                    "data_base64": b64,
                    "caption": caption,
                }
            ]),
        );
    }
}

fn is_safe_rel_component(rel: &str) -> bool {
    let trimmed = rel.trim();
    if trimmed.is_empty() {
        return false;
    }
    let p = Path::new(trimmed);
    !p.is_absolute()
        && !p.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

fn same_canonical_raster(existing_path: &str, new_source_path: &Path) -> bool {
    let existing = Path::new(existing_path);
    match (
        fs::canonicalize(existing),
        fs::canonicalize(new_source_path),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => existing == new_source_path,
    }
}

fn compute_streaming_file_sha256(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let mut f = crate::geodata_tools::open_file_readonly_nofollow(path, "GEO_VECTOR_PREPARE")?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

/// Strictly read-only preflight validator called before Agent approval/plan persistence.
/// Guarantees zero directory creation or file writes on invalid inputs.
pub(crate) fn validate_geo_vector_prepare_input(
    app_data_dir: &Path,
    default_output_root: Option<&str>,
    input: &Value,
    session_id: Option<&str>,
) -> Result<(), String> {
    if input.get("_eostage_validated_source_sha256").is_some() {
        return Err(
            "UNSAFE_INTERNAL_PARAM: _eostage_validated_source_sha256 为宿主内部保留字段".to_owned(),
        );
    }
    validate_geo_vector_prepare_input_core(app_data_dir, default_output_root, input, session_id)
        .map(|_| ())
}

pub(crate) fn compute_validated_prepare_source_sha256(
    app_data_dir: &Path,
    default_output_root: Option<&str>,
    input: &Value,
    session_id: Option<&str>,
) -> Result<String, String> {
    if input.get("_eostage_validated_source_sha256").is_some() {
        return Err(
            "UNSAFE_INTERNAL_PARAM: _eostage_validated_source_sha256 为宿主内部保留字段".to_owned(),
        );
    }
    validate_geo_vector_prepare_input_core(app_data_dir, default_output_root, input, session_id)
}

fn validate_geo_vector_prepare_input_core(
    app_data_dir: &Path,
    default_output_root: Option<&str>,
    input: &Value,
    session_id: Option<&str>,
) -> Result<String, String> {
    if let Some(ov_bounds_val) = input.get("override_bounds") {
        let bounds = serde_json::from_value::<[f64; 4]>(ov_bounds_val.clone()).map_err(|_| {
            "INVALID_OVERRIDE_BOUNDS: override_bounds 必须为 4 元数值数组".to_owned()
        })?;
        if bounds.iter().any(|v| !v.is_finite()) || bounds[0] >= bounds[2] || bounds[1] >= bounds[3]
        {
            return Err(
                "INVALID_OVERRIDE_BOUNDS: override_bounds 必须满足 finite 且 min < max".to_owned(),
            );
        }
    }
    let mut requested_bands: Vec<u64> = Vec::new();
    if let Some(bands_val) = input.get("bands").filter(|v| !v.is_null()) {
        let arr = bands_val.as_array().ok_or_else(|| {
            "INVALID_BANDS: bands 必须为仅含 1 个（灰度）或 3 个（RGB）正整数的波段数组".to_owned()
        })?;
        if !arr.is_empty() && !matches!(arr.len(), 1 | 3) {
            return Err(
                "INVALID_BANDS: bands 参数必须指定 1 个（灰度）或 3 个（RGB）波段编号".to_owned(),
            );
        }
        for item in arr {
            let Some(b) = item.as_u64() else {
                return Err("INVALID_BANDS: bands 数组元素必须为 >= 1 的整数波段编号".to_owned());
            };
            if b == 0 {
                return Err("INVALID_BANDS: 波段编号必须 >= 1（GDAL 波段索引从 1 开始）".to_owned());
            }
            requested_bands.push(b);
        }
    }
    if let Some(overlap_val) = input.get("overlap").and_then(Value::as_u64) {
        let tile_sz = input
            .get("tile_size")
            .and_then(Value::as_u64)
            .unwrap_or(1024);
        if overlap_val >= tile_sz.clamp(256, 2048) {
            return Err("INVALID_TILE_OVERLAP: overlap 必须小于 tile_size".to_owned());
        }
    }
    let requested_job_id = input
        .get("job_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let existing_job_dir = match requested_job_id {
        Some(id) => Some(resolve_contained_job_dir(app_data_dir, id)?),
        None => None,
    };
    let source_path = resolve_prepare_source_path(
        app_data_dir,
        default_output_root,
        input,
        existing_job_dir.as_deref(),
        session_id,
    )?;
    // Reject disguised VRT XML header, validate structural integrity + band count, and compute SHA-256
    // from ONE single O_NOFOLLOW open file handle BEFORE persisting approval.
    let preflight_sha = validate_raster_source_for_preflight(&source_path, &requested_bands)?;

    let ov_crs_raw = input
        .get("override_crs")
        .filter(|v| !v.is_null())
        .map(|v| {
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "INVALID_OVERRIDE_CRS: override_crs 必须为非空字符串".to_owned())
        })
        .transpose()?;
    let ov_bounds_raw = input
        .get("override_bounds")
        .filter(|v| !v.is_null())
        .map(|v| {
            serde_json::from_value::<[f64; 4]>(v.clone()).map_err(|_| {
                "INVALID_OVERRIDE_BOUNDS: override_bounds 必须为 4 元数值数组".to_owned()
            })
        })
        .transpose()?;
    if ov_crs_raw.is_some() != ov_bounds_raw.is_some() {
        return Err("INVALID_OVERRIDE: override_crs 与 override_bounds 必须成对提供".to_owned());
    }
    if let Some(crs_str) = ov_crs_raw {
        insar_gis::geo_vector::validate_override_crs_syntax(crs_str).map_err(|e| e.to_string())?;
    }

    let carried_meta = existing_job_dir
        .as_deref()
        .and_then(|d| load_geo_vector_job_meta(d).ok())
        .filter(|m| same_canonical_raster(&m.source_raster_path, &source_path));
    let (eff_ov_crs, eff_ov_bounds) = if let (Some(c), Some(b)) = (ov_crs_raw, ov_bounds_raw) {
        (Some(c.to_owned()), Some(b))
    } else if let Some(prev) = carried_meta.as_ref().filter(|m| m.override_applied) {
        (Some(prev.crs.clone()), Some(prev.native_bounds))
    } else {
        (None, None)
    };

    let engine = crate::geodata_tools::discover_native_gis_engine();
    if engine.is_discovered() {
        let target_type = input
            .get("target_type")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                carried_meta
                    .as_ref()
                    .map(|m| m.target_profile.profile.clone())
            })
            .unwrap_or_else(|| "generic".to_owned());
        let bands_usize: Option<Vec<usize>> = if !requested_bands.is_empty() {
            Some(requested_bands.iter().map(|&b| b as usize).collect())
        } else {
            carried_meta.as_ref().map(|m| m.selected_bands.clone())
        };
        let preflight_req = GeoVectorPrepareRequest {
            input_path: source_path,
            job_dir: PathBuf::new(),
            job_id: String::new(),
            target_type,
            bands: bands_usize,
            max_preview_dim: input
                .get("max_preview_dim")
                .and_then(Value::as_u64)
                .map(|v| v as u32),
            tile_size: input
                .get("tile_size")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .or_else(|| carried_meta.as_ref().map(|m| m.tile_size)),
            overlap: input
                .get("overlap")
                .and_then(Value::as_u64)
                .map(|v| v as u32)
                .or_else(|| carried_meta.as_ref().map(|m| m.overlap)),
            confirm_tiles: input
                .get("confirm_tiles")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            override_crs: eff_ov_crs,
            override_bounds: eff_ov_bounds,
            expected_source_sha256: Some(preflight_sha.clone()),
        };
        let verified_sha = engine
            .preflight_geo_vector_prepare_with_sha256(&preflight_req)
            .map_err(|e| e.to_string())?;
        if verified_sha != preflight_sha {
            return Err(
                "GEO_VECTOR_SOURCE_CHANGED_AFTER_APPROVAL: 源栅格在预检期间发生变化，已拒绝审批"
                    .to_owned(),
            );
        }
    } else if eff_ov_crs.is_none() || eff_ov_bounds.is_none() {
        let ext = source_path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let has_georef = match ext.as_str() {
            "tif" | "tiff" => tiff_file_has_georef_tags(&source_path)?,
            "png" | "jpg" | "jpeg" | "webp" => false,
            _ => true,
        };
        if !has_georef {
            return Err(
                "DemCrsMissing: 输入影像缺少有效坐标系或非单位仿射地理变换（已按安全策略拒绝猜测范围）。请提供带地理参考的 GeoTIFF，或显式传入 override_crs 与 override_bounds。"
                    .to_owned(),
            );
        }
    }
    Ok(preflight_sha)
}

fn tiff_file_has_georef_tags(path: &Path) -> Result<bool, String> {
    use std::io::{Seek, SeekFrom};
    let mut f = crate::geodata_tools::open_file_readonly_nofollow(path, "GEO_VECTOR_PREPARE")?;
    let file_len = f
        .metadata()
        .map(|m| m.len())
        .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
    let mut head = [0u8; 16];
    let n = f
        .read(&mut head)
        .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
    if n < 8 {
        return Ok(false);
    }
    let le = if &head[..2] == b"II" {
        true
    } else if &head[..2] == b"MM" {
        false
    } else {
        return Ok(false);
    };
    let r_u16 = |b: &[u8]| {
        if le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        }
    };
    let r_u32 = |b: &[u8]| {
        if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        }
    };
    let r_u64 = |b: &[u8]| {
        if le {
            u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        } else {
            u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
        }
    };
    let ver = r_u16(&head[2..4]);
    let mut has_geokey = false;
    let mut has_transform_or_tiepoint = false;
    if ver == 42 {
        let ifd_off = u64::from(r_u32(&head[4..8]));
        if ifd_off >= 8 && ifd_off + 2 <= file_len {
            f.seek(SeekFrom::Start(ifd_off))
                .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
            let mut cnt_buf = [0u8; 2];
            if f.read_exact(&mut cnt_buf).is_ok() {
                let cnt = usize::from(r_u16(&cnt_buf)).min(1024);
                let need = cnt * 12;
                if ifd_off + 2 + need as u64 <= file_len {
                    let mut entries = vec![0u8; need];
                    if f.read_exact(&mut entries).is_ok() {
                        for c in entries.as_chunks::<12>().0 {
                            let tag = r_u16(&c[0..2]);
                            if tag == 34735 {
                                has_geokey = true;
                            } else if matches!(tag, 33922 | 33550 | 34264) {
                                has_transform_or_tiepoint = true;
                            }
                        }
                    }
                }
            }
        }
    } else if ver == 43 && n >= 16 {
        let ifd_off = r_u64(&head[8..16]);
        if r_u16(&head[4..6]) == 8 && ifd_off >= 16 && ifd_off + 8 <= file_len {
            f.seek(SeekFrom::Start(ifd_off))
                .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
            let mut cnt_buf = [0u8; 8];
            if f.read_exact(&mut cnt_buf).is_ok() {
                let cnt = usize::try_from(r_u64(&cnt_buf)).unwrap_or(1024).min(1024);
                let need = cnt * 20;
                if ifd_off + 8 + need as u64 <= file_len {
                    let mut entries = vec![0u8; need];
                    if f.read_exact(&mut entries).is_ok() {
                        for c in entries.as_chunks::<20>().0 {
                            let tag = r_u16(&c[0..2]);
                            if tag == 34735 {
                                has_geokey = true;
                            } else if matches!(tag, 33922 | 33550 | 34264) {
                                has_transform_or_tiepoint = true;
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(has_geokey && has_transform_or_tiepoint)
}

fn validate_raster_source_for_preflight(
    source_path: &Path,
    requested_bands: &[u64],
) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::{Seek, SeekFrom};
    const MAX_RASTER_PREFLIGHT_BYTES: u64 = 64 * 1024 * 1024;

    let mut f =
        crate::geodata_tools::open_file_readonly_nofollow(source_path, "GEO_VECTOR_PREPARE")?;
    let file_len = f
        .metadata()
        .map(|m| m.len())
        .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
    if file_len < 8 {
        return Err("INVALID_RASTER_SOURCE: 影像文件过小或为空".to_owned());
    }
    let mut head = [0u8; 512];
    let n = f
        .read(&mut head)
        .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
    let head_slice = &head[..n];
    let sniff = String::from_utf8_lossy(head_slice).to_ascii_lowercase();
    if sniff.contains("<vrtdataset") {
        return Err("SSRF_REJECTED_VRT_SOURCE: 检测到伪装的 GDAL VRT XML 文件头".to_owned());
    }

    let ext = source_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let read_bounded_all = |file: &mut fs::File, cap: u64| -> Result<Vec<u8>, String> {
        if file_len > cap {
            return Err(format!(
                "INVALID_RASTER_SOURCE: 文件大小 ({file_len} bytes) 超出校验上限 ({cap} bytes)"
            ));
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
        let mut buf = Vec::with_capacity(file_len as usize);
        file.take(cap.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
        if (buf.len() as u64) > cap {
            return Err("INVALID_RASTER_SOURCE: 文件大小超出校验上限".to_owned());
        }
        Ok(buf)
    };

    let detected_bands: Option<u32> =
        if ext == "png" || head_slice.starts_with(b"\x89PNG\r\n\x1a\n") {
            let buf = read_bounded_all(&mut f, MAX_RASTER_PREFLIGHT_BYTES)?;
            validate_png_bytes_strict(&buf).map_err(|e| format!("INVALID_RASTER_SOURCE: {e}"))?;
            let bands = match buf.get(25).copied().unwrap_or(255) {
                0 | 3 => 1,
                2 => 3,
                4 => 2,
                6 => 4,
                _ => {
                    return Err("INVALID_RASTER_SOURCE: PNG IHDR 色彩类型无效".to_owned());
                }
            };
            Some(bands)
        } else if ext == "jpg"
            || ext == "jpeg"
            || (head_slice.len() >= 3
                && head_slice[0] == 0xFF
                && head_slice[1] == 0xD8
                && head_slice[2] == 0xFF)
        {
            let buf = read_bounded_all(&mut f, MAX_RASTER_PREFLIGHT_BYTES)?;
            if !crate::geodata_tools::validate_jpeg_tile_structure(&buf) {
                return Err("INVALID_RASTER_SOURCE: JPEG 结构损坏或被截断".to_owned());
            }
            let bands = inspect_jpeg_sof_bands(&buf)
                .ok_or_else(|| "INVALID_RASTER_SOURCE: JPEG 缺少有效 SOF 帧通道信息".to_owned())?;
            Some(bands)
        } else if ext == "tif"
            || ext == "tiff"
            || head_slice.starts_with(b"II")
            || head_slice.starts_with(b"MM")
        {
            f.seek(SeekFrom::Start(0))
                .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
            crate::geodata_tools::validate_tiff_ifd_structure_from_file(&mut f)
                .map_err(|e| format!("INVALID_RASTER_SOURCE: {e}"))?;
            let engine = crate::geodata_tools::discover_native_gis_engine();
            if engine.is_discovered() {
                let info = engine
                    .inspect_raster_source(&source_path.to_string_lossy())
                    .map_err(|e| format!("INVALID_RASTER_SOURCE: {e}"))?;
                let cnt = info["metadata"]["count"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0)
                    .ok_or_else(|| "INVALID_RASTER_SOURCE: TIFF 元数据缺少有效波段数".to_owned())?;
                Some(cnt)
            } else {
                f.seek(SeekFrom::Start(0))
                    .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
                let mut tiff_head = [0u8; 32];
                let hn = f
                    .read(&mut tiff_head)
                    .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
                let cnt = inspect_tiff_samples_per_pixel(&mut f, &tiff_head[..hn], file_len)?
                    .ok_or_else(|| "INVALID_RASTER_SOURCE: 无法解析 TIFF 波段数".to_owned())?;
                Some(cnt)
            }
        } else if ext == "img" {
            if file_len < 64 || !head_slice.starts_with(b"EHFA_HEADER_TAG") {
                return Err("INVALID_RASTER_SOURCE: IMG 文件缺少有效 EHFA 文件头".to_owned());
            }
            let engine = crate::geodata_tools::discover_native_gis_engine();
            if engine.is_discovered() {
                let info = engine
                    .inspect_raster_source(&source_path.to_string_lossy())
                    .map_err(|e| format!("INVALID_RASTER_SOURCE: {e}"))?;
                let cnt = info["metadata"]["count"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0)
                    .ok_or_else(|| "INVALID_RASTER_SOURCE: IMG 元数据缺少有效波段数".to_owned())?;
                Some(cnt)
            } else {
                None
            }
        } else {
            let engine = crate::geodata_tools::discover_native_gis_engine();
            if !engine.is_discovered() {
                return Err("INVALID_RASTER_SOURCE: 不支持的栅格文件格式或结构损坏".to_owned());
            }
            let info = engine
                .inspect_raster_source(&source_path.to_string_lossy())
                .map_err(|e| format!("INVALID_RASTER_SOURCE: {e}"))?;
            let cnt = info["metadata"]["count"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&n| n > 0)
                .ok_or_else(|| "INVALID_RASTER_SOURCE: 栅格元数据缺少有效波段数".to_owned())?;
            Some(cnt)
        };

    if !requested_bands.is_empty() {
        let band_count = detected_bands.ok_or_else(|| {
            "INVALID_RASTER_SOURCE: 无法确认影像真实波段数，拒绝带 bands 列表的预处理".to_owned()
        })?;
        for b in requested_bands {
            if *b > u64::from(band_count) {
                return Err(format!(
                    "INVALID_BANDS: 波段编号 {b} 超出影像真实波段数 ({band_count})"
                ));
            }
        }
    }
    f.seek(SeekFrom::Start(0))
        .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest: [u8; 32] = hasher.finalize().into();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn inspect_jpeg_sof_bands(jpg: &[u8]) -> Option<u32> {
    if jpg.len() < 3 || jpg[0] != 0xFF || jpg[1] != 0xD8 || jpg[2] != 0xFF {
        return None;
    }
    let mut pos = 2usize;
    while pos + 4 <= jpg.len() {
        if jpg[pos] != 0xFF {
            break;
        }
        while pos < jpg.len() && jpg[pos] == 0xFF {
            pos += 1;
        }
        if pos >= jpg.len() {
            break;
        }
        let marker = jpg[pos];
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if matches!(marker, 0xD0..=0xD8 | 0x01) {
            continue;
        }
        if pos + 2 > jpg.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([jpg[pos], jpg[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > jpg.len() {
            break;
        }
        if matches!(
            marker,
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        ) {
            if seg_len >= 8 {
                let comps = u32::from(jpg[pos + 7]);
                if comps > 0 {
                    return Some(comps);
                }
            }
            break;
        }
        pos += seg_len;
    }
    None
}

fn inspect_tiff_samples_per_pixel(
    f: &mut fs::File,
    slice: &[u8],
    file_len: u64,
) -> Result<Option<u32>, String> {
    use std::io::{Seek, SeekFrom};
    if slice.len() >= 8 {
        let le = match &slice[0..2] {
            b"II" => true,
            b"MM" => false,
            _ => return Ok(None),
        };
        let r_u16 = |b: &[u8]| -> u16 {
            if le {
                u16::from_le_bytes([b[0], b[1]])
            } else {
                u16::from_be_bytes([b[0], b[1]])
            }
        };
        let r_u32 = |b: &[u8]| -> u32 {
            if le {
                u32::from_le_bytes([b[0], b[1], b[2], b[3]])
            } else {
                u32::from_be_bytes([b[0], b[1], b[2], b[3]])
            }
        };
        let r_u64 = |b: &[u8]| -> u64 {
            if le {
                u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
            } else {
                u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
            }
        };
        let ver = r_u16(&slice[2..4]);
        if ver == 42 {
            let ifd_off = u64::from(r_u32(&slice[4..8]));
            if ifd_off >= 8 && ifd_off + 2 <= file_len {
                f.seek(SeekFrom::Start(ifd_off))
                    .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
                let mut cnt_buf = [0u8; 2];
                if f.read_exact(&mut cnt_buf).is_ok() {
                    let entry_cnt = usize::from(r_u16(&cnt_buf)).min(1024);
                    let need = entry_cnt * 12;
                    if ifd_off + 2 + need as u64 <= file_len {
                        let mut entries = vec![0u8; need];
                        if f.read_exact(&mut entries).is_ok() {
                            for chunk in entries.as_chunks::<12>().0 {
                                let tag = r_u16(&chunk[0..2]);
                                if tag == 0x0115 {
                                    let ftype = r_u16(&chunk[2..4]);
                                    let count = r_u32(&chunk[4..8]);
                                    if count == 1 {
                                        let val = if ftype == 3 {
                                            u32::from(r_u16(&chunk[8..10]))
                                        } else {
                                            r_u32(&chunk[8..12])
                                        };
                                        if val > 0 {
                                            return Ok(Some(val));
                                        }
                                    }
                                }
                            }
                            return Ok(Some(1));
                        }
                    }
                }
            }
        } else if ver == 43 && slice.len() >= 16 {
            let off_sz = r_u16(&slice[4..6]);
            let ifd_off = r_u64(&slice[8..16]);
            if off_sz == 8 && ifd_off >= 16 && ifd_off + 8 <= file_len {
                f.seek(SeekFrom::Start(ifd_off))
                    .map_err(|e| format!("GEO_VECTOR_READ_SOURCE_FAILED: {e}"))?;
                let mut cnt_buf = [0u8; 8];
                if f.read_exact(&mut cnt_buf).is_ok() {
                    let entry_cnt = usize::try_from(r_u64(&cnt_buf)).unwrap_or(1024).min(1024);
                    let need = entry_cnt * 20;
                    if ifd_off + 8 + need as u64 <= file_len {
                        let mut entries = vec![0u8; need];
                        if f.read_exact(&mut entries).is_ok() {
                            for chunk in entries.as_chunks::<20>().0 {
                                let tag = r_u16(&chunk[0..2]);
                                if tag == 0x0115 {
                                    let ftype = r_u16(&chunk[2..4]);
                                    let count = r_u64(&chunk[4..12]);
                                    if count == 1 {
                                        let val = if ftype == 3 {
                                            u32::from(r_u16(&chunk[12..14]))
                                        } else {
                                            r_u32(&chunk[12..16])
                                        };
                                        if val > 0 {
                                            return Ok(Some(val));
                                        }
                                    }
                                }
                            }
                            return Ok(Some(1));
                        }
                    }
                }
            }
        }
    }

    Ok(None)
}

/// Strictly read-only preflight validator for `geo_vector_vectorize` BEFORE Agent
/// approval persistence. Rejects nonexistent jobs, unconfirmed jobs, stale
/// `expected_prepare_revision`, unknown `tile_id`, and malformed annotations.
pub(crate) fn validate_geo_vector_vectorize_input(
    app_data_dir: &Path,
    input: &Value,
) -> Result<(), String> {
    let job_id = input
        .get("job_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let job_dir = resolve_contained_job_dir(app_data_dir, job_id)?;
    let meta = load_geo_vector_job_meta(&job_dir).map_err(|e| e.to_string())?;
    if meta.confirm_required {
        return Err("GEO_VECTOR_CONFIRM_REQUIRED: 任务瓦片数超出自动上限尚未确认，请先 confirm_tiles=true 重新准备".to_owned());
    }
    let expected_rev = input
        .get("expected_prepare_revision")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "MISSING_PREPARE_REVISION: geo_vector_vectorize 必须提供 expected_prepare_revision 以防旧影像坐标错配".to_owned()
        })?;
    if meta.prepare_revision.trim() != expected_rev {
        return Err(format!(
            "PREPARE_REVISION_MISMATCH: 请求期望 prepare_revision={expected_rev}，当前任务为 {}",
            meta.prepare_revision
        ));
    }
    if let Some(tid) = input
        .get("tile_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !is_valid_opaque_id(tid) {
            return Err("INVALID_TILE_ID: tile_id 格式无效".to_owned());
        }
        if !tid.eq_ignore_ascii_case("overview") && !meta.tiles.iter().any(|t| t.tile_id == tid) {
            return Err(format!("INVALID_TILE_ID: 任务中不存在瓦片 {tid}"));
        }
    }
    let coordinate_space = input
        .get("coordinate_space")
        .and_then(Value::as_str)
        .unwrap_or("pixel");
    let annotations: Vec<GeoVectorAnnotationInput> = input
        .get("annotations")
        .ok_or_else(|| "MISSING_ANNOTATIONS: 缺少必填参数 annotations".to_owned())
        .and_then(|v| {
            serde_json::from_value(v.clone())
                .map_err(|e| format!("INVALID_ANNOTATIONS: annotations 解析失败: {e}"))
        })?;
    for ann in &annotations {
        if let Some(ref tid) = ann.tile_id {
            let trimmed = tid.trim();
            if !trimmed.is_empty() {
                if !is_valid_opaque_id(trimmed) {
                    return Err("INVALID_TILE_ID: 标注中的 tile_id 格式无效".to_owned());
                }
                if !trimmed.eq_ignore_ascii_case("overview")
                    && !meta.tiles.iter().any(|t| t.tile_id == trimmed)
                {
                    return Err(format!("INVALID_TILE_ID: 标注引用了不存在瓦片 {trimmed}"));
                }
            }
        }
    }
    validate_geo_vector_annotations_input(coordinate_space, &annotations)
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn handle_geo_vector_prepare(
    app_data_dir: &Path,
    default_output_root: Option<&str>,
    input: &Value,
    session_id: Option<&str>,
) -> Value {
    let requested_job_id = input
        .get("job_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let (job_id, is_existing_retry) = match requested_job_id {
        Some(id) => {
            if !is_valid_opaque_id(id) {
                return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                    "ok": false,
                    "tool_id": "geo_vector_prepare",
                    "error": "INVALID_JOB_ID: job_id 格式无效",
                }));
            }
            (id.to_owned(), true)
        }
        None => (next_job_id(), false),
    };
    let job_dir = match resolve_contained_job_dir(app_data_dir, &job_id) {
        Ok(d) => d,
        Err(err) => {
            return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                "ok": false,
                "tool_id": "geo_vector_prepare",
                "error": err,
            }));
        }
    };
    let source_path = match resolve_prepare_source_path(
        app_data_dir,
        default_output_root,
        input,
        is_existing_retry.then_some(job_dir.as_path()),
        session_id,
    ) {
        Ok(p) => p,
        Err(err) => {
            return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                "ok": false,
                "tool_id": "geo_vector_prepare",
                "error": err,
            }));
        }
    };
    if let Err(err) =
        validate_geo_vector_prepare_input_core(app_data_dir, default_output_root, input, session_id)
    {
        return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
            "ok": false,
            "tool_id": "geo_vector_prepare",
            "error": err,
        }));
    }
    if let Some(expected_sha) = input
        .get("_eostage_validated_source_sha256")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match compute_streaming_file_sha256(&source_path) {
            Ok(actual_sha) if actual_sha == expected_sha => {}
            Ok(_) => {
                return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                    "ok": false,
                    "tool_id": "geo_vector_prepare",
                    "error": "GEO_VECTOR_SOURCE_CHANGED_AFTER_APPROVAL: 源栅格文件在审批后发生变化，已拒绝生成任务目录",
                }));
            }
            Err(err) => {
                return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                    "ok": false,
                    "tool_id": "geo_vector_prepare",
                    "error": err,
                }));
            }
        }
    }

    let existing_meta = is_existing_retry
        .then(|| load_geo_vector_job_meta(&job_dir).ok())
        .flatten()
        .filter(|m| same_canonical_raster(&m.source_raster_path, &source_path));
    let target_type = input
        .get("target_type")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            existing_meta
                .as_ref()
                .map(|m| m.target_profile.profile.clone())
        })
        .unwrap_or_else(|| "generic".to_owned());
    let bands = input
        .get("bands")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_u64().map(|n| n as usize))
                .collect::<Vec<_>>()
        })
        .filter(|v| !v.is_empty())
        .or_else(|| existing_meta.as_ref().map(|m| m.selected_bands.clone()));
    let max_preview_dim = input
        .get("max_preview_dim")
        .and_then(Value::as_u64)
        .map(|v| v as u32);
    let tile_size = input
        .get("tile_size")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .or_else(|| existing_meta.as_ref().map(|m| m.tile_size));
    let overlap = input
        .get("overlap")
        .and_then(Value::as_u64)
        .map(|v| v as u32)
        .or_else(|| existing_meta.as_ref().map(|m| m.overlap));
    let confirm_tiles = input
        .get("confirm_tiles")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // CRITICAL: NEVER read auto-injected `input["bbox"]`. Only explicit
    // `override_crs` + `override_bounds` (or carried-forward overrides from an
    // existing pending job_meta.json on confirm_tiles retry) may override an
    // unreferenced raster.
    let explicit_override_crs = input
        .get("override_crs")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let explicit_override_bounds = input
        .get("override_bounds")
        .and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok());
    let (override_crs, override_bounds) =
        if explicit_override_crs.is_some() || explicit_override_bounds.is_some() {
            (explicit_override_crs, explicit_override_bounds)
        } else if let Some(prev) = existing_meta.as_ref().filter(|m| m.override_applied) {
            (Some(prev.crs.clone()), Some(prev.native_bounds))
        } else {
            (None, None)
        };

    let expected_source_sha256 = input
        .get("_eostage_validated_source_sha256")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let engine = crate::geodata_tools::discover_native_gis_engine();
    let req = GeoVectorPrepareRequest {
        input_path: source_path,
        job_dir,
        job_id: job_id.clone(),
        target_type,
        bands,
        max_preview_dim,
        tile_size,
        overlap,
        confirm_tiles,
        override_crs,
        override_bounds,
        expected_source_sha256,
    };

    match engine.prepare_geo_vector_job(&req) {
        Ok(prepared) => {
            let meta = &prepared.meta;
            let tile_summaries: Vec<Value> = meta
                .tiles
                .iter()
                .map(|t| {
                    json!({
                        "tile_id": t.tile_id,
                        "row": t.row,
                        "col": t.col,
                        "width": t.width,
                        "height": t.height,
                        "preview_width": t.preview_width,
                        "preview_height": t.preview_height,
                        "wgs84_bbox": t.wgs84_bbox,
                    })
                })
                .collect();
            let next_step_hint_zh = if meta.confirm_required {
                format!(
                    "瓦片总数 ({}) 超过自动处理上限 ({})，尚未渲染瓦片。请向用户说明预计瓦片数与耗时，获得确认后再以 job_id=\"{}\" 与 confirm_tiles=true 重新调用，或调大 tile_size。",
                    meta.tile_count, meta.auto_tile_cap, meta.job_id
                )
            } else if meta.tile_count == 1 {
                "影像已完成单瓦片准备且概览图已送入视觉上下文。可直接基于像素坐标（pixel / normalized / normalized_1000_yx）调用 geo_vector_vectorize 生成候选矢量并触发红线 QA 自检。".to_owned()
            } else {
                format!(
                    "影像已切分为 {} 个共享全局拉伸参数的重叠瓦片，概览图已送入视觉上下文。请按需调用 geo_vector_inspect_tile 逐片判读目标区域，再汇总调用 geo_vector_vectorize 完成投影、去重与红线 QA 核验。",
                    meta.tile_count
                )
            };
            let raw_summary = json!({
                "ok": true,
                "job_id": meta.job_id,
                "prepare_revision": meta.prepare_revision,
                "status": if meta.confirm_required { "confirm_required" } else { "prepared" },
                "target_profile": meta.target_profile.profile,
                "recommended_geometry": meta.target_profile.recommended_geometry,
                "width": meta.width,
                "height": meta.height,
                "band_count": meta.band_count,
                "selected_bands": meta.selected_bands,
                "crs": meta.crs_label,
                "metric_crs": meta.metric_crs_label,
                "wgs84_bbox": meta.wgs84_bbox,
                "native_gsd_m": (meta.native_gsd_m * 1000.0).round() / 1000.0,
                "effective_preview_gsd_m": (meta.effective_preview_gsd_m * 1000.0).round() / 1000.0,
                "valid_pixel_fraction": (meta.valid_pixel_fraction * 10000.0).round() / 10000.0,
                "overview_width": meta.overview_width,
                "overview_height": meta.overview_height,
                "tile_size": meta.tile_size,
                "overlap": meta.overlap,
                "tile_count": meta.tile_count,
                "auto_tile_cap": meta.auto_tile_cap,
                "confirm_required": meta.confirm_required,
                "override_applied": meta.override_applied,
                "known_limitations": meta.target_profile.known_limitations,
                "tiles": tile_summaries,
                "next_step_hint_zh": next_step_hint_zh,
            });
            // Sanitize FIRST, then attach _vision_images AFTER.
            let mut safe = crate::gee_cloud_suite::sanitize_for_agent_trace(&raw_summary);
            if let Some(png_bytes) = prepared.overview_png.as_deref() {
                let caption = format!(
                    "矢量化任务 {} 概览图（{}x{} 像素，坐标系 {}，共 {} 个瓦片，概览采样约 {:.2} m/px）。请结合像素或归一化坐标进行目标判读。",
                    meta.job_id,
                    meta.overview_width,
                    meta.overview_height,
                    meta.crs_label,
                    meta.tile_count,
                    meta.effective_preview_gsd_m
                );
                attach_vision_image(&mut safe, png_bytes, caption);
            }
            safe
        }
        Err(err) => crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
            "ok": false,
            "tool_id": "geo_vector_prepare",
            "error_code": err.code().as_str(),
            "error": err.to_string(),
        })),
    }
}

pub(crate) fn handle_geo_vector_inspect_tile(app_data_dir: &Path, input: &Value) -> Value {
    let job_id = input
        .get("job_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let tile_id = input
        .get("tile_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if !is_valid_opaque_id(tile_id) {
        return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
            "ok": false,
            "tool_id": "geo_vector_inspect_tile",
            "error": "INVALID_TILE_ID: tile_id 格式无效",
        }));
    }
    let job_dir = match resolve_contained_job_dir(app_data_dir, job_id) {
        Ok(d) => d,
        Err(err) => {
            return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                "ok": false,
                "tool_id": "geo_vector_inspect_tile",
                "error": err,
            }));
        }
    };
    let engine = crate::geodata_tools::discover_native_gis_engine();
    match engine.read_geo_vector_tile_png_with_revision(&job_dir, tile_id) {
        Ok((tile, png_bytes, prepare_revision)) => {
            let raw_summary = json!({
                "ok": true,
                "job_id": job_id,
                "prepare_revision": prepare_revision,
                "tile_id": tile.tile_id,
                "row": tile.row,
                "col": tile.col,
                "x_offset": tile.x_offset,
                "y_offset": tile.y_offset,
                "width": tile.width,
                "height": tile.height,
                "preview_width": tile.preview_width,
                "preview_height": tile.preview_height,
                "sx": tile.sx,
                "sy": tile.sy,
                "wgs84_bbox": tile.wgs84_bbox,
                "coordinate_hint_zh": format!(
                    "当前瓦片预览尺寸为 {}x{} 像素；调用 geo_vector_vectorize 时请填写 tile_id=\"{}\"，可选 coordinate_space=pixel（[x,y]）或 normalized（[0..1]）或 normalized_1000_yx（[y,x] 0..1000）。",
                    tile.preview_width, tile.preview_height, tile.tile_id
                ),
            });
            let mut safe = crate::gee_cloud_suite::sanitize_for_agent_trace(&raw_summary);
            let caption = format!(
                "矢量化任务 {} 瓦片 {}（{}x{} 像素，第 {} 行第 {} 列）。请在图中定位目标并输出该瓦片坐标系下的多边形/框/线/点标注。",
                job_id,
                tile.tile_id,
                tile.preview_width,
                tile.preview_height,
                tile.row,
                tile.col
            );
            attach_vision_image(&mut safe, &png_bytes, caption);
            safe
        }
        Err(err) => crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
            "ok": false,
            "tool_id": "geo_vector_inspect_tile",
            "error_code": err.code().as_str(),
            "error": err.to_string(),
        })),
    }
}

pub(crate) fn handle_geo_vector_vectorize(app_data_dir: &Path, input: &Value) -> Value {
    let job_id = input
        .get("job_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let job_dir = match resolve_contained_job_dir(app_data_dir, job_id) {
        Ok(d) => d,
        Err(err) => {
            return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                "ok": false,
                "tool_id": "geo_vector_vectorize",
                "error": err,
            }));
        }
    };
    let tile_id = input
        .get("tile_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if let Some(ref tid) = tile_id {
        if !is_valid_opaque_id(tid) {
            return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                "ok": false,
                "tool_id": "geo_vector_vectorize",
                "error": "INVALID_TILE_ID: tile_id 格式无效",
            }));
        }
    }
    let coordinate_space = input
        .get("coordinate_space")
        .and_then(Value::as_str)
        .unwrap_or("pixel")
        .to_owned();
    let annotations: Vec<GeoVectorAnnotationInput> = match input.get("annotations") {
        Some(val) => match serde_json::from_value(val.clone()) {
            Ok(list) => list,
            Err(err) => {
                return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                    "ok": false,
                    "tool_id": "geo_vector_vectorize",
                    "error": format!("INVALID_ANNOTATIONS: annotations 解析失败: {err}"),
                }));
            }
        },
        None => {
            return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                "ok": false,
                "tool_id": "geo_vector_vectorize",
                "error": "MISSING_ANNOTATIONS: 缺少必填参数 annotations",
            }));
        }
    };
    if annotations.is_empty() || annotations.len() > 2000 {
        return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
            "ok": false,
            "tool_id": "geo_vector_vectorize",
            "error": "INVALID_ANNOTATIONS: annotations 数量须在 1..=2000 之间",
        }));
    }
    for ann in &annotations {
        if let Some(ref tid) = ann.tile_id {
            if !tid.trim().is_empty() && !is_valid_opaque_id(tid) {
                return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                    "ok": false,
                    "tool_id": "geo_vector_vectorize",
                    "error": "INVALID_TILE_ID: 标注中的 tile_id 格式无效",
                }));
            }
        }
    }

    if let Err(err) = validate_geo_vector_annotations_input(&coordinate_space, &annotations) {
        return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
            "ok": false,
            "tool_id": "geo_vector_vectorize",
            "error": err.to_string(),
        }));
    }

    let expected_prepare_revision = match input
        .get("expected_prepare_revision")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(rev) => Some(rev.to_owned()),
        None => {
            return crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
                "ok": false,
                "tool_id": "geo_vector_vectorize",
                "error_code": "MISSING_PREPARE_REVISION",
                "error": "MISSING_PREPARE_REVISION: geo_vector_vectorize 必须提供 expected_prepare_revision 以防旧影像坐标错配",
            }));
        }
    };
    let req = GeoVectorVectorizeRequest {
        job_dir,
        tile_id,
        expected_prepare_revision,
        coordinate_space,
        annotations,
        min_area_m2: input.get("min_area_m2").and_then(Value::as_f64),
        max_area_m2: input.get("max_area_m2").and_then(Value::as_f64),
        min_circularity: input.get("min_circularity").and_then(Value::as_f64),
        simplify_m: input.get("simplify_m").and_then(Value::as_f64),
        iou_threshold: input.get("iou_threshold").and_then(Value::as_f64),
        point_dedup_px: input.get("point_dedup_px").and_then(Value::as_f64),
        line_dedup_px: input.get("line_dedup_px").and_then(Value::as_f64),
        stitch_touching: input.get("stitch_touching").and_then(Value::as_bool),
    };

    let engine = crate::geodata_tools::discover_native_gis_engine();
    match engine.vectorize_geo_vector_annotations(&req) {
        Ok(out) => {
            let prepare_revision = out
                .manifest
                .get("prepare_revision")
                .cloned()
                .unwrap_or(Value::Null);
            let artifact_revision = out
                .manifest
                .get("artifact_revision")
                .cloned()
                .unwrap_or(Value::Null);
            let raw_summary = json!({
                "ok": true,
                "job_id": out.job_id,
                "prepare_revision": prepare_revision,
                "artifact_revision": artifact_revision,
                "status": out.status,
                "crs": out.crs_label,
                "metric_crs": out.metric_crs,
                "wgs84_bbox": out.wgs84_bbox,
                "native_gsd_m": (out.native_gsd_m * 1000.0).round() / 1000.0,
                "effective_preview_gsd_m": (out.effective_preview_gsd_m * 1000.0).round() / 1000.0,
                "coordinate_space": out.coordinate_space,
                "feature_counts": out.feature_counts,
                "dropped_counts": out.dropped_counts,
                "stitched_seam_merges": out.stitched_seam_merges,
                "known_limitations": out.known_limitations,
                "output_files": out.output_files,
                "qa_review_prompt_zh": "已生成无填充红线 QA 叠加图并送入视觉上下文。请立即检查红线外环、橙色孔洞、黄色线与青色点是否与影像地物对齐；若存在明显偏移或漏检，可修正标注后重新调用 geo_vector_vectorize，否则向用户诚实汇报候选要素数量、坐标系、空间分辨率与已知局限性。",
            });
            let mut safe = crate::gee_cloud_suite::sanitize_for_agent_trace(&raw_summary);
            let caption = format!(
                "矢量化任务 {} 红线 QA 叠加复核图（候选面 {} / 线 {} / 点 {}，状态 candidate_unverified）。请核对边界贴合度后再向用户总结。",
                out.job_id,
                out.feature_counts.polygons,
                out.feature_counts.lines,
                out.feature_counts.points
            );
            attach_vision_image(&mut safe, &out.qa_overlay_png, caption);
            safe
        }
        Err(err) => crate::gee_cloud_suite::sanitize_for_agent_trace(&json!({
            "ok": false,
            "tool_id": "geo_vector_vectorize",
            "error_code": err.code().as_str(),
            "error": err.to_string(),
        })),
    }
}

fn open_regular_file_nofollow(path: &Path) -> Option<fs::File> {
    if crate::geodata_tools::check_no_symlink_ancestors_io(path, "UNSAFE_JOB_DIR").is_err() {
        return None;
    }
    if is_symlink_path(path) || !path.is_file() {
        return None;
    }
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path).ok()
}

fn read_png_data_url_bounded(path: &Path) -> Option<String> {
    let file = open_regular_file_nofollow(path)?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_TILE_PNG_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(MAX_TILE_PNG_BYTES));
    file.take(MAX_TILE_PNG_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.is_empty()
        || bytes.len() > MAX_TILE_PNG_BYTES
        || validate_png_bytes_strict(&bytes).is_err()
    {
        return None;
    }
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

fn read_json_bounded(path: &Path, max_bytes: usize) -> Option<Value> {
    let file = open_regular_file_nofollow(path)?;
    let meta = file.metadata().ok()?;
    if !meta.file_type().is_file() || meta.len() > max_bytes as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > max_bytes {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Opaque read-only artifact query for the Desktop UI (`geo_vector_artifact_get`).
/// Deliberately omits `output_path` / `downloaded_file` / `downloaded_path` so
/// read queries never record download tasks or expose host paths.
pub(crate) fn load_geo_vector_artifact_for_ui_with_revision(
    app_data_dir: &Path,
    job_id: &str,
    expected_prepare_revision: Option<&str>,
) -> Result<Value, String> {
    let job_dir = resolve_contained_job_dir(app_data_dir, job_id)?;
    let meta = load_geo_vector_job_meta(&job_dir).map_err(|e| e.to_string())?;
    if let Some(expected_rev) = expected_prepare_revision
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if meta.prepare_revision.trim() != expected_rev {
            return Err(format!(
                "PREPARE_REVISION_MISMATCH: 卡片绑定版本为 {expected_rev}，但任务当前 prepare_revision 已更新为 {}",
                meta.prepare_revision
            ));
        }
    }
    let outputs_dir = job_dir.join("outputs");
    if is_symlink_path(&outputs_dir) {
        return Err("INVALID_JOB_DIR: outputs 不允许为符号链接".to_owned());
    }

    let ov_rel = meta.overview_rel.trim();
    let overview_path = if ov_rel.is_empty() {
        job_dir.join("overview.png")
    } else if is_safe_rel_component(ov_rel) {
        job_dir.join(ov_rel)
    } else {
        return Err("INVALID_JOB_DIR: 非法概览图相对路径".to_owned());
    };
    let overview_data_url = read_png_data_url_bounded(&overview_path);

    let current_ptr = read_json_bounded(&outputs_dir.join("current.json"), 64 * 1024);
    let committed_rev_dir = current_ptr.as_ref().and_then(|ptr| {
        let ptr_prep = ptr
            .get("prepare_revision")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !meta.prepare_revision.trim().is_empty() && ptr_prep != meta.prepare_revision.trim() {
            return None;
        }
        let rev_dir = ptr.get("rev_dir").and_then(Value::as_str).map(str::trim)?;
        if !is_safe_rel_component(rev_dir) {
            return None;
        }
        let d = outputs_dir.join(rev_dir);
        if is_symlink_path(&d) || !d.is_dir() {
            return None;
        }
        Some(d)
    });
    let active_outputs_dir = if let Some(ref rev_dir) = committed_rev_dir {
        rev_dir.clone()
    } else {
        outputs_dir.clone()
    };

    let raw_manifest = read_json_bounded(&active_outputs_dir.join("manifest.json"), 1024 * 1024);
    let manifest_matches_revision = raw_manifest.as_ref().is_some_and(|m| {
        if meta.prepare_revision.trim().is_empty() {
            true
        } else {
            m.get("prepare_revision")
                .and_then(Value::as_str)
                .map(str::trim)
                == Some(meta.prepare_revision.trim())
        }
    });
    let manifest = if manifest_matches_revision {
        raw_manifest
    } else {
        None
    };
    let artifact_revision = manifest
        .as_ref()
        .and_then(|m| m.get("artifact_revision"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (qa_overlay_data_url, boundaries_geojson, features_geojson_4326) = if manifest.is_some() {
        (
            read_png_data_url_bounded(&active_outputs_dir.join("qa_overlay.png")),
            read_json_bounded(
                &active_outputs_dir.join("boundaries_4326.geojson"),
                8 * 1024 * 1024,
            ),
            read_json_bounded(
                &active_outputs_dir.join("features_4326.geojson"),
                8 * 1024 * 1024,
            ),
        )
    } else {
        (None, None, None)
    };

    let status = if manifest.is_some() {
        "candidate_unverified"
    } else if meta.confirm_required {
        "confirm_required"
    } else {
        "prepared"
    };

    let output_files = manifest
        .as_ref()
        .and_then(|m| m.get("output_files"))
        .cloned()
        .unwrap_or_else(|| json!([]));

    Ok(json!({
        "ok": true,
        "dataset": "geo_vector_artifact_get",
        "job_id": meta.job_id,
        "prepare_revision": meta.prepare_revision,
        "artifact_revision": artifact_revision,
        "status": status,
        "target_profile": meta.target_profile.profile,
        "recommended_geometry": meta.target_profile.recommended_geometry,
        "crs": meta.crs_label,
        "metric_crs": meta.metric_crs_label,
        "wgs84_bbox": meta.wgs84_bbox,
        "bbox": meta.wgs84_bbox,
        "width": meta.width,
        "height": meta.height,
        "native_gsd_m": (meta.native_gsd_m * 1000.0).round() / 1000.0,
        "effective_preview_gsd_m": (meta.effective_preview_gsd_m * 1000.0).round() / 1000.0,
        "valid_pixel_fraction": (meta.valid_pixel_fraction * 10000.0).round() / 10000.0,
        "tile_count": meta.tile_count,
        "auto_tile_cap": meta.auto_tile_cap,
        "confirm_required": meta.confirm_required,
        "known_limitations": meta.target_profile.known_limitations,
        "overview_data_url": overview_data_url,
        "qa_overlay_data_url": qa_overlay_data_url,
        "boundaries_geojson": boundaries_geojson,
        "features_geojson_4326": features_geojson_4326,
        "manifest": manifest,
        "output_files": output_files,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geo_vector_agent_png_data_url_rejects_magic_only_and_symlink_ancestors() {
        let root =
            std::env::temp_dir().join(format!("eostage_gv_agent_png_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        // 8-byte PNG magic signature only -> MUST be rejected (None)
        let magic_only = root.join("magic_only.png");
        fs::write(&magic_only, b"\x89PNG\r\n\x1a\n").unwrap();
        assert!(
            read_png_data_url_bounded(&magic_only).is_none(),
            "8-byte PNG signature without structural IDAT/IEND must reject"
        );

        // Real valid encoded PNG -> MUST be accepted
        let real_png = insar_gis::encode_rgba_png_bytes(4, 4, &[200u8; 4 * 4 * 4], true).unwrap();
        let valid_path = root.join("valid.png");
        fs::write(&valid_path, &real_png).unwrap();
        let url = read_png_data_url_bounded(&valid_path).expect("valid PNG must produce data URL");
        assert!(url.starts_with("data:image/png;base64,"));

        // Symlinked ancestor directory -> MUST reject both PNG read and job dir resolution
        #[cfg(unix)]
        {
            let target_dir = root.join("real_target");
            fs::create_dir_all(&target_dir).unwrap();
            fs::write(target_dir.join("valid.png"), &real_png).unwrap();
            let sym_ancestor = root.join("sym_ancestor");
            std::os::unix::fs::symlink(&target_dir, &sym_ancestor).unwrap();
            assert!(
                read_png_data_url_bounded(&sym_ancestor.join("valid.png")).is_none(),
                "PNG under symlinked ancestor directory must reject"
            );

            let app_data = root.join("app_data");
            fs::create_dir_all(&app_data).unwrap();
            let sym_jobs = app_data.join("geo_vector_jobs");
            std::os::unix::fs::symlink(&target_dir, &sym_jobs).unwrap();
            let err = resolve_contained_job_dir(&app_data, "job-1").unwrap_err();
            assert!(
                err.contains("UNSAFE_JOB_DIR") || err.contains("符号链接"),
                "unexpected error: {err}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_source_resolves_session_scoped_gee_artifact_without_global_fallback() {
        let root = std::env::temp_dir().join(format!(
            "eostage_gv_session_artifact_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let source_tif = root.join("session_gee_download.tif");
        fs::write(&source_tif, b"II*\0\x08\0\0\0").unwrap();

        let make_record = |artifact_id: &str| crate::gee_cloud_suite::GeeArtifactRecord {
            artifact_id: artifact_id.to_owned(),
            title: "Session GeoTIFF".to_owned(),
            dataset_id: "COPERNICUS/S2_SR_HARMONIZED".to_owned(),
            operation: "chunked_download".to_owned(),
            bbox: [117.1, 31.7, 117.3, 31.9],
            start_date: Some("2025-05-01".to_owned()),
            end_date: Some("2025-09-30".to_owned()),
            preview_data_url: None,
            before_preview_data_url: None,
            after_preview_data_url: None,
            tile_url_template: None,
            before_tile_url_template: None,
            after_tile_url_template: None,
            output_path: Some(source_tif.to_string_lossy().into_owned()),
            size_bytes: Some(1024),
            vis_min: 0.0,
            vis_max: 1.0,
            palette: vec![],
            unit: "NDVI".to_owned(),
            stats: json!({"mean": 0.4}),
            data_layer_record: None,
            reproducible_script: None,
            reproducible_script_sha256: None,
            healing_log: Vec::new(),
            estimated_eecu_seconds: None,
            expression_dag: None,
            qa_mask_method: None,
            scale_m: None,
            vector_geojson: None,
            created_at: 1_750_000_000,
        };

        let session_artifact = make_record("gee-art-gv-session-1");
        crate::gee_cloud_suite::store_session_gee_artifact(&root, "sess-gv", session_artifact)
            .expect("store session artifact");

        // Same session resolves the agent-downloaded GEE artifact.
        let resolved = resolve_prepare_source_path(
            &root,
            None,
            &json!({"gee_artifact_id": "gee-art-gv-session-1"}),
            None,
            Some("sess-gv"),
        )
        .expect("same-session gee_artifact_id must resolve");
        assert_eq!(resolved, source_tif);

        // Another session cannot read it.
        assert!(resolve_prepare_source_path(
            &root,
            None,
            &json!({"gee_artifact_id": "gee-art-gv-session-1"}),
            None,
            Some("sess-other"),
        )
        .is_err());

        // No-session (global/manual) lookup must not see the session-only artifact.
        assert!(resolve_prepare_source_path(
            &root,
            None,
            &json!({"gee_artifact_id": "gee-art-gv-session-1"}),
            None,
            None,
        )
        .is_err());

        // A legacy global artifact must not leak into a session-scoped read.
        crate::gee_cloud_suite::store_gee_artifact(&root, make_record("gee-art-gv-global-1"));
        assert!(resolve_prepare_source_path(
            &root,
            None,
            &json!({"gee_artifact_id": "gee-art-gv-global-1"}),
            None,
            Some("sess-gv"),
        )
        .is_err());

        let _ = fs::remove_dir_all(&root);
    }
}
