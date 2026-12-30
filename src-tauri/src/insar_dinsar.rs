// SPDX-License-Identifier: GPL-3.0-or-later
//! Cloud HyP3 single-pair D-InSAR direct-to-map orchestrator (skipping MintPy).
//!
//! Validates HyP3 pair directories or `.zip` archives (with strict zip-slip and
//! streaming byte-cap protection), invokes the GDAL Python worker modes
//! (`dinsar_prepare_pair`, `dinsar_query_pixel`), encodes EPSG:3857 PNG overlays
//! into data URLs, and returns typed IPC contracts.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use insar_gis::process_tree::{run_command_in_process_tree, ProcessTreeController};
use serde::{Deserialize, Serialize};
use tauri::{Manager, WebviewWindow};
use zip::ZipArchive;

use crate::application::{resolve_app_data_dir, ApplicationServiceState};
use crate::commands::validate_application_window;
use crate::error::ShellError;
use crate::external_gis_bridge::{
    apply_sanitized_subprocess_env, discover_conda_environments, load_external_gis_prefs,
    resolve_conda_env_python,
};
use crate::hyp3::shell_err;
use crate::insar_mintpy::{
    configure_isolated_conda_command, encode_safe_png_data_url, materialize_colormap_ssot,
    materialize_worker_script, write_atomic_json,
};
use crate::terrain_shading::validate_output_dir_path_with_root;
use crate::workspace_commands::strip_windows_verbatim_disk_prefix;

pub(crate) const DINSAR_MANIFEST_FILENAME: &str = "dinsar_pair_manifest.json";
const DINSAR_WORKER_CACHE_SUBDIR: &str = "insar_dinsar_jobs";
const MAX_ZIP_ENTRIES: usize = 256;
const MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB
const MAX_ZIP_SINGLE_ENTRY_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB
const PREPARE_TIMEOUT_SECS: u64 = 180;
const QUERY_PIXEL_TIMEOUT_SECS: u64 = 30;
const PYTHON_PROBE_TIMEOUT_SECS: u64 = 10;

