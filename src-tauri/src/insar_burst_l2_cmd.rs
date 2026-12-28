//! Tauri command orchestration for local pure-Rust Sentinel-1 single-burst
//! TOPS D-InSAR interferometry (`crates/insar-burst-l2`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use insar_burst_l2::{
    parse_burst_xml_file, preflight_burst_pair,
    preflight_local_sbas_stack as engine_preflight_sbas, preflight_multi_burst_pair,
    preflight_multi_subswath_pair, run_local_sbas_stack as engine_run_sbas, run_multi_burst_dinsar,
    run_multi_subswath_dinsar, run_single_burst_dinsar, BurstIfgQcReport, BurstIfgRequest,
    BurstPairPaths, EsdConfig, GeocodeConfig, LocalEpochBurstInput,
    LocalSbasStackRequest as EngineSbasRequest, LocalStackNetworkConfig, MultiBurstIfgRequest,
    MultiSubswathIfgRequest, PreflightPlan, SbasNetworkPlan, SbasStackReport,
    SubswathBurstPairInput, SubswathMergeConfig, UnwrapConfig, UnwrapMethod,
    DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
};
use serde::{Deserialize, Serialize};

use crate::error::ShellError;
use crate::hyp3::shell_err;
use crate::insar_mintpy::encode_safe_png_data_url;
use crate::insar_project::{
    resolve_canonical_project_root, update_project_recipe, BurstPairInputPaths,
    InsarProjectRuntimeState, InsarProjectUpdateRecipeRequest, LocalBurstRunSignature,
    LocalSbasEpochInput, LocalSbasStackSignature, SubswathBurstGroup, L2_RUN_SIGNATURE_FILENAME,
    L2_SBAS_SIGNATURE_FILENAME, L2_SBAS_SIGNATURE_SCHEMA_VERSION,
};

pub const L2_BURST_PROGRESS_EVENT: &str = "insar:l2-burst-progress";
pub const L2_SBAS_PROGRESS_EVENT: &str = "insar:l2-sbas-progress";

static SBAS_CANCEL_FLAGS: OnceLock<Mutex<HashMap<String, Arc<AtomicBool>>>> = OnceLock::new();
static DINSAR_ACTIVE_RUNS: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();

fn sbas_cancel_registry() -> &'static Mutex<HashMap<String, Arc<AtomicBool>>> {
    SBAS_CANCEL_FLAGS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn dinsar_active_registry() -> &'static Mutex<HashSet<String>> {
    DINSAR_ACTIVE_RUNS.get_or_init(|| Mutex::new(HashSet::new()))
}

pub(crate) struct DinsarRunGuard {
    project_id: String,
}

impl Drop for DinsarRunGuard {
    fn drop(&mut self) {
        if let Ok(mut reg) = dinsar_active_registry().lock() {
            reg.remove(&self.project_id);
        }
    }
}

pub(crate) fn try_claim_dinsar_run(project_id: &str) -> Result<DinsarRunGuard, ShellError> {
    let mut reg = dinsar_active_registry().lock().map_err(|_| {
        shell_err(
            "INSAR_L2_LOCK_ERROR",
            "Failed to acquire D-InSAR run registry lock.",
        )
    })?;
    if !reg.insert(project_id.to_owned()) {
        return Err(shell_err(
            "INSAR_L2_BUSY",
            "Another local burst D-InSAR run is already active for this project.",
        ));
    }
    Ok(DinsarRunGuard {
        project_id: project_id.to_owned(),
    })
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LocalBurstIfgRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
    pub master_tiff: String,
    pub master_xml: String,
    pub secondary_tiff: String,
    pub secondary_xml: String,
    #[serde(default)]
    pub dem_path: Option<String>,
    #[serde(default)]
    pub master_eof: Option<String>,
    #[serde(default)]
    pub secondary_eof: Option<String>,
    #[serde(default)]
    pub multilook_range: Option<usize>,
    #[serde(default)]
    pub multilook_azimuth: Option<usize>,
    #[serde(default)]
    pub write_rslc: Option<bool>,
    #[serde(default)]
    pub goldstein_enabled: Option<bool>,
    #[serde(default)]
    pub goldstein_alpha_mode: Option<String>,
    #[serde(default)]
    pub goldstein_alpha: Option<f64>,
    #[serde(default)]
    pub unwrap_method: Option<String>,
    #[serde(default)]
    pub unwrap_coherence_threshold: Option<f64>,
    #[serde(default)]
    pub unwrap_min_component_pixels: Option<usize>,
    #[serde(default)]
    pub geocode_enabled: Option<bool>,
    #[serde(default)]
    pub geocode_resolution_deg: Option<f64>,
    #[serde(default)]
    pub overwrite: Option<bool>,
    #[serde(default)]
    pub allow_zero_temporal_baseline: Option<bool>,
    #[serde(default)]
    pub extra_burst_pairs: Vec<BurstPairInputPaths>,
    #[serde(default)]
    pub subswath_groups: Vec<SubswathBurstGroup>,
    #[serde(default)]
    pub esd_enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalBurstPreflightResponse {
    pub plan: PreflightPlan,
    pub output_dir_preview: Option<String>,
    pub rslc_dir_preview: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalBurstIfgRunResponse {
    pub output_dir: String,
    pub rslc_dir: Option<String>,
    pub qc_report: BurstIfgQcReport,
    pub wrapped_phase_preview_data_url: Option<String>,
    pub coherence_preview_data_url: Option<String>,
    pub filtered_phase_preview_data_url: Option<String>,
    pub unwrapped_phase_preview_data_url: Option<String>,
    pub los_displacement_preview_data_url: Option<String>,
    pub map_overlay_los_3857_data_url: Option<String>,
    pub map_overlay_phase_3857_data_url: Option<String>,
    pub map_overlay_coh_3857_data_url: Option<String>,
    pub geocoded_wgs84_bbox: Option<[f64; 4]>,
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

pub(crate) fn validate_input_file_path(label: &str, raw: &str) -> Result<PathBuf, ShellError> {
    if raw.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            &format!("{label} must be a non-empty path without control characters."),
        ));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            &format!("{label} must be a non-empty path without control characters."),
        ));
    }
    let normalized = crate::workspace_commands::strip_windows_verbatim_disk_prefix(trimmed)
        .map_err(|_| {
            shell_err(
                "INSAR_L2_UNSAFE_PATH",
                &format!("{label} must not use UNC or device path prefixes."),
            )
        })?;
    if normalized.starts_with("\\\\") || normalized.starts_with("//") {
        return Err(shell_err(
            "INSAR_L2_UNSAFE_PATH",
            &format!("{label} must not use UNC or device path prefixes."),
        ));
    }
    let path = PathBuf::from(&normalized);
    if !path.is_absolute() {
        return Err(shell_err(
            "INSAR_L2_UNSAFE_PATH",
            &format!("{label} must be an absolute path."),
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(shell_err(
            "INSAR_L2_UNSAFE_PATH",
            &format!("{label} must not contain parent traversal segments (`..`)."),
        ));
    }
    // Check every existing ancestor component with symlink_metadata (not just the final file).
    let mut accum = PathBuf::new();
    let total_components = path.components().count();
    for (idx, comp) in path.components().enumerate() {
        accum.push(comp.as_os_str());
        if idx + 1 >= total_components {
            break;
        }
        if let Ok(md) = fs::symlink_metadata(&accum) {
            if md.file_type().is_symlink() && !is_macos_system_root_symlink(&accum) {
                return Err(shell_err(
                    "INSAR_L2_UNSAFE_PATH",
                    &format!("{label} must not traverse a symlinked directory."),
                ));
            }
        }
    }
    let meta = fs::symlink_metadata(&path).map_err(|_| {
        shell_err(
            "INSAR_L2_INPUT_NOT_FOUND",
            &format!("{label} does not exist on disk."),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(shell_err(
            "INSAR_L2_UNSAFE_PATH",
            &format!("{label} must be a regular non-symlink file."),
        ));
    }
    Ok(path)
}

pub(crate) fn validate_optional_input_file(
    label: &str,
    raw: Option<&str>,
) -> Result<Option<PathBuf>, ShellError> {
    let Some(raw_val) = raw else {
        return Ok(None);
    };
    if raw_val.chars().any(char::is_control) {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            &format!("{label} must not contain control characters."),
        ));
    }
    let val = raw_val.trim();
    if val.is_empty() {
        return Ok(None);
    }
    validate_input_file_path(label, val).map(Some)
}

fn sanitize_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "burst".to_owned()
    } else {
        trimmed.chars().take(80).collect()
    }
}

pub(crate) fn derive_output_slugs(
    master_xml: &Path,
    master_tiff: &Path,
    secondary_xml: &Path,
    secondary_tiff: &Path,
    total_bursts: usize,
) -> Result<(String, String), ShellError> {
    let m_meta = parse_burst_xml_file(master_xml, Some(master_tiff), None).map_err(|e| {
        shell_err(
            "INSAR_L2_XML_PARSE_FAILED",
            &format!("Master burst metadata error: {e}"),
        )
    })?;
    let s_meta = parse_burst_xml_file(secondary_xml, Some(secondary_tiff), None).map_err(|e| {
        shell_err(
            "INSAR_L2_XML_PARSE_FAILED",
            &format!("Secondary burst metadata error: {e}"),
        )
    })?;
    let rel_id = m_meta
        .relative_burst_id
        .map(|id| format!("{id:06}"))
        .unwrap_or_else(|| format!("b{:02}", m_meta.burst_index));
    let raw_pair_slug = if total_bursts > 1 {
        format!(
            "{}_{}_{}_{}_{}_nb{total_bursts}",
            m_meta.acquisition_date_compact(),
            s_meta.acquisition_date_compact(),
            m_meta.subswath.as_str(),
            rel_id,
            m_meta.polarization.as_str(),
        )
    } else {
        format!(
            "{}_{}_{}_{}_{}",
            m_meta.acquisition_date_compact(),
            s_meta.acquisition_date_compact(),
            m_meta.subswath.as_str(),
            rel_id,
            m_meta.polarization.as_str(),
        )
    };
    let pair_slug = sanitize_slug(&raw_pair_slug);
    let rslc_slug = sanitize_slug(&format!(
        "{}_{}_orb{}",
        rel_id,
        s_meta.acquisition_date_compact(),
        s_meta.absolute_orbit,
    ));
    Ok((pair_slug, rslc_slug))
}

