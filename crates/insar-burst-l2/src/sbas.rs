//! Local multi-epoch single-burst SBAS stack engine.
//!
//! Computes an optimal small-baseline network (with optional MST connectivity
//! guarantee), shares a single loaded `DemSubgrid` across all interferogram pairs,
//! geocodes every pair onto one identical WGS84 `TargetGrid`, and emits MintPy
//! `prep_hyp3.py`-compatible `*_clip.tif` + `<stem>.txt` outputs with zero GDAL
//! clip-alignment overhead.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic_io::{write_synced_file, StagingDir};
use crate::dem::GeoTiffDem;
use crate::error::BurstL2Error;
use crate::esd::{detect_burst_overlap, EsdConfig, EsdQcReport};
use crate::geocode::{
    format_hyp3_compat_stem, geocode_to_wgs84_with_geometry, validate_hyp3_compat_polarization,
    write_mintpy_hyp3_compat_pair, GeocodeConfig, MintpyPairMetadata, RadarLayers, TargetGrid,
    DEFAULT_GEOCODE_RESOLUTION_DEG, DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
};
use crate::geometry::{compute_baselines, TwoStageGeometryLut};
use crate::goldstein::{apply_goldstein_filter, GoldsteinConfig};
use crate::interferogram::{compute_interferogram, read_cint16_burst_tiff, IfgKernelConfig};
use crate::orbit::OrbitInterpolator;
use crate::stitch::BurstPairPaths;
use crate::subswath_merge::{
    run_multi_subswath_pair_on_grid, MultiSubswathIfgRequest, SubswathBurstPairInput,
    SubswathMergeConfig, SubswathMergeQcReport, MAX_SUBSWATH_TIME_SPREAD_S,
};
use crate::types::{BurstSelector, GeometryMode, SincWindow, StageProgress};
use crate::unwrap::{unwrap_phase_2d, UnwrapConfig, UnwrapMethod};
use crate::xml_meta::{parse_burst_xml_file, parse_esa_pod_eof_full_file, BurstPhysicsMeta};

pub const PAIR_DONE_FILENAME: &str = ".eostage_pair_done.json";
pub const SBAS_STACK_QC_FILENAME: &str = "sbas_stack_qc.json";
pub const SBAS_PHASE_CLOSURE_QC_FILENAME: &str = "phase_closure_qc.json";
pub const SBAS_STACK_SCHEMA_VERSION: u32 = 1;
pub const PHASE_CLOSURE_COHERENCE_MIN: f32 = 0.3;
pub const PHASE_CLOSURE_MIN_VALID_PIXELS: usize = 100;
pub const PHASE_CLOSURE_WARN_RAD: f64 = 0.50;
pub const PHASE_CLOSURE_UNWRAPPED_2PI_RATIO_WARN: f64 = 0.05;
const MAX_PHASE_CLOSURE_TIFF_BYTES: usize = 256 * 1024 * 1024;
const MAX_PHASE_CLOSURE_TOTAL_BYTES: usize = 256 * 1024 * 1024;
const MAX_WORST_TRIPLETS_REPORTED: usize = 16;

fn default_true() -> bool {
    true
}

fn default_max_temporal_days() -> f64 {
    60.0
}

fn default_max_perp_baseline_m() -> f64 {
    200.0
}

fn default_k_nearest() -> usize {
    3
}

fn default_multilook_range() -> usize {
    10
}

fn default_multilook_azimuth() -> usize {
    2
}

fn default_geocode_res() -> f64 {
    DEFAULT_GEOCODE_RESOLUTION_DEG
}

/// Optional per-subswath burst list for multi-subswath (`IW1+IW2+IW3`) SBAS epochs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalSubswathBursts {
    pub subswath: String,
    pub bursts: Vec<LocalEpochBurstInput>,
}

/// Single-burst input descriptor for one acquisition epoch in a local SBAS stack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalEpochBurstInput {
    #[serde(default)]
    pub date: Option<String>,
    pub tiff_path: PathBuf,
    pub xml_path: PathBuf,
    #[serde(default)]
    pub eof_path: Option<PathBuf>,
    #[serde(default)]
    pub burst_selector: Option<BurstSelector>,
    #[serde(default)]
    pub subswaths: Vec<LocalSubswathBursts>,
}

/// Network construction and processing parameters for a local multi-epoch SBAS stack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalStackNetworkConfig {
    #[serde(default = "default_max_temporal_days")]
    pub max_temporal_baseline_days: f64,
    #[serde(default = "default_max_perp_baseline_m")]
    pub max_perp_baseline_m: f64,
    #[serde(default = "default_k_nearest")]
    pub k_nearest: usize,
    #[serde(default = "default_true")]
    pub ensure_connected_mst: bool,
    #[serde(default = "default_multilook_range")]
    pub multilook_range: usize,
    #[serde(default = "default_multilook_azimuth")]
    pub multilook_azimuth: usize,
    #[serde(default)]
    pub coherence_window_range: Option<usize>,
    #[serde(default)]
    pub coherence_window_azimuth: Option<usize>,
    #[serde(default)]
    pub geometry_mode: GeometryMode,
    #[serde(default)]
    pub sinc_window: SincWindow,
    #[serde(default)]
    pub goldstein: GoldsteinConfig,
    #[serde(default)]
    pub unwrap: UnwrapConfig,
    #[serde(default = "default_geocode_res")]
    pub geocode_resolution_deg: f64,
    /// Set true when the caller explicitly chose `geocode_resolution_deg`; when false and
    /// processing multi-subswath stacks, defaults to `0.00036` deg (`DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG`).
    #[serde(default)]
    pub geocode_resolution_explicit: bool,
    #[serde(default)]
    pub esd: EsdConfig,
    #[serde(default)]
    pub merge: SubswathMergeConfig,
    #[serde(default = "default_true")]
    pub resume_skip_valid: bool,
    #[serde(default)]
    pub overwrite: bool,
}

impl Default for LocalStackNetworkConfig {
    fn default() -> Self {
        Self {
            max_temporal_baseline_days: default_max_temporal_days(),
            max_perp_baseline_m: default_max_perp_baseline_m(),
            k_nearest: default_k_nearest(),
            ensure_connected_mst: true,
            multilook_range: default_multilook_range(),
            multilook_azimuth: default_multilook_azimuth(),
            coherence_window_range: None,
            coherence_window_azimuth: None,
            geometry_mode: GeometryMode::default(),
            sinc_window: SincWindow::default(),
            goldstein: GoldsteinConfig::default(),
            unwrap: UnwrapConfig::default(),
            geocode_resolution_deg: default_geocode_res(),
            geocode_resolution_explicit: false,
            esd: EsdConfig::default(),
            merge: SubswathMergeConfig::default(),
            resume_skip_valid: true,
            overwrite: false,
        }
    }
}

impl LocalStackNetworkConfig {
    /// Resolves the effective WGS84 geocode resolution, defaulting multi-subswath stacks
    /// to `0.00036` deg unless explicitly overridden.
    pub fn effective_geocode_resolution_deg(&self, is_multi_subswath: bool) -> f64 {
        if self.geocode_resolution_explicit
            || (self.geocode_resolution_deg - DEFAULT_GEOCODE_RESOLUTION_DEG).abs() > 1e-9
        {
            self.geocode_resolution_deg
        } else if is_multi_subswath {
            DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG
        } else {
            DEFAULT_GEOCODE_RESOLUTION_DEG
        }
    }

    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if !self.max_temporal_baseline_days.is_finite() || self.max_temporal_baseline_days <= 0.0 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "max_temporal_baseline_days must be finite and > 0, got {}",
                self.max_temporal_baseline_days
            )));
        }
        if !self.max_perp_baseline_m.is_finite() || self.max_perp_baseline_m <= 0.0 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "max_perp_baseline_m must be finite and > 0, got {}",
                self.max_perp_baseline_m
            )));
        }
        if self.k_nearest == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "k_nearest must be >= 1".to_string(),
            ));
        }
        if self.multilook_range == 0 || self.multilook_azimuth == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "multilook_range and multilook_azimuth must be >= 1".to_string(),
            ));
        }
        if !self.geocode_resolution_deg.is_finite()
            || !(5e-5..=0.05).contains(&self.geocode_resolution_deg)
        {
            return Err(BurstL2Error::InvalidRequest(format!(
                "geocode_resolution_deg must be finite in [5e-5, 0.05], got {}",
                self.geocode_resolution_deg
            )));
        }
        self.goldstein.validate()?;
        self.unwrap.validate()?;
        self.esd.validate()?;
        self.merge.validate()?;
        Ok(())
    }
}

/// Complete request for preflighting or executing a local multi-epoch SBAS stack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalSbasStackRequest {
    pub epochs: Vec<LocalEpochBurstInput>,
    #[serde(default)]
    pub dem_path: Option<PathBuf>,
    pub output_dir: PathBuf,
    #[serde(default)]
    pub network: LocalStackNetworkConfig,
}

/// Summary metadata for one validated epoch sorted by acquisition time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SbasEpochSummary {
    pub index: usize,
    pub date: String,
    pub platform: String,
    pub subswath: String,
    pub polarization: String,
    pub pass_direction: String,
    pub burst_id: String,
    pub absolute_orbit: u32,
    pub orbit_source: String,
    pub lines: usize,
    pub samples: usize,
    pub dt_to_ref_days: f64,
    pub bperp_to_ref_m: f64,
}

/// Specification for one planned interferogram pair in the SBAS network.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SbasPairSpec {
    pub pair_index: usize,
    pub reference_index: usize,
    pub secondary_index: usize,
    pub reference_date: String,
    pub secondary_date: String,
    pub temporal_baseline_days: f64,
    pub perp_baseline_m: f64,
    pub pair_slug: String,
    pub hyp3_stem: String,
    pub is_mst_edge: bool,
}

/// Zero-side-effect validated SBAS network plan and shared `TargetGrid`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SbasNetworkPlan {
    pub epochs: Vec<SbasEpochSummary>,
    pub pairs: Vec<SbasPairSpec>,
    pub reference_epoch_index: usize,
    pub connected_components: usize,
    pub target_grid: TargetGrid,
    pub dem_source: String,
    #[serde(default)]
    pub subswaths: Vec<String>,
    #[serde(default)]
    pub effective_geocode_resolution_deg: f64,
    pub warnings: Vec<String>,
}

/// Per-pair execution outcome summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SbasPairResultSummary {
    pub pair_slug: String,
    pub hyp3_stem: String,
    pub reference_date: String,
    pub secondary_date: String,
    pub temporal_baseline_days: f64,
    pub perp_baseline_m: f64,
    pub skipped_resumed: bool,
    pub mean_coherence: f64,
    pub valid_pixel_ratio: f64,
    pub unwrapped_valid_ratio: f64,
    pub unwrapper: String,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subswath_merge_qc: Option<SubswathMergeQcReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esd_qc: Option<EsdQcReport>,
    pub warnings: Vec<String>,
}

/// Structured pair-level progress event emitted by `run_local_sbas_stack`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SbasStackProgress {
    pub pair_index: usize,
    pub total_pairs: usize,
    pub pair_slug: String,
    pub stage: String,
    pub pct: f64,
    pub elapsed_ms: u64,
    pub eta_ms: Option<u64>,
    pub message: String,
}

/// Aggregate QC report written to `sbas_stack_qc.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SbasStackReport {
    pub schema_version: u32,
    pub epoch_count: usize,
    pub pair_count: usize,
    pub completed_pairs: usize,
    pub resumed_pairs: usize,
    pub target_grid: TargetGrid,
    pub dem_source: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subswaths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_seam_residual_rad: Option<f64>,
    #[serde(default)]
    pub low_overlap_warning_pairs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_post_merge_rewrap_rmse_rad: Option<f64>,
    #[serde(default)]
    pub esd_eligible: bool,
    #[serde(default = "default_true")]
    pub esd_enabled: bool,
    #[serde(default)]
    pub esd_metadata_present: bool,
    #[serde(default)]
    pub esd_applied_pairs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esd_median_offset_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esd_median_coherence: Option<f64>,
    pub pairs: Vec<SbasPairResultSummary>,
    pub network: SbasNetworkPlan,
    pub total_elapsed_ms: u64,
    pub cancelled: bool,
    pub warnings: Vec<String>,
}

/// Grid geometry, CRS, and affine geotransform that must match strictly across
/// interferogram pairs before computing pixel-level phase triplet closure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseGridSpec {
    pub width: usize,
    pub height: usize,
    pub crs: String,
    /// GDAL-style affine geotransform `[origin_x, pixel_width, rot_x, origin_y, rot_y, pixel_height]`.
    pub geotransform: [f64; 6],
}

impl PhaseGridSpec {
    pub fn from_target_grid(grid: &TargetGrid) -> Self {
        Self {
            width: grid.width,
            height: grid.height,
            crs: "EPSG:4326".to_string(),
            geotransform: [
                grid.west_deg,
                grid.resolution_deg,
                0.0,
                grid.north_deg,
                0.0,
                -grid.resolution_deg,
            ],
        }
    }

    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if self.width == 0 || self.height == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "phase closure grid dimensions must be non-zero".to_string(),
            ));
        }
        if self.crs.trim().is_empty() {
            return Err(BurstL2Error::InvalidRequest(
                "phase closure grid CRS must be explicitly specified".to_string(),
            ));
        }
        if !self.geotransform.iter().all(|v| v.is_finite())
            || self.geotransform[1].abs() <= 0.0
            || self.geotransform[5].abs() <= 0.0
        {
            return Err(BurstL2Error::InvalidRequest(
                "phase closure geotransform must have finite non-zero pixel spacing".to_string(),
            ));
        }
        Ok(())
    }

    pub fn matches(&self, other: &Self) -> bool {
        if self.width != other.width || self.height != other.height {
            return false;
        }
        if !self.crs.trim().eq_ignore_ascii_case(other.crs.trim()) {
            return false;
        }
        for (idx, (a, b)) in self
            .geotransform
            .iter()
            .zip(other.geotransform.iter())
            .enumerate()
        {
            if !a.is_finite() || !b.is_finite() {
                return false;
            }
            let tol = if idx == 1 || idx == 5 { 1e-12 } else { 1e-9 };
            if (a - b).abs() > tol {
                return false;
            }
        }
        true
    }
}