static DINSAR_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hyp3DinsarPrepareRequest {
    pub input_path: String,
    #[serde(default)]
    pub output_dir: Option<String>,
    #[serde(default)]
    pub layer_kind: Option<String>,
    #[serde(default)]
    pub colormap: Option<String>,
    #[serde(default)]
    pub min_coherence: Option<f64>,
    #[serde(default)]
    pub apply_water_mask: Option<bool>,
    #[serde(default)]
    pub fringe_scale: Option<f64>,
    #[serde(default)]
    pub stretch_vabs_mm: Option<f64>,
    #[serde(default)]
    pub ref_lat: Option<f64>,
    #[serde(default)]
    pub ref_lon: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hyp3DinsarRenderRequest {
    pub workspace_dir: String,
    #[serde(default)]
    pub layer_kind: Option<String>,
    #[serde(default)]
    pub colormap: Option<String>,
    #[serde(default)]
    pub min_coherence: Option<f64>,
    #[serde(default)]
    pub apply_water_mask: Option<bool>,
    #[serde(default)]
    pub fringe_scale: Option<f64>,
    #[serde(default)]
    pub stretch_vabs_mm: Option<f64>,
    #[serde(default)]
    pub ref_lat: Option<f64>,
    #[serde(default)]
    pub ref_lon: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hyp3DinsarPixelQueryRequest {
    pub workspace_dir: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub min_coherence: Option<f64>,
    #[serde(default)]
    pub apply_water_mask: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hyp3DinsarPairStats {
    pub min_mm: f64,
    pub max_mm: f64,
    pub mean_mm: f64,
    pub p2_mm: f64,
    pub p98_mm: f64,
    pub display_vabs_mm: f64,
    pub median_coherence: f64,
    pub valid_pixels: u64,
    pub total_pixels: u64,
    pub valid_ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hyp3DinsarAlignment {
    pub rms_m: f64,
    pub tested_pts: usize,
    pub exact_roundtrip: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hyp3DinsarPairResult {
    pub pair_id: String,
    pub workspace_dir: String,
    pub manifest_path: String,
    pub source_kind: String,
    pub active_layer_kind: String,
    pub colormap: String,
    pub unit: String,
    pub wrapped_source: String,
    pub fringe_scale: f64,
    pub fringe_mm: f64,
    pub wavelength_mm: f64,
    pub applied_min_coherence: f64,
    pub applied_water_mask: bool,
    pub overlay_png_path: String,
    pub overlay_data_url: String,
    pub los_displacement_tif: String,
    pub wrapped_phase_tif: String,
    pub coherence_tif: String,
    #[serde(default)]
    pub dem_tif: Option<String>,
    pub bounds_wgs84: [f64; 4],
    pub corners_wgs84: [[f64; 2]; 4],
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub reference_lat: Option<f64>,
    #[serde(default)]
    pub reference_lon: Option<f64>,
    #[serde(default)]
    pub reference_row: Option<i64>,
    #[serde(default)]
    pub reference_col: Option<i64>,
    #[serde(default)]
    pub reference_granule: Option<String>,
    #[serde(default)]
    pub secondary_granule: Option<String>,
    #[serde(default)]
    pub reference_date: Option<String>,
    #[serde(default)]
    pub secondary_date: Option<String>,
    #[serde(default)]
    pub pass_direction: Option<String>,
    #[serde(default)]
    pub baseline_m: Option<f64>,
    #[serde(default)]
    pub resolution_m: Option<f64>,
    pub stats: Hyp3DinsarPairStats,
    pub alignment: Hyp3DinsarAlignment,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Hyp3DinsarPixelQueryResult {
    pub status: String,
    pub lat: f64,
    pub lon: f64,
    #[serde(default)]
    pub row: Option<i64>,
    #[serde(default)]
    pub col: Option<i64>,
    #[serde(default)]
    pub los_displacement_mm: Option<f64>,
    #[serde(default)]
    pub unwrapped_phase_rad: Option<f64>,
    #[serde(default)]
    pub wrapped_phase_rad: Option<f64>,
    #[serde(default)]
    pub coherence: Option<f64>,
    #[serde(default)]
    pub dem_m: Option<f64>,
    pub masked: bool,
    #[serde(default)]
    pub reference_lat: Option<f64>,
    #[serde(default)]
    pub reference_lon: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Hyp3TextMetadata {
    pub reference_lat: Option<f64>,
    pub reference_lon: Option<f64>,
    pub reference_granule: Option<String>,
    pub secondary_granule: Option<String>,
    pub reference_date: Option<String>,
    pub secondary_date: Option<String>,
    pub pass_direction: Option<String>,
    pub baseline_m: Option<f64>,
    pub resolution_m: Option<f64>,
}

fn err(code: &'static str, msg: impl std::fmt::Display) -> ShellError {
    shell_err(code, &msg.to_string())
}

fn sanitize_pair_slug(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "hyp3_pair".to_owned()
    } else {
        trimmed.chars().take(96).collect()
    }
}

fn extract_iso_date_from_token(token: &str) -> Option<String> {
    let bytes = token.as_bytes();
    for i in 0..bytes.len().saturating_sub(7) {
        if bytes[i] == b'2'
            && bytes[i + 1] == b'0'
            && bytes[i..i + 8].iter().all(u8::is_ascii_digit)
        {
            let y = &token[i..i + 4];
            let m = &token[i + 4..i + 6];
            let d = &token[i + 6..i + 8];
            let m_num: u32 = m.parse().ok()?;
            let d_num: u32 = d.parse().ok()?;
            if (1..=12).contains(&m_num) && (1..=31).contains(&d_num) {
                return Some(format!("{y}-{m}-{d}"));
            }
        }
    }
    None
}

fn extract_two_iso_dates(pair_id: &str) -> (Option<String>, Option<String>) {
    let bytes = pair_id.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i + 8 <= bytes.len() {
        if bytes[i] == b'2'
            && bytes[i + 1] == b'0'
            && bytes[i..i + 8].iter().all(u8::is_ascii_digit)
        {
            let y = &pair_id[i..i + 4];
            let m = &pair_id[i + 4..i + 6];
            let d = &pair_id[i + 6..i + 8];
            if let (Ok(mn), Ok(dn)) = (m.parse::<u32>(), d.parse::<u32>()) {
                if (1..=12).contains(&mn) && (1..=31).contains(&dn) {
                    found.push(format!("{y}-{m}-{d}"));
                    i += 8;
                    if found.len() == 2 {
                        break;
                    }
                    continue;
                }
            }
        }
        i += 1;
    }
    (found.first().cloned(), found.get(1).cloned())
}

fn parse_leading_f64(raw: &str) -> Option<f64> {
    let token = raw.split_whitespace().next()?;
    let trimmed = token.trim_end_matches(|c: char| !c.is_ascii_digit() && c != '.');
    trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parses standard ASF HyP3 `INSAR_GAMMA` `<stem>.txt` metadata files.
pub(crate) fn parse_hyp3_metadata_txt(text: &str, pair_id: &str) -> Hyp3TextMetadata {
    let mut meta = Hyp3TextMetadata::default();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "latitude of the reference point (wgs84)" => {
                meta.reference_lat = parse_leading_f64(val);
            }
            "longitude of the reference point (wgs84)" => {
                meta.reference_lon = parse_leading_f64(val);
            }
            "reference granule" => {
                meta.reference_granule = Some(val.to_owned());
                meta.reference_date = extract_iso_date_from_token(val);
            }
            "secondary granule" => {
                meta.secondary_granule = Some(val.to_owned());
                meta.secondary_date = extract_iso_date_from_token(val);
            }
            "reference pass direction" | "pass direction" if meta.pass_direction.is_none() => {
                meta.pass_direction = Some(val.to_ascii_uppercase());
            }
            "baseline" => {
                meta.baseline_m = parse_leading_f64(val);
            }
            "resolution of output (m)" => {
                meta.resolution_m = parse_leading_f64(val);
            }
            _ => {}
        }
    }
    if meta.reference_date.is_none() || meta.secondary_date.is_none() {
        let (d1, d2) = extract_two_iso_dates(pair_id);
        if meta.reference_date.is_none() {
            meta.reference_date = d1;
        }
        if meta.secondary_date.is_none() {
            meta.secondary_date = d2;
        }
    }
    meta
}

fn normalize_and_validate_abs_path(label: &str, raw: &str) -> Result<PathBuf, ShellError> {
    if raw.chars().any(char::is_control) {
        return Err(err(
            "DINSAR_UNSAFE_PATH",
            format!("{label} contains control characters."),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(err(
            "DINSAR_INVALID_INPUT",
            format!("{label} must be a non-empty absolute path."),
        ));
    }
    let normalized = strip_windows_verbatim_disk_prefix(trimmed).map_err(|_| {
        err(
            "DINSAR_UNSAFE_PATH",
            format!("{label} must not use UNC or device path prefixes."),
        )
    })?;
    if normalized.starts_with("\\\\") || normalized.starts_with("//") {
        return Err(err(
            "DINSAR_UNSAFE_PATH",
            format!("{label} must not use UNC network paths."),
        ));
    }
    let path = PathBuf::from(&normalized);
    if !path.is_absolute() {
        return Err(err(
            "DINSAR_UNSAFE_PATH",
            format!("{label} must be an absolute path."),
        ));
    }
    for comp in path.components() {
        if matches!(comp, Component::ParentDir) {
            return Err(err(
                "DINSAR_UNSAFE_PATH",
                format!("{label} must not contain parent directory traversal (`..`)."),
            ));
        }
    }
    Ok(path)
}

fn validate_dinsar_layer_kind(raw: Option<&str>) -> Result<&'static str, ShellError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("los_displacement") => Ok("los_displacement"),
        Some("wrapped_phase") => Ok("wrapped_phase"),
        Some("coherence") => Ok("coherence"),
        Some(other) => Err(err(
            "DINSAR_INVALID_LAYER_KIND",
            format!("Unsupported D-InSAR layer_kind `{other}`."),
        )),
    }
}

fn validate_min_coherence(raw: Option<f64>) -> Result<f64, ShellError> {
    let val = raw.unwrap_or(0.25);
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return Err(err(
            "DINSAR_INVALID_PARAM",
            format!("min_coherence must be finite within [0.0, 1.0], got {val}."),
        ));
    }
    Ok(val)
}

fn validate_optional_min_coherence(raw: Option<f64>) -> Result<Option<f64>, ShellError> {
    match raw {
        None => Ok(None),
        Some(val) if val.is_finite() && (0.0..=1.0).contains(&val) => Ok(Some(val)),
        Some(val) => Err(err(
            "DINSAR_INVALID_PARAM",
            format!("min_coherence must be finite within [0.0, 1.0], got {val}."),
        )),
    }
}

fn validate_fringe_scale(raw: Option<f64>) -> Result<f64, ShellError> {
    let val = raw.unwrap_or(1.0);
    if !val.is_finite() || val <= 0.0 || val > 16.0 {
        return Err(err(
            "DINSAR_INVALID_PARAM",
            format!("fringe_scale must be finite within (0.0, 16.0], got {val}."),
        ));
    }
    Ok(val)
}

fn validate_stretch_vabs_mm(raw: Option<f64>) -> Result<Option<f64>, ShellError> {
    match raw {
        None => Ok(None),
        Some(v) if v.is_finite() && v > 0.0 && v <= 1e7 => Ok(Some(v)),
        Some(v) => Err(err(
            "DINSAR_INVALID_PARAM",
            format!("stretch_vabs_mm must be finite and > 0, got {v}."),
        )),
    }
}

fn validate_optional_ref_point(
    ref_lat: Option<f64>,
    ref_lon: Option<f64>,
) -> Result<Option<(f64, f64)>, ShellError> {
    match (ref_lat, ref_lon) {
        (None, None) => Ok(None),
        (Some(lat), Some(lon)) => {
            if !lat.is_finite()
                || !lon.is_finite()
                || !(-90.0..=90.0).contains(&lat)
                || !(-180.0..=180.0).contains(&lon)
            {
                return Err(err(
                    "DINSAR_INVALID_REF_POINT",
                    format!("Invalid WGS84 reference coordinate ({lat}, {lon})."),
                ));
            }
            Ok(Some((lat, lon)))
        }
        _ => Err(err(
            "DINSAR_INVALID_REF_POINT",
            "ref_lat and ref_lon must be provided together.",
        )),
    }
}

fn validate_wgs84_coord(lat: f64, lon: f64) -> Result<(), ShellError> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return Err(err(
            "DINSAR_INVALID_COORD",
            format!("Invalid WGS84 query coordinate ({lat}, {lon})."),
        ));
    }
    Ok(())
}

/// Validates that a HyP3 pair directory contains the mandatory unwrapped phase
/// and coherence GeoTIFFs before spawning the Python worker, and parses optional
/// HyP3 `.txt` metadata if present.
pub(crate) fn validate_hyp3_pair_dir_files(
    pair_dir: &Path,
) -> Result<Option<Hyp3TextMetadata>, ShellError> {
    let mut subdirs: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(pair_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name();
            let name_s = name.to_string_lossy();
            if name_s.starts_with('.') || name_s == "__MACOSX" {
                continue;
            }
            if let Ok(meta) = fs::symlink_metadata(&p) {
                if !meta.file_type().is_symlink() && meta.is_dir() {
                    subdirs.push(p);
                }
            }
        }
    }
    subdirs.sort();
    let mut dirs = vec![pair_dir.to_path_buf()];
    dirs.extend(subdirs);

    let mut selected_pair: Option<(PathBuf, String)> = None;
    for dir in &dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let name_s = entry.file_name().to_string_lossy().into_owned();
            if name_s.starts_with("._") {
                continue;
            }
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            files.push((name_s, p));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        if let Some((name_s, _)) = files
            .iter()
            .find(|(n, _)| n.to_ascii_lowercase().ends_with("_unw_phase.tif"))
        {
            let stem = &name_s[..name_s.len() - "_unw_phase.tif".len()];
            selected_pair = Some((dir.clone(), stem.to_owned()));
            break;
        }
    }
    let Some((selected_dir, pair_id)) = selected_pair else {
        return Err(err(
            "DINSAR_MISSING_UNW_PHASE",
            format!(
                "Missing required *_unw_phase.tif in HyP3 pair directory: {}",
                pair_dir.display()
            ),
        ));
    };

    // Resolve companion coherence and metadata strictly within the selected pair's
    // directory and matching its exact stem prefix (never borrowing another pair's files).
    let expected_corr = format!("{pair_id}_corr.tif");
    let expected_txt = format!("{pair_id}.txt");
    let mut has_corr = false;
    let mut chosen_txt: Option<PathBuf> = None;
    if let Ok(entries) = fs::read_dir(&selected_dir) {
        for entry in entries.flatten() {
            let name_s = entry.file_name().to_string_lossy().into_owned();
            if name_s.starts_with("._") {
                continue;
            }
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            if name_s.eq_ignore_ascii_case(&expected_corr) {
                has_corr = true;
            } else if name_s.eq_ignore_ascii_case(&expected_txt) {
                chosen_txt = Some(p);
            }
        }
    }
    if !has_corr {
        return Err(err(
            "DINSAR_MISSING_CORR",
            format!(
                "Missing required {expected_corr} in HyP3 pair directory: {}",
                selected_dir.display()
            ),
        ));
    }
    let parsed_meta = chosen_txt
        .and_then(|p| fs::read_to_string(p).ok())
        .map(|txt| parse_hyp3_metadata_txt(&txt, &pair_id));
    Ok(parsed_meta)
}