pub(crate) fn resolve_contained_output_dir(
    canon_root: &Path,
    bucket_name: &str,
    slug: &str,
    create_bucket: bool,
) -> Result<PathBuf, ShellError> {
    let bucket = canon_root.join(bucket_name);
    if let Ok(meta) = fs::symlink_metadata(&bucket) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(shell_err(
                "INSAR_L2_UNSAFE_PATH",
                &format!("Project bucket `{bucket_name}` must not be a symlink or file."),
            ));
        }
    } else if create_bucket {
        fs::create_dir_all(&bucket).map_err(|e| {
            shell_err(
                "INSAR_L2_IO_ERROR",
                &format!("Failed to create `{bucket_name}` directory: {e}"),
            )
        })?;
    }
    let safe_slug = sanitize_slug(slug);
    let target = bucket.join(&safe_slug);
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            return Err(shell_err(
                "INSAR_L2_UNSAFE_PATH",
                &format!("Output path `{safe_slug}` must not be a symlink."),
            ));
        }
    }
    // Verify canonical containment when bucket already exists on disk.
    if bucket.exists() {
        let canon_bucket = fs::canonicalize(&bucket).map_err(|e| {
            shell_err(
                "INSAR_L2_UNSAFE_PATH",
                &format!("Failed to canonicalize `{bucket_name}`: {e}"),
            )
        })?;
        if !canon_bucket.starts_with(canon_root) {
            return Err(shell_err(
                "INSAR_L2_UNSAFE_PATH",
                &format!("Bucket `{bucket_name}` escapes canonical project root."),
            ));
        }
        return Ok(canon_bucket.join(safe_slug));
    }
    Ok(target)
}

fn build_burst_request(
    req: &LocalBurstIfgRequest,
    out_dir: PathBuf,
    rslc_dir: Option<PathBuf>,
    default_overwrite: bool,
) -> Result<BurstIfgRequest, ShellError> {
    let master_tiff = validate_input_file_path("master_tiff", &req.master_tiff)?;
    let master_xml = validate_input_file_path("master_xml", &req.master_xml)?;
    let secondary_tiff = validate_input_file_path("secondary_tiff", &req.secondary_tiff)?;
    let secondary_xml = validate_input_file_path("secondary_xml", &req.secondary_xml)?;
    let dem_path = validate_optional_input_file("dem_path", req.dem_path.as_deref())?;
    let master_eof = validate_optional_input_file("master_eof", req.master_eof.as_deref())?;
    let secondary_eof =
        validate_optional_input_file("secondary_eof", req.secondary_eof.as_deref())?;

    let mut burst_req = BurstIfgRequest::new(
        master_tiff,
        master_xml,
        secondary_tiff,
        secondary_xml,
        out_dir,
    );
    burst_req.dem_path = dem_path;
    burst_req.master_eof = master_eof;
    burst_req.secondary_eof = secondary_eof;
    burst_req.multilook_range = req.multilook_range.unwrap_or(10);
    burst_req.multilook_azimuth = req.multilook_azimuth.unwrap_or(2);
    let write_rslc = req.write_rslc.unwrap_or(true) && rslc_dir.is_some();
    burst_req.write_rslc = write_rslc;
    burst_req.rslc_output_dir = if write_rslc { rslc_dir } else { None };
    burst_req.overwrite = req.overwrite.unwrap_or(default_overwrite);
    burst_req.allow_zero_temporal_baseline = req.allow_zero_temporal_baseline.unwrap_or(false);
    burst_req.goldstein.enabled = req.goldstein_enabled.unwrap_or(true);
    let alpha_mode = req
        .goldstein_alpha_mode
        .as_deref()
        .unwrap_or("adaptive")
        .trim();
    if let Some(raw_alpha) = req.goldstein_alpha {
        if !raw_alpha.is_finite() || !(0.0..=1.0).contains(&raw_alpha) {
            return Err(shell_err(
                "INSAR_L2_INVALID_INPUT",
                &format!("goldstein_alpha must be finite and in [0.0, 1.0], got {raw_alpha}."),
            ));
        }
    }
    burst_req.goldstein.alpha_override = if alpha_mode.eq_ignore_ascii_case("fixed") {
        Some(req.goldstein_alpha.unwrap_or(0.5))
    } else if alpha_mode.eq_ignore_ascii_case("adaptive") {
        None
    } else {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            &format!("goldstein_alpha_mode must be 'adaptive' or 'fixed', got '{alpha_mode}'."),
        ));
    };
    let raw_unw_method = req.unwrap_method.as_deref().unwrap_or("mcf").trim();
    burst_req.unwrap.method = insar_burst_l2::UnwrapMethod::parse(raw_unw_method)
        .map_err(|e| shell_err("INSAR_L2_INVALID_INPUT", &e.to_string()))?;
    burst_req.unwrap.coherence_threshold = req.unwrap_coherence_threshold.unwrap_or(0.25);
    burst_req.unwrap.min_component_pixels = req.unwrap_min_component_pixels.unwrap_or(64);
    burst_req.geocode.enabled = req.geocode_enabled.unwrap_or(true);
    burst_req.geocode.resolution_deg = req
        .geocode_resolution_deg
        .unwrap_or(insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG);
    // Desktop workbench renders a crisp theme-aware React colorbar below pure data PNGs.
    burst_req.include_preview_legend = false;
    Ok(burst_req)
}

const MAX_EXTRA_BURST_PAIRS: usize = 8;

fn validate_extra_burst_pairs_count(pairs: &[BurstPairInputPaths]) -> Result<(), ShellError> {
    if pairs.len() > MAX_EXTRA_BURST_PAIRS {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            &format!(
                "At most {MAX_EXTRA_BURST_PAIRS} adjacent extra burst pairs are supported (got {}).",
                pairs.len()
            ),
        ));
    }
    Ok(())
}

pub(crate) fn validate_subswath_groups(
    groups: &[SubswathBurstGroup],
) -> Result<Vec<(String, Vec<BurstPairPaths>)>, ShellError> {
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    if !(2..=3).contains(&groups.len()) {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            &format!(
                "Multi-subswath processing requires 2 or 3 distinct subswaths (IW1/IW2/IW3), got {}.",
                groups.len()
            ),
        ));
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(groups.len());
    for (gidx, grp) in groups.iter().enumerate() {
        let sw = grp.subswath.trim().to_ascii_uppercase();
        if !matches!(sw.as_str(), "IW1" | "IW2" | "IW3") {
            return Err(shell_err(
                "INSAR_L2_INVALID_INPUT",
                &format!(
                    "subswath_groups[{gidx}].subswath must be IW1, IW2, or IW3 (got '{}').",
                    grp.subswath
                ),
            ));
        }
        if !seen.insert(sw.clone()) {
            return Err(shell_err(
                "INSAR_L2_INVALID_INPUT",
                &format!("Duplicate subswath `{sw}` in subswath_groups."),
            ));
        }
        if grp.pairs.is_empty() || grp.pairs.len() > 9 {
            return Err(shell_err(
                "INSAR_L2_INVALID_INPUT",
                &format!(
                    "Subswath `{sw}` must contain 1..=9 burst pairs (got {}).",
                    grp.pairs.len()
                ),
            ));
        }
        let mut pairs = Vec::with_capacity(grp.pairs.len());
        for (pidx, p) in grp.pairs.iter().enumerate() {
            let mt = validate_input_file_path(
                &format!("subswath_groups[{gidx}].pairs[{pidx}].master_tiff"),
                &p.master_tiff,
            )?;
            let mx = validate_input_file_path(
                &format!("subswath_groups[{gidx}].pairs[{pidx}].master_xml"),
                &p.master_xml,
            )?;
            let st = validate_input_file_path(
                &format!("subswath_groups[{gidx}].pairs[{pidx}].secondary_tiff"),
                &p.secondary_tiff,
            )?;
            let sx = validate_input_file_path(
                &format!("subswath_groups[{gidx}].pairs[{pidx}].secondary_xml"),
                &p.secondary_xml,
            )?;
            pairs.push(BurstPairPaths {
                master_tiff: mt,
                master_xml: mx,
                secondary_tiff: st,
                secondary_xml: sx,
                master_burst_selector: None,
                secondary_burst_selector: None,
            });
        }
        out.push((sw, pairs));
    }
    out.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(out)
}