/// Borrowed phase and coherence grid for one interferogram pair in a triplet closure check.
#[derive(Debug, Clone)]
pub struct PhaseClosurePairInput<'a> {
    pub pair_id: String,
    pub reference_date: String,
    pub secondary_date: String,
    pub grid: PhaseGridSpec,
    pub phase: &'a [f32],
    pub coherence: &'a [f32],
    /// Set true when `phase` contains unwrapped radians (enables additional integer `2*pi` jump detection).
    pub is_unwrapped: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseClosureTripletSummary {
    pub epochs: [String; 3],
    pub pairs: [String; 3],
    pub median_abs_closure_rad: f64,
    pub rms_closure_rad: f64,
    pub valid_pixels: usize,
    pub exceeds_threshold: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unwrapped_closure_median_rad: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unwrapped_2pi_error_ratio: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BadPairClosureRank {
    pub pair_id: String,
    pub high_closure_triplet_count: usize,
    pub total_triplet_count: usize,
    pub high_closure_fraction: f64,
    pub max_triplet_closure_rad: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhaseClosureQcReport {
    pub coherence_threshold: f64,
    pub min_valid_pixels: usize,
    pub closure_threshold_rad: f64,
    pub triplets_found: usize,
    pub triplets_evaluated: usize,
    pub triplets_skipped_low_pixels: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_closure_median_rad: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_triplet_closure_median_rad: Option<f64>,
    pub phase_closure_valid_pixels: usize,
    pub unwrapped_2pi_anomaly_triplets: usize,
    pub exceeds_threshold: bool,
    pub worst_triplets: Vec<PhaseClosureTripletSummary>,
    pub bad_pair_rankings: Vec<BadPairClosureRank>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PairDoneMarker {
    schema_version: u32,
    input_signature: String,
    hyp3_stem: String,
    mean_coherence: f64,
    valid_pixel_ratio: f64,
    unwrapped_valid_ratio: f64,
    unwrapper: String,
    elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subswath_merge_qc: Option<SubswathMergeQcReport>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    esd_qc: Option<EsdQcReport>,
    warnings: Vec<String>,
}

struct LoadedSubswathBurst {
    input: LocalEpochBurstInput,
    meta: BurstPhysicsMeta,
    _bbox_wsen: [f64; 4],
}

struct LoadedSubswathGroup {
    rank: u8,
    subswath: String,
    bursts: Vec<LoadedSubswathBurst>,
}

struct LoadedEpoch {
    input: LocalEpochBurstInput,
    meta: BurstPhysicsMeta,
    orbit: OrbitInterpolator,
    bbox_wsen: [f64; 4],
    date_compact: String,
    subswath_list: Vec<String>,
    subswath_groups: Vec<LoadedSubswathGroup>,
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let gp = self.parent[self.parent[x]];
            self.parent[x] = gp;
            x = gp;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        self.parent[rb] = ra;
        true
    }

    fn component_count(&mut self) -> usize {
        let mut roots = BTreeSet::new();
        for i in 0..self.parent.len() {
            roots.insert(self.find(i));
        }
        roots.len()
    }
}

fn sbas_subswath_rank(name: &str) -> Result<u8, BurstL2Error> {
    match name {
        "IW1" => Ok(0),
        "IW2" => Ok(1),
        "IW3" => Ok(2),
        other => Err(BurstL2Error::InvalidRequest(format!(
            "unsupported subswath '{other}'; expected IW1, IW2, or IW3"
        ))),
    }
}

fn validate_burst_tiff_dims(
    tiff_path: &Path,
    meta: &BurstPhysicsMeta,
    label: &str,
) -> Result<(), BurstL2Error> {
    let reader = insar_s1_safe::tiff_io::TiffReader::open_with_budget(
        tiff_path,
        insar_s1_safe::tiff_io::MAX_TIFF_BUFFER_BYTES,
    )?;
    let md = reader.metadata();
    if md.width as usize != meta.samples_per_burst || md.height as usize != meta.lines_per_burst {
        return Err(BurstL2Error::IncompatiblePair {
            field: format!("{label}_tiff_dimensions"),
            master: format!("xml={}x{}", meta.lines_per_burst, meta.samples_per_burst),
            secondary: format!("tiff={}x{}", md.height, md.width),
        });
    }
    Ok(())
}

fn load_single_epoch_burst(
    ep: &LocalEpochBurstInput,
    fallback_eof: Option<&PathBuf>,
    label: &str,
    seen_tiffs: &mut BTreeSet<PathBuf>,
    warnings: &mut Vec<String>,
) -> Result<(LocalEpochBurstInput, BurstPhysicsMeta, [f64; 4]), BurstL2Error> {
    if !ep.tiff_path.is_file() {
        return Err(BurstL2Error::InvalidRequest(format!(
            "{label} TIFF does not exist: {}",
            ep.tiff_path.display()
        )));
    }
    let canon_tiff = fs::canonicalize(&ep.tiff_path)
        .map_err(|e| BurstL2Error::io(format!("canonicalize {label} TIFF"), e))?;
    if !seen_tiffs.insert(canon_tiff.clone()) {
        return Err(BurstL2Error::InvalidRequest(format!(
            "duplicate epoch TIFF path in SBAS stack: {}",
            canon_tiff.display()
        )));
    }
    if !ep.xml_path.is_file() {
        return Err(BurstL2Error::InvalidRequest(format!(
            "{label} XML does not exist: {}",
            ep.xml_path.display()
        )));
    }
    let mut meta = parse_burst_xml_file(
        &ep.xml_path,
        Some(&ep.tiff_path),
        ep.burst_selector.as_ref(),
    )?;
    validate_hyp3_compat_polarization(meta.polarization.as_str())?;
    let eff_eof = ep
        .eof_path
        .as_ref()
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| fallback_eof.filter(|p| !p.as_os_str().is_empty()));
    let mut eff_input = ep.clone();
    eff_input.eof_path = eff_eof.cloned();
    if let Some(eof_path) = eff_eof {
        let eof = parse_esa_pod_eof_full_file(eof_path)?;
        if let Some(mission) = eof.mission {
            if mission != meta.platform {
                return Err(BurstL2Error::IncompatiblePair {
                    field: format!("{label}_eof_mission"),
                    master: meta.platform.to_string(),
                    secondary: mission.to_string(),
                });
            }
        }
        meta = meta.with_orbit_vectors(eof.vectors, "esa_pod_eof");
    } else {
        warnings.push(format!(
            "{label} ({}) using annotation XML orbit vectors (no .EOF supplied)",
            meta.acquisition_date_compact()
        ));
    }
    validate_burst_tiff_dims(&ep.tiff_path, &meta, label)?;
    let (bbox_wsen, _) = meta
        .geogrid
        .burst_bounds(meta.lines_per_burst, meta.samples_per_burst);
    Ok((eff_input, meta, bbox_wsen))
}

fn load_and_validate_epochs(
    req: &LocalSbasStackRequest,
) -> Result<(Vec<LoadedEpoch>, Vec<String>), BurstL2Error> {
    if req.epochs.len() < 2 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "SBAS stack requires at least 2 epochs, got {}",
            req.epochs.len()
        )));
    }
    req.network.validate()?;

    let mut warnings = Vec::new();
    let multi_count = req
        .epochs
        .iter()
        .filter(|e| !e.subswaths.is_empty())
        .count();
    if multi_count > 0 && multi_count != req.epochs.len() {
        return Err(BurstL2Error::InvalidRequest(
            "MixedSingleAndMultiSubswathEpochs: all SBAS epochs must be either single-subswath or multi-subswath"
                .to_string(),
        ));
    }
    let is_multi = multi_count == req.epochs.len();
    let mut loaded: Vec<LoadedEpoch> = Vec::with_capacity(req.epochs.len());
    let mut seen_tiffs: BTreeSet<PathBuf> = BTreeSet::new();

    if !is_multi {
        // Fast pre-pass so duplicate canonical TIFFs fail before parsing XML.
        for (idx, ep) in req.epochs.iter().enumerate() {
            if !ep.tiff_path.is_file() {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "epoch_{idx} TIFF does not exist: {}",
                    ep.tiff_path.display()
                )));
            }
            let canon_tiff = fs::canonicalize(&ep.tiff_path)
                .map_err(|e| BurstL2Error::io(format!("canonicalize epoch_{idx} TIFF"), e))?;
            if !seen_tiffs.insert(canon_tiff.clone()) {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "duplicate epoch TIFF path in SBAS stack: {}",
                    canon_tiff.display()
                )));
            }
        }
        seen_tiffs.clear();
        for (idx, ep) in req.epochs.iter().enumerate() {
            let label = format!("epoch_{idx}");
            let (eff_input, meta, bbox_wsen) =
                load_single_epoch_burst(ep, None, &label, &mut seen_tiffs, &mut warnings)?;
            let orbit = meta.build_orbit_interpolator()?;
            let date_compact = meta.acquisition_date_compact();
            let sw = meta.subswath.as_str().to_string();
            loaded.push(LoadedEpoch {
                input: eff_input,
                meta,
                orbit,
                bbox_wsen,
                date_compact,
                subswath_list: vec![sw],
                subswath_groups: Vec::new(),
            });
        }
    } else {
        for (idx, ep) in req.epochs.iter().enumerate() {
            if !(2..=3).contains(&ep.subswaths.len()) {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "epoch {idx} multi-subswath SBAS requires 2 or 3 subswaths (IW1/IW2/IW3), got {}",
                    ep.subswaths.len()
                )));
            }
            let mut seen_sw = BTreeSet::new();
            let mut groups: Vec<LoadedSubswathGroup> = Vec::with_capacity(ep.subswaths.len());
            let mut min_t_us: Option<i64> = None;
            let mut max_t_us: Option<i64> = None;
            let mut ep_ref_plat: Option<insar_s1_safe::Platform> = None;
            let mut ep_ref_pol: Option<insar_s1_safe::Polarization> = None;
            let mut ep_ref_pass: Option<insar_s1_safe::PassDirection> = None;
            let mut ep_ref_date: Option<String> = None;
            let mut union_bbox = [
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ];
            let mut ep_effective_eof: Option<PathBuf> = None;
            let mut ep_effective_eof_canon: Option<PathBuf> = None;
            // R2-1: pre-scan ALL EOF candidates (epoch-level and every nested burst) BEFORE
            // calling `load_single_epoch_burst` so every subswath gets the converged precise EOF
            // regardless of subswath ordering (e.g., IW2 None followed by IW3 Some(eof)).
            {
                let mut eof_candidates: Vec<(String, &PathBuf)> = Vec::new();
                if let Some(p) = ep.eof_path.as_ref().filter(|p| !p.as_os_str().is_empty()) {
                    eof_candidates.push((format!("epoch_{idx}"), p));
                }
                for sw_in in &ep.subswaths {
                    let sw_name = sw_in.subswath.trim().to_ascii_uppercase();
                    for (bidx, b) in sw_in.bursts.iter().enumerate() {
                        if let Some(p) = b.eof_path.as_ref().filter(|p| !p.as_os_str().is_empty()) {
                            eof_candidates.push((format!("epoch_{idx}_{sw_name}_burst_{bidx}"), p));
                        }
                    }
                }
                for (cand_label, p) in eof_candidates {
                    if !p.is_file() {
                        return Err(BurstL2Error::InvalidRequest(format!(
                            "{cand_label} EOF does not exist: {}",
                            p.display()
                        )));
                    }
                    let canon = fs::canonicalize(p).map_err(|e| {
                        BurstL2Error::io(format!("canonicalize {cand_label} EOF"), e)
                    })?;
                    if let Some(ref existing_canon) = ep_effective_eof_canon {
                        if *existing_canon != canon {
                            return Err(BurstL2Error::InvalidRequest(format!(
                                "epoch_{idx} contains conflicting EOF files ({} vs {})",
                                existing_canon.display(),
                                canon.display()
                            )));
                        }
                    } else {
                        ep_effective_eof = Some(p.clone());
                        ep_effective_eof_canon = Some(canon);
                    }
                }
            }

            for sw_in in &ep.subswaths {
                let sw_name = sw_in.subswath.trim().to_ascii_uppercase();
                let rank = sbas_subswath_rank(&sw_name)?;
                if !seen_sw.insert(rank) {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "epoch {idx} contains duplicate subswath '{sw_name}'"
                    )));
                }
                if !(1..=9).contains(&sw_in.bursts.len()) {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "epoch {idx} subswath '{sw_name}' must contain 1..=9 bursts, got {}",
                        sw_in.bursts.len()
                    )));
                }
                let mut bursts = Vec::with_capacity(sw_in.bursts.len());
                for (bidx, b) in sw_in.bursts.iter().enumerate() {
                    let label = format!("epoch_{idx}_{sw_name}_burst_{bidx}");
                    let (eff_b, meta, bb) = load_single_epoch_burst(
                        b,
                        ep_effective_eof.as_ref(),
                        &label,
                        &mut seen_tiffs,
                        &mut warnings,
                    )?;
                    // Validate orbit coverage & non-zero multilooked dims for EVERY burst of EVERY subswath.
                    let burst_orb = meta.build_orbit_interpolator()?;
                    let burst_stop = meta.burst_stop_time()?;
                    burst_orb.evaluate(meta.burst_start_time)?;
                    burst_orb.evaluate(burst_stop)?;
                    if meta.lines_per_burst < req.network.multilook_azimuth
                        || meta.samples_per_burst < req.network.multilook_range
                    {
                        return Err(BurstL2Error::InvalidRequest(format!(
                            "{label} dimensions ({}x{}) are smaller than multilook ({}x{})",
                            meta.lines_per_burst,
                            meta.samples_per_burst,
                            req.network.multilook_azimuth,
                            req.network.multilook_range
                        )));
                    }
                    if meta.subswath.as_str() != sw_name {
                        return Err(BurstL2Error::IncompatiblePair {
                            field: format!("{label}_subswath"),
                            master: sw_name.clone(),
                            secondary: meta.subswath.as_str().to_string(),
                        });
                    }
                    let d = meta.acquisition_date_compact();
                    if let Some(ref ref_p) = ep_ref_plat {
                        if *ref_p != meta.platform {
                            return Err(BurstL2Error::IncompatiblePair {
                                field: format!("epoch_{idx}_platform"),
                                master: ref_p.to_string(),
                                secondary: meta.platform.to_string(),
                            });
                        }
                    } else {
                        ep_ref_plat = Some(meta.platform);
                    }
                    if let Some(ref ref_pol) = ep_ref_pol {
                        if *ref_pol != meta.polarization {
                            return Err(BurstL2Error::IncompatiblePair {
                                field: format!("epoch_{idx}_polarization"),
                                master: ref_pol.to_string(),
                                secondary: meta.polarization.to_string(),
                            });
                        }
                    } else {
                        ep_ref_pol = Some(meta.polarization);
                    }
                    if let Some(ref ref_pass) = ep_ref_pass {
                        if *ref_pass != meta.pass_direction {
                            return Err(BurstL2Error::IncompatiblePair {
                                field: format!("epoch_{idx}_pass_direction"),
                                master: ref_pass.to_string(),
                                secondary: meta.pass_direction.to_string(),
                            });
                        }
                    } else {
                        ep_ref_pass = Some(meta.pass_direction);
                    }
                    if let Some(ref ref_date) = ep_ref_date {
                        if *ref_date != d {
                            return Err(BurstL2Error::IncompatiblePair {
                                field: format!("epoch_{idx}_date"),
                                master: ref_date.clone(),
                                secondary: d,
                            });
                        }
                    } else {
                        ep_ref_date = Some(d);
                    }
                    let mid_us = meta.burst_start_time.epoch_micros()
                        + (meta.burst_mid_time_offset_s() * 1e6).round() as i64;
                    min_t_us = Some(min_t_us.map_or(mid_us, |v| v.min(mid_us)));
                    max_t_us = Some(max_t_us.map_or(mid_us, |v| v.max(mid_us)));
                    union_bbox[0] = union_bbox[0].min(bb[0]);
                    union_bbox[1] = union_bbox[1].min(bb[1]);
                    union_bbox[2] = union_bbox[2].max(bb[2]);
                    union_bbox[3] = union_bbox[3].max(bb[3]);
                    bursts.push(LoadedSubswathBurst {
                        input: eff_b,
                        meta,
                        _bbox_wsen: bb,
                    });
                }
                bursts.sort_by_key(|b| b.meta.burst_start_time);
                for win in bursts.windows(2) {
                    if detect_burst_overlap(&win[0].meta, &win[1].meta).is_err() {
                        return Err(BurstL2Error::InvalidRequest(format!(
                            "epoch {idx} subswath '{sw_name}' bursts are not contiguous overlapping bursts"
                        )));
                    }
                }
                groups.push(LoadedSubswathGroup {
                    rank,
                    subswath: sw_name,
                    bursts,
                });
            }

            groups.sort_by_key(|g| g.rank);
            if let (Some(lo), Some(hi)) = (min_t_us, max_t_us) {
                let spread_s = ((hi - lo) as f64) * 1e-6;
                if spread_s > MAX_SUBSWATH_TIME_SPREAD_S {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "epoch {idx} subswath acquisition time spread ({spread_s:.1}s) exceeds {MAX_SUBSWATH_TIME_SPREAD_S:.0}s"
                    )));
                }
            }
            let subswath_list: Vec<String> = groups.iter().map(|g| g.subswath.clone()).collect();
            let anchor_grp = groups
                .iter()
                .find(|g| g.subswath == "IW2")
                .unwrap_or(&groups[0]);
            let anchor_meta = anchor_grp.bursts[0].meta.clone();
            let anchor_orbit = anchor_meta.build_orbit_interpolator()?;
            let date_compact = anchor_meta.acquisition_date_compact();
            let mut eff_ep_input = ep.clone();
            eff_ep_input.eof_path = ep_effective_eof;
            loaded.push(LoadedEpoch {
                input: eff_ep_input,
                meta: anchor_meta,
                orbit: anchor_orbit,
                bbox_wsen: union_bbox,
                date_compact,
                subswath_list,
                subswath_groups: groups,
            });
        }
    }

    // Sort epochs strictly by acquisition start time.
    loaded.sort_by_key(|e| e.meta.burst_start_time);

    // Validate strict uniqueness of acquisition dates and consistent geometry/mode.
    let ref_ep = &loaded[0];
    let mut seen_dates = BTreeSet::new();
    for ep in &loaded {
        if !seen_dates.insert(ep.date_compact.clone()) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "duplicate acquisition date {} in SBAS stack",
                ep.date_compact
            )));
        }
        if ep.subswath_list != ref_ep.subswath_list {
            return Err(BurstL2Error::IncompatiblePair {
                field: format!("epoch_{}_subswaths", ep.date_compact),
                master: ref_ep.subswath_list.join("+"),
                secondary: ep.subswath_list.join("+"),
            });
        }
        if ep.meta.platform != ref_ep.meta.platform {
            return Err(BurstL2Error::IncompatiblePair {
                field: "platform".to_string(),
                master: ref_ep.meta.platform.to_string(),
                secondary: ep.meta.platform.to_string(),
            });
        }
        if ep.meta.polarization != ref_ep.meta.polarization {
            return Err(BurstL2Error::IncompatiblePair {
                field: "polarization".to_string(),
                master: ref_ep.meta.polarization.to_string(),
                secondary: ep.meta.polarization.to_string(),
            });
        }
        if ep.meta.pass_direction != ref_ep.meta.pass_direction {
            return Err(BurstL2Error::IncompatiblePair {
                field: "pass_direction".to_string(),
                master: ref_ep.meta.pass_direction.to_string(),
                secondary: ep.meta.pass_direction.to_string(),
            });
        }
        if !is_multi {
            if ep.meta.subswath != ref_ep.meta.subswath {
                return Err(BurstL2Error::IncompatiblePair {
                    field: "subswath".to_string(),
                    master: ref_ep.meta.subswath.to_string(),
                    secondary: ep.meta.subswath.to_string(),
                });
            }
            if ep.meta.lines_per_burst != ref_ep.meta.lines_per_burst
                || ep.meta.samples_per_burst != ref_ep.meta.samples_per_burst
            {
                return Err(BurstL2Error::IncompatiblePair {
                    field: format!("epoch_{}_dimensions", ep.date_compact),
                    master: format!(
                        "{}x{}",
                        ref_ep.meta.lines_per_burst, ref_ep.meta.samples_per_burst
                    ),
                    secondary: format!("{}x{}", ep.meta.lines_per_burst, ep.meta.samples_per_burst),
                });
            }
            if let (Some(ref_rel), Some(ep_rel)) =
                (ref_ep.meta.relative_burst_id, ep.meta.relative_burst_id)
            {
                if ep_rel != ref_rel {
                    return Err(BurstL2Error::IncompatiblePair {
                        field: format!("epoch_{}_relative_burst_id", ep.date_compact),
                        master: ref_rel.to_string(),
                        secondary: ep_rel.to_string(),
                    });
                }
            }
        } else {
            for (rg, eg) in ref_ep.subswath_groups.iter().zip(ep.subswath_groups.iter()) {
                if rg.bursts.len() != eg.bursts.len() {
                    return Err(BurstL2Error::IncompatiblePair {
                        field: format!("epoch_{}_{}_burst_count", ep.date_compact, eg.subswath),
                        master: rg.bursts.len().to_string(),
                        secondary: eg.bursts.len().to_string(),
                    });
                }
                for (bidx, (rb, eb)) in rg.bursts.iter().zip(eg.bursts.iter()).enumerate() {
                    if let (Some(r_rel), Some(e_rel)) =
                        (rb.meta.relative_burst_id, eb.meta.relative_burst_id)
                    {
                        if r_rel != e_rel {
                            return Err(BurstL2Error::IncompatiblePair {
                                field: format!(
                                    "epoch_{}_{}_burst_{bidx}_relative_burst_id",
                                    ep.date_compact, eg.subswath
                                ),
                                master: r_rel.to_string(),
                                secondary: e_rel.to_string(),
                            });
                        }
                    }
                    let ix0 = rb._bbox_wsen[0].max(eb._bbox_wsen[0]);
                    let iy0 = rb._bbox_wsen[1].max(eb._bbox_wsen[1]);
                    let ix1 = rb._bbox_wsen[2].min(eb._bbox_wsen[2]);
                    let iy1 = rb._bbox_wsen[3].min(eb._bbox_wsen[3]);
                    if !(ix1 > ix0 && iy1 > iy0) {
                        return Err(BurstL2Error::InvalidRequest(format!(
                            "epoch_{}_{}_burst_{bidx} has no geographic overlap with reference epoch {}",
                            ep.date_compact, eg.subswath, ref_ep.date_compact
                        )));
                    }
                }
            }
        }
    }

    Ok((loaded, warnings))
}

fn build_network_plan(
    loaded: &[LoadedEpoch],
    dem_path: Option<&Path>,
    net: &LocalStackNetworkConfig,
    mut warnings: Vec<String>,
) -> Result<SbasNetworkPlan, BurstL2Error> {
    let n = loaded.len();
    let ref_idx = n / 2;

    // Precompute pairwise baselines (upper triangle i < j).
    let mut bperp_mat = vec![vec![0.0f64; n]; n];
    let mut dt_mat = vec![vec![0.0f64; n]; n];
    for i in 0..n {
        for j in (i + 1)..n {
            let bl = compute_baselines(
                &loaded[i].meta,
                &loaded[i].orbit,
                &loaded[j].meta,
                &loaded[j].orbit,
            )?;
            bperp_mat[i][j] = bl.perp_baseline_m;
            bperp_mat[j][i] = -bl.perp_baseline_m;
            dt_mat[i][j] = bl.temporal_baseline_days;
            dt_mat[j][i] = -bl.temporal_baseline_days;
        }
    }

    let mut epochs = Vec::with_capacity(n);
    let mut bboxes = Vec::with_capacity(n);
    for (i, ep) in loaded.iter().enumerate() {
        bboxes.push(ep.bbox_wsen);
        epochs.push(SbasEpochSummary {
            index: i,
            date: ep.date_compact.clone(),
            platform: ep.meta.platform.as_str().to_string(),
            subswath: ep.meta.subswath.as_str().to_string(),
            polarization: ep.meta.polarization.as_str().to_string(),
            pass_direction: ep.meta.pass_direction.as_str().to_string(),
            burst_id: ep.meta.burst_id.clone(),
            absolute_orbit: ep.meta.absolute_orbit,
            orbit_source: ep.meta.orbit_source.clone(),
            lines: ep.meta.lines_per_burst,
            samples: ep.meta.samples_per_burst,
            dt_to_ref_days: dt_mat[ref_idx][i],
            bperp_to_ref_m: bperp_mat[ref_idx][i],
        });
    }

    let is_multi_sw = loaded
        .first()
        .is_some_and(|e| !e.subswath_groups.is_empty());
    let effective_res = net.effective_geocode_resolution_deg(is_multi_sw);
    let plan_subswaths = if is_multi_sw {
        loaded[0].subswath_list.clone()
    } else {
        Vec::new()
    };
    let target_grid = TargetGrid::from_intersection_bboxes(&bboxes, effective_res)?;

    // Candidate edges meeting baseline thresholds, keeping k_nearest forward neighbors per epoch.
    let mut selected: BTreeSet<(usize, usize)> = BTreeSet::new();
    let mut mst_edges: BTreeSet<(usize, usize)> = BTreeSet::new();

    for i in 0..n {
        let mut cands: Vec<(usize, f64)> = Vec::new();
        for j in (i + 1)..n {
            let dt = dt_mat[i][j].abs();
            let bp = bperp_mat[i][j].abs();
            if dt <= net.max_temporal_baseline_days && bp <= net.max_perp_baseline_m {
                cands.push((j, dt));
            }
        }
        cands.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        for (j, _) in cands.into_iter().take(net.k_nearest) {
            selected.insert((i, j));
        }
    }

    let mut uf = UnionFind::new(n);
    for &(i, j) in &selected {
        uf.union(i, j);
    }

    if net.ensure_connected_mst && uf.component_count() > 1 {
        let mut all_edges: Vec<(f64, usize, usize)> = Vec::new();
        for i in 0..n {
            for j in (i + 1)..n {
                let ndt = dt_mat[i][j].abs() / net.max_temporal_baseline_days.max(1.0);
                let nbp = bperp_mat[i][j].abs() / net.max_perp_baseline_m.max(1.0);
                let weight = ndt * ndt + nbp * nbp;
                all_edges.push((weight, i, j));
            }
        }
        all_edges.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.2.cmp(&b.2))
        });
        for (_w, i, j) in all_edges {
            if uf.union(i, j) {
                selected.insert((i, j));
                mst_edges.insert((i, j));
                warnings.push(format!(
                    "MST bridge added: {}_{} (dt={:.1}d, bperp={:.1}m)",
                    loaded[i].date_compact, loaded[j].date_compact, dt_mat[i][j], bperp_mat[i][j]
                ));
            }
        }
    }

    let connected_components = uf.component_count();
    if selected.is_empty() {
        return Err(BurstL2Error::InvalidRequest(
            "no SBAS pairs satisfy baseline thresholds; increase max_temporal_baseline_days or max_perp_baseline_m, or enable ensure_connected_mst".to_string(),
        ));
    }

    // R2-2: Validate pairwise non-empty geographic bbox overlap for EVERY selected pair
    // across ALL subswaths and burst positions (not just against loaded[0]).
    if is_multi_sw {
        for &(i, j) in &selected {
            let m = &loaded[i];
            let s = &loaded[j];
            for (mg, sg) in m.subswath_groups.iter().zip(s.subswath_groups.iter()) {
                for (bidx, (mb, sb)) in mg.bursts.iter().zip(sg.bursts.iter()).enumerate() {
                    let ix0 = mb._bbox_wsen[0].max(sb._bbox_wsen[0]);
                    let iy0 = mb._bbox_wsen[1].max(sb._bbox_wsen[1]);
                    let ix1 = mb._bbox_wsen[2].min(sb._bbox_wsen[2]);
                    let iy1 = mb._bbox_wsen[3].min(sb._bbox_wsen[3]);
                    if !(ix1 > ix0 && iy1 > iy0) {
                        return Err(BurstL2Error::InvalidRequest(format!(
                            "selected pair {}_{} subswath '{}' burst_{bidx} has no geographic overlap",
                            m.date_compact, s.date_compact, mg.subswath
                        )));
                    }
                    if let (Some(id_m), Some(id_s)) =
                        (mb.meta.relative_burst_id, sb.meta.relative_burst_id)
                    {
                        if id_m != id_s {
                            return Err(BurstL2Error::InvalidRequest(format!(
                                "selected pair {}_{} subswath '{}' burst_{bidx} relative_burst_id mismatch ({id_m} vs {id_s})",
                                m.date_compact, s.date_compact, mg.subswath
                            )));
                        }
                    }
                }
            }
        }
    }

    let mut pairs = Vec::with_capacity(selected.len());
    for (idx, (i, j)) in selected.into_iter().enumerate() {
        let m = &loaded[i];
        let s = &loaded[j];
        let dt = dt_mat[i][j];
        let bp = bperp_mat[i][j];
        let pair_slug = format!("{}_{}", m.date_compact, s.date_compact);
        let seed = format!(
            "{}|{}|{}|{}|{}",
            m.meta.burst_id, s.meta.burst_id, m.date_compact, s.date_compact, m.meta.absolute_orbit
        );
        let hyp3_stem = format_hyp3_compat_stem(&m.meta, &s.meta, dt, &seed)?;
        pairs.push(SbasPairSpec {
            pair_index: idx,
            reference_index: i,
            secondary_index: j,
            reference_date: m.date_compact.clone(),
            secondary_date: s.date_compact.clone(),
            temporal_baseline_days: dt,
            perp_baseline_m: bp,
            pair_slug,
            hyp3_stem,
            is_mst_edge: mst_edges.contains(&(i, j)),
        });
    }

    let dem_source = match dem_path {
        Some(p) => p
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "external_dem".to_string()),
        None => "none_ellipsoid".to_string(),
    };

    Ok(SbasNetworkPlan {
        epochs,
        pairs,
        reference_epoch_index: ref_idx,
        connected_components,
        target_grid,
        dem_source,
        subswaths: plan_subswaths,
        effective_geocode_resolution_deg: effective_res,
        warnings,
    })
}

