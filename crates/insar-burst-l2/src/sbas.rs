//! Local multi-epoch single-burst SBAS stack engine.
//!
//! Computes an optimal small-baseline network (with optional MST connectivity
//! guarantee), shares a single loaded `DemSubgrid` across all interferogram pairs,
//! geocodes every pair onto one identical WGS84 `TargetGrid`, and emits MintPy
//! `prep_hyp3.py`-compatible `*_clip.tif` + `<stem>.txt` outputs with zero GDAL
//! clip-alignment overhead.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic_io::{write_synced_file, StagingDir};
use crate::dem::GeoTiffDem;
use crate::error::BurstL2Error;
use crate::geocode::{
    format_hyp3_compat_stem, geocode_to_wgs84_with_geometry, validate_hyp3_compat_polarization,
    write_mintpy_hyp3_compat_pair, GeocodeConfig, MintpyPairMetadata, RadarLayers, TargetGrid,
    DEFAULT_GEOCODE_RESOLUTION_DEG,
};
use crate::geometry::{compute_baselines, TwoStageGeometryLut};
use crate::goldstein::{apply_goldstein_filter, GoldsteinConfig};
use crate::interferogram::{compute_interferogram, read_cint16_burst_tiff, IfgKernelConfig};
use crate::orbit::OrbitInterpolator;
use crate::types::{BurstSelector, GeometryMode, SincWindow};
use crate::unwrap::{unwrap_phase_2d, UnwrapConfig, UnwrapMethod};
use crate::xml_meta::{parse_burst_xml_file, parse_esa_pod_eof_full_file, BurstPhysicsMeta};

pub const PAIR_DONE_FILENAME: &str = ".eostage_pair_done.json";
pub const SBAS_STACK_QC_FILENAME: &str = "sbas_stack_qc.json";
pub const SBAS_STACK_SCHEMA_VERSION: u32 = 1;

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
            resume_skip_valid: true,
            overwrite: false,
        }
    }
}

impl LocalStackNetworkConfig {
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
    pub pairs: Vec<SbasPairResultSummary>,
    pub network: SbasNetworkPlan,
    pub total_elapsed_ms: u64,
    pub cancelled: bool,
    pub warnings: Vec<String>,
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
    warnings: Vec<String>,
}