fn build_multi_subswath_request(
    primary: &BurstIfgRequest,
    req: &LocalBurstIfgRequest,
    validated_groups: Vec<(String, Vec<BurstPairPaths>)>,
) -> MultiSubswathIfgRequest {
    let geo_res = req
        .geocode_resolution_deg
        .unwrap_or(DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG);
    MultiSubswathIfgRequest {
        subswaths: validated_groups
            .into_iter()
            .map(|(subswath, pairs)| SubswathBurstPairInput { subswath, pairs })
            .collect(),
        master_eof: primary.master_eof.clone(),
        secondary_eof: primary.secondary_eof.clone(),
        dem_path: primary.dem_path.clone(),
        output_dir: primary.output_dir.clone(),
        multilook_range: primary.multilook_range,
        multilook_azimuth: primary.multilook_azimuth,
        coherence_window_range: primary.coherence_window_range,
        coherence_window_azimuth: primary.coherence_window_azimuth,
        geometry_mode: primary.geometry_mode,
        sinc_window: primary.sinc_window,
        allow_zero_temporal_baseline: primary.allow_zero_temporal_baseline,
        overwrite: primary.overwrite,
        include_preview_legend: false,
        goldstein: primary.goldstein,
        unwrap: primary.unwrap,
        geocode: GeocodeConfig {
            enabled: true,
            resolution_deg: geo_res,
            export_mintpy_geometry: true,
            target_grid: None,
        },
        esd: EsdConfig {
            enabled: req.esd_enabled.unwrap_or(true),
            ..EsdConfig::default()
        },
        merge: SubswathMergeConfig::default(),
        export_mintpy_compat: false,
        mintpy_pair_dir: None,
    }
}

use sha2::{Digest, Sha256};

/// Canonical collision-free slug shared by desktop IPC and Zhiwei assistant for
/// multi-subswath (`IW1+IW2+IW3`) outputs.
pub(crate) fn derive_multi_subswath_slug(
    groups: &[SubswathBurstGroup],
    master_date: &str,
    secondary_date: &str,
    polarization: &str,
) -> String {
    let mut sorted: Vec<&SubswathBurstGroup> = groups.iter().collect();
    sorted.sort_by(|a, b| {
        a.subswath
            .trim()
            .to_ascii_uppercase()
            .cmp(&b.subswath.trim().to_ascii_uppercase())
    });
    let sw_label: Vec<String> = sorted
        .iter()
        .map(|g| g.subswath.trim().to_ascii_uppercase())
        .collect();
    let feed_lp = |h: &mut Sha256, s: &str| {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    };
    let mut hasher = Sha256::new();
    feed_lp(&mut hasher, &polarization.trim().to_ascii_uppercase());
    hasher.update((sorted.len() as u64).to_le_bytes());
    for grp in &sorted {
        feed_lp(&mut hasher, &grp.subswath.trim().to_ascii_uppercase());
        let mut pair_tuples: Vec<(String, String, String, String)> = grp
            .pairs
            .iter()
            .map(|p| {
                let norm = |s: &str| s.trim().replace('\\', "/");
                (
                    norm(&p.master_tiff),
                    norm(&p.master_xml),
                    norm(&p.secondary_tiff),
                    norm(&p.secondary_xml),
                )
            })
            .collect();
        pair_tuples.sort();
        hasher.update((pair_tuples.len() as u64).to_le_bytes());
        for (mt, mx, st, sx) in pair_tuples {
            feed_lp(&mut hasher, &mt);
            feed_lp(&mut hasher, &mx);
            feed_lp(&mut hasher, &st);
            feed_lp(&mut hasher, &sx);
        }
    }
    let digest = hasher.finalize();
    let hash8 = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    sanitize_slug(&format!(
        "{master_date}_{secondary_date}_{}_{}_sw{}_{hash8}",
        polarization.trim().to_ascii_uppercase(),
        sw_label.join("_"),
        sorted.len(),
    ))
}

pub(crate) fn derive_multi_subswath_slug_from_groups(
    groups: &[(String, Vec<BurstPairPaths>)],
) -> Result<String, ShellError> {
    let first = groups
        .first()
        .and_then(|(_, p)| p.first())
        .ok_or_else(|| shell_err("INSAR_L2_INVALID_INPUT", "subswath_groups is empty."))?;
    let m_meta =
        parse_burst_xml_file(&first.master_xml, Some(&first.master_tiff), None).map_err(|e| {
            shell_err(
                "INSAR_L2_XML_PARSE_FAILED",
                &format!("Master burst metadata error: {e}"),
            )
        })?;
    let s_meta = parse_burst_xml_file(&first.secondary_xml, Some(&first.secondary_tiff), None)
        .map_err(|e| {
            shell_err(
                "INSAR_L2_XML_PARSE_FAILED",
                &format!("Secondary burst metadata error: {e}"),
            )
        })?;
    let sig_groups: Vec<SubswathBurstGroup> = groups
        .iter()
        .map(|(sw, pairs)| SubswathBurstGroup {
            subswath: sw.clone(),
            pairs: pairs
                .iter()
                .map(|p| BurstPairInputPaths {
                    master_tiff: p.master_tiff.to_string_lossy().into_owned(),
                    master_xml: p.master_xml.to_string_lossy().into_owned(),
                    secondary_tiff: p.secondary_tiff.to_string_lossy().into_owned(),
                    secondary_xml: p.secondary_xml.to_string_lossy().into_owned(),
                })
                .collect(),
        })
        .collect();
    Ok(derive_multi_subswath_slug(
        &sig_groups,
        &m_meta.acquisition_date_compact(),
        &s_meta.acquisition_date_compact(),
        m_meta.polarization.as_str(),
    ))
}

/// Performs read-only preflight validation of a local Sentinel-1 burst pair.
pub fn preflight_local_burst_ifg(
    project_state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &LocalBurstIfgRequest,
) -> Result<LocalBurstPreflightResponse, ShellError> {
    validate_extra_burst_pairs_count(&req.extra_burst_pairs)?;
    let validated_sw = validate_subswath_groups(&req.subswath_groups)?;
    let is_multi_sw = validated_sw.len() >= 2;
    let master_tiff = validate_input_file_path("master_tiff", &req.master_tiff)?;
    let master_xml = validate_input_file_path("master_xml", &req.master_xml)?;
    let secondary_tiff = validate_input_file_path("secondary_tiff", &req.secondary_tiff)?;
    let secondary_xml = validate_input_file_path("secondary_xml", &req.secondary_xml)?;

    let total_bursts = 1 + req.extra_burst_pairs.len();
    let (pair_slug, rslc_slug) = if is_multi_sw {
        (
            derive_multi_subswath_slug_from_groups(&validated_sw)?,
            String::new(),
        )
    } else {
        derive_output_slugs(
            &master_xml,
            &master_tiff,
            &secondary_xml,
            &secondary_tiff,
            total_bursts,
        )?
    };

    let has_project = req
        .project_id
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
        || req
            .root_dir
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty());

    let effective_write_rslc =
        req.write_rslc.unwrap_or(true) && req.extra_burst_pairs.is_empty() && !is_multi_sw;
    let (out_dir, rslc_dir, out_preview, rslc_preview) = if has_project {
        let (_pid, canon_root) = resolve_canonical_project_root(
            project_state,
            data_dir,
            req.project_id.as_deref(),
            req.root_dir.as_deref(),
        )?;
        let out = resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", &pair_slug, false)?;
        let rslc = if effective_write_rslc {
            Some(resolve_contained_output_dir(
                &canon_root,
                "02_RSLC_Pool",
                &rslc_slug,
                false,
            )?)
        } else {
            None
        };
        let out_s = Some(out.to_string_lossy().into_owned());
        let rslc_s = rslc.as_ref().map(|p| p.to_string_lossy().into_owned());
        (out, rslc, out_s, rslc_s)
    } else {
        // Read-only preflight without a project uses a non-existent synthetic path.
        let virtual_out = std::env::temp_dir().join(format!("eostage_preflight_{pair_slug}"));
        (virtual_out, None, None, None)
    };

    let burst_req = build_burst_request(req, out_dir, rslc_dir, true)?;
    let plan = if is_multi_sw {
        let ms = build_multi_subswath_request(&burst_req, req, validated_sw);
        preflight_multi_subswath_pair(&ms)
    } else if req.extra_burst_pairs.is_empty() {
        preflight_burst_pair(&burst_req)
    } else {
        let multi = build_multi_burst_request(&burst_req, req)?;
        preflight_multi_burst_pair(&multi)
    }
    .map_err(|e| shell_err("INSAR_L2_PREFLIGHT_FAILED", &e.to_string()))?;

    Ok(LocalBurstPreflightResponse {
        plan,
        output_dir_preview: out_preview,
        rslc_dir_preview: rslc_preview,
    })
}

pub(crate) fn write_run_signature_atomic(
    output_dir: &Path,
    canon_root: &Path,
    sig: &LocalBurstRunSignature,
) -> Result<(), ShellError> {
    let canon_out = fs::canonicalize(output_dir).map_err(|e| {
        shell_err(
            "INSAR_L2_UNSAFE_PATH",
            &format!("Failed to canonicalize burst output directory: {e}"),
        )
    })?;
    if !canon_out.starts_with(canon_root) {
        return Err(shell_err(
            "INSAR_L2_UNSAFE_PATH",
            "Burst output directory escapes canonical project root.",
        ));
    }
    let final_path = canon_out.join(L2_RUN_SIGNATURE_FILENAME);
    if let Ok(meta) = fs::symlink_metadata(&final_path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(shell_err(
                "INSAR_L2_UNSAFE_PATH",
                "Run signature path must not be a symlink or directory.",
            ));
        }
    }
    let tmp_path = canon_out.join(format!(".tmp_sig_{}.json", std::process::id()));
    let bytes = serde_json::to_vec_pretty(sig)
        .map_err(|e| shell_err("INSAR_L2_IO_ERROR", &format!("Serialize signature: {e}")))?;
    let mut file = fs::File::create(&tmp_path)
        .map_err(|e| shell_err("INSAR_L2_IO_ERROR", &format!("Create temp signature: {e}")))?;
    file.write_all(&bytes)
        .map_err(|e| shell_err("INSAR_L2_IO_ERROR", &format!("Write temp signature: {e}")))?;
    file.sync_all()
        .map_err(|e| shell_err("INSAR_L2_IO_ERROR", &format!("Sync temp signature: {e}")))?;
    drop(file);
    fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        shell_err("INSAR_L2_IO_ERROR", &format!("Commit run signature: {e}"))
    })?;
    Ok(())
}