/// Safely extracts a HyP3 `.zip` archive into `dest_dir` with strict zip-slip,
/// symlink rejection, entry-count caps, and streaming byte-budget enforcement.
pub(crate) fn extract_hyp3_zip_safely(
    zip_path: &Path,
    dest_dir: &Path,
) -> Result<PathBuf, ShellError> {
    let zip_file = File::open(zip_path)
        .map_err(|e| err("DINSAR_ZIP_OPEN_FAILED", format!("Failed to open ZIP: {e}")))?;
    let mut archive = ZipArchive::new(zip_file)
        .map_err(|e| err("DINSAR_ZIP_INVALID", format!("Invalid ZIP archive: {e}")))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err(err(
            "DINSAR_ZIP_LIMIT_EXCEEDED",
            format!(
                "ZIP archive contains {} entries, exceeding limit of {MAX_ZIP_ENTRIES}.",
                archive.len()
            ),
        ));
    }

    // First pass: validate every entry name and type before writing anything to disk.
    for idx in 0..archive.len() {
        let entry = archive.by_index(idx).map_err(|e| {
            err(
                "DINSAR_ZIP_INVALID",
                format!("Failed to read ZIP entry: {e}"),
            )
        })?;
        let raw_name = entry
            .name()
            .map_err(|e| err("DINSAR_ZIP_INVALID", format!("Invalid ZIP entry name: {e}")))?
            .into_owned();
        if raw_name.contains('\0')
            || raw_name.starts_with('/')
            || raw_name.starts_with('\\')
            || raw_name.contains('\\')
        {
            return Err(err(
                "DINSAR_ZIP_SLIP",
                format!("Rejected unsafe ZIP entry path `{raw_name}`."),
            ));
        }
        let Some(rel_path) = entry.enclosed_name() else {
            return Err(err(
                "DINSAR_ZIP_SLIP",
                format!("Rejected path-traversal ZIP entry `{raw_name}`."),
            ));
        };
        if rel_path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(err(
                "DINSAR_ZIP_SLIP",
                format!("Rejected path-traversal ZIP entry `{raw_name}`."),
            ));
        }
        if entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            return Err(err(
                "DINSAR_ZIP_SYMLINK",
                format!("Rejected symlink entry inside ZIP: `{raw_name}`."),
            ));
        }
    }

    fs::create_dir_all(dest_dir).map_err(|e| {
        err(
            "DINSAR_IO_ERROR",
            format!("Failed to create extract parent: {e}"),
        )
    })?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ u128::from(DINSAR_SEQ.fetch_add(1, Ordering::Relaxed));
    let staging = dest_dir.join(format!(".tmp_zip_stage_{}_{nonce:x}", std::process::id()));
    fs::create_dir_all(&staging).map_err(|e| {
        err(
            "DINSAR_IO_ERROR",
            format!("Failed to create staging dir: {e}"),
        )
    })?;
    let canon_staging = fs::canonicalize(&staging).map_err(|e| {
        err(
            "DINSAR_IO_ERROR",
            format!("Failed to canonicalize staging dir: {e}"),
        )
    })?;

    let extract_res = (|| -> Result<PathBuf, ShellError> {
        let mut total_written: u64 = 0;
        for idx in 0..archive.len() {
            let entry = archive.by_index(idx).map_err(|e| {
                err(
                    "DINSAR_ZIP_INVALID",
                    format!("Failed to read ZIP entry: {e}"),
                )
            })?;
            let Some(rel_path) = entry.enclosed_name() else {
                return Err(err("DINSAR_ZIP_SLIP", "Rejected unsafe ZIP entry path."));
            };
            if rel_path.components().any(|c| {
                let s = c.as_os_str().to_string_lossy();
                s == "__MACOSX" || s.starts_with("._")
            }) {
                continue;
            }
            let out_path = canon_staging.join(&rel_path);
            if entry.is_dir() {
                fs::create_dir_all(&out_path)
                    .map_err(|e| err("DINSAR_IO_ERROR", format!("mkdir failed: {e}")))?;
                let canon_out = fs::canonicalize(&out_path)
                    .map_err(|e| err("DINSAR_IO_ERROR", format!("canonicalize failed: {e}")))?;
                if !canon_out.starts_with(&canon_staging) {
                    return Err(err(
                        "DINSAR_ZIP_SLIP",
                        "Extracted directory escaped staging root.",
                    ));
                }
                continue;
            }
            let parent = out_path
                .parent()
                .ok_or_else(|| err("DINSAR_ZIP_SLIP", "Extracted file has no parent."))?;
            fs::create_dir_all(parent)
                .map_err(|e| err("DINSAR_IO_ERROR", format!("mkdir parent failed: {e}")))?;
            let canon_parent = fs::canonicalize(parent).map_err(|e| {
                err(
                    "DINSAR_IO_ERROR",
                    format!("canonicalize parent failed: {e}"),
                )
            })?;
            if !canon_parent.starts_with(&canon_staging) {
                return Err(err(
                    "DINSAR_ZIP_SLIP",
                    "Extracted file parent escaped staging root.",
                ));
            }
            let file_name = out_path
                .file_name()
                .ok_or_else(|| err("DINSAR_ZIP_SLIP", "Extracted file missing name."))?;
            let safe_target = canon_parent.join(file_name);
            if let Ok(meta) = fs::symlink_metadata(&safe_target) {
                if meta.file_type().is_symlink() {
                    return Err(err("DINSAR_ZIP_SYMLINK", "Target path is a symlink."));
                }
            }

            let remaining_total = MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES.saturating_sub(total_written);
            let entry_cap = remaining_total.min(MAX_ZIP_SINGLE_ENTRY_BYTES);
            let mut limited = entry.take(entry_cap.saturating_add(1));
            let mut dst = File::create(&safe_target).map_err(|e| {
                err(
                    "DINSAR_IO_ERROR",
                    format!("Failed to create extracted file: {e}"),
                )
            })?;
            let copied = std::io::copy(&mut limited, &mut dst).map_err(|e| {
                err(
                    "DINSAR_IO_ERROR",
                    format!("Failed to extract ZIP entry: {e}"),
                )
            })?;
            if copied > entry_cap {
                return Err(err(
                    "DINSAR_ZIP_LIMIT_EXCEEDED",
                    "ZIP archive exceeded uncompressed extraction byte limit.",
                ));
            }
            total_written = total_written.saturating_add(copied);
        }

        let final_dir = dest_dir.join("source_extracted");
        if final_dir.exists() {
            let meta = fs::symlink_metadata(&final_dir)
                .map_err(|e| err("DINSAR_IO_ERROR", format!("stat target failed: {e}")))?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(err(
                    "DINSAR_UNSAFE_PATH",
                    "Existing source_extracted path is a symlink or non-directory.",
                ));
            }
            fs::remove_dir_all(&final_dir).map_err(|e| {
                err(
                    "DINSAR_IO_ERROR",
                    format!("Failed to replace extract dir: {e}"),
                )
            })?;
        }
        fs::rename(&staging, &final_dir).map_err(|e| {
            err(
                "DINSAR_IO_ERROR",
                format!("Failed to commit extracted ZIP: {e}"),
            )
        })?;
        Ok(final_dir)
    })();

    if extract_res.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    extract_res
}