/// Zero-side-effect preflight that validates epochs, computes baselines, builds the
/// SBAS network graph, and resolves the shared intersection WGS84 `TargetGrid`.
pub fn preflight_local_sbas_stack(
    req: &LocalSbasStackRequest,
) -> Result<SbasNetworkPlan, BurstL2Error> {
    let (loaded, warnings) = load_and_validate_epochs(req)?;
    if let Some(ref dp) = req.dem_path {
        if !dp.is_file() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "DEM path does not exist: {}",
                dp.display()
            )));
        }
    }
    build_network_plan(&loaded, req.dem_path.as_deref(), &req.network, warnings)
}

fn compute_pair_signature(
    m: &LoadedEpoch,
    s: &LoadedEpoch,
    dem_path: Option<&Path>,
    net: &LocalStackNetworkConfig,
    grid: &TargetGrid,
) -> String {
    let mut h = Sha256::new();
    let feed_lp = |h: &mut Sha256, bytes: &[u8]| {
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    };
    let feed_path = |h: &mut Sha256, label: &str, p: &Path| {
        feed_lp(h, label.as_bytes());
        let norm = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let norm_s = norm.to_string_lossy().replace('\\', "/");
        feed_lp(h, norm_s.as_bytes());
        if let Ok(md) = fs::metadata(p) {
            h.update(md.len().to_le_bytes());
            if let Ok(mt) = md.modified() {
                if let Ok(dur) = mt.duration_since(std::time::UNIX_EPOCH) {
                    h.update(dur.as_secs().to_le_bytes());
                    h.update(dur.subsec_nanos().to_le_bytes());
                }
            }
        }
    };
    let feed_selector = |h: &mut Sha256, label: &str, sel: Option<&BurstSelector>| {
        feed_lp(h, label.as_bytes());
        let bytes = serde_json::to_vec(&sel).unwrap_or_else(|_| b"null".to_vec());
        feed_lp(h, &bytes);
    };
    h.update(2u32.to_le_bytes()); // signature_version = 2
    if m.subswath_groups.is_empty() {
        feed_path(&mut h, "mtiff", &m.input.tiff_path);
        feed_path(&mut h, "mxml", &m.input.xml_path);
        if let Some(ref p) = m.input.eof_path {
            feed_path(&mut h, "meof", p);
        }
        feed_selector(&mut h, "msel", m.input.burst_selector.as_ref());
        feed_path(&mut h, "stiff", &s.input.tiff_path);
        feed_path(&mut h, "sxml", &s.input.xml_path);
        if let Some(ref p) = s.input.eof_path {
            feed_path(&mut h, "seof", p);
        }
        feed_selector(&mut h, "ssel", s.input.burst_selector.as_ref());
    } else {
        for (mg, sg) in m.subswath_groups.iter().zip(s.subswath_groups.iter()) {
            feed_lp(&mut h, mg.subswath.as_bytes());
            h.update((mg.bursts.len() as u64).to_le_bytes());
            for (mb, sb) in mg.bursts.iter().zip(sg.bursts.iter()) {
                feed_path(&mut h, "mtiff", &mb.input.tiff_path);
                feed_path(&mut h, "mxml", &mb.input.xml_path);
                if let Some(ref p) = mb.input.eof_path {
                    feed_path(&mut h, "meof", p);
                }
                feed_selector(&mut h, "msel", mb.input.burst_selector.as_ref());
                feed_path(&mut h, "stiff", &sb.input.tiff_path);
                feed_path(&mut h, "sxml", &sb.input.xml_path);
                if let Some(ref p) = sb.input.eof_path {
                    feed_path(&mut h, "seof", p);
                }
                feed_selector(&mut h, "ssel", sb.input.burst_selector.as_ref());
            }
        }
    }
    if let Some(dp) = dem_path {
        feed_path(&mut h, "dem", dp);
    }
    h.update(grid.west_deg.to_bits().to_le_bytes());
    h.update(grid.north_deg.to_bits().to_le_bytes());
    h.update((grid.width as u64).to_le_bytes());
    h.update((grid.height as u64).to_le_bytes());
    h.update(grid.resolution_deg.to_bits().to_le_bytes());
    let cfg_json = serde_json::json!({
        "ml_rg": net.multilook_range,
        "ml_az": net.multilook_azimuth,
        "coh_rg": net.coherence_window_range,
        "coh_az": net.coherence_window_azimuth,
        "geom": net.geometry_mode,
        "sinc": net.sinc_window,
        "goldstein": net.goldstein,
        "unwrap": net.unwrap,
        "esd": net.esd,
        "merge": net.merge,
        "grid": grid,
    });
    feed_lp(&mut h, cfg_json.to_string().as_bytes());
    format!("{:x}", h.finalize())
}

const REQUIRED_SIDECAR_KEYS: &[&str] = &[
    "Reference Granule:",
    "Secondary Granule:",
    "Reference Orbit Number:",
    "Secondary Orbit Number:",
    "Baseline:",
    "UTC time:",
    "Heading:",
    "Spacecraft height:",
    "Earth radius at nadir:",
    "Slant range near:",
    "Range looks:",
    "Azimuth looks:",
    "Unwrapping type:",
];

fn read_u16_e(bytes: &[u8], le: bool) -> Option<u16> {
    let arr: [u8; 2] = bytes.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(arr)
    } else {
        u16::from_be_bytes(arr)
    })
}

fn read_u32_e(bytes: &[u8], le: bool) -> Option<u32> {
    let arr: [u8; 4] = bytes.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(arr)
    } else {
        u32::from_be_bytes(arr)
    })
}

fn read_u64_e(bytes: &[u8], le: bool) -> Option<u64> {
    let arr: [u8; 8] = bytes.try_into().ok()?;
    Some(if le {
        u64::from_le_bytes(arr)
    } else {
        u64::from_be_bytes(arr)
    })
}

fn tiff_int_elem_size(field_type: u16, allow_long8: bool) -> Option<u64> {
    match field_type {
        3 => Some(2),                 // SHORT
        4 => Some(4),                 // LONG
        16 if allow_long8 => Some(8), // LONG8 (BigTIFF)
        _ => None,
    }
}

fn decode_tiff_int_array(
    f: &mut fs::File,
    file_len: u64,
    le: bool,
    is_bigtiff: bool,
    field_type: u16,
    count: u64,
    val_off_bytes: &[u8],
) -> Option<Vec<u64>> {
    use std::io::{Read, Seek, SeekFrom};
    if count == 0 || count > 1_048_576 {
        return None;
    }
    let elem_size = tiff_int_elem_size(field_type, is_bigtiff)?;
    let total_bytes = count.checked_mul(elem_size)?;
    let inline_limit = if is_bigtiff { 8u64 } else { 4u64 };
    let raw = if total_bytes <= inline_limit {
        val_off_bytes.get(..total_bytes as usize)?.to_vec()
    } else {
        let min_off = if is_bigtiff { 16u64 } else { 8u64 };
        let offset = if is_bigtiff {
            read_u64_e(val_off_bytes, le)?
        } else {
            read_u32_e(val_off_bytes, le)? as u64
        };
        if offset < min_off
            || offset
                .checked_add(total_bytes)
                .is_none_or(|end| end > file_len)
        {
            return None;
        }
        f.seek(SeekFrom::Start(offset)).ok()?;
        let mut buf = vec![0u8; total_bytes as usize];
        f.read_exact(&mut buf).ok()?;
        buf
    };
    let mut out = Vec::with_capacity(count as usize);
    let step = elem_size as usize;
    for chunk in raw.chunks_exact(step) {
        let v = match step {
            2 => read_u16_e(chunk, le)? as u64,
            4 => read_u32_e(chunk, le)? as u64,
            8 => read_u64_e(chunk, le)?,
            _ => return None,
        };
        out.push(v);
    }
    Some(out)
}

fn validate_tiff_extents(file_len: u64, offsets: &[u64], byte_counts: &[u64]) -> bool {
    if offsets.is_empty() || offsets.len() != byte_counts.len() {
        return false;
    }
    offsets.iter().zip(byte_counts.iter()).all(|(&off, &bc)| {
        bc > 0 && off >= 8 && off.checked_add(bc).is_some_and(|end| end <= file_len)
    })
}

fn has_valid_tiff_structure(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let Ok(file_len) = f.metadata().map(|m| m.len()) else {
        return false;
    };
    if file_len < 8 {
        return false;
    }
    let mut hdr = [0u8; 8];
    if f.read_exact(&mut hdr).is_err() {
        return false;
    }
    let magic = [hdr[0], hdr[1], hdr[2], hdr[3]];
    let (le, is_bigtiff, ifd_off) = match magic {
        [b'I', b'I', 42, 0] | [b'M', b'M', 0, 42] => {
            let le = magic[0] == b'I';
            let Some(off) = read_u32_e(&hdr[4..8], le) else {
                return false;
            };
            (le, false, off as u64)
        }
        [b'I', b'I', 43, 0] | [b'M', b'M', 0, 43] => {
            if file_len < 16 {
                return false;
            }
            let le = magic[0] == b'I';
            let (Some(offset_size), Some(zero)) =
                (read_u16_e(&hdr[4..6], le), read_u16_e(&hdr[6..8], le))
            else {
                return false;
            };
            if offset_size != 8 || zero != 0 {
                return false;
            }
            let mut off_buf = [0u8; 8];
            if f.read_exact(&mut off_buf).is_err() {
                return false;
            }
            let Some(off) = read_u64_e(&off_buf, le) else {
                return false;
            };
            (le, true, off)
        }
        _ => return false,
    };

    let (min_off, cnt_size, entry_size, next_size) = if is_bigtiff {
        (16u64, 8u64, 20u64, 8u64)
    } else {
        (8u64, 2u64, 12u64, 4u64)
    };
    if ifd_off < min_off || ifd_off.checked_add(cnt_size).is_none_or(|e| e > file_len) {
        return false;
    }
    if f.seek(SeekFrom::Start(ifd_off)).is_err() {
        return false;
    }
    let entry_count = if is_bigtiff {
        let mut cnt_buf = [0u8; 8];
        if f.read_exact(&mut cnt_buf).is_err() {
            return false;
        }
        let Some(c) = read_u64_e(&cnt_buf, le) else {
            return false;
        };
        c
    } else {
        let mut cnt_buf = [0u8; 2];
        if f.read_exact(&mut cnt_buf).is_err() {
            return false;
        }
        let Some(c) = read_u16_e(&cnt_buf, le) else {
            return false;
        };
        c as u64
    };
    if entry_count == 0 || entry_count > 65_536 {
        return false;
    }
    let Some(table_bytes) = entry_count
        .checked_mul(entry_size)
        .and_then(|b| b.checked_add(next_size))
    else {
        return false;
    };
    if ifd_off
        .checked_add(cnt_size)
        .and_then(|o| o.checked_add(table_bytes))
        .is_none_or(|end| end > file_len)
    {
        return false;
    }
    let mut table = vec![0u8; table_bytes as usize];
    if f.read_exact(&mut table).is_err() {
        return false;
    }
    let entries_end = (entry_count * entry_size) as usize;
    let next_ifd = if is_bigtiff {
        read_u64_e(&table[entries_end..entries_end + 8], le).unwrap_or(u64::MAX)
    } else {
        read_u32_e(&table[entries_end..entries_end + 4], le)
            .map(u64::from)
            .unwrap_or(u64::MAX)
    };
    if next_ifd != 0
        && (next_ifd < min_off || next_ifd.checked_add(cnt_size).is_none_or(|e| e > file_len))
    {
        return false;
    }

    let mut width: Option<u64> = None;
    let mut length: Option<u64> = None;
    let mut strip_offsets: Option<Vec<u64>> = None;
    let mut strip_byte_counts: Option<Vec<u64>> = None;
    let mut tile_offsets: Option<Vec<u64>> = None;
    let mut tile_byte_counts: Option<Vec<u64>> = None;

    for raw in table[..entries_end].chunks_exact(entry_size as usize) {
        let Some(tag) = read_u16_e(&raw[0..2], le) else {
            return false;
        };
        let Some(field_type) = read_u16_e(&raw[2..4], le) else {
            return false;
        };
        let (count, val_off) = if is_bigtiff {
            let Some(c) = read_u64_e(&raw[4..12], le) else {
                return false;
            };
            (c, &raw[12..20])
        } else {
            let Some(c) = read_u32_e(&raw[4..8], le) else {
                return false;
            };
            (c as u64, &raw[8..12])
        };
        match tag {
            256 => {
                let Some(vals) = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                ) else {
                    return false;
                };
                width = vals.first().copied();
            }
            257 => {
                let Some(vals) = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                ) else {
                    return false;
                };
                length = vals.first().copied();
            }
            273 => {
                strip_offsets = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
                if strip_offsets.is_none() {
                    return false;
                }
            }
            279 => {
                strip_byte_counts = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
                if strip_byte_counts.is_none() {
                    return false;
                }
            }
            324 => {
                tile_offsets = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
                if tile_offsets.is_none() {
                    return false;
                }
            }
            325 => {
                tile_byte_counts = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
                if tile_byte_counts.is_none() {
                    return false;
                }
            }
            _ => {}
        }
    }

    if width.unwrap_or(0) == 0 || length.unwrap_or(0) == 0 {
        return false;
    }
    if let (Some(offs), Some(bcs)) = (strip_offsets.as_deref(), strip_byte_counts.as_deref()) {
        return validate_tiff_extents(file_len, offs, bcs);
    }
    if let (Some(offs), Some(bcs)) = (tile_offsets.as_deref(), tile_byte_counts.as_deref()) {
        return validate_tiff_extents(file_len, offs, bcs);
    }
    false
}

fn has_valid_sidecar_txt(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| !m.file_type().is_symlink() && m.is_file())
        .unwrap_or(false)
        && fs::read_to_string(path)
            .map(|s| {
                REQUIRED_SIDECAR_KEYS
                    .iter()
                    .all(|key| s.lines().any(|line| line.starts_with(key)))
            })
            .unwrap_or(false)
}

fn pair_outputs_valid(pair_dir: &Path, stem: &str) -> bool {
    let required_tifs = [
        format!("{stem}_unw_phase_clip.tif"),
        format!("{stem}_corr_clip.tif"),
        format!("{stem}_conncomp_clip.tif"),
        format!("{stem}_dem_clip.tif"),
        format!("{stem}_lv_theta_clip.tif"),
        format!("{stem}_lv_phi_clip.tif"),
    ];
    if !required_tifs.iter().all(|name| {
        let p = pair_dir.join(name);
        fs::symlink_metadata(&p)
            .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() >= 26)
            .unwrap_or(false)
            && has_valid_tiff_structure(&p)
    }) {
        return false;
    }
    has_valid_sidecar_txt(&pair_dir.join(format!("{stem}.txt")))
}

fn write_atomic_synced_file(path: &Path, bytes: &[u8]) -> Result<(), BurstL2Error> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let fname = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{fname}.{}.{nonce}.tmp", std::process::id()));
    if let Err(e) = write_synced_file(&tmp_path, bytes) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(BurstL2Error::io(
            format!(
                "atomic rename '{}' -> '{}'",
                tmp_path.display(),
                path.display()
            ),
            e,
        ));
    }
    Ok(())
}

fn target_grids_match(a: &TargetGrid, b: &TargetGrid) -> bool {
    a.width == b.width
        && a.height == b.height
        && (a.west_deg - b.west_deg).abs() <= 1e-9
        && (a.north_deg - b.north_deg).abs() <= 1e-9
        && (a.resolution_deg - b.resolution_deg).abs() <= 1e-12
}

fn existing_qc_matches_plan(
    qc_path: &Path,
    expected_slugs: &BTreeSet<&str>,
    target_grid: &TargetGrid,
) -> bool {
    let ok_file = fs::symlink_metadata(qc_path)
        .map(|m| !m.file_type().is_symlink() && m.is_file() && m.len() > 0)
        .unwrap_or(false);
    if !ok_file {
        return false;
    }
    let Ok(text) = fs::read_to_string(qc_path) else {
        return false;
    };
    let Ok(existing) = serde_json::from_str::<SbasStackReport>(&text) else {
        return false;
    };
    if existing.schema_version != SBAS_STACK_SCHEMA_VERSION
        || existing.cancelled
        || existing.pair_count != expected_slugs.len()
        || existing.pairs.len() != expected_slugs.len()
        || !target_grids_match(&existing.target_grid, target_grid)
    {
        return false;
    }
    let existing_slugs: BTreeSet<&str> = existing
        .pairs
        .iter()
        .map(|p| p.pair_slug.as_str())
        .collect();
    existing_slugs == *expected_slugs
}

fn should_write_sbas_qc(
    computed_count: usize,
    pruned_count: usize,
    qc_path: &Path,
    expected_slugs: &BTreeSet<&str>,
    target_grid: &TargetGrid,
) -> bool {
    if computed_count > 0 || pruned_count > 0 {
        return true;
    }
    !existing_qc_matches_plan(qc_path, expected_slugs, target_grid)
}