struct LoadedEpoch {
    input: LocalEpochBurstInput,
    meta: BurstPhysicsMeta,
    orbit: OrbitInterpolator,
    bbox_wsen: [f64; 4],
    date_compact: String,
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
    let mut loaded: Vec<LoadedEpoch> = Vec::with_capacity(req.epochs.len());
    let mut seen_tiffs: BTreeSet<PathBuf> = BTreeSet::new();
    for (idx, ep) in req.epochs.iter().enumerate() {
        if !ep.subswaths.is_empty() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "epoch {idx} specifies non-empty subswaths: multi-subswath local SBAS is not supported in Phase 3A; use single-subswath epochs for SBAS or multi-subswath D-InSAR"
            )));
        }
        if !ep.tiff_path.is_file() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "epoch {idx} TIFF does not exist: {}",
                ep.tiff_path.display()
            )));
        }
        let canon_tiff = fs::canonicalize(&ep.tiff_path)
            .map_err(|e| BurstL2Error::io(format!("canonicalize epoch {idx} TIFF"), e))?;
        if !seen_tiffs.insert(canon_tiff.clone()) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "duplicate epoch TIFF path in SBAS stack: {}",
                canon_tiff.display()
            )));
        }
        if !ep.xml_path.is_file() {
            return Err(BurstL2Error::InvalidRequest(format!(
                "epoch {idx} XML does not exist: {}",
                ep.xml_path.display()
            )));
        }
    }
    for (idx, ep) in req.epochs.iter().enumerate() {
        let mut meta = parse_burst_xml_file(
            &ep.xml_path,
            Some(&ep.tiff_path),
            ep.burst_selector.as_ref(),
        )?;
        validate_hyp3_compat_polarization(meta.polarization.as_str())?;
        if let Some(ref eof_path) = ep.eof_path {
            let eof = parse_esa_pod_eof_full_file(eof_path)?;
            if let Some(mission) = eof.mission {
                if mission != meta.platform {
                    return Err(BurstL2Error::IncompatiblePair {
                        field: format!("epoch_{idx}_eof_mission"),
                        master: meta.platform.to_string(),
                        secondary: mission.to_string(),
                    });
                }
            }
            meta = meta.with_orbit_vectors(eof.vectors, "esa_pod_eof");
        } else {
            warnings.push(format!(
                "epoch {} ({}) using annotation XML orbit vectors (no .EOF supplied)",
                idx,
                meta.acquisition_date_compact()
            ));
        }
        let orbit = meta.build_orbit_interpolator()?;
        let (bbox_wsen, _) = meta
            .geogrid
            .burst_bounds(meta.lines_per_burst, meta.samples_per_burst);
        let date_compact = meta.acquisition_date_compact();
        loaded.push(LoadedEpoch {
            input: ep.clone(),
            meta,
            orbit,
            bbox_wsen,
            date_compact,
        });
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
        if ep.meta.platform != ref_ep.meta.platform {
            return Err(BurstL2Error::IncompatiblePair {
                field: "platform".to_string(),
                master: ref_ep.meta.platform.to_string(),
                secondary: ep.meta.platform.to_string(),
            });
        }
        if ep.meta.subswath != ref_ep.meta.subswath {
            return Err(BurstL2Error::IncompatiblePair {
                field: "subswath".to_string(),
                master: ref_ep.meta.subswath.to_string(),
                secondary: ep.meta.subswath.to_string(),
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
        // Fail-closed TIFF vs XML dimension check during preflight/validation.
        {
            let reader = insar_s1_safe::tiff_io::TiffReader::open_with_budget(
                &ep.input.tiff_path,
                insar_s1_safe::tiff_io::MAX_TIFF_BUFFER_BYTES,
            )?;
            let md = reader.metadata();
            if md.width as usize != ep.meta.samples_per_burst
                || md.height as usize != ep.meta.lines_per_burst
            {
                return Err(BurstL2Error::IncompatiblePair {
                    field: format!("epoch_{}_tiff_dimensions", ep.date_compact),
                    master: format!(
                        "xml={}x{}",
                        ep.meta.lines_per_burst, ep.meta.samples_per_burst
                    ),
                    secondary: format!("tiff={}x{}", md.height, md.width),
                });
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

    let target_grid = TargetGrid::from_intersection_bboxes(&bboxes, net.geocode_resolution_deg)?;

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
    let feed_path = |h: &mut Sha256, label: &str, p: &Path| {
        h.update(label.as_bytes());
        h.update(p.to_string_lossy().as_bytes());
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
    feed_path(&mut h, "mtiff", &m.input.tiff_path);
    feed_path(&mut h, "mxml", &m.input.xml_path);
    if let Some(ref p) = m.input.eof_path {
        feed_path(&mut h, "meof", p);
    }
    feed_path(&mut h, "stiff", &s.input.tiff_path);
    feed_path(&mut h, "sxml", &s.input.xml_path);
    if let Some(ref p) = s.input.eof_path {
        feed_path(&mut h, "seof", p);
    }
    if let Some(dp) = dem_path {
        feed_path(&mut h, "dem", dp);
    }
    let cfg_json = serde_json::json!({
        "ml_rg": net.multilook_range,
        "ml_az": net.multilook_azimuth,
        "coh_rg": net.coherence_window_range,
        "coh_az": net.coherence_window_azimuth,
        "geom": net.geometry_mode,
        "sinc": net.sinc_window,
        "goldstein": net.goldstein,
        "unwrap": net.unwrap,
        "grid": grid,
    });
    h.update(cfg_json.to_string().as_bytes());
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
                            warnings: marker.warnings,
                        });
                        continue;
                    }
                }
            }
        }

        let t_pair = Instant::now();
        let mut pair_warnings = Vec::new();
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
            warnings: pair_warnings,
        });
    }

    let expected_slug_owned: BTreeSet<String> =
        plan.pairs.iter().map(|p| p.pair_slug.clone()).collect();
    let expected_slugs: BTreeSet<&str> = expected_slug_owned.iter().map(String::as_str).collect();
    let qc_path = req.output_dir.join(SBAS_STACK_QC_FILENAME);
    let mut report = SbasStackReport {
        schema_version: SBAS_STACK_SCHEMA_VERSION,
        epoch_count: plan.epochs.len(),
        pair_count: plan.pairs.len(),
        completed_pairs,
        resumed_pairs,
        target_grid: grid,
        dem_source: plan.dem_source.clone(),
        pairs: pair_results,
        network: plan,
        total_elapsed_ms: 0,
        cancelled: false,
        warnings: all_warnings,
    };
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
                warnings: Vec::new(),
            }],
            network: SbasNetworkPlan {
                epochs: Vec::new(),
                pairs: Vec::new(),
                reference_epoch_index: 0,
                connected_components: 1,
                target_grid: grid,
                dem_source: "dem.tif".to_owned(),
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
}