fn build_multi_burst_request(
    primary: &BurstIfgRequest,
    req: &LocalBurstIfgRequest,
) -> Result<MultiBurstIfgRequest, ShellError> {
    validate_extra_burst_pairs_count(&req.extra_burst_pairs)?;
    let mut pairs = Vec::with_capacity(1 + req.extra_burst_pairs.len());
    pairs.push(BurstPairPaths {
        master_tiff: primary.master_tiff.clone(),
        master_xml: primary.master_xml.clone(),
        secondary_tiff: primary.secondary_tiff.clone(),
        secondary_xml: primary.secondary_xml.clone(),
        master_burst_selector: None,
        secondary_burst_selector: None,
    });
    for (idx, p) in req.extra_burst_pairs.iter().enumerate() {
        let mt = validate_input_file_path(
            &format!("extra_burst_pairs[{idx}].master_tiff"),
            &p.master_tiff,
        )?;
        let mx = validate_input_file_path(
            &format!("extra_burst_pairs[{idx}].master_xml"),
            &p.master_xml,
        )?;
        let st = validate_input_file_path(
            &format!("extra_burst_pairs[{idx}].secondary_tiff"),
            &p.secondary_tiff,
        )?;
        let sx = validate_input_file_path(
            &format!("extra_burst_pairs[{idx}].secondary_xml"),
            &p.secondary_xml,
        )?;
        pairs.push(BurstPairPaths {
            master_tiff: mt,
            master_xml: mx,
            secondary_tiff: st,
            secondary_xml: sx,
            master_burst_selector: None,
            secondary_burst_selector: None,
        });
    }
    Ok(MultiBurstIfgRequest {
        pairs,
        master_eof: primary.master_eof.clone(),
        secondary_eof: primary.secondary_eof.clone(),
        dem_path: primary.dem_path.clone(),
        output_dir: primary.output_dir.clone(),
        rslc_output_dir: primary.rslc_output_dir.clone(),
        multilook_range: primary.multilook_range,
        multilook_azimuth: primary.multilook_azimuth,
        coherence_window_range: primary.coherence_window_range,
        coherence_window_azimuth: primary.coherence_window_azimuth,
        geometry_mode: primary.geometry_mode,
        sinc_window: primary.sinc_window,
        allow_zero_temporal_baseline: primary.allow_zero_temporal_baseline,
        overwrite: primary.overwrite,
        write_rslc: false,
        include_preview_legend: false,
        goldstein: primary.goldstein,
        unwrap: primary.unwrap,
        geocode: primary.geocode,
        run_unwrap: primary.run_unwrap,
        esd: EsdConfig {
            enabled: req.esd_enabled.unwrap_or(true),
            ..EsdConfig::default()
        },
    })
}