fn prune_and_publish_qc<F>(
    ifg_root: &Path,
    expected_slugs: &BTreeSet<&str>,
    target_grid: &TargetGrid,
    qc_path: &Path,
    computed_count: usize,
    cancel: Option<&AtomicBool>,
    build_qc_bytes: F,
) -> Result<usize, BurstL2Error>
where
    F: FnOnce(usize) -> Result<Vec<u8>, BurstL2Error>,
{
    check_cancel(cancel)?;
    let pruned = prune_stale_pair_dirs(ifg_root, expected_slugs)?;
    // Final cancellation gate AFTER pruning and BEFORE publishing stack QC.
    check_cancel(cancel)?;
    if should_write_sbas_qc(computed_count, pruned, qc_path, expected_slugs, target_grid) {
        let qc_bytes = build_qc_bytes(pruned)?;
        write_atomic_synced_file(qc_path, &qc_bytes)?;
    }
    Ok(pruned)
}

fn prune_stale_pair_dirs(
    ifg_root: &Path,
    expected_slugs: &BTreeSet<&str>,
) -> Result<usize, BurstL2Error> {
    let canon_ifg = fs::canonicalize(ifg_root)
        .map_err(|e| BurstL2Error::io(format!("canonicalize '{}'", ifg_root.display()), e))?;
    let mut removed = 0usize;
    let entries = fs::read_dir(ifg_root)
        .map_err(|e| BurstL2Error::io(format!("read '{}'", ifg_root.display()), e))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| BurstL2Error::io("read interferograms directory entry", e))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') || expected_slugs.contains(name_str.as_ref()) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let canon_child = fs::canonicalize(&path)
            .map_err(|e| BurstL2Error::io(format!("canonicalize '{}'", path.display()), e))?;
        if !canon_child.starts_with(&canon_ifg) || canon_child == canon_ifg {
            return Err(BurstL2Error::InvalidRequest(format!(
                "refusing to prune directory outside interferograms root: {}",
                path.display()
            )));
        }
        fs::remove_dir_all(&canon_child)
            .map_err(|e| BurstL2Error::io(format!("remove stale pair '{}'", name_str), e))?;
        removed += 1;
    }
    Ok(removed)
}

fn check_cancel(cancel: Option<&AtomicBool>) -> Result<(), BurstL2Error> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(BurstL2Error::Cancelled);
    }
    Ok(())
}

/// Runs the local multi-epoch single-burst SBAS stack engine, writing MintPy
/// `prep_hyp3`-compatible pairs under `<output_dir>/interferograms/<pair_slug>/`.
pub fn run_local_sbas_stack(
    req: &LocalSbasStackRequest,
    cancel: Option<&AtomicBool>,
    progress: Option<&dyn Fn(SbasStackProgress)>,
) -> Result<SbasStackReport, BurstL2Error> {
    let t_total = Instant::now();
    check_cancel(cancel)?;

    let (loaded, warnings) = load_and_validate_epochs(req)?;
    let dem = match req.dem_path {
        Some(ref dp) => Some(GeoTiffDem::open(dp)?),
        None => None,
    };
    let plan = build_network_plan(&loaded, req.dem_path.as_deref(), &req.network, warnings)?;
    let grid = plan.target_grid;

    let ifg_root = req.output_dir.join("interferograms");
    if let Ok(meta) = fs::symlink_metadata(&ifg_root) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "interferograms directory must be a real non-symlink directory: {}",
                ifg_root.display()
            )));
        }
    } else {
        fs::create_dir_all(&ifg_root)
            .map_err(|e| BurstL2Error::io(format!("create '{}'", ifg_root.display()), e))?;
    }

    // Extract ONE shared DEM subgrid covering the full stack intersection + 0.05 deg margin.
    let stack_bbox = [
        grid.west_deg,
        grid.south_deg(),
        grid.east_deg(),
        grid.north_deg,
    ];
    let shared_subgrid = match dem {
        Some(ref d) => d.extract_subgrid(stack_bbox, 0.05)?,
        None => None,
    };

    let coh_win_rg = req
        .network
        .coherence_window_range
        .unwrap_or(req.network.multilook_range.max(5));
    let coh_win_az = req
        .network
        .coherence_window_azimuth
        .unwrap_or(req.network.multilook_azimuth.max(3));

    let total_pairs = plan.pairs.len();
    let mut pair_results = Vec::with_capacity(total_pairs);
    let mut all_warnings = plan.warnings.clone();
    let mut completed_pairs = 0usize;
    let mut resumed_pairs = 0usize;
    let mut computed_elapsed_sum_ms = 0u64;
    let mut computed_count = 0usize;

    let emit = |pair_index: usize,
                pair_slug: &str,
                stage: &str,
                sub_frac: f64,
                computed_done: usize,
                computed_ms: u64,
                message: &str| {
        if let Some(cb) = progress {
            let overall = ((pair_index as f64) + sub_frac) / (total_pairs.max(1) as f64);
            let eta_ms = if computed_done > 0 {
                let avg = computed_ms as f64 / (computed_done as f64);
                let remaining = total_pairs.saturating_sub(pair_index + 1) as f64;
                Some((avg * remaining).round() as u64)
            } else {
                None
            };
            cb(SbasStackProgress {
                pair_index,
                total_pairs,
                pair_slug: pair_slug.to_string(),
                stage: stage.to_string(),
                pct: (overall * 100.0).clamp(0.0, 100.0),
                elapsed_ms: t_total.elapsed().as_millis() as u64,
                eta_ms,
                message: message.to_string(),
            });
        }
    };

    for pair in &plan.pairs {
        check_cancel(cancel)?;
        let m = &loaded[pair.reference_index];
        let s = &loaded[pair.secondary_index];
        let pair_dir = ifg_root.join(&pair.pair_slug);
        let sig = compute_pair_signature(m, s, req.dem_path.as_deref(), &req.network, &grid);

        if req.network.resume_skip_valid && !req.network.overwrite {
            let marker_path = pair_dir.join(PAIR_DONE_FILENAME);
            if let Ok(raw) = fs::read_to_string(&marker_path) {
                if let Ok(marker) = serde_json::from_str::<PairDoneMarker>(&raw) {
                    if marker.schema_version == SBAS_STACK_SCHEMA_VERSION
                        && marker.input_signature == sig
                        && marker.hyp3_stem == pair.hyp3_stem
                        && pair_outputs_valid(&pair_dir, &pair.hyp3_stem)
                    {
                        resumed_pairs += 1;
                        emit(
                            pair.pair_index,
                            &pair.pair_slug,
                            "resumed",
                            1.0,
                            computed_count,
                            computed_elapsed_sum_ms,
                            "Reused validated cached pair",
                        );
                        pair_results.push(SbasPairResultSummary {
                            pair_slug: pair.pair_slug.clone(),
                            hyp3_stem: pair.hyp3_stem.clone(),
                            reference_date: pair.reference_date.clone(),
                            secondary_date: pair.secondary_date.clone(),
                            temporal_baseline_days: pair.temporal_baseline_days,
                            perp_baseline_m: pair.perp_baseline_m,
                            skipped_resumed: true,
                            mean_coherence: marker.mean_coherence,
                            valid_pixel_ratio: marker.valid_pixel_ratio,
                            unwrapped_valid_ratio: marker.unwrapped_valid_ratio,
                            unwrapper: marker.unwrapper,
                            elapsed_ms: 0,
                            subswath_merge_qc: marker.subswath_merge_qc,
                            esd_qc: marker.esd_qc,
                            warnings: marker.warnings,
                        });
                        continue;
                    }
                }
            }
        }

        let t_pair = Instant::now();
        let mut pair_warnings = Vec::new();
        if !m.subswath_groups.is_empty() {
            let ordered_sw: Vec<(u8, String, Vec<BurstPairPaths>)> = m
                .subswath_groups
                .iter()
                .zip(s.subswath_groups.iter())
                .map(|(mg, sg)| {
                    let bp: Vec<BurstPairPaths> = mg
                        .bursts
                        .iter()
                        .zip(sg.bursts.iter())
                        .map(|(mb, sb)| BurstPairPaths {
                            master_tiff: mb.input.tiff_path.clone(),
                            master_xml: mb.input.xml_path.clone(),
                            secondary_tiff: sb.input.tiff_path.clone(),
                            secondary_xml: sb.input.xml_path.clone(),
                            master_burst_selector: mb.input.burst_selector.clone(),
                            secondary_burst_selector: sb.input.burst_selector.clone(),
                        })
                        .collect();
                    (mg.rank, mg.subswath.clone(), bp)
                })
                .collect();
            let ms_req = MultiSubswathIfgRequest {
                subswaths: ordered_sw
                    .iter()
                    .map(|(_, sw, pairs)| SubswathBurstPairInput {
                        subswath: sw.clone(),
                        pairs: pairs.clone(),
                    })
                    .collect(),
                master_eof: m.input.eof_path.clone(),
                secondary_eof: s.input.eof_path.clone(),
                dem_path: req.dem_path.clone(),
                output_dir: pair_dir.clone(),
                multilook_range: req.network.multilook_range,
                multilook_azimuth: req.network.multilook_azimuth,
                coherence_window_range: req.network.coherence_window_range,
                coherence_window_azimuth: req.network.coherence_window_azimuth,
                geometry_mode: req.network.geometry_mode,
                sinc_window: req.network.sinc_window,
                allow_zero_temporal_baseline: false,
                overwrite: true,
                include_preview_legend: false,
                goldstein: req.network.goldstein,
                unwrap: req.network.unwrap,
                geocode: GeocodeConfig {
                    enabled: true,
                    resolution_deg: grid.resolution_deg,
                    export_mintpy_geometry: true,
                    target_grid: Some(grid),
                },
                esd: req.network.esd,
                merge: req.network.merge.clone(),
                export_mintpy_compat: false,
                mintpy_pair_dir: None,
            };
            let forward_cb = |p: StageProgress| {
                emit(
                    pair.pair_index,
                    &pair.pair_slug,
                    &p.stage,
                    p.fraction * 0.88,
                    computed_count,
                    computed_elapsed_sum_ms,
                    &p.message,
                );
            };
            let pair_out = run_multi_subswath_pair_on_grid(
                &ms_req,
                ordered_sw,
                grid,
                dem.as_ref(),
                shared_subgrid.as_ref(),
                cancel,
                Some(&forward_cb),
            )?;
            for w in &pair_out.all_warnings {
                pair_warnings.push(w.clone());
                all_warnings.push(format!("{}: {w}", pair.pair_slug));
            }
            check_cancel(cancel)?;
            emit(
                pair.pair_index,
                &pair.pair_slug,
                "write_outputs",
                0.92,
                computed_count,
                computed_elapsed_sum_ms,
                "Writing multi-subswath MintPy-compatible GeoTIFF stack",
            );
            let staging = StagingDir::create_sibling(&pair_dir, "sbas_pair")?;
            write_mintpy_hyp3_compat_pair(
                staging.path(),
                &pair.hyp3_stem,
                &pair_out.merged_geo,
                &MintpyPairMetadata {
                    master_meta: &pair_out.rep_meta,
                    master_orbit: &pair_out.rep_orbit,
                    secondary_meta: &pair_out.rep_sec_meta,
                    perp_baseline_m: pair.perp_baseline_m,
                    multilook_range: req.network.multilook_range,
                    multilook_azimuth: req.network.multilook_azimuth,
                    unwrap_method_label: &pair_out.rep_unwrapper_name,
                },
            )?;
            let total_px = pair_out.merged_geo.width * pair_out.merged_geo.height;
            let unw_valid = pair_out
                .merged_geo
                .unwrapped_phase
                .iter()
                .filter(|v| v.is_finite())
                .count();
            let unwrapped_valid_ratio = if total_px > 0 {
                unw_valid as f64 / (total_px as f64)
            } else {
                0.0
            };
            let mean_coh = pair_out.mean_coherence;
            let valid_ratio = pair_out.merged_geo.valid_pixel_ratio;
            let unwrapper = pair_out.rep_unwrapper_name.clone();
            let merge_qc = pair_out.merge_qc.clone();
            let esd_qc = pair_out.rep_esd_qc.clone();
            // Explicitly drop full-frame merged buffers before committing / starting next pair.
            drop(pair_out);

            let elapsed_ms = t_pair.elapsed().as_millis() as u64;
            let marker = PairDoneMarker {
                schema_version: SBAS_STACK_SCHEMA_VERSION,
                input_signature: sig,
                hyp3_stem: pair.hyp3_stem.clone(),
                mean_coherence: mean_coh,
                valid_pixel_ratio: valid_ratio,
                unwrapped_valid_ratio,
                unwrapper: unwrapper.clone(),
                elapsed_ms,
                subswath_merge_qc: Some(merge_qc.clone()),
                esd_qc: esd_qc.clone(),
                warnings: pair_warnings.clone(),
            };
            let marker_bytes = serde_json::to_vec_pretty(&marker)
                .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))?;
            write_synced_file(&staging.path().join(PAIR_DONE_FILENAME), &marker_bytes)?;
            check_cancel(cancel)?;
            staging.commit_to(&pair_dir, true)?;

            completed_pairs += 1;
            computed_count += 1;
            computed_elapsed_sum_ms += elapsed_ms;
            emit(
                pair.pair_index,
                &pair.pair_slug,
                "pair_done",
                1.0,
                computed_count,
                computed_elapsed_sum_ms,
                "Pair complete",
            );
            pair_results.push(SbasPairResultSummary {
                pair_slug: pair.pair_slug.clone(),
                hyp3_stem: pair.hyp3_stem.clone(),
                reference_date: pair.reference_date.clone(),
                secondary_date: pair.secondary_date.clone(),
                temporal_baseline_days: pair.temporal_baseline_days,
                perp_baseline_m: pair.perp_baseline_m,
                skipped_resumed: false,
                mean_coherence: mean_coh,
                valid_pixel_ratio: valid_ratio,
                unwrapped_valid_ratio,
                unwrapper,
                elapsed_ms,
                subswath_merge_qc: Some(merge_qc),
                esd_qc,
                warnings: pair_warnings,
            });
            continue;
        }
        emit(
            pair.pair_index,
            &pair.pair_slug,
            "interferogram",
            0.05,
            computed_count,
            computed_elapsed_sum_ms,
            "Reading bursts and computing interferogram",
        );

        let master_slc = read_cint16_burst_tiff(
            &m.input.tiff_path,
            m.meta.lines_per_burst,
            m.meta.samples_per_burst,
        )?;
        let secondary_slc = read_cint16_burst_tiff(
            &s.input.tiff_path,
            s.meta.lines_per_burst,
            s.meta.samples_per_burst,
        )?;
        check_cancel(cancel)?;

        let (_, h_range) = m
            .meta
            .geogrid
            .burst_bounds(m.meta.lines_per_burst, m.meta.samples_per_burst);
        let lut = TwoStageGeometryLut::build(
            &m.meta,
            &m.orbit,
            &s.meta,
            &s.orbit,
            h_range[0] - 500.0,
            h_range[1] + 500.0,
        )?;
        let ifg = compute_interferogram(
            &master_slc,
            &secondary_slc,
            &m.meta,
            &m.orbit,
            &s.meta,
            &s.orbit,
            &lut,
            dem.as_ref(),
            IfgKernelConfig {
                multilook_range: req.network.multilook_range,
                multilook_azimuth: req.network.multilook_azimuth,
                coherence_window_range: coh_win_rg,
                coherence_window_azimuth: coh_win_az,
                geometry_mode: req.network.geometry_mode,
                sinc_window: req.network.sinc_window,
                capture_rslc: false,
                azimuth_offset_correction_px: 0.0,
            },
        )?;
        drop(master_slc);
        drop(secondary_slc);
        check_cancel(cancel)?;

        let wavelength_m = m.meta.wavelength_m();
        let valid_mask: Vec<bool> = ifg.wrapped_phase.iter().map(|v| v.is_finite()).collect();
        let filtered_phase = if req.network.goldstein.enabled {
            emit(
                pair.pair_index,
                &pair.pair_slug,
                "goldstein",
                0.35,
                computed_count,
                computed_elapsed_sum_ms,
                "Applying Goldstein phase filter",
            );
            let g = apply_goldstein_filter(
                ifg.width,
                ifg.height,
                &ifg.multilook_complex,
                &ifg.coherence,
                &valid_mask,
                &req.network.goldstein,
            )?;
            Some(g.filtered_phase)
        } else {
            None
        };
        check_cancel(cancel)?;

        let phase_for_unwrap = filtered_phase.as_deref().unwrap_or(&ifg.wrapped_phase);
        emit(
            pair.pair_index,
            &pair.pair_slug,
            "unwrap",
            0.55,
            computed_count,
            computed_elapsed_sum_ms,
            match req.network.unwrap.method {
                UnwrapMethod::Mcf => "Unwrapping phase with Costantini MCF",
                UnwrapMethod::QualityGuided => "Unwrapping phase with QGFF",
            },
        );
        let (unwrap_prod, unwrapper_name, warn_opt) = unwrap_phase_2d(
            ifg.width,
            ifg.height,
            phase_for_unwrap,
            &ifg.coherence,
            wavelength_m,
            &req.network.unwrap,
        )?;
        if let Some(w) = warn_opt {
            pair_warnings.push(w.clone());
            all_warnings.push(format!("{}: {w}", pair.pair_slug));
        }
        check_cancel(cancel)?;

        emit(
            pair.pair_index,
            &pair.pair_slug,
            "geocode",
            0.78,
            computed_count,
            computed_elapsed_sum_ms,
            "Geocoding unified grid & LOS geometry angles",
        );
        let geo_cfg = GeocodeConfig {
            enabled: true,
            resolution_deg: grid.resolution_deg,
            export_mintpy_geometry: true,
            target_grid: Some(grid),
        };
        let geo = geocode_to_wgs84_with_geometry(
            &m.meta,
            &m.orbit,
            dem.as_ref(),
            shared_subgrid.as_ref(),
            &RadarLayers {
                width: ifg.width,
                height: ifg.height,
                multilook_range: req.network.multilook_range,
                multilook_azimuth: req.network.multilook_azimuth,
                los_displacement_mm: &unwrap_prod.los_displacement_mm,
                unwrapped_phase: &unwrap_prod.unwrapped_phase,
                wrapped_phase: phase_for_unwrap,
                coherence: &ifg.coherence,
            },
            Some(&unwrap_prod.conn_comp),
            &geo_cfg,
        )?;
        check_cancel(cancel)?;

        emit(
            pair.pair_index,
            &pair.pair_slug,
            "write_outputs",
            0.92,
            computed_count,
            computed_elapsed_sum_ms,
            "Writing MintPy-compatible GeoTIFF stack",
        );
        let staging = StagingDir::create_sibling(&pair_dir, "sbas_pair")?;
        write_mintpy_hyp3_compat_pair(
            staging.path(),
            &pair.hyp3_stem,
            &geo,
            &MintpyPairMetadata {
                master_meta: &m.meta,
                master_orbit: &m.orbit,
                secondary_meta: &s.meta,
                perp_baseline_m: pair.perp_baseline_m,
                multilook_range: req.network.multilook_range,
                multilook_azimuth: req.network.multilook_azimuth,
                unwrap_method_label: unwrapper_name,
            },
        )?;
        let elapsed_ms = t_pair.elapsed().as_millis() as u64;
        let marker = PairDoneMarker {
            schema_version: SBAS_STACK_SCHEMA_VERSION,
            input_signature: sig,
            hyp3_stem: pair.hyp3_stem.clone(),
            mean_coherence: ifg.mean_coherence,
            valid_pixel_ratio: ifg.valid_pixel_ratio,
            unwrapped_valid_ratio: unwrap_prod.unwrapped_valid_ratio,
            unwrapper: unwrapper_name.to_string(),
            elapsed_ms,
            subswath_merge_qc: None,
            esd_qc: None,
            warnings: pair_warnings.clone(),
        };
        let marker_bytes = serde_json::to_vec_pretty(&marker)
            .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))?;
        write_synced_file(&staging.path().join(PAIR_DONE_FILENAME), &marker_bytes)?;
        // Final cancellation gate immediately before committing each pair (including the last).
        check_cancel(cancel)?;
        staging.commit_to(&pair_dir, true)?;

        completed_pairs += 1;
        computed_count += 1;
        computed_elapsed_sum_ms += elapsed_ms;
        emit(
            pair.pair_index,
            &pair.pair_slug,
            "pair_done",
            1.0,
            computed_count,
            computed_elapsed_sum_ms,
            "Pair complete",
        );

        pair_results.push(SbasPairResultSummary {
            pair_slug: pair.pair_slug.clone(),
            hyp3_stem: pair.hyp3_stem.clone(),
            reference_date: pair.reference_date.clone(),
            secondary_date: pair.secondary_date.clone(),
            temporal_baseline_days: pair.temporal_baseline_days,
            perp_baseline_m: pair.perp_baseline_m,
            skipped_resumed: false,
            mean_coherence: ifg.mean_coherence,
            valid_pixel_ratio: ifg.valid_pixel_ratio,
            unwrapped_valid_ratio: unwrap_prod.unwrapped_valid_ratio,
            unwrapper: unwrapper_name.to_string(),
            elapsed_ms,
            subswath_merge_qc: None,
            esd_qc: None,
            warnings: pair_warnings,
        });
    }

    let expected_slug_owned: BTreeSet<String> =
        plan.pairs.iter().map(|p| p.pair_slug.clone()).collect();
    let expected_slugs: BTreeSet<&str> = expected_slug_owned.iter().map(String::as_str).collect();
    let qc_path = req.output_dir.join(SBAS_STACK_QC_FILENAME);
    let (max_seam_residual_rad, low_overlap_warning_pairs, max_post_merge_rewrap_rmse_rad) =
        aggregate_stack_subswath_qc(
            &pair_results,
            req.network.merge.residual_warn_rad,
            &mut all_warnings,
        );
    let stack_subswaths = plan.subswaths.clone();
    let stack_esd_eligible = loaded
        .iter()
        .any(|e| e.subswath_groups.iter().any(|g| g.bursts.len() >= 2))
        || pair_results
            .iter()
            .any(|p| p.subswath_merge_qc.as_ref().is_some_and(|m| m.esd_eligible));
    let (esd_applied_pairs, esd_median_offset_px, esd_median_coherence) =
        aggregate_stack_esd_qc(&pair_results);
    // Codex R2-m1: if eligible stack resumed entirely from legacy markers lacking esd_qc,
    // mark esd_metadata_present=false so UI reports honest legacy-unknown instead of "skipped".
    let esd_metadata_present = !(stack_esd_eligible
        && !pair_results.is_empty()
        && pair_results.iter().all(|p| p.esd_qc.is_none()));
    let phase_closure_qc = match compute_sbas_dir_phase_closure_qc(&ifg_root, &pair_results, &grid)
    {
        Ok(Some(qc)) => {
            if qc.exceeds_threshold
                && !all_warnings
                    .iter()
                    .any(|w| w == "SBAS_STACK_PHASE_CLOSURE_HIGH")
            {
                all_warnings.push("SBAS_STACK_PHASE_CLOSURE_HIGH".to_string());
            }
            Some(qc)
        }
        Ok(None) => None,
        Err(err) => {
            all_warnings.push(format!("SBAS_STACK_PHASE_CLOSURE_SKIPPED: {err}"));
            None
        }
    };
    let mut report = SbasStackReport {
        schema_version: SBAS_STACK_SCHEMA_VERSION,
        epoch_count: plan.epochs.len(),
        pair_count: plan.pairs.len(),
        completed_pairs,
        resumed_pairs,
        target_grid: grid,
        dem_source: plan.dem_source.clone(),
        subswaths: stack_subswaths,
        max_seam_residual_rad,
        low_overlap_warning_pairs,
        max_post_merge_rewrap_rmse_rad,
        esd_eligible: stack_esd_eligible,
        esd_enabled: req.network.esd.enabled,
        esd_metadata_present,
        esd_applied_pairs,
        esd_median_offset_px,
        esd_median_coherence,
        pairs: pair_results,
        network: plan,
        total_elapsed_ms: 0,
        cancelled: false,
        warnings: all_warnings,
    };
    publish_or_clear_phase_closure_qc(&req.output_dir, phase_closure_qc.as_ref(), cancel)?;
    let pruned = prune_and_publish_qc(
        &ifg_root,
        &expected_slugs,
        &grid,
        &qc_path,
        computed_count,
        cancel,
        |pruned_count| {
            if pruned_count > 0 {
                report.warnings.push(format!(
                    "pruned {pruned_count} obsolete pair director{} from interferograms/",
                    if pruned_count == 1 { "y" } else { "ies" }
                ));
            }
            report.total_elapsed_ms = t_total.elapsed().as_millis() as u64;
            serde_json::to_vec_pretty(&report)
                .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))
        },
    )?;
    if pruned > 0 && report.warnings.iter().all(|w| !w.starts_with("pruned ")) {
        report.warnings.push(format!(
            "pruned {pruned} obsolete pair director{} from interferograms/",
            if pruned == 1 { "y" } else { "ies" }
        ));
    }
    report.total_elapsed_ms = t_total.elapsed().as_millis() as u64;

    Ok(report)
}