#[cfg(target_os = "macos")]
fn is_macos_system_root_symlink(path: &Path) -> bool {
    let expected_target = match path.to_str() {
        Some("/var") => "private/var",
        Some("/tmp") => "private/tmp",
        Some("/etc") => "private/etc",
        _ => return false,
    };
    fs::read_link(path)
        .map(|target| {
            let s = target.to_string_lossy();
            s == expected_target || s == format!("/{expected_target}")
        })
        .unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn is_macos_system_root_symlink(_path: &Path) -> bool {
    false
}

fn reject_symlinked_ancestors(label: &str, path: &Path) -> Result<(), ShellError> {
    let mut accum = PathBuf::new();
    for comp in path.components() {
        accum.push(comp.as_os_str());
        if let Ok(md) = fs::symlink_metadata(&accum) {
            if md.file_type().is_symlink() && !is_macos_system_root_symlink(&accum) {
                return Err(err(
                    "DINSAR_UNSAFE_PATH",
                    format!("{label} must not traverse or target a symlinked path."),
                ));
            }
        }
    }
    Ok(())
}

fn validate_dinsar_input_path(
    raw: &str,
    data_root: Option<&Path>,
) -> Result<(PathBuf, bool), ShellError> {
    let input_path = normalize_and_validate_abs_path("input_path", raw)?;
    reject_symlinked_ancestors("input_path", &input_path)?;

    let input_meta = fs::symlink_metadata(&input_path).map_err(|e| {
        err(
            "DINSAR_INPUT_NOT_FOUND",
            format!("input_path is not accessible: {e}"),
        )
    })?;
    if input_meta.file_type().is_symlink() {
        return Err(err(
            "DINSAR_UNSAFE_PATH",
            "Refusing to open symlinked input_path.",
        ));
    }
    let is_zip = input_meta.is_file()
        && input_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if !is_zip && !input_meta.is_dir() {
        return Err(err(
            "DINSAR_INVALID_INPUT",
            "input_path must be an existing HyP3 pair directory or .zip archive.",
        ));
    }

    // Enforce OS system/credential directory and EOStage data_root vault containment
    // on both pair directories and the parent directory of ZIP archives.
    let dir_to_check = if is_zip {
        input_path.parent().ok_or_else(|| {
            err(
                "DINSAR_UNSAFE_PATH",
                "input_path ZIP archive has no parent directory.",
            )
        })?
    } else {
        input_path.as_path()
    };
    validate_output_dir_path_with_root("input_path", &dir_to_check.to_string_lossy(), data_root)
        .map_err(|e| {
            err(
                "DINSAR_UNSAFE_PATH",
                e.context.unwrap_or_else(|| {
                    "input_path points to a protected or unsafe path.".to_owned()
                }),
            )
        })?;
    Ok((input_path, is_zip))
}

fn validate_existing_workspace_dir(
    raw: &str,
    data_root: Option<&Path>,
) -> Result<PathBuf, ShellError> {
    let ws_path = normalize_and_validate_abs_path("workspace_dir", raw)?;
    validate_output_dir_path_with_root("workspace_dir", &ws_path.to_string_lossy(), data_root)
        .map_err(|e| {
            err(
                "DINSAR_UNSAFE_PATH",
                e.context.unwrap_or_else(|| {
                    "workspace_dir points to a protected or symlinked path.".to_owned()
                }),
            )
        })?;
    let ws_meta = fs::symlink_metadata(&ws_path).map_err(|e| {
        err(
            "DINSAR_WORKSPACE_NOT_FOUND",
            format!("workspace_dir not accessible: {e}"),
        )
    })?;
    if ws_meta.file_type().is_symlink() || !ws_meta.is_dir() {
        return Err(err(
            "DINSAR_UNSAFE_PATH",
            "workspace_dir must be a non-symlink directory.",
        ));
    }
    let manifest_path = ws_path.join(DINSAR_MANIFEST_FILENAME);
    let m_meta = fs::symlink_metadata(&manifest_path).map_err(|_| {
        err(
            "DINSAR_MANIFEST_MISSING",
            format!(
                "workspace_dir does not contain {DINSAR_MANIFEST_FILENAME}: {}",
                ws_path.display()
            ),
        )
    })?;
    if m_meta.file_type().is_symlink() || !m_meta.is_file() {
        return Err(err(
            "DINSAR_MANIFEST_MISSING",
            "dinsar_pair_manifest.json must be a regular non-symlink file.",
        ));
    }
    fs::canonicalize(&ws_path).map_err(|e| {
        err(
            "DINSAR_IO_ERROR",
            format!("Failed to canonicalize workspace_dir: {e}"),
        )
    })
}

fn is_path_segment_under_appdir(segment: &str, appdir: &str) -> bool {
    let seg = segment.trim().trim_end_matches('/');
    let prefix = appdir.trim().trim_end_matches('/');
    if seg.is_empty() || prefix.is_empty() {
        return false;
    }
    seg == prefix
        || seg
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Strips Linux AppImage `$APPDIR` entries from a colon-delimited `PATH` string
/// when either `APPIMAGE` or `APPDIR` is active, returning `None` if no change
/// is needed.
pub(crate) fn strip_appdir_from_path_str(
    raw_path: &str,
    appimage: Option<&str>,
    appdir: Option<&str>,
) -> Option<String> {
    let has_appimage = appimage.is_some_and(|v| !v.trim().is_empty());
    let clean_appdir = appdir
        .map(|v| v.trim().trim_end_matches('/'))
        .filter(|v| !v.is_empty());
    if !has_appimage && clean_appdir.is_none() {
        return None;
    }
    let prefix = clean_appdir?;
    let mut kept = Vec::new();
    let mut stripped_any = false;
    for seg in raw_path.split(':') {
        if seg.is_empty() {
            continue;
        }
        if is_path_segment_under_appdir(seg, prefix) {
            stripped_any = true;
        } else {
            kept.push(seg);
        }
    }
    if !stripped_any {
        return None;
    }
    Some(kept.join(":"))
}

fn apply_non_conda_path_scrub(cmd: &mut Command) {
    if !cfg!(target_os = "linux") {
        return;
    }
    let raw_path = std::env::var("PATH").ok();
    let appimage = std::env::var("APPIMAGE").ok();
    let appdir = std::env::var("APPDIR").ok();
    if let Some(ref path_str) = raw_path {
        if let Some(cleaned) =
            strip_appdir_from_path_str(path_str, appimage.as_deref(), appdir.as_deref())
        {
            if cleaned.is_empty() {
                cmd.env_remove("PATH");
            } else {
                cmd.env("PATH", cleaned);
            }
        }
    }
}

fn probe_python_has_gdal(env_prefix: Option<&Path>, python_path: &Path) -> bool {
    let mut cmd = Command::new(python_path);
    if let Some(prefix) = env_prefix {
        configure_isolated_conda_command(&mut cmd, prefix, python_path, None);
    } else {
        apply_sanitized_subprocess_env(&mut cmd, Some(python_path));
        apply_non_conda_path_scrub(&mut cmd);
        cmd.env("PYTHONNOUSERSITE", "1");
    }
    cmd.arg("-s")
        .arg("-c")
        .arg("import osgeo.gdal, osgeo.osr, numpy");
    let ctrl = ProcessTreeController::new();
    match run_command_in_process_tree(
        &mut cmd,
        &ctrl,
        Duration::from_secs(PYTHON_PROBE_TIMEOUT_SECS),
        None,
    ) {
        Ok(out) => !out.timed_out && !out.cancelled && out.status_code == Some(0),
        Err(_) => false,
    }
}

fn resolve_python_for_dinsar(
    app_data_dir: &Path,
) -> Result<(Option<PathBuf>, PathBuf), ShellError> {
    if let Ok(override_py) = std::env::var("EOSTAGE_DINSAR_PYTHON") {
        let trimmed = override_py.trim();
        if !trimmed.is_empty() {
            if let Ok((prefix, py)) = resolve_conda_env_python(Path::new(trimmed)) {
                return Ok((Some(prefix), py));
            }
            let py_path = PathBuf::from(trimmed);
            if py_path.is_file() {
                return Ok((None, py_path));
            }
        }
    }

    if let Ok(prefs) = load_external_gis_prefs(app_data_dir) {
        let envs = discover_conda_environments(&prefs, app_data_dir, false);
        if let Some(preferred) = prefs.preferred_conda_env.as_deref() {
            if let Some(found) = envs
                .iter()
                .find(|e| e.id == preferred || e.name == preferred || e.env_prefix == preferred)
            {
                if found
                    .geo_packages
                    .iter()
                    .any(|p| p == "gdal" || p == "mintpy")
                {
                    return Ok((
                        Some(PathBuf::from(&found.env_prefix)),
                        PathBuf::from(&found.python_path),
                    ));
                }
            }
        }
        if let Some(found) = envs
            .iter()
            .find(|e| e.geo_packages.iter().any(|p| p == "gdal"))
        {
            return Ok((
                Some(PathBuf::from(&found.env_prefix)),
                PathBuf::from(&found.python_path),
            ));
        }
        if let Some(found) = envs
            .iter()
            .find(|e| e.geo_packages.iter().any(|p| p == "mintpy"))
        {
            return Ok((
                Some(PathBuf::from(&found.env_prefix)),
                PathBuf::from(&found.python_path),
            ));
        }
    }

    for candidate in ["python3", "python"] {
        if let Ok(which_out) = which_in_path(candidate) {
            if probe_python_has_gdal(None, &which_out) {
                return Ok((None, which_out));
            }
        }
    }

    Err(err(
        "DINSAR_PYTHON_GDAL_MISSING",
        "No Python environment with GDAL (osgeo.gdal + numpy) was found; configure a Conda/GIS Python environment in Settings.",
    ))
}

fn which_in_path(bin_name: &str) -> Result<PathBuf, ()> {
    let path_var = std::env::var_os("PATH").ok_or(())?;
    let active_appdir = if cfg!(target_os = "linux") {
        let has_appimage = std::env::var("APPIMAGE")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());
        let appdir = std::env::var("APPDIR")
            .ok()
            .map(|v| v.trim().trim_end_matches('/').to_owned())
            .filter(|v| !v.is_empty());
        if has_appimage || appdir.is_some() {
            appdir
        } else {
            None
        }
    } else {
        None
    };
    for dir in std::env::split_paths(&path_var) {
        if let Some(ref prefix) = active_appdir {
            if is_path_segment_under_appdir(&dir.to_string_lossy(), prefix) {
                continue;
            }
        }
        let cand = dir.join(bin_name);
        if cand.is_file() {
            return Ok(cand);
        }
        #[cfg(windows)]
        {
            let cand_exe = dir.join(format!("{bin_name}.exe"));
            if cand_exe.is_file() {
                return Ok(cand_exe);
            }
        }
    }
    Err(())
}

fn run_dinsar_worker_json(
    app_data_dir: &Path,
    mode: &str,
    config_json: &serde_json::Value,
    timeout: Duration,
) -> Result<serde_json::Value, ShellError> {
    let (env_prefix, python_path) = resolve_python_for_dinsar(app_data_dir)?;
    let worker_py = materialize_worker_script(app_data_dir)?;
    let ssot_path = materialize_colormap_ssot(app_data_dir)?;

    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ u128::from(DINSAR_SEQ.fetch_add(1, Ordering::Relaxed));
    let cfg_path = app_data_dir
        .join(DINSAR_WORKER_CACHE_SUBDIR)
        .join(format!("cfg_{mode}_{}_{nonce:x}.json", std::process::id()));

    let mut cfg_with_ssot = config_json.clone();
    if let Some(obj) = cfg_with_ssot.as_object_mut() {
        obj.insert(
            "colormap_ssot_path".to_owned(),
            serde_json::Value::String(ssot_path.to_string_lossy().into_owned()),
        );
    }
    write_atomic_json(&cfg_path, &cfg_with_ssot)?;

    let mut cmd = Command::new(&python_path);
    if let Some(ref prefix) = env_prefix {
        configure_isolated_conda_command(&mut cmd, prefix, &python_path, Some(app_data_dir));
    } else {
        apply_sanitized_subprocess_env(&mut cmd, Some(&python_path));
        apply_non_conda_path_scrub(&mut cmd);
        cmd.env("PYTHONNOUSERSITE", "1");
        cmd.env("PYTHONUNBUFFERED", "1");
        cmd.env("MPLBACKEND", "Agg");
    }
    cmd.env("EOSTAGE_COLORMAP_SSOT_PATH", &ssot_path);
    cmd.arg("-s")
        .arg(&worker_py)
        .arg("--mode")
        .arg(mode)
        .arg("--config")
        .arg(&cfg_path);

    let ctrl = ProcessTreeController::new();
    let outcome = run_command_in_process_tree(&mut cmd, &ctrl, timeout, None).map_err(|e| {
        err(
            "DINSAR_WORKER_SPAWN_FAILED",
            format!("Worker spawn failed: {e}"),
        )
    })?;
    let _ = fs::remove_file(&cfg_path);

    if outcome.cancelled {
        return Err(err(
            "DINSAR_CANCELLED",
            "D-InSAR worker execution was cancelled.",
        ));
    }
    if outcome.timed_out {
        return Err(err("DINSAR_TIMEOUT", "D-InSAR worker execution timed out."));
    }

    let stdout_str = String::from_utf8_lossy(&outcome.stdout);
    let stderr_str = String::from_utf8_lossy(&outcome.stderr);
    let parsed = stdout_str.lines().rev().find_map(|line| {
        line.strip_prefix("EOSTAGE_JSON:")
            .and_then(|json_part| serde_json::from_str::<serde_json::Value>(json_part).ok())
    });

    if let Some(val) = parsed {
        if val.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
            return Ok(val);
        }
        let raw_code = val
            .get("error_code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("DINSAR_WORKER_ERROR");
        let code: &'static str = match raw_code {
            "DINSAR_INVALID_INPUT_DIR" => "DINSAR_INVALID_INPUT_DIR",
            "DINSAR_MISSING_UNW_PHASE" => "DINSAR_MISSING_UNW_PHASE",
            "DINSAR_MISSING_CORR" => "DINSAR_MISSING_CORR",
            "DINSAR_GDAL_OPEN_FAILED" => "DINSAR_GDAL_OPEN_FAILED",
            "DINSAR_GDAL_WRITE_FAILED" => "DINSAR_GDAL_WRITE_FAILED",
            "DINSAR_INVALID_GEOTRANSFORM" => "DINSAR_INVALID_GEOTRANSFORM",
            "DINSAR_EMPTY_RASTER" => "DINSAR_EMPTY_RASTER",
            "DINSAR_WARP_FAILED" => "DINSAR_WARP_FAILED",
            "DINSAR_INVALID_LAYER_KIND" => "DINSAR_INVALID_LAYER_KIND",
            "DINSAR_INVALID_PARAM" => "DINSAR_INVALID_PARAM",
            "DINSAR_INVALID_REF_POINT" => "DINSAR_INVALID_REF_POINT",
            "DINSAR_MANIFEST_MISSING" => "DINSAR_MANIFEST_MISSING",
            "DINSAR_SOURCES_MISSING" => "DINSAR_SOURCES_MISSING",
            "DINSAR_GRID_MISMATCH" => "DINSAR_GRID_MISMATCH",
            "DINSAR_INVALID_COORD" => "DINSAR_INVALID_COORD",
            "DINSAR_UNSAFE_PATH" => "DINSAR_UNSAFE_PATH",
            "DINSAR_PNG_ENCODE_FAILED" => "DINSAR_PNG_ENCODE_FAILED",
            _ => "DINSAR_WORKER_ERROR",
        };
        let msg = val
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("D-InSAR worker failed.");
        return Err(shell_err(code, msg));
    }

    Err(err(
        "DINSAR_WORKER_ERROR",
        format!(
            "D-InSAR worker exited with {:?}: {}",
            outcome.status_code,
            stderr_str.trim().chars().take(600).collect::<String>()
        ),
    ))
}