/// Runs single-burst or consecutive multi-burst pure-Rust TOPS D-InSAR strictly inside the
/// project's canonical `03_Ifg_Stacks/` and `02_RSLC_Pool/` directories.
pub fn run_local_burst_ifg(
    app: &tauri::AppHandle,
    project_state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &LocalBurstIfgRequest,
) -> Result<LocalBurstIfgRunResponse, ShellError> {
    validate_extra_burst_pairs_count(&req.extra_burst_pairs)?;
    let validated_sw = validate_subswath_groups(&req.subswath_groups)?;
    let is_multi_sw = validated_sw.len() >= 2;
    let master_tiff = validate_input_file_path("master_tiff", &req.master_tiff)?;
    let master_xml = validate_input_file_path("master_xml", &req.master_xml)?;
    let secondary_tiff = validate_input_file_path("secondary_tiff", &req.secondary_tiff)?;
    let secondary_xml = validate_input_file_path("secondary_xml", &req.secondary_xml)?;

    let (project_id, canon_root) = resolve_canonical_project_root(
        project_state,
        data_dir,
        req.project_id.as_deref(),
        req.root_dir.as_deref(),
    )?;
    let _run_guard = try_claim_dinsar_run(&project_id)?;
    let total_bursts = 1 + req.extra_burst_pairs.len();
    let (pair_slug, rslc_slug) = if is_multi_sw {
        (
            derive_multi_subswath_slug_from_groups(&validated_sw)?,
            String::new(),
        )
    } else {
        derive_output_slugs(
            &master_xml,
            &master_tiff,
            &secondary_xml,
            &secondary_tiff,
            total_bursts,
        )?
    };

    let out_dir = resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", &pair_slug, true)?;
    let effective_write_rslc =
        req.write_rslc.unwrap_or(true) && req.extra_burst_pairs.is_empty() && !is_multi_sw;
    let rslc_dir = if effective_write_rslc {
        Some(resolve_contained_output_dir(
            &canon_root,
            "02_RSLC_Pool",
            &rslc_slug,
            true,
        )?)
    } else {
        None
    };

    let burst_req = build_burst_request(req, out_dir.clone(), rslc_dir.clone(), true)?;
    let started = Instant::now();
    let app_clone = app.clone();
    let pid_clone = project_id.clone();
    let progress_cb = move |p: insar_burst_l2::StageProgress| {
        crate::emit_host_event(
            &app_clone,
            L2_BURST_PROGRESS_EVENT,
            serde_json::json!({
                "project_id": pid_clone,
                "stage": p.stage,
                "message": p.message,
                "progress_pct": (p.fraction * 100.0).clamp(0.0, 100.0),
                "elapsed_ms": started.elapsed().as_millis() as u64,
            }),
        );
    };

    let result = if is_multi_sw {
        let ms = build_multi_subswath_request(&burst_req, req, validated_sw);
        run_multi_subswath_dinsar(&ms, Some(&progress_cb))
    } else if req.extra_burst_pairs.is_empty() {
        run_single_burst_dinsar(&burst_req, Some(&progress_cb))
    } else {
        let multi = build_multi_burst_request(&burst_req, req)?;
        run_multi_burst_dinsar(&multi, Some(&progress_cb))
    }
    .map_err(|e| shell_err("INSAR_L2_RUN_FAILED", &e.to_string()))?;

    let sig = LocalBurstRunSignature {
        master_tiff: req.master_tiff.trim().to_owned(),
        master_xml: req.master_xml.trim().to_owned(),
        secondary_tiff: req.secondary_tiff.trim().to_owned(),
        secondary_xml: req.secondary_xml.trim().to_owned(),
        dem_path: req
            .dem_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        master_eof: req
            .master_eof
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        secondary_eof: req
            .secondary_eof
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
        multilook_range: burst_req.multilook_range,
        multilook_azimuth: burst_req.multilook_azimuth,
        write_rslc: effective_write_rslc,
        goldstein_enabled: burst_req.goldstein.enabled,
        goldstein_alpha_mode: if burst_req.goldstein.alpha_override.is_some() {
            "fixed".to_owned()
        } else {
            "adaptive".to_owned()
        },
        goldstein_alpha: burst_req.goldstein.alpha_override.unwrap_or(0.5),
        unwrap_method: Some(burst_req.unwrap.method.as_str().to_owned()),
        unwrap_coherence_threshold: burst_req.unwrap.coherence_threshold,
        unwrap_min_component_pixels: burst_req.unwrap.min_component_pixels,
        geocode_enabled: if is_multi_sw {
            true
        } else {
            burst_req.geocode.enabled
        },
        geocode_resolution_deg: if is_multi_sw {
            req.geocode_resolution_deg
                .unwrap_or(DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG)
        } else {
            burst_req.geocode.resolution_deg
        },
        extra_burst_pairs: req
            .extra_burst_pairs
            .iter()
            .map(|p| BurstPairInputPaths {
                master_tiff: p.master_tiff.trim().to_owned(),
                master_xml: p.master_xml.trim().to_owned(),
                secondary_tiff: p.secondary_tiff.trim().to_owned(),
                secondary_xml: p.secondary_xml.trim().to_owned(),
            })
            .collect(),
        subswath_groups: {
            let mut g_sig: Vec<SubswathBurstGroup> = req
                .subswath_groups
                .iter()
                .map(|g| SubswathBurstGroup {
                    subswath: g.subswath.trim().to_ascii_uppercase(),
                    pairs: g
                        .pairs
                        .iter()
                        .map(|p| BurstPairInputPaths {
                            master_tiff: p.master_tiff.trim().to_owned(),
                            master_xml: p.master_xml.trim().to_owned(),
                            secondary_tiff: p.secondary_tiff.trim().to_owned(),
                            secondary_xml: p.secondary_xml.trim().to_owned(),
                        })
                        .collect(),
                })
                .collect();
            g_sig.sort_by(|a, b| a.subswath.cmp(&b.subswath));
            g_sig
        },
        esd_enabled: req.esd_enabled.unwrap_or(true),
    };
    write_run_signature_atomic(&result.output_dir, &canon_root, &sig)?;

    let wrapped_phase_preview_data_url =
        encode_safe_png_data_url(&result.wrapped_phase_preview_png, Some(&canon_root));
    let coherence_preview_data_url =
        encode_safe_png_data_url(&result.coherence_preview_png, Some(&canon_root));
    let filtered_phase_preview_data_url = result
        .filtered_phase_preview_png
        .as_deref()
        .and_then(|p| encode_safe_png_data_url(p, Some(&canon_root)));
    let unwrapped_phase_preview_data_url = result
        .unwrapped_phase_preview_png
        .as_deref()
        .and_then(|p| encode_safe_png_data_url(p, Some(&canon_root)));
    let los_displacement_preview_data_url = result
        .los_displacement_preview_png
        .as_deref()
        .and_then(|p| encode_safe_png_data_url(p, Some(&canon_root)));
    let map_overlay_los_3857_data_url = result
        .los_displacement_map_3857_png
        .as_deref()
        .and_then(|p| encode_safe_png_data_url(p, Some(&canon_root)));
    let map_overlay_phase_3857_data_url = result
        .wrapped_phase_map_3857_png
        .as_deref()
        .and_then(|p| encode_safe_png_data_url(p, Some(&canon_root)));
    let map_overlay_coh_3857_data_url = result
        .coherence_map_3857_png
        .as_deref()
        .and_then(|p| encode_safe_png_data_url(p, Some(&canon_root)));
    let geocoded_wgs84_bbox = result.qc_report.geocode_qc.as_ref().map(|g| g.wgs84_bbox);

    Ok(LocalBurstIfgRunResponse {
        output_dir: result.output_dir.to_string_lossy().into_owned(),
        rslc_dir: result
            .rslc_tif
            .as_ref()
            .and_then(|p| p.parent())
            .map(|p| p.to_string_lossy().into_owned()),
        qc_report: result.qc_report,
        wrapped_phase_preview_data_url,
        coherence_preview_data_url,
        filtered_phase_preview_data_url,
        unwrapped_phase_preview_data_url,
        los_displacement_preview_data_url,
        map_overlay_los_3857_data_url,
        map_overlay_phase_3857_data_url,
        map_overlay_coh_3857_data_url,
        geocoded_wgs84_bbox,
    })
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LocalSbasStackIpcRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
    pub epochs: Vec<LocalSbasEpochInput>,
    #[serde(default)]
    pub dem_path: Option<String>,
    #[serde(default)]
    pub max_temporal_baseline_days: Option<f64>,
    #[serde(default)]
    pub max_perp_baseline_m: Option<f64>,
    #[serde(default)]
    pub k_nearest: Option<usize>,
    #[serde(default)]
    pub ensure_connected_mst: Option<bool>,
    #[serde(default)]
    pub multilook_range: Option<usize>,
    #[serde(default)]
    pub multilook_azimuth: Option<usize>,
    #[serde(default)]
    pub unwrap_method: Option<String>,
    #[serde(default)]
    pub coherence_threshold: Option<f64>,
    #[serde(default)]
    pub geocode_resolution_deg: Option<f64>,
    #[serde(default)]
    pub resume_skip_valid: Option<bool>,
    #[serde(default)]
    pub overwrite: Option<bool>,
    #[serde(default)]
    pub esd_enabled: Option<bool>,
    #[serde(default)]
    pub seam_blend_mode: Option<String>,
    #[serde(default)]
    pub seam_feather_half_width_px: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalSbasPreflightResponse {
    pub plan: SbasNetworkPlan,
    pub output_dir_preview: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalSbasStackRunResponse {
    pub output_dir: String,
    pub report: SbasStackReport,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LocalSbasCancelRequest {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub root_dir: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalSbasCancelResponse {
    pub cancelled: bool,
}

pub(crate) fn build_sbas_engine_request(
    req: &LocalSbasStackIpcRequest,
    out_dir: PathBuf,
) -> Result<(EngineSbasRequest, LocalSbasStackSignature), ShellError> {
    if req.epochs.len() < 2 {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            "Local SBAS stack requires at least 2 acquisition epochs.",
        ));
    }
    if req.epochs.len() > 256 {
        return Err(shell_err(
            "INSAR_L2_INVALID_INPUT",
            "Local SBAS stack supports at most 256 epochs.",
        ));
    }
    let mut engine_epochs = Vec::with_capacity(req.epochs.len());
    let mut sig_epochs = Vec::with_capacity(req.epochs.len());
    let mut multi_subswaths: Vec<String> = Vec::new();
    for (idx, ep) in req.epochs.iter().enumerate() {
        let eof = validate_optional_input_file(
            &format!("epochs[{idx}].eof_path"),
            ep.eof_path.as_deref(),
        )?;
        let date = ep
            .date
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if !ep.subswaths.is_empty() {
            if !(2..=3).contains(&ep.subswaths.len()) {
                return Err(shell_err(
                    "INSAR_L2_INVALID_INPUT",
                    &format!(
                        "Epoch #{} multi-subswath SBAS requires 2 or 3 subswaths (IW1/IW2/IW3).",
                        idx + 1
                    ),
                ));
            }
            let mut engine_sw = Vec::with_capacity(ep.subswaths.len());
            let mut sig_sw = Vec::with_capacity(ep.subswaths.len());
            for (sidx, sw_in) in ep.subswaths.iter().enumerate() {
                let sw_name = sw_in.subswath.trim().to_ascii_uppercase();
                if !matches!(sw_name.as_str(), "IW1" | "IW2" | "IW3") {
                    return Err(shell_err(
                        "INSAR_L2_INVALID_INPUT",
                        &format!("Unsupported subswath `{sw_name}`; expected IW1, IW2, or IW3."),
                    ));
                }
                if !(1..=9).contains(&sw_in.bursts.len()) {
                    return Err(shell_err(
                        "INSAR_L2_INVALID_INPUT",
                        &format!("Subswath `{sw_name}` must contain 1..=9 bursts."),
                    ));
                }
                let mut e_bursts = Vec::with_capacity(sw_in.bursts.len());
                let mut s_bursts = Vec::with_capacity(sw_in.bursts.len());
                for (bidx, b) in sw_in.bursts.iter().enumerate() {
                    let bt = validate_input_file_path(
                        &format!("epochs[{idx}].subswaths[{sidx}].bursts[{bidx}].tiff_path"),
                        &b.tiff_path,
                    )?;
                    let bx = validate_input_file_path(
                        &format!("epochs[{idx}].subswaths[{sidx}].bursts[{bidx}].xml_path"),
                        &b.xml_path,
                    )?;
                    let beof = validate_optional_input_file(
                        &format!("epochs[{idx}].subswaths[{sidx}].bursts[{bidx}].eof_path"),
                        b.eof_path.as_deref(),
                    )?;
                    e_bursts.push(LocalEpochBurstInput {
                        date: date.clone(),
                        tiff_path: bt.clone(),
                        xml_path: bx.clone(),
                        eof_path: beof.clone(),
                        burst_selector: None,
                        subswaths: Vec::new(),
                    });
                    s_bursts.push(crate::insar_project::LocalSbasSubswathBurst {
                        tiff_path: bt.to_string_lossy().into_owned(),
                        xml_path: bx.to_string_lossy().into_owned(),
                        eof_path: beof.map(|p| p.to_string_lossy().into_owned()),
                    });
                }
                engine_sw.push(insar_burst_l2::LocalSubswathBursts {
                    subswath: sw_name.clone(),
                    bursts: e_bursts,
                });
                sig_sw.push(crate::insar_project::LocalSbasEpochSubswath {
                    subswath: sw_name,
                    bursts: s_bursts,
                });
            }
            engine_sw.sort_by(|a, b| a.subswath.cmp(&b.subswath));
            sig_sw.sort_by(|a, b| a.subswath.cmp(&b.subswath));
            if multi_subswaths.is_empty() {
                multi_subswaths = sig_sw.iter().map(|s| s.subswath.clone()).collect();
            }
            engine_epochs.push(LocalEpochBurstInput {
                date: date.clone(),
                tiff_path: PathBuf::from(ep.tiff_path.trim()),
                xml_path: PathBuf::from(ep.xml_path.trim()),
                eof_path: eof.clone(),
                burst_selector: None,
                subswaths: engine_sw,
            });
            sig_epochs.push(LocalSbasEpochInput {
                date,
                tiff_path: ep.tiff_path.trim().to_owned(),
                xml_path: ep.xml_path.trim().to_owned(),
                eof_path: eof.map(|p| p.to_string_lossy().into_owned()),
                subswaths: sig_sw,
            });
        } else {
            let tiff =
                validate_input_file_path(&format!("epochs[{idx}].tiff_path"), &ep.tiff_path)?;
            let xml = validate_input_file_path(&format!("epochs[{idx}].xml_path"), &ep.xml_path)?;
            engine_epochs.push(LocalEpochBurstInput {
                date: date.clone(),
                tiff_path: tiff.clone(),
                xml_path: xml.clone(),
                eof_path: eof.clone(),
                burst_selector: None,
                subswaths: Vec::new(),
            });
            sig_epochs.push(LocalSbasEpochInput {
                date,
                tiff_path: tiff.to_string_lossy().into_owned(),
                xml_path: xml.to_string_lossy().into_owned(),
                eof_path: eof.map(|p| p.to_string_lossy().into_owned()),
                subswaths: Vec::new(),
            });
        }
    }
    let is_multi_sw = !multi_subswaths.is_empty();
    let dem_path = validate_optional_input_file("dem_path", req.dem_path.as_deref())?;
    let max_dt = req.max_temporal_baseline_days.unwrap_or(60.0);
    let max_bp = req.max_perp_baseline_m.unwrap_or(200.0);
    let k_nearest = req.k_nearest.unwrap_or(3);
    let ml_rg = req.multilook_range.unwrap_or(10);
    let ml_az = req.multilook_azimuth.unwrap_or(2);
    let coh_thr = req.coherence_threshold.unwrap_or(0.25);
    let unwrap_raw = req.unwrap_method.as_deref().unwrap_or("mcf").trim();
    let unwrap_method = UnwrapMethod::parse(unwrap_raw)
        .map_err(|e| shell_err("INSAR_L2_INVALID_INPUT", &e.to_string()))?;
    let geocode_res_explicit = req.geocode_resolution_deg.is_some();
    let geocode_res = req.geocode_resolution_deg.unwrap_or(if is_multi_sw {
        DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG
    } else {
        insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG
    });
    let esd_enabled = req.esd_enabled.unwrap_or(true);
    let merge_cfg = crate::insar_project::canonical_sbas_merge_config(
        req.seam_blend_mode.as_deref(),
        req.seam_feather_half_width_px,
    )?;
    let merge_config_json = serde_json::to_string(&merge_cfg).unwrap_or_default();

    let network = LocalStackNetworkConfig {
        max_temporal_baseline_days: max_dt,
        max_perp_baseline_m: max_bp,
        k_nearest,
        ensure_connected_mst: req.ensure_connected_mst.unwrap_or(true),
        multilook_range: ml_rg,
        multilook_azimuth: ml_az,
        unwrap: UnwrapConfig {
            coherence_threshold: coh_thr,
            method: unwrap_method,
            ..UnwrapConfig::default()
        },
        geocode_resolution_deg: geocode_res,
        geocode_resolution_explicit: geocode_res_explicit,
        esd: EsdConfig {
            enabled: esd_enabled,
            ..EsdConfig::default()
        },
        merge: merge_cfg,
        resume_skip_valid: req.resume_skip_valid.unwrap_or(true),
        overwrite: req.overwrite.unwrap_or(false),
        ..LocalStackNetworkConfig::default()
    };
    network
        .validate()
        .map_err(|e| shell_err("INSAR_L2_INVALID_INPUT", &e.to_string()))?;

    let mut input_file_revisions = std::collections::BTreeMap::new();
    let mut subswath_file_revisions = std::collections::BTreeMap::new();
    let record_rev = |map: &mut std::collections::BTreeMap<String, String>, p: &Path| {
        if let Ok(md) = fs::metadata(p) {
            let (secs, nanos) = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs(), d.subsec_nanos()))
                .unwrap_or((0, 0));
            map.insert(
                p.to_string_lossy().into_owned(),
                format!("{}:{secs}:{nanos}", md.len()),
            );
        }
    };
    for ep in &engine_epochs {
        if ep.subswaths.is_empty() {
            record_rev(&mut input_file_revisions, &ep.tiff_path);
            record_rev(&mut input_file_revisions, &ep.xml_path);
            if let Some(ref eof) = ep.eof_path {
                record_rev(&mut input_file_revisions, eof);
            }
        } else {
            for sw in &ep.subswaths {
                for b in &sw.bursts {
                    record_rev(&mut subswath_file_revisions, &b.tiff_path);
                    record_rev(&mut subswath_file_revisions, &b.xml_path);
                    if let Some(ref eof) = b.eof_path {
                        record_rev(&mut subswath_file_revisions, eof);
                    }
                }
            }
            if let Some(ref eof) = ep.eof_path {
                record_rev(&mut subswath_file_revisions, eof);
            }
        }
    }
    if let Some(ref dp) = dem_path {
        record_rev(&mut input_file_revisions, dp);
    }

    let sig = LocalSbasStackSignature {
        schema_version: L2_SBAS_SIGNATURE_SCHEMA_VERSION,
        epochs: sig_epochs,
        dem_path: dem_path.as_ref().map(|p| p.to_string_lossy().into_owned()),
        max_temporal_baseline_days: max_dt,
        max_perp_baseline_m: max_bp,
        k_nearest,
        unwrap_method: unwrap_method.as_str().to_owned(),
        coherence_threshold: coh_thr,
        multilook_range: ml_rg,
        multilook_azimuth: ml_az,
        input_file_revisions,
        subswaths: multi_subswaths,
        subswath_file_revisions,
        effective_geocode_resolution_deg: Some(
            network.effective_geocode_resolution_deg(is_multi_sw),
        ),
        esd_enabled,
        merge_config_json,
    };

    Ok((
        EngineSbasRequest {
            epochs: engine_epochs,
            dem_path,
            output_dir: out_dir,
            network,
        },
        sig,
    ))
}