fn aggregate_stack_esd_qc(
    pair_results: &[SbasPairResultSummary],
) -> (usize, Option<f64>, Option<f64>) {
    let mut offsets: Vec<f64> = Vec::new();
    let mut cohs: Vec<f64> = Vec::new();
    for pr in pair_results {
        if let Some(ref eqc) = pr.esd_qc {
            if eqc.esd_applied {
                if eqc.esd_azimuth_offset_px.is_finite() {
                    offsets.push(eqc.esd_azimuth_offset_px);
                }
                if eqc.esd_coherence.is_finite() {
                    cohs.push(eqc.esd_coherence);
                }
            }
        }
    }
    let applied = offsets.len().max(
        pair_results
            .iter()
            .filter(|pr| pr.esd_qc.as_ref().is_some_and(|e| e.esd_applied))
            .count(),
    );
    let median_of = |mut vals: Vec<f64>| -> Option<f64> {
        if vals.is_empty() {
            return None;
        }
        vals.sort_by(|a, b| a.total_cmp(b));
        let mid = vals.len() / 2;
        if vals.len() % 2 == 1 {
            Some(vals[mid])
        } else {
            Some(0.5 * (vals[mid - 1] + vals[mid]))
        }
    };
    (applied, median_of(offsets), median_of(cohs))
}

fn aggregate_stack_subswath_qc(
    pair_results: &[SbasPairResultSummary],
    residual_warn_rad: f64,
    warnings: &mut Vec<String>,
) -> (Option<f64>, usize, Option<f64>) {
    let mut max_seam_residual_rad: Option<f64> = None;
    let mut low_overlap_warning_pairs = 0usize;
    let mut max_post_merge_rewrap_rmse_rad: Option<f64> = None;
    for pr in pair_results {
        if let Some(ref mqc) = pr.subswath_merge_qc {
            for seam in &mqc.seams {
                let r = seam.post_align_residual_rad.abs();
                max_seam_residual_rad = Some(max_seam_residual_rad.map_or(r, |v| v.max(r)));
            }
            let has_low_ovl = mqc
                .warnings
                .iter()
                .any(|w| w == "SUBSWATH_LOW_OVERLAP_COHERENCE")
                || mqc.seams.iter().any(|s| {
                    s.warnings
                        .iter()
                        .any(|w| w == "SUBSWATH_LOW_OVERLAP_COHERENCE")
                });
            if has_low_ovl {
                low_overlap_warning_pairs += 1;
            }
            if let Some(rmse) = mqc.post_merge_rewrapped_rmse_rad {
                max_post_merge_rewrap_rmse_rad =
                    Some(max_post_merge_rewrap_rmse_rad.map_or(rmse, |v| v.max(rmse)));
            }
        }
    }
    if max_seam_residual_rad.is_some_and(|v| v > residual_warn_rad)
        && !warnings
            .iter()
            .any(|w| w == "SBAS_STACK_SEAM_RESIDUAL_HIGH")
    {
        warnings.push("SBAS_STACK_SEAM_RESIDUAL_HIGH".to_string());
    }
    if low_overlap_warning_pairs > 0
        && !warnings.iter().any(|w| w == "SBAS_STACK_LOW_OVERLAP_PAIRS")
    {
        warnings.push("SBAS_STACK_LOW_OVERLAP_PAIRS".to_string());
    }
    if max_post_merge_rewrap_rmse_rad.is_some_and(|v| v > 0.35)
        && !warnings
            .iter()
            .any(|w| w == "SBAS_STACK_POST_MERGE_RMSE_HIGH")
    {
        warnings.push("SBAS_STACK_POST_MERGE_RMSE_HIGH".to_string());
    }
    (
        max_seam_residual_rad,
        low_overlap_warning_pairs,
        max_post_merge_rewrap_rmse_rad,
    )
}

fn median_f64_in_place(vals: &mut [f64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    vals.sort_by(|a, b| a.total_cmp(b));
    let mid = vals.len() / 2;
    if vals.len() % 2 == 1 {
        Some(vals[mid])
    } else {
        Some(0.5 * (vals[mid - 1] + vals[mid]))
    }
}

fn wrap_phase_rad(angle: f64) -> f64 {
    angle.sin().atan2(angle.cos())
}

/// Atomically publishes `phase_closure_qc.json` when closed-loop QC was computed,
/// or removes any stale regular non-symlink `phase_closure_qc.json` left by an earlier
/// run when the current stack has no closed loops (`phase_closure_qc == None`).
fn publish_or_clear_phase_closure_qc(
    output_dir: &Path,
    phase_closure_qc: Option<&PhaseClosureQcReport>,
    cancel: Option<&AtomicBool>,
) -> Result<(), BurstL2Error> {
    let pc_path = output_dir.join(SBAS_PHASE_CLOSURE_QC_FILENAME);
    if let Ok(meta) = fs::symlink_metadata(&pc_path) {
        if meta.file_type().is_symlink() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "refusing to write or remove symlinked phase closure QC file: {}",
                pc_path.display()
            )));
        }
    }
    check_cancel(cancel)?;
    if let Some(pc_qc) = phase_closure_qc {
        let pc_bytes = serde_json::to_vec_pretty(pc_qc)
            .map_err(|e| BurstL2Error::InvalidRequest(e.to_string()))?;
        write_atomic_synced_file(&pc_path, &pc_bytes)?;
    } else if let Ok(meta) = fs::symlink_metadata(&pc_path) {
        if meta.is_file() {
            fs::remove_file(&pc_path).map_err(|e| {
                BurstL2Error::io(
                    format!("remove stale phase closure QC '{}'", pc_path.display()),
                    e,
                )
            })?;
        }
    }
    Ok(())
}

/// Computes pixel-level wrapped phase triplet closure `C_abc = wrap(phi_ab + phi_bc - phi_ac)`
/// strictly on matching CRS/transform/grid, masking pixels with `coherence > 0.3` and requiring
/// `valid_pixels > 100`. Ranks worst triplets and identifies the most likely corrupted pair(s).
pub fn compute_wrapped_phase_triplet_closure(
    pairs: &[PhaseClosurePairInput<'_>],
) -> Result<PhaseClosureQcReport, BurstL2Error> {
    compute_wrapped_phase_triplet_closure_internal(pairs, false)
}

/// Computes wrapped phase triplet closure with deterministic per-triplet spatial re-referencing
/// on independently unwrapped pairs (selecting the highest min-coherence valid pixel per triplet
/// so pair-specific unwrapping seed constants cancel even when no global pixel is coherent
/// across the entire stack).
pub fn compute_wrapped_phase_triplet_closure_rereferenced(
    pairs: &[PhaseClosurePairInput<'_>],
) -> Result<PhaseClosureQcReport, BurstL2Error> {
    compute_wrapped_phase_triplet_closure_internal(pairs, true)
}

fn compute_wrapped_phase_triplet_closure_internal(
    pairs: &[PhaseClosurePairInput<'_>],
    per_triplet_rereference_unwrapped: bool,
) -> Result<PhaseClosureQcReport, BurstL2Error> {
    if pairs.is_empty() {
        return Ok(PhaseClosureQcReport {
            coherence_threshold: f64::from(PHASE_CLOSURE_COHERENCE_MIN),
            min_valid_pixels: PHASE_CLOSURE_MIN_VALID_PIXELS,
            closure_threshold_rad: PHASE_CLOSURE_WARN_RAD,
            triplets_found: 0,
            triplets_evaluated: 0,
            triplets_skipped_low_pixels: 0,
            phase_closure_median_rad: None,
            max_triplet_closure_median_rad: None,
            phase_closure_valid_pixels: 0,
            unwrapped_2pi_anomaly_triplets: 0,
            exceeds_threshold: false,
            worst_triplets: Vec::new(),
            bad_pair_rankings: Vec::new(),
        });
    }

    let ref_grid = &pairs[0].grid;
    ref_grid.validate()?;
    let pixel_count = ref_grid
        .width
        .checked_mul(ref_grid.height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("phase closure pixel count".to_string()))?;

    // Map canonical ordered edge (epoch_lo, epoch_hi) -> (pair_index, sign: +1.0 or -1.0)
    let mut edge_map: BTreeMap<(String, String), (usize, f64)> = BTreeMap::new();
    let mut epoch_set: BTreeSet<String> = BTreeSet::new();

    for (idx, p) in pairs.iter().enumerate() {
        p.grid.validate()?;
        if !ref_grid.matches(&p.grid) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "phase closure grid/CRS/transform mismatch on pair '{}' (expected {}x{} {}, got {}x{} {})",
                p.pair_id,
                ref_grid.width,
                ref_grid.height,
                ref_grid.crs,
                p.grid.width,
                p.grid.height,
                p.grid.crs
            )));
        }
        if p.phase.len() != pixel_count || p.coherence.len() != pixel_count {
            return Err(BurstL2Error::InvalidRequest(format!(
                "phase closure buffer size mismatch on pair '{}' (expected {pixel_count} pixels, got phase={}, coherence={})",
                p.pair_id,
                p.phase.len(),
                p.coherence.len()
            )));
        }
        let d1 = p.reference_date.trim();
        let d2 = p.secondary_date.trim();
        if d1.is_empty() || d2.is_empty() || d1 == d2 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "phase closure pair '{}' must connect two distinct epochs",
                p.pair_id
            )));
        }
        let (key, sign) = if d1 < d2 {
            ((d1.to_owned(), d2.to_owned()), 1.0f64)
        } else {
            ((d2.to_owned(), d1.to_owned()), -1.0f64)
        };
        if edge_map.insert(key.clone(), (idx, sign)).is_some() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "duplicate interferogram edge ({}, {}) in phase closure stack",
                key.0, key.1
            )));
        }
        epoch_set.insert(key.0);
        epoch_set.insert(key.1);
    }

    let epochs: Vec<String> = epoch_set.into_iter().collect();
    let mut triplets_found = 0usize;
    let mut triplets_skipped_low_pixels = 0usize;
    let mut max_skipped_valid_pixels = 0usize;
    let mut evaluated_summaries: Vec<PhaseClosureTripletSummary> = Vec::new();
    let mut pair_total_triplets: BTreeMap<String, usize> = BTreeMap::new();
    let mut pair_high_triplets: BTreeMap<String, (usize, f64)> = BTreeMap::new();
    let mut unwrapped_2pi_anomaly_triplets = 0usize;

    let two_pi = 2.0 * std::f64::consts::PI;

    for i in 0..epochs.len() {
        for j in (i + 1)..epochs.len() {
            let Some(&(idx_ab, sign_ab)) = edge_map.get(&(epochs[i].clone(), epochs[j].clone()))
            else {
                continue;
            };
            for k in (j + 1)..epochs.len() {
                let Some(&(idx_bc, sign_bc)) =
                    edge_map.get(&(epochs[j].clone(), epochs[k].clone()))
                else {
                    continue;
                };
                let Some(&(idx_ac, sign_ac)) =
                    edge_map.get(&(epochs[i].clone(), epochs[k].clone()))
                else {
                    continue;
                };

                triplets_found += 1;
                let p_ab = &pairs[idx_ab];
                let p_bc = &pairs[idx_bc];
                let p_ac = &pairs[idx_ac];
                let all_unwrapped = p_ab.is_unwrapped && p_bc.is_unwrapped && p_ac.is_unwrapped;

                let mut abs_closures = Vec::new();
                let mut unw_abs_closures = Vec::new();
                let mut sq_sum = 0.0f64;
                let mut int_cycle_errs = 0usize;

                // When independently unwrapped pairs lack a shared global reference pixel,
                // deterministically re-reference all 3 edges to the triplet's highest
                // min-coherence finite pixel so per-pair unwrap seed constants cancel cleanly.
                let triplet_ref_phases = if all_unwrapped && per_triplet_rereference_unwrapped {
                    let mut best_px: Option<(usize, f32)> = None;
                    for px in 0..pixel_count {
                        let c_ab = p_ab.coherence[px];
                        let c_bc = p_bc.coherence[px];
                        let c_ac = p_ac.coherence[px];
                        if !c_ab.is_finite()
                            || !c_bc.is_finite()
                            || !c_ac.is_finite()
                            || c_ab <= PHASE_CLOSURE_COHERENCE_MIN
                            || c_bc <= PHASE_CLOSURE_COHERENCE_MIN
                            || c_ac <= PHASE_CLOSURE_COHERENCE_MIN
                        {
                            continue;
                        }
                        let ph_ab = p_ab.phase[px];
                        let ph_bc = p_bc.phase[px];
                        let ph_ac = p_ac.phase[px];
                        if !ph_ab.is_finite() || !ph_bc.is_finite() || !ph_ac.is_finite() {
                            continue;
                        }
                        let min_coh = c_ab.min(c_bc).min(c_ac);
                        if best_px.is_none_or(|(_, best)| min_coh > best) {
                            best_px = Some((px, min_coh));
                        }
                    }
                    best_px.map(|(px, _)| {
                        (
                            f64::from(p_ab.phase[px]),
                            f64::from(p_bc.phase[px]),
                            f64::from(p_ac.phase[px]),
                        )
                    })
                } else {
                    None
                };
                let (ref_ab, ref_bc, ref_ac) = triplet_ref_phases.unwrap_or((0.0, 0.0, 0.0));

                for px in 0..pixel_count {
                    let c_ab = p_ab.coherence[px];
                    let c_bc = p_bc.coherence[px];
                    let c_ac = p_ac.coherence[px];
                    if !c_ab.is_finite()
                        || !c_bc.is_finite()
                        || !c_ac.is_finite()
                        || c_ab <= PHASE_CLOSURE_COHERENCE_MIN
                        || c_bc <= PHASE_CLOSURE_COHERENCE_MIN
                        || c_ac <= PHASE_CLOSURE_COHERENCE_MIN
                    {
                        continue;
                    }
                    let ph_ab = p_ab.phase[px];
                    let ph_bc = p_bc.phase[px];
                    let ph_ac = p_ac.phase[px];
                    if !ph_ab.is_finite() || !ph_bc.is_finite() || !ph_ac.is_finite() {
                        continue;
                    }
                    let raw_diff = sign_ab * (f64::from(ph_ab) - ref_ab)
                        + sign_bc * (f64::from(ph_bc) - ref_bc)
                        - sign_ac * (f64::from(ph_ac) - ref_ac);
                    let wrapped = wrap_phase_rad(raw_diff);
                    abs_closures.push(wrapped.abs());
                    sq_sum += wrapped * wrapped;

                    if all_unwrapped {
                        unw_abs_closures.push(raw_diff.abs());
                        let cycles = ((raw_diff - wrapped) / two_pi).round().abs();
                        if cycles >= 1.0 {
                            int_cycle_errs += 1;
                        }
                    }
                }

                let valid_pixels = abs_closures.len();
                if valid_pixels <= PHASE_CLOSURE_MIN_VALID_PIXELS {
                    triplets_skipped_low_pixels += 1;
                    max_skipped_valid_pixels = max_skipped_valid_pixels.max(valid_pixels);
                    continue;
                }

                let median_abs_closure_rad = median_f64_in_place(&mut abs_closures).unwrap_or(0.0);
                let rms_closure_rad = (sq_sum / (valid_pixels as f64)).sqrt();
                let (unwrapped_closure_median_rad, unwrapped_2pi_error_ratio) = if all_unwrapped {
                    let unw_med = median_f64_in_place(&mut unw_abs_closures).unwrap_or(0.0);
                    let ratio = (int_cycle_errs as f64) / (valid_pixels as f64);
                    (Some(unw_med), Some(ratio))
                } else {
                    (None, None)
                };
                let has_2pi_anomaly = unwrapped_2pi_error_ratio
                    .is_some_and(|r| r > PHASE_CLOSURE_UNWRAPPED_2PI_RATIO_WARN);
                if has_2pi_anomaly {
                    unwrapped_2pi_anomaly_triplets += 1;
                }
                let exceeds_threshold =
                    median_abs_closure_rad > PHASE_CLOSURE_WARN_RAD || has_2pi_anomaly;

                let triplet_pairs = [
                    p_ab.pair_id.clone(),
                    p_bc.pair_id.clone(),
                    p_ac.pair_id.clone(),
                ];
                let effective_severity_rad = unwrapped_closure_median_rad
                    .filter(|_| has_2pi_anomaly)
                    .map_or(median_abs_closure_rad, |u| median_abs_closure_rad.max(u));
                for pid in &triplet_pairs {
                    *pair_total_triplets.entry(pid.clone()).or_insert(0) += 1;
                    if exceeds_threshold {
                        let entry = pair_high_triplets.entry(pid.clone()).or_insert((0, 0.0));
                        entry.0 += 1;
                        entry.1 = entry.1.max(effective_severity_rad);
                    }
                }

                evaluated_summaries.push(PhaseClosureTripletSummary {
                    epochs: [epochs[i].clone(), epochs[j].clone(), epochs[k].clone()],
                    pairs: triplet_pairs,
                    median_abs_closure_rad,
                    rms_closure_rad,
                    valid_pixels,
                    exceeds_threshold,
                    unwrapped_closure_median_rad,
                    unwrapped_2pi_error_ratio,
                });
            }
        }
    }

    let triplets_evaluated = evaluated_summaries.len();
    let mut triplet_medians: Vec<f64> = evaluated_summaries
        .iter()
        .map(|t| t.median_abs_closure_rad)
        .collect();
    let phase_closure_median_rad = median_f64_in_place(&mut triplet_medians);
    let max_triplet_closure_median_rad = evaluated_summaries
        .iter()
        .map(|t| t.median_abs_closure_rad)
        .reduce(f64::max);

    evaluated_summaries.sort_by(|a, b| {
        b.exceeds_threshold
            .cmp(&a.exceeds_threshold)
            .then_with(|| {
                b.median_abs_closure_rad
                    .total_cmp(&a.median_abs_closure_rad)
            })
            .then_with(|| {
                b.unwrapped_2pi_error_ratio
                    .unwrap_or(0.0)
                    .total_cmp(&a.unwrapped_2pi_error_ratio.unwrap_or(0.0))
            })
            .then_with(|| a.epochs.cmp(&b.epochs))
    });
    let exceeds_threshold = evaluated_summaries.iter().any(|t| t.exceeds_threshold);
    let phase_closure_valid_pixels = evaluated_summaries
        .first()
        .map_or(max_skipped_valid_pixels, |t| t.valid_pixels);
    evaluated_summaries.truncate(MAX_WORST_TRIPLETS_REPORTED);

    let mut bad_pair_rankings: Vec<BadPairClosureRank> = pair_high_triplets
        .into_iter()
        .map(|(pair_id, (high_count, max_rad))| {
            let total_count = pair_total_triplets
                .get(&pair_id)
                .copied()
                .unwrap_or(high_count)
                .max(1);
            BadPairClosureRank {
                pair_id,
                high_closure_triplet_count: high_count,
                total_triplet_count: total_count,
                high_closure_fraction: (high_count as f64) / (total_count as f64),
                max_triplet_closure_rad: max_rad,
            }
        })
        .collect();
    bad_pair_rankings.sort_by(|a, b| {
        b.high_closure_triplet_count
            .cmp(&a.high_closure_triplet_count)
            .then_with(|| b.high_closure_fraction.total_cmp(&a.high_closure_fraction))
            .then_with(|| {
                b.max_triplet_closure_rad
                    .total_cmp(&a.max_triplet_closure_rad)
            })
            .then_with(|| a.pair_id.cmp(&b.pair_id))
    });

    Ok(PhaseClosureQcReport {
        coherence_threshold: f64::from(PHASE_CLOSURE_COHERENCE_MIN),
        min_valid_pixels: PHASE_CLOSURE_MIN_VALID_PIXELS,
        closure_threshold_rad: PHASE_CLOSURE_WARN_RAD,
        triplets_found,
        triplets_evaluated,
        triplets_skipped_low_pixels,
        phase_closure_median_rad,
        max_triplet_closure_median_rad,
        phase_closure_valid_pixels,
        unwrapped_2pi_anomaly_triplets,
        exceeds_threshold,
        worst_triplets: evaluated_summaries,
        bad_pair_rankings,
    })
}