fn parse_pair_result_with_data_url(
    raw: serde_json::Value,
    workspace_dir: &Path,
) -> Result<Hyp3DinsarPairResult, ShellError> {
    let mut result: Hyp3DinsarPairResult = serde_json::from_value(raw).map_err(|e| {
        err(
            "DINSAR_RESULT_PARSE_ERROR",
            format!("Failed to deserialize Hyp3DinsarPairResult: {e}"),
        )
    })?;
    let png_path = PathBuf::from(&result.overlay_png_path);
    let data_url = encode_safe_png_data_url(&png_path, Some(workspace_dir)).ok_or_else(|| {
        err(
            "DINSAR_OVERLAY_PNG_INVALID",
            format!(
                "Failed to read rendered overlay PNG at {}",
                png_path.display()
            ),
        )
    })?;
    result.overlay_data_url = data_url;
    Ok(result)
}

pub fn prepare_hyp3_pair_sync(
    app_data_dir: &Path,
    data_root: Option<&Path>,
    req: &Hyp3DinsarPrepareRequest,
) -> Result<Hyp3DinsarPairResult, ShellError> {
    // Validate EVERY input before creating any directory or touching disk.
    let layer_kind = validate_dinsar_layer_kind(req.layer_kind.as_deref())?;
    let min_coherence = validate_min_coherence(req.min_coherence)?;
    let apply_water_mask = req.apply_water_mask.unwrap_or(true);
    let fringe_scale = validate_fringe_scale(req.fringe_scale)?;
    let stretch_vabs_mm = validate_stretch_vabs_mm(req.stretch_vabs_mm)?;
    let custom_ref = validate_optional_ref_point(req.ref_lat, req.ref_lon)?;
    let (input_path, is_zip) = validate_dinsar_input_path(&req.input_path, data_root)?;

    let mut rust_meta: Option<Hyp3TextMetadata> = None;
    if !is_zip {
        rust_meta = validate_hyp3_pair_dir_files(&input_path)?;
    }

    let workspace_dir = if let Some(out_raw) = req
        .output_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_output_dir_path_with_root("output_dir", out_raw, data_root)?
    } else {
        let parent = input_path.parent().ok_or_else(|| {
            err(
                "DINSAR_UNSAFE_PATH",
                "input_path has no parent directory for default workspace.",
            )
        })?;
        let raw_stem = input_path
            .file_stem()
            .or_else(|| input_path.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("hyp3_pair");
        let slug = sanitize_pair_slug(raw_stem);
        let candidate = parent.join("dinsar_single_pair").join(slug);
        validate_output_dir_path_with_root(
            "workspace_dir",
            &candidate.to_string_lossy(),
            data_root,
        )?
    };

    let pair_dir = if is_zip {
        let extracted = extract_hyp3_zip_safely(&input_path, &workspace_dir)?;
        rust_meta = validate_hyp3_pair_dir_files(&extracted)?;
        extracted
    } else {
        fs::create_dir_all(&workspace_dir).map_err(|e| {
            err(
                "DINSAR_IO_ERROR",
                format!("Failed to create workspace_dir: {e}"),
            )
        })?;
        input_path
    };

    let canon_ws = fs::canonicalize(&workspace_dir).map_err(|e| {
        err(
            "DINSAR_IO_ERROR",
            format!("Failed to canonicalize workspace_dir: {e}"),
        )
    })?;

    let cfg = serde_json::json!({
        "render_only": false,
        "pair_dir": pair_dir.to_string_lossy(),
        "workspace_dir": canon_ws.to_string_lossy(),
        "layer_kind": layer_kind,
        "colormap": req.colormap,
        "min_coherence": min_coherence,
        "apply_water_mask": apply_water_mask,
        "fringe_scale": fringe_scale,
        "stretch_vabs_mm": stretch_vabs_mm,
        "ref_lat": custom_ref.map(|(lat, _)| lat),
        "ref_lon": custom_ref.map(|(_, lon)| lon),
    });

    let raw = run_dinsar_worker_json(
        app_data_dir,
        "dinsar_prepare_pair",
        &cfg,
        Duration::from_secs(PREPARE_TIMEOUT_SECS),
    )?;
    let mut result = parse_pair_result_with_data_url(raw, &canon_ws)?;
    if let Some(meta) = rust_meta {
        if result.reference_lat.is_none() {
            result.reference_lat = meta.reference_lat;
        }
        if result.reference_lon.is_none() {
            result.reference_lon = meta.reference_lon;
        }
        if result.reference_granule.is_none() {
            result.reference_granule = meta.reference_granule;
        }
        if result.secondary_granule.is_none() {
            result.secondary_granule = meta.secondary_granule;
        }
        if result.reference_date.is_none() {
            result.reference_date = meta.reference_date;
        }
        if result.secondary_date.is_none() {
            result.secondary_date = meta.secondary_date;
        }
        if result.pass_direction.is_none() {
            result.pass_direction = meta.pass_direction;
        }
        if result.baseline_m.is_none() {
            result.baseline_m = meta.baseline_m;
        }
        if result.resolution_m.is_none() {
            result.resolution_m = meta.resolution_m;
        }
    }
    Ok(result)
}