pub(crate) fn write_sbas_signature_atomic(
    output_dir: &Path,
    canon_root: &Path,
    sig: &LocalSbasStackSignature,
) -> Result<(), ShellError> {
    let canon_out = fs::canonicalize(output_dir).map_err(|e| {
        shell_err(
            "INSAR_L2_UNSAFE_PATH",
            &format!("Failed to canonicalize SBAS output dir: {e}"),
        )
    })?;
    if !canon_out.starts_with(canon_root) {
        return Err(shell_err(
            "INSAR_L2_UNSAFE_PATH",
            "SBAS output directory escapes canonical project root.",
        ));
    }
    let bytes = serde_json::to_vec_pretty(sig).map_err(|e| {
        shell_err(
            "INSAR_L2_IO_ERROR",
            &format!("Failed to serialize SBAS run signature: {e}"),
        )
    })?;
    let tmp_path = canon_out.join(format!(".{L2_SBAS_SIGNATURE_FILENAME}.tmp"));
    let final_path = canon_out.join(L2_SBAS_SIGNATURE_FILENAME);
    let mut f = fs::File::create(&tmp_path).map_err(|e| {
        shell_err(
            "INSAR_L2_IO_ERROR",
            &format!("Failed to create temp SBAS signature: {e}"),
        )
    })?;
    f.write_all(&bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            shell_err(
                "INSAR_L2_IO_ERROR",
                &format!("Failed to write temp SBAS signature: {e}"),
            )
        })?;
    fs::rename(&tmp_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        shell_err(
            "INSAR_L2_IO_ERROR",
            &format!("Failed to commit SBAS signature: {e}"),
        )
    })?;
    Ok(())
}

pub fn preflight_local_sbas_stack(
    project_state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &LocalSbasStackIpcRequest,
) -> Result<LocalSbasPreflightResponse, ShellError> {
    let (_project_id, canon_root) = resolve_canonical_project_root(
        project_state,
        data_dir,
        req.project_id.as_deref(),
        req.root_dir.as_deref(),
    )?;
    let out_dir =
        resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", "local_sbas_stack", false)?;
    let (engine_req, _sig) = build_sbas_engine_request(req, out_dir.clone())?;
    let plan = engine_preflight_sbas(&engine_req)
        .map_err(|e| shell_err("INSAR_L2_PREFLIGHT_FAILED", &e.to_string()))?;
    Ok(LocalSbasPreflightResponse {
        plan,
        output_dir_preview: out_dir.to_string_lossy().into_owned(),
    })
}

pub fn cancel_local_sbas_stack(
    project_state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &LocalSbasCancelRequest,
) -> Result<LocalSbasCancelResponse, ShellError> {
    let (project_id, _canon_root) = resolve_canonical_project_root(
        project_state,
        data_dir,
        req.project_id.as_deref(),
        req.root_dir.as_deref(),
    )?;
    let cancelled = if let Ok(reg) = sbas_cancel_registry().lock() {
        if let Some(flag) = reg.get(&project_id) {
            flag.store(true, Ordering::Relaxed);
            true
        } else {
            false
        }
    } else {
        false
    };
    Ok(LocalSbasCancelResponse { cancelled })
}

pub(crate) struct CancelGuard {
    project_id: String,
    cancel_flag: Arc<AtomicBool>,
}

impl CancelGuard {
    pub(crate) fn new(project_id: String, cancel_flag: Arc<AtomicBool>) -> Self {
        Self {
            project_id,
            cancel_flag,
        }
    }
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if let Ok(mut reg) = sbas_cancel_registry().lock() {
            if reg
                .get(&self.project_id)
                .is_some_and(|existing| Arc::ptr_eq(existing, &self.cancel_flag))
            {
                reg.remove(&self.project_id);
            }
        }
    }
}

pub(crate) fn try_claim_sbas_run(project_id: &str) -> Result<Arc<AtomicBool>, ShellError> {
    use std::collections::hash_map::Entry;
    let mut reg = sbas_cancel_registry().lock().map_err(|_| {
        shell_err(
            "INSAR_L2_LOCK_ERROR",
            "Failed to acquire SBAS run registry lock.",
        )
    })?;
    match reg.entry(project_id.to_owned()) {
        Entry::Occupied(_) => Err(shell_err(
            "INSAR_L2_BUSY",
            "Another local SBAS stack run is already active for this project.",
        )),
        Entry::Vacant(slot) => {
            let flag = Arc::new(AtomicBool::new(false));
            slot.insert(Arc::clone(&flag));
            Ok(flag)
        }
    }
}