fn decode_tiff_f64_array(
    f: &mut fs::File,
    file_len: u64,
    le: bool,
    is_bigtiff: bool,
    field_type: u16,
    count: u64,
    val_off_bytes: &[u8],
) -> Option<Vec<f64>> {
    use std::io::{Read, Seek, SeekFrom};
    if field_type != 12 || count == 0 || count > 64 {
        return None;
    }
    let total_bytes = count.checked_mul(8)?;
    let raw = if is_bigtiff && total_bytes <= 8 {
        val_off_bytes.get(..8)?.to_vec()
    } else {
        let min_off = if is_bigtiff { 16u64 } else { 8u64 };
        let offset = if is_bigtiff {
            read_u64_e(val_off_bytes, le)?
        } else {
            read_u32_e(val_off_bytes, le)? as u64
        };
        if offset < min_off
            || offset
                .checked_add(total_bytes)
                .is_none_or(|end| end > file_len)
        {
            return None;
        }
        f.seek(SeekFrom::Start(offset)).ok()?;
        let mut buf = vec![0u8; total_bytes as usize];
        f.read_exact(&mut buf).ok()?;
        buf
    };
    let mut out = Vec::with_capacity(count as usize);
    for chunk in raw.chunks_exact(8) {
        let bits = read_u64_e(chunk, le)?;
        out.push(f64::from_bits(bits));
    }
    Some(out)
}

fn read_north_up_float32_geotiff(path: &Path) -> Result<(PhaseGridSpec, Vec<f32>), BurstL2Error> {
    use std::io::{Read, Seek, SeekFrom};
    let sym_meta = fs::symlink_metadata(path)
        .map_err(|e| BurstL2Error::io(format!("stat GeoTIFF '{}'", path.display()), e))?;
    if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
        return Err(BurstL2Error::InvalidRequest(format!(
            "GeoTIFF '{}' must be a real non-symlink regular file",
            path.display()
        )));
    }
    let mut f = fs::File::open(path)
        .map_err(|e| BurstL2Error::io(format!("open GeoTIFF '{}'", path.display()), e))?;
    let file_len = f
        .metadata()
        .map_err(|e| BurstL2Error::io(format!("stat GeoTIFF '{}'", path.display()), e))?
        .len();
    if file_len < 8 || file_len > MAX_PHASE_CLOSURE_TIFF_BYTES as u64 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "GeoTIFF '{}' size ({file_len} bytes) out of supported bounds",
            path.display()
        )));
    }
    let mut hdr = [0u8; 8];
    f.read_exact(&mut hdr)
        .map_err(|e| BurstL2Error::io("read GeoTIFF header", e))?;
    let magic = [hdr[0], hdr[1], hdr[2], hdr[3]];
    let (le, is_bigtiff, ifd_off) = match magic {
        [b'I', b'I', 42, 0] | [b'M', b'M', 0, 42] => {
            let le = magic[0] == b'I';
            let off = read_u32_e(&hdr[4..8], le).ok_or_else(|| {
                BurstL2Error::InvalidRequest("invalid TIFF IFD offset".to_string())
            })?;
            (le, false, u64::from(off))
        }
        [b'I', b'I', 43, 0] | [b'M', b'M', 0, 43] => {
            if file_len < 16 {
                return Err(BurstL2Error::InvalidRequest(
                    "truncated BigTIFF header".to_string(),
                ));
            }
            let le = magic[0] == b'I';
            let offset_size = read_u16_e(&hdr[4..6], le).unwrap_or(0);
            let zero = read_u16_e(&hdr[6..8], le).unwrap_or(u16::MAX);
            if offset_size != 8 || zero != 0 {
                return Err(BurstL2Error::InvalidRequest(
                    "invalid BigTIFF header fields".to_string(),
                ));
            }
            let mut off_buf = [0u8; 8];
            f.read_exact(&mut off_buf)
                .map_err(|e| BurstL2Error::io("read BigTIFF IFD offset", e))?;
            let off = read_u64_e(&off_buf, le).ok_or_else(|| {
                BurstL2Error::InvalidRequest("invalid BigTIFF offset".to_string())
            })?;
            (le, true, off)
        }
        _ => {
            return Err(BurstL2Error::InvalidRequest(format!(
                "unsupported TIFF magic in '{}'",
                path.display()
            )));
        }
    };
    let (min_off, cnt_size, entry_size) = if is_bigtiff {
        (16u64, 8u64, 20u64)
    } else {
        (8u64, 2u64, 12u64)
    };
    if ifd_off < min_off
        || ifd_off
            .checked_add(cnt_size)
            .is_none_or(|end| end > file_len)
    {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF IFD offset out of file bounds".to_string(),
        ));
    }
    f.seek(SeekFrom::Start(ifd_off))
        .map_err(|e| BurstL2Error::io("seek GeoTIFF IFD", e))?;
    let entry_count = if is_bigtiff {
        let mut b = [0u8; 8];
        f.read_exact(&mut b)
            .map_err(|e| BurstL2Error::io("read BigTIFF entry count", e))?;
        read_u64_e(&b, le).unwrap_or(0)
    } else {
        let mut b = [0u8; 2];
        f.read_exact(&mut b)
            .map_err(|e| BurstL2Error::io("read TIFF entry count", e))?;
        u64::from(read_u16_e(&b, le).unwrap_or(0))
    };
    if entry_count == 0 || entry_count > 1024 {
        return Err(BurstL2Error::InvalidRequest(
            "invalid TIFF IFD entry count".to_string(),
        ));
    }
    let table_bytes = entry_count
        .checked_mul(entry_size)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("TIFF IFD table size".to_string()))?;
    if ifd_off
        .checked_add(cnt_size)
        .and_then(|o| o.checked_add(table_bytes))
        .is_none_or(|end| end > file_len)
    {
        return Err(BurstL2Error::InvalidRequest(
            "truncated TIFF IFD table".to_string(),
        ));
    }
    let mut table = vec![0u8; table_bytes as usize];
    f.read_exact(&mut table)
        .map_err(|e| BurstL2Error::io("read TIFF IFD table", e))?;

    let mut width: Option<usize> = None;
    let mut height: Option<usize> = None;
    let mut bits_per_sample: u64 = 0;
    let mut compression: u64 = 1;
    let mut sample_format: u64 = 1;
    let mut strip_offsets: Option<Vec<u64>> = None;
    let mut strip_byte_counts: Option<Vec<u64>> = None;
    let mut pixel_scale: Option<Vec<f64>> = None;
    let mut tiepoint: Option<Vec<f64>> = None;
    let mut geokeys: Option<Vec<u64>> = None;

    for raw in table.chunks_exact(entry_size as usize) {
        let tag = read_u16_e(&raw[0..2], le).unwrap_or(0);
        let field_type = read_u16_e(&raw[2..4], le).unwrap_or(0);
        let (count, val_off) = if is_bigtiff {
            (read_u64_e(&raw[4..12], le).unwrap_or(0), &raw[12..20])
        } else {
            (
                u64::from(read_u32_e(&raw[4..8], le).unwrap_or(0)),
                &raw[8..12],
            )
        };
        match tag {
            256 => {
                width = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                )
                .and_then(|v| v.first().copied())
                .and_then(|v| usize::try_from(v).ok());
            }
            257 => {
                height = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                )
                .and_then(|v| v.first().copied())
                .and_then(|v| usize::try_from(v).ok());
            }
            258 => {
                bits_per_sample = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                )
                .and_then(|v| v.first().copied())
                .unwrap_or(0);
            }
            259 => {
                compression = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                )
                .and_then(|v| v.first().copied())
                .unwrap_or(0);
            }
            273 => {
                strip_offsets = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
            }
            279 => {
                strip_byte_counts = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
            }
            339 => {
                sample_format = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                )
                .and_then(|v| v.first().copied())
                .unwrap_or(1);
            }
            33550 => {
                pixel_scale = decode_tiff_f64_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
            }
            33922 => {
                tiepoint = decode_tiff_f64_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
            }
            34735 => {
                geokeys = decode_tiff_int_array(
                    &mut f, file_len, le, is_bigtiff, field_type, count, val_off,
                );
            }
            _ => {}
        }
    }

    let (Some(w), Some(h)) = (width, height) else {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF missing image dimensions".to_string(),
        ));
    };
    if bits_per_sample != 32 || sample_format != 3 || compression != 1 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "GeoTIFF '{}' must be uncompressed Float32 (got bps={bits_per_sample}, fmt={sample_format}, comp={compression})",
            path.display()
        )));
    }
    let (Some(offs), Some(bcs)) = (strip_offsets.as_deref(), strip_byte_counts.as_deref()) else {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF missing strip layout".to_string(),
        ));
    };
    if !validate_tiff_extents(file_len, offs, bcs) {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF strip extents exceed file bounds".to_string(),
        ));
    }
    let total_px = w
        .checked_mul(h)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixels".to_string()))?;
    let expected_bytes = total_px
        .checked_mul(4)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF bytes".to_string()))?;
    if expected_bytes > MAX_PHASE_CLOSURE_TIFF_BYTES {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF exceeds phase closure memory budget".to_string(),
        ));
    }

    let mut raw_bytes = Vec::with_capacity(expected_bytes);
    for (&off, &bc) in offs.iter().zip(bcs.iter()) {
        if raw_bytes.len().saturating_add(bc as usize) > expected_bytes {
            return Err(BurstL2Error::InvalidRequest(
                "GeoTIFF strip bytes exceed expected raster size".to_string(),
            ));
        }
        f.seek(SeekFrom::Start(off))
            .map_err(|e| BurstL2Error::io("seek GeoTIFF strip", e))?;
        let start = raw_bytes.len();
        raw_bytes.resize(start + (bc as usize), 0);
        f.read_exact(&mut raw_bytes[start..])
            .map_err(|e| BurstL2Error::io("read GeoTIFF strip", e))?;
    }
    if raw_bytes.len() != expected_bytes {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF decoded byte count does not match width*height*4".to_string(),
        ));
    }
    let mut pixels = Vec::with_capacity(total_px);
    for chunk in raw_bytes.chunks_exact(4) {
        let arr: [u8; 4] = [chunk[0], chunk[1], chunk[2], chunk[3]];
        let val = if le {
            f32::from_le_bytes(arr)
        } else {
            f32::from_be_bytes(arr)
        };
        pixels.push(val);
    }

    let mut epsg_code: Option<u64> = None;
    if let Some(ref keys) = geokeys {
        for chunk in keys.chunks_exact(4).skip(1) {
            if (chunk[0] == 2048 || chunk[0] == 3072) && chunk[1] == 0 {
                epsg_code = Some(chunk[3]);
                if chunk[0] == 3072 {
                    break;
                }
            }
        }
    }
    let crs = epsg_code
        .map(|code| format!("EPSG:{code}"))
        .unwrap_or_default();
    let (Some(scale), Some(tp)) = (pixel_scale.as_deref(), tiepoint.as_deref()) else {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF missing ModelPixelScaleTag / ModelTiepointTag".to_string(),
        ));
    };
    if scale.len() < 2 || tp.len() < 6 {
        return Err(BurstL2Error::InvalidRequest(
            "GeoTIFF geotransform tags incomplete".to_string(),
        ));
    }
    let origin_x = tp[3] - tp[0] * scale[0];
    let origin_y = tp[4] + tp[1] * scale[1];
    let grid = PhaseGridSpec {
        width: w,
        height: h,
        crs,
        geotransform: [origin_x, scale[0], 0.0, origin_y, 0.0, -scale[1]],
    };
    grid.validate()?;
    Ok((grid, pixels))
}