pub fn render_overlay_sync(
    app_data_dir: &Path,
    data_root: Option<&Path>,
    req: &Hyp3DinsarRenderRequest,
) -> Result<Hyp3DinsarPairResult, ShellError> {
    let layer_kind = validate_dinsar_layer_kind(req.layer_kind.as_deref())?;
    let min_coherence = validate_min_coherence(req.min_coherence)?;
    let apply_water_mask = req.apply_water_mask.unwrap_or(true);
    let fringe_scale = validate_fringe_scale(req.fringe_scale)?;
    let stretch_vabs_mm = validate_stretch_vabs_mm(req.stretch_vabs_mm)?;
    let custom_ref = validate_optional_ref_point(req.ref_lat, req.ref_lon)?;
    let canon_ws = validate_existing_workspace_dir(&req.workspace_dir, data_root)?;

    let cfg = serde_json::json!({
        "render_only": true,
        "workspace_dir": canon_ws.to_string_lossy(),
        "layer_kind": layer_kind,
        "colormap": req.colormap,
        "min_coherence": min_coherence,
        "apply_water_mask": apply_water_mask,
        "fringe_scale": fringe_scale,
        "stretch_vabs_mm": stretch_vabs_mm,
        "ref_lat": custom_ref.map(|(lat, _)| lat),
        "ref_lon": custom_ref.map(|(_, lon)| lon),
    });

    let raw = run_dinsar_worker_json(
        app_data_dir,
        "dinsar_prepare_pair",
        &cfg,
        Duration::from_secs(PREPARE_TIMEOUT_SECS),
    )?;
    parse_pair_result_with_data_url(raw, &canon_ws)
}

fn build_query_pixel_worker_cfg(
    canon_ws: &Path,
    req: &Hyp3DinsarPixelQueryRequest,
) -> Result<serde_json::Value, ShellError> {
    validate_wgs84_coord(req.lat, req.lon)?;
    let min_coherence = validate_optional_min_coherence(req.min_coherence)?;
    Ok(serde_json::json!({
        "workspace_dir": canon_ws.to_string_lossy(),
        "lat": req.lat,
        "lon": req.lon,
        "min_coherence": min_coherence,
        "apply_water_mask": req.apply_water_mask,
    }))
}

pub fn query_pixel_sync(
    app_data_dir: &Path,
    data_root: Option<&Path>,
    req: &Hyp3DinsarPixelQueryRequest,
) -> Result<Hyp3DinsarPixelQueryResult, ShellError> {
    validate_wgs84_coord(req.lat, req.lon)?;
    let _ = validate_optional_min_coherence(req.min_coherence)?;
    let canon_ws = validate_existing_workspace_dir(&req.workspace_dir, data_root)?;
    let cfg = build_query_pixel_worker_cfg(&canon_ws, req)?;

    let raw = run_dinsar_worker_json(
        app_data_dir,
        "dinsar_query_pixel",
        &cfg,
        Duration::from_secs(QUERY_PIXEL_TIMEOUT_SECS),
    )?;
    serde_json::from_value(raw).map_err(|e| {
        err(
            "DINSAR_RESULT_PARSE_ERROR",
            format!("Failed to deserialize Hyp3DinsarPixelQueryResult: {e}"),
        )
    })
}