pub fn run_local_sbas_stack(
    app: &tauri::AppHandle,
    project_state: &InsarProjectRuntimeState,
    data_dir: &Path,
    req: &LocalSbasStackIpcRequest,
) -> Result<LocalSbasStackRunResponse, ShellError> {
    let (project_id, canon_root) = resolve_canonical_project_root(
        project_state,
        data_dir,
        req.project_id.as_deref(),
        req.root_dir.as_deref(),
    )?;
    let _run_guard = try_claim_dinsar_run(&project_id)?;
    // Validate inputs & run full preflight (incl. canonical TIFF dedup, polarization, dimensions,
    // DEM overlap, and graph connectivity) BEFORE claiming or creating any output directories.
    let preview_out_dir =
        resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", "local_sbas_stack", false)?;
    let (engine_req, sig) = build_sbas_engine_request(req, preview_out_dir)?;
    engine_preflight_sbas(&engine_req)
        .map_err(|e| shell_err("INSAR_L2_PREFLIGHT_FAILED", &e.to_string()))?;

    let cancel_flag = try_claim_sbas_run(&project_id)?;
    let _guard = CancelGuard {
        project_id: project_id.clone(),
        cancel_flag: Arc::clone(&cancel_flag),
    };

    // Only create output directory after validation and exclusive claim succeed.
    let out_dir =
        resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", "local_sbas_stack", true)?;
    let mut engine_req = engine_req;
    engine_req.output_dir = out_dir.clone();

    let app_clone = app.clone();
    let pid_clone = project_id.clone();
    let progress_cb = move |p: insar_burst_l2::SbasStackProgress| {
        crate::emit_host_event(
            &app_clone,
            L2_SBAS_PROGRESS_EVENT,
            serde_json::json!({
                "project_id": pid_clone,
                "pair_index": p.pair_index,
                "total_pairs": p.total_pairs,
                "pair_slug": p.pair_slug,
                "stage": p.stage,
                "pct": p.pct,
                "elapsed_ms": p.elapsed_ms,
                "eta_ms": p.eta_ms,
                "message": p.message,
            }),
        );
    };

    let report = engine_run_sbas(&engine_req, Some(&cancel_flag), Some(&progress_cb))
        .map_err(|e| shell_err("INSAR_L2_RUN_FAILED", &e.to_string()))?;

    write_sbas_signature_atomic(&out_dir, &canon_root, &sig)?;

    let out_dir_str = out_dir.to_string_lossy().into_owned();
    {
        use tauri::Manager;
        let ifg_state = app.state::<crate::ifg_manifest::IfgManifestRuntimeState>();
        update_project_recipe(
            project_state,
            &ifg_state,
            data_dir,
            &InsarProjectUpdateRecipeRequest {
                project_id: Some(project_id),
                root_dir: None,
                active_recipe_id: None,
                active_l2_engine: None,
                param_overrides: None,
                linked_manifest_id: None,
                linked_mintpy_workspace_dir: Some(Some(out_dir_str.clone())),
                local_burst_inputs: None,
                local_sbas_inputs: None,
                aoi_summary: None,
            },
        )?;
    }

    Ok(LocalSbasStackRunResponse {
        output_dir: out_dir_str,
        report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_slug_strips_traversal_and_special_chars() {
        assert_eq!(sanitize_slug("../../etc/passwd"), "etc_passwd");
        assert_eq!(
            sanitize_slug("20261019_20261031_IW1_305203_VV"),
            "20261019_20261031_IW1_305203_VV"
        );
        assert_eq!(sanitize_slug("///"), "burst");
    }

    #[test]
    fn validate_input_file_path_rejects_relative_and_traversal() {
        assert!(validate_input_file_path("master_tiff", "rel/burst.tiff").is_err());
        assert!(validate_input_file_path("master_tiff", "/tmp/../etc/passwd").is_err());
        assert!(validate_input_file_path("master_tiff", "").is_err());
    }

    #[test]
    fn build_burst_request_fails_closed_on_invalid_goldstein_mode_and_alpha() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "eostage_l2_req_test_{}_{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&base).expect("create temp base");
        let f_path = base.join("dummy.bin");
        fs::write(&f_path, b"x").expect("write dummy");
        let s = f_path.to_string_lossy().into_owned();
        let base_req = LocalBurstIfgRequest {
            project_id: None,
            root_dir: None,
            master_tiff: s.clone(),
            master_xml: s.clone(),
            secondary_tiff: s.clone(),
            secondary_xml: s,
            dem_path: None,
            master_eof: None,
            secondary_eof: None,
            multilook_range: Some(10),
            multilook_azimuth: Some(2),
            write_rslc: Some(false),
            goldstein_enabled: Some(true),
            goldstein_alpha_mode: Some("adaptive".to_owned()),
            goldstein_alpha: Some(0.5),
            unwrap_method: Some("mcf".to_owned()),
            unwrap_coherence_threshold: Some(0.25),
            unwrap_min_component_pixels: Some(64),
            geocode_enabled: Some(true),
            geocode_resolution_deg: Some(insar_burst_l2::DEFAULT_GEOCODE_RESOLUTION_DEG),
            overwrite: Some(true),
            allow_zero_temporal_baseline: Some(false),
            extra_burst_pairs: Vec::new(),
            subswath_groups: Vec::new(),
            esd_enabled: Some(true),
        };
        let out = base.join("out");

        // Unknown alpha mode must fail closed.
        let mut bad_mode = base_req.clone();
        bad_mode.goldstein_alpha_mode = Some("magic".to_owned());
        assert!(build_burst_request(&bad_mode, out.clone(), None, true).is_err());

        // Unknown unwrap method must fail closed.
        let mut bad_unw = base_req.clone();
        bad_unw.unwrap_method = Some("magic_unwrap".to_owned());
        assert!(build_burst_request(&bad_unw, out.clone(), None, true).is_err());

        // Out-of-range and NaN goldstein_alpha must fail closed (no silent clamp).
        for bad_alpha in [-0.01, 1.01, f64::NAN, f64::INFINITY] {
            let mut bad = base_req.clone();
            bad.goldstein_alpha_mode = Some("fixed".to_owned());
            bad.goldstein_alpha = Some(bad_alpha);
            assert!(
                build_burst_request(&bad, out.clone(), None, true).is_err(),
                "expected error for goldstein_alpha={bad_alpha}"
            );
        }

        // Valid fixed mode preserves exact alpha without clamping.
        let mut good_fixed = base_req;
        good_fixed.goldstein_alpha_mode = Some("fixed".to_owned());
        good_fixed.goldstein_alpha = Some(0.35);
        let parsed = build_burst_request(&good_fixed, out, None, true).expect("valid fixed req");
        assert_eq!(parsed.goldstein.alpha_override, Some(0.35));

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn resolve_contained_output_dir_rejects_symlinked_bucket_and_child() {
        use std::os::unix::fs::symlink;
        use std::time::{SystemTime, UNIX_EPOCH};
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "eostage_l2_sym_test_{}_{}",
            std::process::id(),
            nonce
        ));
        let root = base.join("project");
        let outside = base.join("outside");
        fs::create_dir_all(&root).expect("create root");
        fs::create_dir_all(&outside).expect("create outside");
        let canon_root = fs::canonicalize(&root).expect("canon root");

        // 1. Bucket itself is a symlink pointing outside project root.
        symlink(&outside, root.join("03_Ifg_Stacks")).expect("symlink bucket");
        assert!(
            resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", "pair_a", false).is_err()
        );
        fs::remove_file(root.join("03_Ifg_Stacks")).expect("remove symlink bucket");

        // 2. Real bucket, child slug is a symlink pointing outside project root.
        let stacks = root.join("03_Ifg_Stacks");
        fs::create_dir_all(&stacks).expect("create stacks dir");
        symlink(&outside, stacks.join("pair_sym")).expect("symlink child");
        assert!(
            resolve_contained_output_dir(&canon_root, "03_Ifg_Stacks", "pair_sym", false).is_err()
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extra_burst_pairs_rejects_over_limit_and_partial_and_preserves_nb_slug() {
        let one = BurstPairInputPaths {
            master_tiff: "/tmp/m.tiff".to_owned(),
            master_xml: "/tmp/m.xml".to_owned(),
            secondary_tiff: "/tmp/s.tiff".to_owned(),
            secondary_xml: "/tmp/s.xml".to_owned(),
        };
        assert!(validate_extra_burst_pairs_count(&vec![one.clone(); 8]).is_ok());
        assert!(validate_extra_burst_pairs_count(&vec![one.clone(); 9]).is_err());

        // Also ensure pair_slug formatting appends _nb{N} for multi-burst runs.
        assert_eq!(
            sanitize_slug("20250105_20250117_IW2_023792_VV_nb3"),
            "20250105_20250117_IW2_023792_VV_nb3"
        );
    }

    #[test]
    fn build_sbas_engine_request_rejects_under_two_epochs_traversal_and_bad_unwrap() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let base = std::env::temp_dir().join(format!(
            "eostage_sbas_req_test_{}_{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(&base).expect("create temp base");
        let f_path = base.join("dummy.bin");
        fs::write(&f_path, b"x").expect("write dummy");
        let s = f_path.to_string_lossy().into_owned();
        let out = base.join("out");

        // Fewer than 2 epochs must fail closed.
        let one_epoch = LocalSbasStackIpcRequest {
            project_id: None,
            root_dir: None,
            epochs: vec![LocalSbasEpochInput {
                date: Some("20201011".to_owned()),
                tiff_path: s.clone(),
                xml_path: s.clone(),
                eof_path: None,
                subswaths: Vec::new(),
            }],
            dem_path: None,
            max_temporal_baseline_days: Some(60.0),
            max_perp_baseline_m: Some(200.0),
            k_nearest: Some(3),
            ensure_connected_mst: Some(true),
            multilook_range: Some(10),
            multilook_azimuth: Some(2),
            unwrap_method: Some("mcf".to_owned()),
            coherence_threshold: Some(0.25),
            geocode_resolution_deg: None,
            resume_skip_valid: Some(true),
            overwrite: Some(false),
            esd_enabled: None,
            seam_blend_mode: None,
            seam_feather_half_width_px: None,
        };
        assert!(build_sbas_engine_request(&one_epoch, out.clone()).is_err());

        // Parent traversal must fail closed.
        let mut trav = one_epoch.clone();
        trav.epochs.push(LocalSbasEpochInput {
            date: Some("20201104".to_owned()),
            tiff_path: "/tmp/../etc/passwd".to_owned(),
            xml_path: s.clone(),
            eof_path: None,
            subswaths: Vec::new(),
        });
        assert!(build_sbas_engine_request(&trav, out.clone()).is_err());

        // Unknown unwrap method must fail closed.
        let mut bad_unw = one_epoch;
        bad_unw.epochs.push(LocalSbasEpochInput {
            date: Some("20201104".to_owned()),
            tiff_path: s.clone(),
            xml_path: s,
            eof_path: None,
            subswaths: Vec::new(),
        });
        bad_unw.unwrap_method = Some("magic".to_owned());
        assert!(build_sbas_engine_request(&bad_unw, out).is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn try_claim_sbas_run_rejects_overlap_and_guard_preserves_other_handle() {
        let pid = format!("test_sbas_claim_{}", std::process::id());
        let flag1 = try_claim_sbas_run(&pid).expect("first claim succeeds");
        assert!(
            try_claim_sbas_run(&pid).is_err(),
            "overlapping claim must fail"
        );
        // Drop a guard holding a different Arc -> must NOT clear flag1.
        {
            let _wrong_guard = CancelGuard {
                project_id: pid.clone(),
                cancel_flag: Arc::new(AtomicBool::new(false)),
            };
        }
        assert!(
            try_claim_sbas_run(&pid).is_err(),
            "foreign guard must not release active handle"
        );
        // Drop the real owner guard -> frees slot cleanly.
        {
            let _real_guard = CancelGuard {
                project_id: pid.clone(),
                cancel_flag: Arc::clone(&flag1),
            };
        }
        let flag2 = try_claim_sbas_run(&pid).expect("re-claim after owner drop");
        drop(CancelGuard {
            project_id: pid,
            cancel_flag: flag2,
        });
    }

    #[cfg(unix)]
    #[test]
    fn validate_input_file_path_rejects_raw_control_char_and_symlink_ancestor() {
        use std::os::unix::fs::symlink;
        assert!(validate_input_file_path("master_tiff", "/tmp/a.tif\n").is_err());
        assert!(validate_optional_input_file("dem_path", Some("\t/tmp/a.tif")).is_err());

        let base = std::env::temp_dir().join(format!(
            "eostage_l2_anc_sym_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let real_dir = base.join("real");
        let link_dir = base.join("link");
        fs::create_dir_all(&real_dir).unwrap();
        let real_file = real_dir.join("data.tif");
        fs::write(&real_file, b"ok").unwrap();
        symlink(&real_dir, &link_dir).unwrap();
        assert!(
            validate_input_file_path("master_tiff", &real_file.to_string_lossy()).is_ok(),
            "regular file under OS temp dir must be accepted"
        );
        let via_sym_ancestor = link_dir.join("data.tif");
        assert!(
            validate_input_file_path("master_tiff", &via_sym_ancestor.to_string_lossy()).is_err()
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn engine_preflight_rejects_duplicate_canonical_tiff_without_creating_output_dir() {
        let base = std::env::temp_dir().join(format!(
            "eostage_l2_dup_tiff_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let tiff = base.join("burst.tiff");
        let xml = base.join("burst.xml");
        fs::write(&tiff, b"placeholder").unwrap();
        fs::write(&xml, b"<product/>").unwrap();
        let out = base.join("should_not_exist");
        let req = EngineSbasRequest {
            epochs: vec![
                LocalEpochBurstInput {
                    date: None,
                    tiff_path: tiff.clone(),
                    xml_path: xml.clone(),
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                },
                LocalEpochBurstInput {
                    date: None,
                    tiff_path: tiff,
                    xml_path: xml,
                    eof_path: None,
                    burst_selector: None,
                    subswaths: Vec::new(),
                },
            ],
            dem_path: None,
            output_dir: out.clone(),
            network: LocalStackNetworkConfig::default(),
        };
        let err = engine_preflight_sbas(&req).unwrap_err();
        assert!(err.to_string().contains("duplicate epoch TIFF path"));
        assert!(!out.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn validate_subswath_groups_rejects_singleton_duplicate_invalid_and_over_limit() {
        assert!(validate_subswath_groups(&[]).unwrap().is_empty());
        let one = BurstPairInputPaths {
            master_tiff: "/tmp/a.tiff".to_owned(),
            master_xml: "/tmp/a.xml".to_owned(),
            secondary_tiff: "/tmp/b.tiff".to_owned(),
            secondary_xml: "/tmp/b.xml".to_owned(),
        };
        assert!(validate_subswath_groups(&[SubswathBurstGroup {
            subswath: "IW1".to_owned(),
            pairs: vec![one.clone()],
        }])
        .is_err());
        assert!(validate_subswath_groups(&[
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![one.clone()],
            },
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![one.clone()],
            },
        ])
        .is_err());
        assert!(validate_subswath_groups(&[
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![one.clone()],
            },
            SubswathBurstGroup {
                subswath: "IW4".to_owned(),
                pairs: vec![one.clone()],
            },
        ])
        .is_err());
        assert!(validate_input_file_path("unc", "\\\\server\\share\\a.tiff").is_err());
        assert!(validate_input_file_path("dev", "//server/share/a.tiff").is_err());

        let groups = vec![
            SubswathBurstGroup {
                subswath: "IW2".to_owned(),
                pairs: vec![one.clone()],
            },
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![one.clone()],
            },
        ];
        let slug_vv = derive_multi_subswath_slug(&groups, "20250105", "20250117", "VV");
        let slug_hh = derive_multi_subswath_slug(&groups, "20250105", "20250117", "HH");
        assert!(slug_vv.contains("_VV_IW1_IW2_sw2_"));
        assert!(slug_hh.contains("_HH_IW1_IW2_sw2_"));
        assert_ne!(slug_vv, slug_hh);
        let mut rev = groups.clone();
        rev.reverse();
        assert_eq!(
            slug_vv,
            derive_multi_subswath_slug(&rev, "20250105", "20250117", "VV")
        );

        // [Codex R2-3] Same basenames in different directories must produce distinct slugs.
        let dir_a = vec![
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "/dirA/m.tiff".to_owned(),
                    master_xml: "/dirA/m.xml".to_owned(),
                    secondary_tiff: "/dirA/s.tiff".to_owned(),
                    secondary_xml: "/dirA/s.xml".to_owned(),
                }],
            },
            SubswathBurstGroup {
                subswath: "IW2".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "/dirA/m2.tiff".to_owned(),
                    master_xml: "/dirA/m2.xml".to_owned(),
                    secondary_tiff: "/dirA/s2.tiff".to_owned(),
                    secondary_xml: "/dirA/s2.xml".to_owned(),
                }],
            },
        ];
        let dir_b = vec![
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "/dirB/m.tiff".to_owned(),
                    master_xml: "/dirB/m.xml".to_owned(),
                    secondary_tiff: "/dirB/s.tiff".to_owned(),
                    secondary_xml: "/dirB/s.xml".to_owned(),
                }],
            },
            SubswathBurstGroup {
                subswath: "IW2".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "/dirB/m2.tiff".to_owned(),
                    master_xml: "/dirB/m2.xml".to_owned(),
                    secondary_tiff: "/dirB/s2.tiff".to_owned(),
                    secondary_xml: "/dirB/s2.xml".to_owned(),
                }],
            },
        ];
        assert_ne!(
            derive_multi_subswath_slug(&dir_a, "20250105", "20250117", "VV"),
            derive_multi_subswath_slug(&dir_b, "20250105", "20250117", "VV"),
        );
        // Backslash vs forward-slash normalization yields identical slug.
        let dir_a_bs = vec![
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "\\dirA\\m.tiff".to_owned(),
                    master_xml: "\\dirA\\m.xml".to_owned(),
                    secondary_tiff: "\\dirA\\s.tiff".to_owned(),
                    secondary_xml: "\\dirA\\s.xml".to_owned(),
                }],
            },
            SubswathBurstGroup {
                subswath: "IW2".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "\\dirA\\m2.tiff".to_owned(),
                    master_xml: "\\dirA\\m2.xml".to_owned(),
                    secondary_tiff: "\\dirA\\s2.tiff".to_owned(),
                    secondary_xml: "\\dirA\\s2.xml".to_owned(),
                }],
            },
        ];
        assert_eq!(
            derive_multi_subswath_slug(&dir_a, "20250105", "20250117", "VV"),
            derive_multi_subswath_slug(&dir_a_bs, "20250105", "20250117", "VV"),
        );

        // [Codex R3-8] Legal POSIX paths containing `|` must not collide under length-prefixed hash.
        let pipe_a = vec![
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "/a.tif|/b.tif".to_owned(),
                    master_xml: "/c.xml".to_owned(),
                    secondary_tiff: "/s.tif".to_owned(),
                    secondary_xml: "/s.xml".to_owned(),
                }],
            },
            SubswathBurstGroup {
                subswath: "IW2".to_owned(),
                pairs: vec![one.clone()],
            },
        ];
        let pipe_b = vec![
            SubswathBurstGroup {
                subswath: "IW1".to_owned(),
                pairs: vec![BurstPairInputPaths {
                    master_tiff: "/a.tif".to_owned(),
                    master_xml: "/b.tif|/c.xml".to_owned(),
                    secondary_tiff: "/s.tif".to_owned(),
                    secondary_xml: "/s.xml".to_owned(),
                }],
            },
            SubswathBurstGroup {
                subswath: "IW2".to_owned(),
                pairs: vec![one],
            },
        ];
        assert_ne!(
            derive_multi_subswath_slug(&pipe_a, "20250105", "20250117", "VV"),
            derive_multi_subswath_slug(&pipe_b, "20250105", "20250117", "VV"),
        );
    }

    #[test]
    fn validate_input_file_path_strips_windows_verbatim_disk_and_rejects_unc_and_device() {
        for bad in [
            r"\\?\UNC\server\share\file.h5",
            r"\\.\PhysicalDrive0",
            r"\\server\share\file.h5",
            "//server/share/file.h5",
        ] {
            let err = validate_input_file_path("test", bad).expect_err("must reject UNC/device");
            assert_eq!(err.code, "INSAR_L2_UNSAFE_PATH");
        }
        // Verbatim local drive prefix is stripped rather than rejected as UNC/device.
        let res = validate_input_file_path("test", r"\\?\C:\nonexistent\file.h5");
        let err = res.expect_err("non-existent path should fail after prefix stripping");
        let detail = format!("{err:?}");
        assert!(
            !detail.contains("UNC or device"),
            "unexpected UNC/device rejection: {detail}"
        );
    }
}