/// Computes wrapped phase triplet closure QC from a completed local SBAS stack
/// `interferograms/` directory, loading ONLY pairs that participate in at least
/// one closed interferogram triangle and verifying exact grid/CRS/transform match.
pub fn compute_sbas_dir_phase_closure_qc(
    ifg_root: &Path,
    pair_results: &[SbasPairResultSummary],
    expected_grid: &TargetGrid,
) -> Result<Option<PhaseClosureQcReport>, BurstL2Error> {
    if pair_results.len() < 3 {
        return Ok(None);
    }
    let mut edge_to_idx: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut epoch_set: BTreeSet<String> = BTreeSet::new();
    for (idx, pr) in pair_results.iter().enumerate() {
        let (a, b) = if pr.reference_date < pr.secondary_date {
            (pr.reference_date.clone(), pr.secondary_date.clone())
        } else {
            (pr.secondary_date.clone(), pr.reference_date.clone())
        };
        edge_to_idx.insert((a.clone(), b.clone()), idx);
        epoch_set.insert(a);
        epoch_set.insert(b);
    }
    let epochs: Vec<String> = epoch_set.into_iter().collect();
    let mut active_indices: BTreeSet<usize> = BTreeSet::new();
    for i in 0..epochs.len() {
        for j in (i + 1)..epochs.len() {
            let Some(&ab) = edge_to_idx.get(&(epochs[i].clone(), epochs[j].clone())) else {
                continue;
            };
            for k in (j + 1)..epochs.len() {
                if let (Some(&bc), Some(&ac)) = (
                    edge_to_idx.get(&(epochs[j].clone(), epochs[k].clone())),
                    edge_to_idx.get(&(epochs[i].clone(), epochs[k].clone())),
                ) {
                    active_indices.insert(ab);
                    active_indices.insert(bc);
                    active_indices.insert(ac);
                }
            }
        }
    }
    if active_indices.is_empty() {
        return Ok(None);
    }

    struct LoadedClosurePair {
        pair_id: String,
        reference_date: String,
        secondary_date: String,
        grid: PhaseGridSpec,
        phase: Vec<f32>,
        coherence: Vec<f32>,
    }

    let expected_spec = PhaseGridSpec::from_target_grid(expected_grid);
    let per_pair_bytes = expected_grid
        .width
        .checked_mul(expected_grid.height)
        .and_then(|px| px.checked_mul(8))
        .ok_or_else(|| {
            BurstL2Error::ArithmeticOverflow("phase closure buffer budget".to_string())
        })?;
    let total_estimated_bytes = per_pair_bytes
        .checked_mul(active_indices.len())
        .ok_or_else(|| {
            BurstL2Error::ArithmeticOverflow("phase closure aggregate budget".to_string())
        })?;
    if total_estimated_bytes > MAX_PHASE_CLOSURE_TOTAL_BYTES {
        return Err(BurstL2Error::InvalidRequest(format!(
            "SBAS phase closure aggregate memory ({total_estimated_bytes} bytes across {} pairs) exceeds {} byte budget",
            active_indices.len(),
            MAX_PHASE_CLOSURE_TOTAL_BYTES
        )));
    }
    let mut loaded: Vec<LoadedClosurePair> = Vec::with_capacity(active_indices.len());
    for idx in active_indices {
        let pr = &pair_results[idx];
        let pair_dir = ifg_root.join(&pr.pair_slug);
        let unw_path = pair_dir.join(format!("{}_unw_phase_clip.tif", pr.hyp3_stem));
        let corr_path = pair_dir.join(format!("{}_corr_clip.tif", pr.hyp3_stem));
        let (unw_grid, unw_data) = read_north_up_float32_geotiff(&unw_path)?;
        let (corr_grid, corr_data) = read_north_up_float32_geotiff(&corr_path)?;
        if !expected_spec.matches(&unw_grid) || !expected_spec.matches(&corr_grid) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "SBAS pair '{}' GeoTIFF grid/CRS/transform does not match stack TargetGrid",
                pr.pair_slug
            )));
        }
        loaded.push(LoadedClosurePair {
            pair_id: pr.pair_slug.clone(),
            reference_date: pr.reference_date.clone(),
            secondary_date: pr.secondary_date.clone(),
            grid: unw_grid,
            phase: unw_data,
            coherence: corr_data,
        });
    }

    // Independently unwrapped local SBAS pairs each pick their own seed reference pixel;
    // reference all loaded pairs to one shared highest-coherence finite pixel so harmless
    // global 2*pi*k seed offsets do not cause false unwrapped 2*pi jump alerts.
    let pixel_count = expected_grid.width * expected_grid.height;
    let mut best_ref_px: Option<(usize, f32)> = None;
    for px in 0..pixel_count {
        let mut min_coh = f32::INFINITY;
        let mut all_valid = true;
        for entry in &loaded {
            let ph = entry.phase[px];
            let coh = entry.coherence[px];
            if !ph.is_finite() || !coh.is_finite() || coh <= PHASE_CLOSURE_COHERENCE_MIN {
                all_valid = false;
                break;
            }
            min_coh = min_coh.min(coh);
        }
        if all_valid && best_ref_px.is_none_or(|(_, best)| min_coh > best) {
            best_ref_px = Some((px, min_coh));
        }
    }
    let has_global_ref = if let Some((ref_px, _)) = best_ref_px {
        for entry in &mut loaded {
            let ref_phase = entry.phase[ref_px];
            for val in &mut entry.phase {
                if val.is_finite() {
                    *val -= ref_phase;
                }
            }
        }
        true
    } else {
        false
    };

    let borrowed: Vec<PhaseClosurePairInput<'_>> = loaded
        .iter()
        .map(|entry| PhaseClosurePairInput {
            pair_id: entry.pair_id.clone(),
            reference_date: entry.reference_date.clone(),
            secondary_date: entry.secondary_date.clone(),
            grid: entry.grid.clone(),
            phase: entry.phase.as_slice(),
            coherence: entry.coherence.as_slice(),
            is_unwrapped: true,
        })
        .collect();
    // When no single global pixel is coherent across all pairs simultaneously,
    // fall back to deterministic per-triplet spatial re-referencing.
    compute_wrapped_phase_triplet_closure_internal(&borrowed, !has_global_ref).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_stale_pair_dirs_removes_obsolete_and_preserves_expected_and_dotfiles() {
        let base = std::env::temp_dir().join(format!(
            "eostage_sbas_prune_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ifg = base.join("interferograms");
        let keep = ifg.join("20201011_20201104");
        let stale = ifg.join("20201011_20201222");
        let dot = ifg.join(".hidden_meta");
        fs::create_dir_all(&keep).unwrap();
        fs::create_dir_all(&stale).unwrap();
        fs::create_dir_all(&dot).unwrap();
        fs::write(keep.join("ok.txt"), b"ok").unwrap();
        fs::write(stale.join("old.txt"), b"old").unwrap();

        let expected: BTreeSet<&str> = ["20201011_20201104"].into_iter().collect();
        let removed = prune_stale_pair_dirs(&ifg, &expected).unwrap();
        assert_eq!(removed, 1);
        assert!(keep.is_dir());
        assert!(dot.is_dir());
        assert!(!stale.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pair_outputs_valid_rejects_corrupt_tiff_magic_and_incomplete_txt() {
        use crate::tiff_out::{write_wgs84_float32_geotiff, write_wgs84_u8_geotiff};
        let base = std::env::temp_dir().join(format!(
            "eostage_sbas_magic_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let stem = "S1AA_20201011T232122_20201104T232122_VVP024_INT40_G_ueF_1234";
        let full_txt = b"Reference Granule: S1A\n\
Secondary Granule: S1A\n\
Reference Orbit Number: 100\n\
Secondary Orbit Number: 101\n\
Baseline: 12.3\n\
UTC time: 100.0\n\
Heading: -12.0\n\
Spacecraft height: 700000.0\n\
Earth radius at nadir: 6371000.0\n\
Slant range near: 850000.0\n\
Range looks: 10\n\
Azimuth looks: 2\n\
Unwrapping type: rust_costantini_mcf\n";
        fs::write(base.join(format!("{stem}.txt")), full_txt).unwrap();

        let all_sufs = [
            "_unw_phase_clip.tif",
            "_corr_clip.tif",
            "_conncomp_clip.tif",
            "_dem_clip.tif",
            "_lv_theta_clip.tif",
            "_lv_phi_clip.tif",
        ];
        // Non-TIFF bytes rejected.
        for suf in all_sufs {
            fs::write(
                base.join(format!("{stem}{suf}")),
                b"NOT_A_TIFF_1234567890123456",
            )
            .unwrap();
        }
        assert!(!pair_outputs_valid(&base, stem));

        // 22-byte truncated TIFF (1 zeroed entry, no next_ifd/payload) must be rejected.
        let mut trunc_22 = Vec::new();
        trunc_22.extend_from_slice(b"II*\0");
        trunc_22.extend_from_slice(&8u32.to_le_bytes());
        trunc_22.extend_from_slice(&1u16.to_le_bytes());
        trunc_22.extend_from_slice(&[0u8; 12]);
        for suf in all_sufs {
            fs::write(base.join(format!("{stem}{suf}")), &trunc_22).unwrap();
        }
        assert!(!pair_outputs_valid(&base, stem));

        // Write real GeoTIFFs via production writers -> MUST pass structure check.
        let fdata = vec![1.0f32, 2.0, 3.0, 4.0];
        let udata = vec![1u8, 1, 0, 1];
        for suf in all_sufs {
            let p = base.join(format!("{stem}{suf}"));
            if suf == "_conncomp_clip.tif" {
                write_wgs84_u8_geotiff(&p, 2, 2, &udata, 98.0, 31.0, 0.001, 0.001).unwrap();
            } else {
                write_wgs84_float32_geotiff(&p, 2, 2, &fdata, 98.0, 31.0, 0.001, 0.001).unwrap();
            }
        }
        assert!(pair_outputs_valid(&base, stem));

        // Truncate real GeoTIFF by 4 bytes (strip payload extends past EOF) -> MUST be rejected.
        let unw_path = base.join(format!("{stem}_unw_phase_clip.tif"));
        let orig_unw = fs::read(&unw_path).unwrap();
        fs::write(&unw_path, &orig_unw[..orig_unw.len() - 4]).unwrap();
        assert!(!pair_outputs_valid(&base, stem));
        fs::write(&unw_path, &orig_unw).unwrap();
        assert!(pair_outputs_valid(&base, stem));

        // Sidecar truncated after Spacecraft height: MUST be rejected.
        fs::write(
            base.join(format!("{stem}.txt")),
            b"Reference Granule: S1A\nSecondary Granule: S1A\nBaseline: 12.3\nUTC time: 100.0\nHeading: -12.0\nSpacecraft height: 700000.0\n",
        )
        .unwrap();
        assert!(!pair_outputs_valid(&base, stem));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn noop_resume_preserves_qc_and_post_prune_cancel_skips_qc_write() {
        let base = std::env::temp_dir().join(format!(
            "eostage_sbas_qc_noop_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ifg = base.join("interferograms");
        let keep = ifg.join("20201011_20201104");
        fs::create_dir_all(&keep).unwrap();
        let qc_path = base.join(SBAS_STACK_QC_FILENAME);
        let grid = TargetGrid {
            west_deg: 98.27,
            north_deg: 31.26,
            width: 100,
            height: 100,
            resolution_deg: 0.0002777777777777778,
        };
        let valid_report = SbasStackReport {
            schema_version: SBAS_STACK_SCHEMA_VERSION,
            epoch_count: 2,
            pair_count: 1,
            completed_pairs: 1,
            resumed_pairs: 0,
            target_grid: grid,
            dem_source: "dem.tif".to_owned(),
            subswaths: Vec::new(),
            max_seam_residual_rad: None,
            low_overlap_warning_pairs: 0,
            max_post_merge_rewrap_rmse_rad: None,
            esd_eligible: false,
            esd_enabled: true,
            esd_metadata_present: true,
            esd_applied_pairs: 0,
            esd_median_offset_px: None,
            esd_median_coherence: None,
            pairs: vec![SbasPairResultSummary {
                pair_slug: "20201011_20201104".to_owned(),
                hyp3_stem: "stem".to_owned(),
                reference_date: "20201011".to_owned(),
                secondary_date: "20201104".to_owned(),
                temporal_baseline_days: 24.0,
                perp_baseline_m: 10.0,
                skipped_resumed: false,
                mean_coherence: 0.8,
                valid_pixel_ratio: 1.0,
                unwrapped_valid_ratio: 1.0,
                unwrapper: "mcf".to_owned(),
                elapsed_ms: 10,
                subswath_merge_qc: None,
                esd_qc: None,
                warnings: Vec::new(),
            }],
            network: SbasNetworkPlan {
                epochs: Vec::new(),
                pairs: Vec::new(),
                reference_epoch_index: 0,
                connected_components: 1,
                target_grid: grid,
                dem_source: "dem.tif".to_owned(),
                subswaths: Vec::new(),
                effective_geocode_resolution_deg: 0.0002777777777777778,
                warnings: Vec::new(),
            },
            total_elapsed_ms: 10,
            cancelled: false,
            warnings: Vec::new(),
        };
        let valid_bytes = serde_json::to_vec_pretty(&valid_report).unwrap();
        let expected: BTreeSet<&str> = ["20201011_20201104"].into_iter().collect();

        // Valid matching report is preserved untouched on zero-mutation resume.
        fs::write(&qc_path, &valid_bytes).unwrap();
        assert!(!should_write_sbas_qc(0, 0, &qc_path, &expected, &grid));
        assert!(should_write_sbas_qc(1, 0, &qc_path, &expected, &grid));
        assert!(should_write_sbas_qc(0, 1, &qc_path, &expected, &grid));
        let mut called = false;
        let pruned = prune_and_publish_qc(&ifg, &expected, &grid, &qc_path, 0, None, |_| {
            called = true;
            Ok(valid_bytes.clone())
        })
        .unwrap();
        assert_eq!(pruned, 0);
        assert!(
            !called,
            "matching valid sbas_stack_qc.json must not be rewritten on no-op resume"
        );

        // Corrupt JSON MUST be atomically repaired even when computed_count == 0 && pruned == 0.
        fs::write(&qc_path, b"{corrupt").unwrap();
        assert!(should_write_sbas_qc(0, 0, &qc_path, &expected, &grid));
        let mut repaired = false;
        prune_and_publish_qc(&ifg, &expected, &grid, &qc_path, 0, None, |_| {
            repaired = true;
            Ok(valid_bytes.clone())
        })
        .unwrap();
        assert!(repaired, "corrupt sbas_stack_qc.json must be regenerated");
        let parsed: SbasStackReport = serde_json::from_slice(&fs::read(&qc_path).unwrap()).unwrap();
        assert_eq!(parsed.pair_count, 1);

        // Mismatched target_grid MUST trigger regeneration even with valid JSON.
        let other_grid = TargetGrid { width: 101, ..grid };
        assert!(should_write_sbas_qc(0, 0, &qc_path, &expected, &other_grid));

        // Verify pre-cancelled gate skips QC write.
        let cancel = AtomicBool::new(true);
        let err = prune_and_publish_qc(&ifg, &expected, &grid, &qc_path, 1, Some(&cancel), |_| {
            Ok(b"{\"bad\":true}".to_vec())
        })
        .unwrap_err();
        assert!(matches!(err, BurstL2Error::Cancelled));
        assert_eq!(fs::read(&qc_path).unwrap(), valid_bytes);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn run_local_sbas_stack_honors_precancel_without_creating_dirs() {
        let base = std::env::temp_dir().join(format!(
            "eostage_sbas_cancel_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let out = base.join("never_created");
        let req = LocalSbasStackRequest {
            epochs: Vec::new(),
            dem_path: None,
            output_dir: out.clone(),
            network: LocalStackNetworkConfig::default(),
        };
        let cancel = AtomicBool::new(true);
        let err = run_local_sbas_stack(&req, Some(&cancel), None).unwrap_err();
        assert!(matches!(err, BurstL2Error::Cancelled));
        assert!(!out.exists());
    }

    #[test]
    fn sbas_single_subswath_old_json_deserializes_with_defaults() {
        let old_json = r#"{
            "schema_version": 1,
            "epoch_count": 2,
            "pair_count": 1,
            "completed_pairs": 1,
            "resumed_pairs": 0,
            "target_grid": {
                "west_deg": 98.0,
                "north_deg": 31.0,
                "width": 100,
                "height": 100,
                "resolution_deg": 0.0002777777777777778
            },
            "dem_source": "dem.tif",
            "pairs": [{
                "pair_slug": "20201011_20201104",
                "hyp3_stem": "stem",
                "reference_date": "20201011",
                "secondary_date": "20201104",
                "temporal_baseline_days": 24.0,
                "perp_baseline_m": 10.0,
                "skipped_resumed": false,
                "mean_coherence": 0.8,
                "valid_pixel_ratio": 1.0,
                "unwrapped_valid_ratio": 1.0,
                "unwrapper": "mcf",
                "elapsed_ms": 10,
                "warnings": []
            }],
            "network": {
                "epochs": [],
                "pairs": [],
                "reference_epoch_index": 0,
                "connected_components": 1,
                "target_grid": {
                    "west_deg": 98.0,
                    "north_deg": 31.0,
                    "width": 100,
                    "height": 100,
                    "resolution_deg": 0.0002777777777777778
                },
                "dem_source": "dem.tif",
                "warnings": []
            },
            "total_elapsed_ms": 10,
            "cancelled": false,
            "warnings": []
        }"#;
        let report: SbasStackReport = serde_json::from_str(old_json).unwrap();
        assert!(report.subswaths.is_empty());
        assert_eq!(report.max_seam_residual_rad, None);
        assert_eq!(report.low_overlap_warning_pairs, 0);
        assert_eq!(report.max_post_merge_rewrap_rmse_rad, None);
        assert!(report.pairs[0].subswath_merge_qc.is_none());
    }

    #[test]
    fn sbas_multi_subswath_qc_aggregation_and_marker_roundtrip() {
        use crate::subswath_merge::{SeamBlendMode, SubswathSeamQc};
        let mqc = SubswathMergeQcReport {
            anchor_subswath: "IW2".to_owned(),
            subswaths: vec!["IW2".to_owned(), "IW3".to_owned()],
            total_burst_count: 2,
            esd_eligible: false,
            esd_enabled: true,
            esd_metadata_present: true,
            esd_qc: None,
            blend_mode: SeamBlendMode::CosineFeather { half_width_px: 6 },
            allow_subcycle_bias: false,
            seams: vec![SubswathSeamQc {
                anchor_subswath: "IW2".to_owned(),
                target_subswath: "IW3".to_owned(),
                overlap_pixels_total: 1000,
                overlap_pixels_high_coh: 40,
                median_diff_rad: 0.02,
                applied_integer_cycles: 1,
                applied_shift_rad: std::f64::consts::TAU,
                post_align_residual_rad: -0.41,
                post_align_mad_rad: 0.05,
                used_subcycle_bias: false,
                aligned_ok: false,
                warnings: vec!["SUBSWATH_LOW_OVERLAP_COHERENCE".to_owned()],
            }],
            merged_valid_pixel_ratio: 0.92,
            post_merge_rewrapped_rmse_rad: Some(0.42),
            warnings: Vec::new(),
        };
        let marker = PairDoneMarker {
            schema_version: SBAS_STACK_SCHEMA_VERSION,
            input_signature: "abc".to_owned(),
            hyp3_stem: "stem".to_owned(),
            mean_coherence: 0.7,
            valid_pixel_ratio: 0.92,
            unwrapped_valid_ratio: 0.88,
            unwrapper: "mcf".to_owned(),
            elapsed_ms: 100,
            subswath_merge_qc: Some(mqc.clone()),
            esd_qc: None,
            warnings: Vec::new(),
        };
        let marker_rt: PairDoneMarker =
            serde_json::from_slice(&serde_json::to_vec(&marker).unwrap()).unwrap();
        assert_eq!(marker_rt.subswath_merge_qc, Some(mqc.clone()));

        let pair_results = vec![SbasPairResultSummary {
            pair_slug: "20201011_20201104".to_owned(),
            hyp3_stem: "stem".to_owned(),
            reference_date: "20201011".to_owned(),
            secondary_date: "20201104".to_owned(),
            temporal_baseline_days: 24.0,
            perp_baseline_m: 15.0,
            skipped_resumed: true,
            mean_coherence: 0.7,
            valid_pixel_ratio: 0.92,
            unwrapped_valid_ratio: 0.88,
            unwrapper: "mcf".to_owned(),
            elapsed_ms: 0,
            subswath_merge_qc: marker_rt.subswath_merge_qc,
            esd_qc: marker_rt.esd_qc,
            warnings: Vec::new(),
        }];
        let mut warnings = Vec::new();
        let (max_res, low_ovl, max_rmse) =
            aggregate_stack_subswath_qc(&pair_results, 0.35, &mut warnings);
        assert!((max_res.unwrap() - 0.41).abs() < 1e-9);
        assert_eq!(low_ovl, 1);
        assert!((max_rmse.unwrap() - 0.42).abs() < 1e-9);
        assert!(warnings.contains(&"SBAS_STACK_SEAM_RESIDUAL_HIGH".to_owned()));
        assert!(warnings.contains(&"SBAS_STACK_LOW_OVERLAP_PAIRS".to_owned()));
        assert!(warnings.contains(&"SBAS_STACK_POST_MERGE_RMSE_HIGH".to_owned()));
    }

    #[test]
    fn sbas_multi_subswath_signature_changes_on_config_and_grid() {
        let base = std::env::temp_dir().join(format!(
            "eostage_sbas_sig_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let f_tiff = base.join("b.tiff");
        let f_xml = base.join("b.xml");
        fs::write(&f_tiff, b"tiff_v1").unwrap();
        fs::write(&f_xml, b"xml_v1").unwrap();

        let (m_meta, s_meta) = make_dummy_sig_pair_meta();
        let make_epoch = |tiff: &Path, xml: &Path, meta: &BurstPhysicsMeta| LoadedEpoch {
            input: LocalEpochBurstInput {
                date: Some("20201011".to_owned()),
                tiff_path: tiff.to_path_buf(),
                xml_path: xml.to_path_buf(),
                eof_path: None,
                burst_selector: None,
                subswaths: Vec::new(),
            },
            meta: meta.clone(),
            orbit: meta.build_orbit_interpolator().unwrap(),
            bbox_wsen: [98.0, 31.0, 99.0, 32.0],
            date_compact: "20201011".to_owned(),
            subswath_list: vec!["IW2".to_owned(), "IW3".to_owned()],
            subswath_groups: vec![LoadedSubswathGroup {
                rank: 2,
                subswath: "IW2".to_owned(),
                bursts: vec![LoadedSubswathBurst {
                    input: LocalEpochBurstInput {
                        date: Some("20201011".to_owned()),
                        tiff_path: tiff.to_path_buf(),
                        xml_path: xml.to_path_buf(),
                        eof_path: None,
                        burst_selector: None,
                        subswaths: Vec::new(),
                    },
                    meta: meta.clone(),
                    _bbox_wsen: [98.0, 31.0, 99.0, 32.0],
                }],
            }],
        };
        let ep_m = make_epoch(&f_tiff, &f_xml, &m_meta);
        let ep_s = make_epoch(&f_tiff, &f_xml, &s_meta);
        let grid = TargetGrid {
            west_deg: 98.0,
            north_deg: 32.0,
            width: 100,
            height: 100,
            resolution_deg: DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG,
        };
        let net = LocalStackNetworkConfig::default();
        let sig_base = compute_pair_signature(&ep_m, &ep_s, None, &net, &grid);

        let mut net_esd = net.clone();
        net_esd.esd.enabled = !net_esd.esd.enabled;
        assert_ne!(
            sig_base,
            compute_pair_signature(&ep_m, &ep_s, None, &net_esd, &grid)
        );

        let mut net_blend = net.clone();
        net_blend.merge.blend_mode = crate::subswath_merge::SeamBlendMode::MidlineHardCut;
        assert_ne!(
            sig_base,
            compute_pair_signature(&ep_m, &ep_s, None, &net_blend, &grid)
        );

        let grid_changed = TargetGrid { width: 102, ..grid };
        assert_ne!(
            sig_base,
            compute_pair_signature(&ep_m, &ep_s, None, &net, &grid_changed)
        );

        // R2-8: Isolate burst_selector check by capturing sig_before_sel AFTER XML mutation.
        fs::write(&f_xml, b"xml_v2_longer").unwrap();
        let sig_before_sel = compute_pair_signature(&ep_m, &ep_s, None, &net, &grid);
        assert_ne!(sig_base, sig_before_sel);
        let mut ep_m_sel = make_epoch(&f_tiff, &f_xml, &m_meta);
        ep_m_sel.subswath_groups[0].bursts[0].input.burst_selector = Some(BurstSelector {
            relative_burst_id: Some(42),
            burst_index: None,
            azimuth_time: None,
            polarization: None,
            subswath: None,
        });
        assert_ne!(
            sig_before_sel,
            compute_pair_signature(&ep_m_sel, &ep_s, None, &net, &grid)
        );
        let _ = fs::remove_dir_all(&base);
    }

    fn make_dummy_sig_pair_meta() -> (BurstPhysicsMeta, BurstPhysicsMeta) {
        use crate::xml_meta::{AzimuthFmRate, DcEstimate, GeoGridPoint, GeoGridTable};
        use insar_s1_safe::{PassDirection, Platform, Polarization, Subswath, UtcTimestamp};
        let t0 = UtcTimestamp::parse("2020-10-11T11:50:00.000000").unwrap();
        let mk = |t: UtcTimestamp| {
            let pt = |ll: f64, px: f64, lat: f64, lon: f64| GeoGridPoint {
                product_line: ll,
                local_line: ll,
                pixel: px,
                azimuth_time: t,
                slant_range_time: 0.0053,
                lat_deg: lat,
                lon_deg: lon,
                height_m: 3000.0,
                incidence_angle_deg: 35.0,
            };
            BurstPhysicsMeta {
                burst_id: "b1".to_owned(),
                relative_burst_id: Some(1),
                burst_index: 0,
                platform: Platform::S1A,
                subswath: Subswath::IW2,
                polarization: Polarization::VV,
                pass_direction: PassDirection::Descending,
                absolute_orbit: 1000,
                lines_per_burst: 16,
                samples_per_burst: 16,
                burst_start_time: t,
                azimuth_time_interval: 0.0020555563,
                slant_range_time: 0.0053,
                range_sampling_rate: 64_345_238.125,
                radar_frequency: 5.405e9,
                azimuth_steering_rate_deg_s: 1.59,
                first_valid_sample: vec![0; 16],
                last_valid_sample: vec![15; 16],
                orbit_vectors: (0..9)
                    .map(|i| crate::orbit::OrbitStateVector {
                        time: t.add_seconds((i - 4) as f64 * 10.0).unwrap(),
                        pos: [168_800.0, 6_243_100.0, 3_318_600.0],
                        vel: [1570.0, -3530.0, 6540.0],
                    })
                    .collect(),
                orbit_source: "xml".to_owned(),
                fm_rates: vec![AzimuthFmRate {
                    azimuth_time: t,
                    t0: 0.0053,
                    coeffs: vec![-2000.0],
                }],
                dc_estimates: vec![DcEstimate {
                    azimuth_time: t,
                    t0: 0.0053,
                    data_poly: vec![0.0],
                    geometry_poly: vec![0.0],
                }],
                geogrid: GeoGridTable::from_points(vec![
                    pt(0.0, 0.0, 31.0, 98.0),
                    pt(0.0, 15.0, 31.0, 98.1),
                    pt(15.0, 0.0, 31.1, 98.0),
                    pt(15.0, 15.0, 31.1, 98.1),
                ])
                .unwrap(),
            }
        };
        (mk(t0), mk(t0.add_seconds(24.0 * 86_400.0).unwrap()))
    }

    #[test]
    fn esd_aggregation_and_turbo_r_polarity() {
        // turbo_r: 0.0 (negative subsidence) -> red > blue; 0.5 -> green; 1.0 (uplift) -> blue > red.
        let neg = crate::preview::turbo_r_rgb(0.0);
        let mid = crate::preview::turbo_r_rgb(0.5);
        let pos = crate::preview::turbo_r_rgb(1.0);
        assert!(neg[0] > neg[2], "expected red > blue at 0.0, got {neg:?}");
        assert!(
            mid[1] > mid[0] && mid[1] > mid[2],
            "expected green at 0.5, got {mid:?}"
        );
        assert!(pos[2] > pos[0], "expected blue > red at 1.0, got {pos:?}");

        let mk_pair = |applied: bool, off: f64, coh: f64| SbasPairResultSummary {
            pair_slug: "p".to_owned(),
            hyp3_stem: "s".to_owned(),
            reference_date: "20230101".to_owned(),
            secondary_date: "20230113".to_owned(),
            temporal_baseline_days: 12.0,
            perp_baseline_m: 10.0,
            skipped_resumed: false,
            mean_coherence: 0.8,
            valid_pixel_ratio: 0.9,
            unwrapped_valid_ratio: 0.85,
            unwrapper: "mcf".to_owned(),
            elapsed_ms: 10,
            subswath_merge_qc: None,
            esd_qc: Some(EsdQcReport {
                burst_count: 2,
                esd_applied: applied,
                esd_azimuth_offset_px: off,
                esd_coherence: coh,
                esd_overlap_pixels: 500,
                esd_iterations: 1,
                warnings: Vec::new(),
            }),
            warnings: Vec::new(),
        };
        let (n_none, off_none, coh_none) = aggregate_stack_esd_qc(&[mk_pair(false, 0.0, 0.1)]);
        assert_eq!(n_none, 0);
        assert!(off_none.is_none());
        assert!(coh_none.is_none());

        let (n_ok, off_ok, coh_ok) = aggregate_stack_esd_qc(&[
            mk_pair(true, 0.001, 0.60),
            mk_pair(true, 0.005, 0.80),
            mk_pair(false, 0.020, 0.10),
        ]);
        assert_eq!(n_ok, 2);
        assert!((off_ok.unwrap() - 0.003).abs() < 1e-9);
        assert!((coh_ok.unwrap() - 0.70).abs() < 1e-9);

        // Codex R2-m1: legacy SubswathMergeQcReport JSON lacking esd_metadata_present deserializes false.
        let legacy_mqc: SubswathMergeQcReport = serde_json::from_value(serde_json::json!({
            "anchor_subswath": "IW2",
            "subswaths": ["IW1", "IW2"],
            "blend_mode": { "kind": "midline_hard_cut" },
            "allow_subcycle_bias": false,
            "seams": [],
            "merged_valid_pixel_ratio": 0.9,
            "warnings": []
        }))
        .unwrap();
        assert!(!legacy_mqc.esd_metadata_present);
    }

    fn test_phase_grid(w: usize, h: usize) -> PhaseGridSpec {
        PhaseGridSpec {
            width: w,
            height: h,
            crs: "EPSG:4326".to_string(),
            geotransform: [100.0, 0.001, 0.0, 30.0, 0.0, -0.001],
        }
    }

    #[test]
    fn wrapped_phase_triplet_closure_passes_zero_closure_and_2pi_wrapped_consistency() {
        let grid = test_phase_grid(16, 16); // 256 pixels > 100
        let n = grid.width * grid.height;
        // True wrapped phases: phi_ab = 2.0, phi_bc = 2.0, phi_ac = wrap(4.0) = 4.0 - 2*pi
        let two_pi = 2.0 * std::f32::consts::PI;
        let phi_ab = vec![2.0f32; n];
        let phi_bc = vec![2.0f32; n];
        let phi_ac = vec![4.0f32 - two_pi; n];
        let coh = vec![0.85f32; n];

        let report = compute_wrapped_phase_triplet_closure(&[
            PhaseClosurePairInput {
                pair_id: "20250101_20250113".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250113".to_string(),
                grid: grid.clone(),
                phase: &phi_ab,
                coherence: &coh,
                is_unwrapped: false,
            },
            PhaseClosurePairInput {
                pair_id: "20250113_20250125".to_string(),
                reference_date: "20250113".to_string(),
                secondary_date: "20250125".to_string(),
                grid: grid.clone(),
                phase: &phi_bc,
                coherence: &coh,
                is_unwrapped: false,
            },
            PhaseClosurePairInput {
                pair_id: "20250101_20250125".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250125".to_string(),
                grid,
                phase: &phi_ac,
                coherence: &coh,
                is_unwrapped: false,
            },
        ])
        .expect("closure report");

        assert_eq!(report.triplets_found, 1);
        assert_eq!(report.triplets_evaluated, 1);
        assert_eq!(report.phase_closure_valid_pixels, 256);
        assert!(!report.exceeds_threshold);
        assert!(report.phase_closure_median_rad.unwrap() < 1e-5);
        assert!(report.bad_pair_rankings.is_empty());
    }

    #[test]
    fn wrapped_phase_triplet_closure_identifies_bad_pair_on_non_closure_and_2pi_jump() {
        // 4-epoch fully connected network (6 pairs -> 4 triangles).
        // Inject +1.35 rad non-closure error ONLY into pair E0_E1.
        // Triangles containing E0_E1: (E0,E1,E2) and (E0,E1,E3) -> 2 high-closure triplets!
        // Triangles without E0_E1: (E0,E2,E3) and (E1,E2,E3) -> 0 closure!
        let grid = test_phase_grid(12, 12); // 144 pixels > 100
        let n = grid.width * grid.height;
        let coh = vec![0.75f32; n];
        let p01_bad = vec![0.40f32 + 1.35f32; n];
        let p12 = vec![0.50f32; n];
        let p23 = vec![0.60f32; n];
        let p02 = vec![0.90f32; n];
        let p13 = vec![1.10f32; n];
        let p03 = vec![1.50f32; n];

        fn mk<'a>(
            id: &str,
            d1: &str,
            d2: &str,
            grid: &PhaseGridSpec,
            phase: &'a [f32],
            coh: &'a [f32],
            unwrapped: bool,
        ) -> PhaseClosurePairInput<'a> {
            PhaseClosurePairInput {
                pair_id: id.to_string(),
                reference_date: d1.to_string(),
                secondary_date: d2.to_string(),
                grid: grid.clone(),
                phase,
                coherence: coh,
                is_unwrapped: unwrapped,
            }
        }

        let report = compute_wrapped_phase_triplet_closure(&[
            mk(
                "20250101_20250113",
                "20250101",
                "20250113",
                &grid,
                &p01_bad,
                &coh,
                false,
            ),
            mk(
                "20250113_20250125",
                "20250113",
                "20250125",
                &grid,
                &p12,
                &coh,
                false,
            ),
            mk(
                "20250125_20250206",
                "20250125",
                "20250206",
                &grid,
                &p23,
                &coh,
                false,
            ),
            mk(
                "20250101_20250125",
                "20250101",
                "20250125",
                &grid,
                &p02,
                &coh,
                false,
            ),
            mk(
                "20250113_20250206",
                "20250113",
                "20250206",
                &grid,
                &p13,
                &coh,
                false,
            ),
            mk(
                "20250101_20250206",
                "20250101",
                "20250206",
                &grid,
                &p03,
                &coh,
                false,
            ),
        ])
        .expect("non-closure report");

        assert_eq!(report.triplets_found, 4);
        assert_eq!(report.triplets_evaluated, 4);
        assert!(report.exceeds_threshold);
        assert!((report.max_triplet_closure_median_rad.unwrap() - 1.35).abs() < 1e-4);
        assert_eq!(report.bad_pair_rankings[0].pair_id, "20250101_20250113");
        assert_eq!(report.bad_pair_rankings[0].high_closure_triplet_count, 2);
        assert!((report.bad_pair_rankings[0].high_closure_fraction - 1.0).abs() < 1e-6);

        // Now test injected pure +2*pi unwrapping error on unwrapped pair E0_E1.
        let p01_2pi = vec![0.40f32 + 2.0 * std::f32::consts::PI; n];
        let unw_report = compute_wrapped_phase_triplet_closure(&[
            mk(
                "20250101_20250113",
                "20250101",
                "20250113",
                &grid,
                &p01_2pi,
                &coh,
                true,
            ),
            mk(
                "20250113_20250125",
                "20250113",
                "20250125",
                &grid,
                &p12,
                &coh,
                true,
            ),
            mk(
                "20250125_20250206",
                "20250125",
                "20250206",
                &grid,
                &p23,
                &coh,
                true,
            ),
            mk(
                "20250101_20250125",
                "20250101",
                "20250125",
                &grid,
                &p02,
                &coh,
                true,
            ),
            mk(
                "20250113_20250206",
                "20250113",
                "20250206",
                &grid,
                &p13,
                &coh,
                true,
            ),
            mk(
                "20250101_20250206",
                "20250101",
                "20250206",
                &grid,
                &p03,
                &coh,
                true,
            ),
        ])
        .expect("unwrapped 2pi report");

        assert!(unw_report.exceeds_threshold);
        assert_eq!(unw_report.unwrapped_2pi_anomaly_triplets, 2);
        assert_eq!(unw_report.bad_pair_rankings[0].pair_id, "20250101_20250113");
        assert_eq!(
            unw_report.bad_pair_rankings[0].high_closure_triplet_count,
            2
        );
    }

    #[test]
    fn wrapped_phase_triplet_closure_guards_low_valid_pixels_and_grid_mismatch() {
        // Exactly 100 pixels with coh > 0.3 (and 44 pixels with coh == 0.3, which must be masked!)
        // Must NOT trigger closure alert because valid_pixels must be strictly > 100.
        let grid = test_phase_grid(12, 12);
        let n = grid.width * grid.height;
        let bad_phase = vec![1.8f32; n];
        let zero_phase = vec![0.0f32; n];
        let mut coh = vec![0.30f32; n];
        for c in coh.iter_mut().take(100) {
            *c = 0.80;
        }
        let guarded = compute_wrapped_phase_triplet_closure(&[
            PhaseClosurePairInput {
                pair_id: "A_B".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250113".to_string(),
                grid: grid.clone(),
                phase: &bad_phase,
                coherence: &coh,
                is_unwrapped: false,
            },
            PhaseClosurePairInput {
                pair_id: "B_C".to_string(),
                reference_date: "20250113".to_string(),
                secondary_date: "20250125".to_string(),
                grid: grid.clone(),
                phase: &zero_phase,
                coherence: &coh,
                is_unwrapped: false,
            },
            PhaseClosurePairInput {
                pair_id: "A_C".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250125".to_string(),
                grid: grid.clone(),
                phase: &zero_phase,
                coherence: &coh,
                is_unwrapped: false,
            },
        ])
        .expect("low-pixel guard report");

        assert_eq!(guarded.triplets_found, 1);
        assert_eq!(guarded.triplets_evaluated, 0);
        assert_eq!(guarded.triplets_skipped_low_pixels, 1);
        assert_eq!(guarded.phase_closure_valid_pixels, 100);
        assert!(guarded.phase_closure_median_rad.is_none());
        assert!(!guarded.exceeds_threshold);

        // CRS mismatch must fail closed with error
        let mut mismatched = grid.clone();
        mismatched.crs = "EPSG:32648".to_string();
        let err = compute_wrapped_phase_triplet_closure(&[
            PhaseClosurePairInput {
                pair_id: "A_B".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250113".to_string(),
                grid,
                phase: &zero_phase,
                coherence: &coh,
                is_unwrapped: false,
            },
            PhaseClosurePairInput {
                pair_id: "B_C".to_string(),
                reference_date: "20250113".to_string(),
                secondary_date: "20250125".to_string(),
                grid: mismatched,
                phase: &zero_phase,
                coherence: &coh,
                is_unwrapped: false,
            },
        ]);
        assert!(err.is_err());
    }

    #[test]
    fn wrapped_phase_triplet_closure_per_triplet_rereferencing_handles_disjoint_masks_and_seed_offsets(
    ) {
        // 4-epoch network with NO global coherent pixel across all 6 pairs (disjoint masks:
        // top half coherent for triangle (0,1,2) & (0,1,3); bottom half coherent for (1,2,3) & (0,2,3))
        // AND arbitrary non-2*pi per-pair unwrapping seed constants.
        let grid = test_phase_grid(20, 20); // 400 pixels; top 200 and bottom 200 each > 100
        let n = grid.width * grid.height;
        let mut coh_top = vec![0.10f32; n];
        for c in coh_top.iter_mut().take(200) {
            *c = 0.85;
        }
        let mut coh_bot = vec![0.10f32; n];
        for c in coh_bot.iter_mut().skip(200) {
            *c = 0.85;
        }
        let coh_all = vec![0.85f32; n];

        // True consistent unwrapped phases + arbitrary per-pair seed constants:
        // Without per-triplet re-referencing, seed_01 + seed_12 - seed_02 = +1.77 rad would false-alarm!
        let p01 = vec![0.20f32 + 1.13f32; n];
        let p12 = vec![0.35f32 - 0.61f32; n];
        let p02 = vec![0.55f32 - 1.25f32; n];
        let p23 = vec![0.40f32 + 0.88f32; n];
        let p13 = vec![0.75f32 + 2.04f32; n];
        let p03 = vec![0.95f32 - 0.91f32; n];

        let pairs_clean = [
            PhaseClosurePairInput {
                pair_id: "0_1".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250113".to_string(),
                grid: grid.clone(),
                phase: &p01,
                coherence: &coh_top,
                is_unwrapped: true,
            },
            PhaseClosurePairInput {
                pair_id: "1_2".to_string(),
                reference_date: "20250113".to_string(),
                secondary_date: "20250125".to_string(),
                grid: grid.clone(),
                phase: &p12,
                coherence: &coh_all,
                is_unwrapped: true,
            },
            PhaseClosurePairInput {
                pair_id: "0_2".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250125".to_string(),
                grid: grid.clone(),
                phase: &p02,
                coherence: &coh_all,
                is_unwrapped: true,
            },
            PhaseClosurePairInput {
                pair_id: "2_3".to_string(),
                reference_date: "20250125".to_string(),
                secondary_date: "20250206".to_string(),
                grid: grid.clone(),
                phase: &p23,
                coherence: &coh_bot,
                is_unwrapped: true,
            },
            PhaseClosurePairInput {
                pair_id: "1_3".to_string(),
                reference_date: "20250113".to_string(),
                secondary_date: "20250206".to_string(),
                grid: grid.clone(),
                phase: &p13,
                coherence: &coh_bot,
                is_unwrapped: true,
            },
            PhaseClosurePairInput {
                pair_id: "0_3".to_string(),
                reference_date: "20250101".to_string(),
                secondary_date: "20250206".to_string(),
                grid: grid.clone(),
                phase: &p03,
                coherence: &coh_bot,
                is_unwrapped: true,
            },
        ];

        // Global coherent pixel does not exist (coh_top and coh_bot are disjoint).
        let clean = compute_wrapped_phase_triplet_closure_rereferenced(&pairs_clean)
            .expect("per-triplet re-referenced closure");
        assert!(clean.triplets_evaluated >= 3);
        assert!(
            !clean.exceeds_threshold,
            "pair-specific seed offsets must cancel under per-triplet re-referencing: {clean:?}"
        );
        assert!(clean.phase_closure_median_rad.unwrap() < 1e-5);

        // Now inject a spatially varying +1.4 rad non-closure patch (120 of 200 top pixels) in 0_1
        // while keeping pixel 0 (highest coherence 0.99 reference pixel) uncorrupted.
        let mut p01_corrupt = p01.clone();
        let mut coh_top_anchor = coh_top.clone();
        coh_top_anchor[0] = 0.99;
        for v in p01_corrupt.iter_mut().take(190).skip(70) {
            *v += 1.40;
        }
        let mut pairs_bad = pairs_clean;
        pairs_bad[0].phase = &p01_corrupt;
        pairs_bad[0].coherence = &coh_top_anchor;
        let bad = compute_wrapped_phase_triplet_closure_rereferenced(&pairs_bad)
            .expect("corrupted re-referenced closure");
        assert!(bad.exceeds_threshold);
        assert!(bad.max_triplet_closure_median_rad.unwrap() > 1.0);
        assert!(bad.bad_pair_rankings.iter().any(|r| r.pair_id == "0_1"));
    }

    #[test]
    fn publish_or_clear_phase_closure_qc_removes_stale_file_on_loop_free_rerun() {
        let base = std::env::temp_dir().join(format!(
            "eostage_sbas_stale_pc_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let pc_path = base.join(SBAS_PHASE_CLOSURE_QC_FILENAME);
        let dummy_qc = PhaseClosureQcReport {
            coherence_threshold: 0.3,
            min_valid_pixels: 100,
            closure_threshold_rad: 0.5,
            triplets_found: 1,
            triplets_evaluated: 1,
            triplets_skipped_low_pixels: 0,
            phase_closure_median_rad: Some(0.95),
            max_triplet_closure_median_rad: Some(0.95),
            phase_closure_valid_pixels: 250,
            unwrapped_2pi_anomaly_triplets: 0,
            exceeds_threshold: true,
            worst_triplets: Vec::new(),
            bad_pair_rankings: Vec::new(),
        };
        publish_or_clear_phase_closure_qc(&base, Some(&dummy_qc), None).unwrap();
        assert!(pc_path.is_file());

        // Loop-free re-run passes None -> stale phase_closure_qc.json must be removed.
        publish_or_clear_phase_closure_qc(&base, None, None).unwrap();
        assert!(!pc_path.exists());
        let _ = fs::remove_dir_all(&base);
    }
}