#[tauri::command]
pub async fn insar_dinsar_prepare_hyp3_pair(
    window: WebviewWindow,
    request: Hyp3DinsarPrepareRequest,
) -> Result<Hyp3DinsarPairResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let data_dir = resolve_app_data_dir(&app.state::<ApplicationServiceState>());
    let data_root = app
        .try_state::<crate::agent::AgentHostState>()
        .and_then(|s| s.application().data_root());
    tauri::async_runtime::spawn_blocking(move || {
        prepare_hyp3_pair_sync(&data_dir, data_root.as_deref(), &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_dinsar_render_overlay(
    window: WebviewWindow,
    request: Hyp3DinsarRenderRequest,
) -> Result<Hyp3DinsarPairResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let data_dir = resolve_app_data_dir(&app.state::<ApplicationServiceState>());
    let data_root = app
        .try_state::<crate::agent::AgentHostState>()
        .and_then(|s| s.application().data_root());
    tauri::async_runtime::spawn_blocking(move || {
        render_overlay_sync(&data_dir, data_root.as_deref(), &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[tauri::command]
pub async fn insar_dinsar_query_pixel(
    window: WebviewWindow,
    request: Hyp3DinsarPixelQueryRequest,
) -> Result<Hyp3DinsarPixelQueryResult, ShellError> {
    validate_application_window(&window)?;
    let app = window.app_handle().clone();
    let data_dir = resolve_app_data_dir(&app.state::<ApplicationServiceState>());
    let data_root = app
        .try_state::<crate::agent::AgentHostState>()
        .and_then(|s| s.application().data_root());
    tauri::async_runtime::spawn_blocking(move || {
        query_pixel_sync(&data_dir, data_root.as_deref(), &request)
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    fn make_tmp_dir(tag: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos()
            ^ u128::from(DINSAR_SEQ.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(format!(
            "eostage_dinsar_{tag}_{}_{nonce:x}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("mkdir");
        dir
    }

    #[test]
    fn parses_standard_hyp3_gamma_metadata_txt() {
        let sample = "\
Reference Granule: S1A_IW_SLC__1SDV_20250101T001100_20250101T001127_057242_070AD1_AAAA
Secondary Granule: S1A_IW_SLC__1SDV_20250113T001100_20250113T001127_057417_071170_BBBB
Reference Pass Direction: DESCENDING
Baseline: 42.5
Resolution of output (m): 80
Latitude of the reference point (WGS84): 28.510000
Longitude of the reference point (WGS84): 87.620000
";
        let meta = parse_hyp3_metadata_txt(
            sample,
            "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_xxxx",
        );
        assert_eq!(meta.reference_lat, Some(28.51));
        assert_eq!(meta.reference_lon, Some(87.62));
        assert_eq!(
            meta.reference_granule.as_deref(),
            Some("S1A_IW_SLC__1SDV_20250101T001100_20250101T001127_057242_070AD1_AAAA")
        );
        assert_eq!(
            meta.secondary_granule.as_deref(),
            Some("S1A_IW_SLC__1SDV_20250113T001100_20250113T001127_057417_071170_BBBB")
        );
        assert_eq!(meta.reference_date.as_deref(), Some("2025-01-01"));
        assert_eq!(meta.secondary_date.as_deref(), Some("2025-01-13"));
        assert_eq!(meta.pass_direction.as_deref(), Some("DESCENDING"));
        assert_eq!(meta.baseline_m, Some(42.5));
        assert_eq!(meta.resolution_m, Some(80.0));
    }

    #[test]
    fn rejects_zip_slip_traversal_entries_with_zero_disk_side_effects() {
        let dir = make_tmp_dir("zipslip");
        let zip_path = dir.join("evil.zip");
        {
            let f = File::create(&zip_path).expect("create zip");
            let mut zw = ZipWriter::new(f);
            zw.start_file(
                "../escaped.txt",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .expect("start");
            zw.write_all(b"pwned").expect("write");
            zw.finish().expect("finish");
        }
        let dest = dir.join("out");
        let err = extract_hyp3_zip_safely(&zip_path, &dest).unwrap_err();
        assert_eq!(err.code, "DINSAR_ZIP_SLIP");
        assert!(
            !dest.exists(),
            "must not create dest_dir before rejecting zip-slip"
        );
        assert!(!dir.join("escaped.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_backslash_and_symlink_zip_entries() {
        let dir = make_tmp_dir("zipsym");
        let zip_backslash = dir.join("win_slip.zip");
        {
            let f = File::create(&zip_backslash).expect("create zip");
            let mut zw = ZipWriter::new(f);
            zw.start_file(
                "..\\escaped.txt",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .expect("start");
            zw.write_all(b"x").expect("write");
            zw.finish().expect("finish");
        }
        let err1 = extract_hyp3_zip_safely(&zip_backslash, &dir.join("out1")).unwrap_err();
        assert_eq!(err1.code, "DINSAR_ZIP_SLIP");

        let zip_symlink = dir.join("symlink.zip");
        {
            let f = File::create(&zip_symlink).expect("create zip");
            let mut zw = ZipWriter::new(f);
            zw.add_symlink(
                "link_unw_phase.tif",
                "/etc/passwd",
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
            )
            .expect("add symlink");
            zw.finish().expect("finish");
        }
        let err2 = extract_hyp3_zip_safely(&zip_symlink, &dir.join("out2")).unwrap_err();
        assert_eq!(err2.code, "DINSAR_ZIP_SYMLINK");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_required_geotiffs_fail_closed_with_exact_error_codes() {
        let dir = make_tmp_dir("missing_files");
        let app_data = dir.join("app_data");
        fs::create_dir_all(&app_data).expect("mkdir");

        // Empty pair dir -> DINSAR_MISSING_UNW_PHASE and zero side effects on output_dir.
        let empty_pair = dir.join("empty_pair");
        fs::create_dir_all(&empty_pair).expect("mkdir");
        let out_missing_unw = dir.join("out_unw");
        let err_unw = prepare_hyp3_pair_sync(
            &app_data,
            None,
            &Hyp3DinsarPrepareRequest {
                input_path: empty_pair.to_string_lossy().into_owned(),
                output_dir: Some(out_missing_unw.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_unw.code, "DINSAR_MISSING_UNW_PHASE");
        assert!(!out_missing_unw.exists());

        // Has unw_phase but missing corr -> DINSAR_MISSING_CORR.
        let no_corr_pair = dir.join("no_corr_pair");
        fs::create_dir_all(&no_corr_pair).expect("mkdir");
        fs::write(no_corr_pair.join("pair_unw_phase.tif"), b"stub").expect("write");
        let out_missing_corr = dir.join("out_corr");
        let err_corr = prepare_hyp3_pair_sync(
            &app_data,
            None,
            &Hyp3DinsarPrepareRequest {
                input_path: no_corr_pair.to_string_lossy().into_owned(),
                output_dir: Some(out_missing_corr.to_string_lossy().into_owned()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_corr.code, "DINSAR_MISSING_CORR");
        assert!(!out_missing_corr.exists());

        // Missing manifest on render_overlay & query_pixel -> DINSAR_MANIFEST_MISSING.
        let empty_ws = dir.join("empty_ws");
        fs::create_dir_all(&empty_ws).expect("mkdir");
        let err_render = render_overlay_sync(
            &app_data,
            None,
            &Hyp3DinsarRenderRequest {
                workspace_dir: empty_ws.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_render.code, "DINSAR_MANIFEST_MISSING");

        let err_query = query_pixel_sync(
            &app_data,
            None,
            &Hyp3DinsarPixelQueryRequest {
                workspace_dir: empty_ws.to_string_lossy().into_owned(),
                lat: 28.6,
                lon: 87.38,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_query.code, "DINSAR_MANIFEST_MISSING");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_unsafe_unc_traversal_and_invalid_params_before_disk_touch() {
        let dir = make_tmp_dir("unsafe_params");
        let app_data = dir.join("app_data");
        fs::create_dir_all(&app_data).expect("mkdir");

        let err_unc = prepare_hyp3_pair_sync(
            &app_data,
            None,
            &Hyp3DinsarPrepareRequest {
                input_path: r"\\?\UNC\server\share\pair.zip".to_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_unc.code, "DINSAR_UNSAFE_PATH");

        let err_trav = prepare_hyp3_pair_sync(
            &app_data,
            None,
            &Hyp3DinsarPrepareRequest {
                input_path: "/tmp/../etc/passwd".to_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_trav.code, "DINSAR_UNSAFE_PATH");

        let err_layer = prepare_hyp3_pair_sync(
            &app_data,
            None,
            &Hyp3DinsarPrepareRequest {
                input_path: dir.to_string_lossy().into_owned(),
                layer_kind: Some("velocity".to_owned()),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_layer.code, "DINSAR_INVALID_LAYER_KIND");

        let err_coord = query_pixel_sync(
            &app_data,
            None,
            &Hyp3DinsarPixelQueryRequest {
                workspace_dir: dir.to_string_lossy().into_owned(),
                lat: 95.0,
                lon: 87.38,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_coord.code, "DINSAR_INVALID_COORD");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_data_root_vault_paths_across_prepare_render_and_query() {
        let dir = make_tmp_dir("vault_guard");
        let app_data = dir.join("app_data");
        let vault_root = dir.join("eostage_vault");
        let vault_pair = vault_root.join("pair_inside_vault");
        let vault_ws = vault_root.join("ws_inside_vault");
        fs::create_dir_all(&app_data).expect("mkdir");
        fs::create_dir_all(&vault_pair).expect("mkdir");
        fs::create_dir_all(&vault_ws).expect("mkdir");
        fs::write(vault_ws.join(DINSAR_MANIFEST_FILENAME), b"{}").expect("write");

        let err_prep = prepare_hyp3_pair_sync(
            &app_data,
            Some(&vault_root),
            &Hyp3DinsarPrepareRequest {
                input_path: vault_pair.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_prep.code, "DINSAR_UNSAFE_PATH");

        let err_render = render_overlay_sync(
            &app_data,
            Some(&vault_root),
            &Hyp3DinsarRenderRequest {
                workspace_dir: vault_ws.to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_render.code, "DINSAR_UNSAFE_PATH");

        let err_query = query_pixel_sync(
            &app_data,
            Some(&vault_root),
            &Hyp3DinsarPixelQueryRequest {
                workspace_dir: vault_ws.to_string_lossy().into_owned(),
                lat: 28.6,
                lon: 87.38,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_query.code, "DINSAR_UNSAFE_PATH");

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_ancestors_for_input_path_and_workspace_dir() {
        use std::os::unix::fs::symlink;

        let dir = make_tmp_dir("sym_ancestor");
        let app_data = dir.join("app_data");
        let real_parent = dir.join("real_parent");
        let real_pair = real_parent.join("pair");
        let real_ws = real_parent.join("ws");
        fs::create_dir_all(&app_data).expect("mkdir");
        fs::create_dir_all(&real_pair).expect("mkdir");
        fs::create_dir_all(&real_ws).expect("mkdir");
        fs::write(real_ws.join(DINSAR_MANIFEST_FILENAME), b"{}").expect("write");

        let link_parent = dir.join("link_parent");
        symlink(&real_parent, &link_parent).expect("symlink");

        let err_prep = prepare_hyp3_pair_sync(
            &app_data,
            None,
            &Hyp3DinsarPrepareRequest {
                input_path: link_parent.join("pair").to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_prep.code, "DINSAR_UNSAFE_PATH");

        let err_render = render_overlay_sync(
            &app_data,
            None,
            &Hyp3DinsarRenderRequest {
                workspace_dir: link_parent.join("ws").to_string_lossy().into_owned(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_render.code, "DINSAR_UNSAFE_PATH");

        let err_query = query_pixel_sync(
            &app_data,
            None,
            &Hyp3DinsarPixelQueryRequest {
                workspace_dir: link_parent.join("ws").to_string_lossy().into_owned(),
                lat: 28.6,
                lon: 87.38,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert_eq!(err_query.code, "DINSAR_UNSAFE_PATH");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn strips_linux_appimage_appdir_entries_from_fallback_path() {
        let raw = "/tmp/.mount_EOStag123/usr/bin:/usr/local/bin:/tmp/.mount_EOStag123/bin:/usr/bin";
        // No-op when neither APPIMAGE nor APPDIR is set.
        assert_eq!(strip_appdir_from_path_str(raw, None, None), None);
        // Active AppImage strips all segments under APPDIR while preserving host directories.
        assert_eq!(
            strip_appdir_from_path_str(
                raw,
                Some("/home/user/EOStage.AppImage"),
                Some("/tmp/.mount_EOStag123/"),
            ),
            Some("/usr/local/bin:/usr/bin".to_owned())
        );
        // Only AppImage entries yields empty cleaned string.
        assert_eq!(
            strip_appdir_from_path_str(
                "/tmp/.mount_EOStag123/usr/bin",
                Some("/home/user/EOStage.AppImage"),
                Some("/tmp/.mount_EOStag123"),
            ),
            Some(String::new())
        );
    }

    #[test]
    fn query_pixel_cfg_preserves_omitted_mask_options_as_null_and_passes_explicit_values() {
        let ws = Path::new("/tmp/dinsar_ws_demo");
        let omitted = build_query_pixel_worker_cfg(
            ws,
            &Hyp3DinsarPixelQueryRequest {
                workspace_dir: ws.to_string_lossy().into_owned(),
                lat: 28.6012,
                lon: 87.3815,
                min_coherence: None,
                apply_water_mask: None,
            },
        )
        .expect("omitted options must serialize as null");
        assert!(omitted["min_coherence"].is_null());
        assert!(omitted["apply_water_mask"].is_null());

        let explicit = build_query_pixel_worker_cfg(
            ws,
            &Hyp3DinsarPixelQueryRequest {
                workspace_dir: ws.to_string_lossy().into_owned(),
                lat: 28.6012,
                lon: 87.3815,
                min_coherence: Some(0.4),
                apply_water_mask: Some(false),
            },
        )
        .expect("explicit options must pass through");
        assert_eq!(explicit["min_coherence"], serde_json::json!(0.4));
        assert_eq!(explicit["apply_water_mask"], serde_json::json!(false));

        let invalid = build_query_pixel_worker_cfg(
            ws,
            &Hyp3DinsarPixelQueryRequest {
                workspace_dir: ws.to_string_lossy().into_owned(),
                lat: 28.6012,
                lon: 87.3815,
                min_coherence: Some(1.5),
                apply_water_mask: None,
            },
        )
        .unwrap_err();
        assert_eq!(invalid.code, "DINSAR_INVALID_PARAM");
    }

    #[test]
    fn validate_pair_dir_does_not_borrow_companion_corr_or_txt_from_other_pair() {
        let dir = make_tmp_dir("multi_pair_isolation");
        // Pair A has unw_phase only (missing A_corr.tif), while Pair B has B_corr.tif and B.txt.
        fs::write(dir.join("pairA_unw_phase.tif"), b"stub").expect("write");
        fs::write(dir.join("pairB_unw_phase.tif"), b"stub").expect("write");
        fs::write(dir.join("pairB_corr.tif"), b"stub").expect("write");
        fs::write(dir.join("pairB.txt"), b"Baseline: 99.0\n").expect("write");

        let err = validate_hyp3_pair_dir_files(&dir).unwrap_err();
        assert_eq!(err.code, "DINSAR_MISSING_CORR");

        // Once pairA_corr.tif exists, pairA must NOT borrow pairB.txt metadata!
        fs::write(dir.join("pairA_corr.tif"), b"stub").expect("write");
        let meta = validate_hyp3_pair_dir_files(&dir).expect("pairA valid");
        assert!(meta.is_none(), "pairA must not borrow pairB.txt");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_json_roundtrip_matches_shared_contract_verbatim() {
        let prep_json = serde_json::json!({
            "input_path": "/tmp/demo_pair",
            "output_dir": null,
            "layer_kind": "los_displacement",
            "colormap": "vik",
            "min_coherence": 0.25,
            "apply_water_mask": true,
            "fringe_scale": 1.0,
            "stretch_vabs_mm": null,
            "ref_lat": null,
            "ref_lon": null
        });
        let prep: Hyp3DinsarPrepareRequest =
            serde_json::from_value(prep_json).expect("deserialize prepare request");
        assert_eq!(prep.layer_kind.as_deref(), Some("los_displacement"));
        assert_eq!(prep.min_coherence, Some(0.25));

        let result_json = serde_json::json!({
            "pair_id": "S1AA_20250101T001100_20250113T001100_VVP012_INT80_G_ueF_xxxx",
            "workspace_dir": "/tmp/out",
            "manifest_path": "/tmp/out/dinsar_pair_manifest.json",
            "source_kind": "hyp3_dinsar",
            "active_layer_kind": "los_displacement",
            "colormap": "vik",
            "unit": "mm",
            "wrapped_source": "native_wrapped_tif",
            "fringe_scale": 1.0,
            "fringe_mm": 27.73288,
            "wavelength_mm": 55.465763,
            "applied_min_coherence": 0.25,
            "applied_water_mask": true,
            "overlay_png_path": "/tmp/out/los_displacement_3857.png",
            "overlay_data_url": "data:image/png;base64,AAAA",
            "los_displacement_tif": "/tmp/out/los_displacement_mm.tif",
            "wrapped_phase_tif": "/tmp/out/wrapped_phase_rad.tif",
            "coherence_tif": "/tmp/out/coherence.tif",
            "dem_tif": "/tmp/out/dem.tif",
            "bounds_wgs84": [87.0, 28.1, 87.9, 29.1],
            "corners_wgs84": [[87.0, 29.1], [87.9, 29.1], [87.9, 28.1], [87.0, 28.1]],
            "width": 1200,
            "height": 900,
            "reference_lat": 28.51,
            "reference_lon": 87.62,
            "reference_row": 123,
            "reference_col": 456,
            "reference_granule": "S1A_IW_SLC__1SDV_20250101T001100",
            "secondary_granule": "S1A_IW_SLC__1SDV_20250113T001100",
            "reference_date": "2025-01-01",
            "secondary_date": "2025-01-13",
            "pass_direction": "DESCENDING",
            "baseline_m": 42.5,
            "resolution_m": 80.0,
            "stats": {
                "min_mm": -1062.4,
                "max_mm": 758.2,
                "mean_mm": -18.5,
                "p2_mm": -412.0,
                "p98_mm": 288.0,
                "display_vabs_mm": 420.0,
                "median_coherence": 0.78,
                "valid_pixels": 540210,
                "total_pixels": 812000,
                "valid_ratio": 0.665
            },
            "alignment": {
                "rms_m": 0.12,
                "tested_pts": 25,
                "exact_roundtrip": 25
            }
        });
        let pair_res: Hyp3DinsarPairResult =
            serde_json::from_value(result_json.clone()).expect("deserialize pair result");
        let re_encoded = serde_json::to_value(&pair_res).expect("re-serialize pair result");
        assert_eq!(re_encoded, result_json);

        let pixel_json = serde_json::json!({
            "status": "ok",
            "lat": 28.6012,
            "lon": 87.3815,
            "row": 341,
            "col": 512,
            "los_displacement_mm": -842.35,
            "unwrapped_phase_rad": 190.84,
            "wrapped_phase_rad": 2.34,
            "coherence": 0.812,
            "dem_m": 4312.5,
            "masked": false,
            "reference_lat": 28.51,
            "reference_lon": 87.62
        });
        let px_res: Hyp3DinsarPixelQueryResult =
            serde_json::from_value(pixel_json.clone()).expect("deserialize pixel result");
        assert_eq!(
            serde_json::to_value(&px_res).expect("re-serialize pixel result"),
            pixel_json
        );
    }
}
