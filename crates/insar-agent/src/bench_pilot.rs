//! `EOStage-Bench` Pilot 20 deterministic scientific agent benchmark & scorer.
//!
//! Runs 20 offline, reproducible EO/InSAR/GIS verification cases spanning 5
//! core scientific engineering domains (4 cases each) directly against the
//! host Rust primitives in `insar-agent`:
//! 1. CRS, spatial extent, and vertical datum safety (`physics_guard`)
//! 2. Raster physics, NoData (`0.0 != NoData`), and InSAR/optical bounds
//!    (`geo_compute`, `physics_guard`)
//! 3. Handle-first artifact spilling, UTF-8 pagination, Stage-1 pruning, and
//!    4-protocol wire safety (`artifact_spill`, `compaction`, `outbound`, `run`)
//! 4. Zone-W checkpoint / rewind / fork DAG, sampled SHA-256 fingerprinting,
//!    and W3C PROV-O / STAC lineage export (`checkpoint`, `lineage_fingerprint`,
//!    `lineage_export`, `geo_compute`)
//! 5. Isolated Scout & blind Verifier subagent discipline (`subagent_verify`)

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use base64::Engine as _;
use insar_agent_model::transport::ModelRoute;
use insar_agent_model::{Message, Protocol};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::artifact_spill::{ArtifactSpillError, ArtifactSpiller, SpillOutcome, SpilloverPolicy};
use crate::checkpoint::{
    CaptureCheckpointRequest, CheckpointError, CheckpointStore, RewindMode, RewindRequest,
    SnapshotPolicy,
};
use crate::compaction::{prune_tool_outputs, PruneToolOutputsPolicy};
use crate::compute_target::EnvFingerprint;
use crate::geo_compute::{
    append_lineage_entry, postflight_geo_compute, postflight_geo_compute_with_options, sha256_hex,
    summarize_numeric_samples, validate_geo_compute_input, verify_lineage_chain,
    GeoComputeArtifact, GeoComputeError, GeoComputeHealthCheck, GeoComputeScriptInfo,
    GeoComputeStats, LineageEntry, LineageInput, LineageOutput,
};
use crate::lineage_export::{
    export_entries_to_bundle, export_workspace_lineage, write_export_bundle_to_dir,
    LineageExportError, LineageExportOptions, STAC_PROCESSING_EXTENSION_URI,
};
use crate::lineage_fingerprint::{
    fingerprint_artifact, fingerprint_artifact_cancellable, fingerprint_file_sampled_with_window,
    FingerprintStrategy, FULL_HASH_THRESHOLD_BYTES,
};
use crate::outbound;
use crate::physics_guard::{
    evaluate_postflight, evaluate_preflight, recommend_metric_crs, GuardrailSeverity,
    OpticalInputMeta, PassDirection, PhysicsPreflightContext, PostflightArtifactContext,
    SarSceneMeta, VerticalDatumKind,
};
use crate::run;
use crate::subagent_verify::{
    propagate_taint_to_parent, validate_concurrency, validate_spawn_depth, FindingSeverity,
    SubagentBudget, SubagentError, SubagentFinding, SubagentReport, SubagentRole, SubagentStatus,
    SubagentToolPolicy, SubagentTranscriptStore, SubagentUsage, SubagentWaveBatcher,
    ToolAuthorizationDecision, ToolDenialReason, VerificationVerdict, VerifierBrief,
    VerifierReadonlyComputeRequest, WaveHoldPolicy,
};

/// Canonical schema version stamped on every Pilot 20 scorecard.
pub const PILOT20_SCHEMA_VERSION: &str = "eostage.bench.pilot20.v1";
/// Total number of benchmark cases in the Pilot 20 suite.
pub const PILOT20_TOTAL_CASES: usize = 20;
/// Number of benchmark cases per scientific domain.
pub const PILOT20_CASES_PER_DOMAIN: usize = 4;

/// Five scientific verification domains covered by the Pilot 20 benchmark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchDomain {
    CrsExtentVerticalDatum,
    RasterPhysicsNodataBounds,
    ArtifactSpillAndPruning,
    CheckpointForkAndLineage,
    IsolatedSubagentDiscipline,
}

impl BenchDomain {
    /// Returns all five domains in canonical reporting order.
    pub const fn all() -> [Self; 5] {
        [
            Self::CrsExtentVerticalDatum,
            Self::RasterPhysicsNodataBounds,
            Self::ArtifactSpillAndPruning,
            Self::CheckpointForkAndLineage,
            Self::IsolatedSubagentDiscipline,
        ]
    }

    /// Stable machine-readable snake_case identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CrsExtentVerticalDatum => "crs_extent_vertical_datum",
            Self::RasterPhysicsNodataBounds => "raster_physics_nodata_bounds",
            Self::ArtifactSpillAndPruning => "artifact_spill_and_pruning",
            Self::CheckpointForkAndLineage => "checkpoint_fork_and_lineage",
            Self::IsolatedSubagentDiscipline => "isolated_subagent_discipline",
        }
    }

    /// Human-readable domain heading for reports and scorecards.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::CrsExtentVerticalDatum => "CRS, Spatial Extent & Vertical Datum Safety",
            Self::RasterPhysicsNodataBounds => {
                "Raster Physics, NoData (0.0 != NoData) & InSAR/Optical Bounds"
            }
            Self::ArtifactSpillAndPruning => {
                "Handle-First Artifact Spilling & Stage-1 Pruning Integrity"
            }
            Self::CheckpointForkAndLineage => {
                "Zone-W Checkpoint / Rewind / Fork DAG & Lineage Export"
            }
            Self::IsolatedSubagentDiscipline => {
                "Isolated Scout & Blind Verifier Subagent Discipline"
            }
        }
    }
}

/// Static descriptor for one Pilot 20 scientific verification case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchCase {
    pub case_id: String,
    pub domain: BenchDomain,
    pub title: String,
    pub description: String,
}

/// Deterministic execution outcome for one benchmark case.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchCaseResult {
    pub case_id: String,
    pub domain: BenchDomain,
    pub passed: bool,
    pub assertions_passed: usize,
    pub assertions_total: usize,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
}

/// Aggregated pass/assertion metrics for one scientific domain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DomainRollup {
    pub domain: BenchDomain,
    pub domain_name: String,
    pub passed_cases: usize,
    pub total_cases: usize,
    pub pass_rate: f64,
    pub assertions_passed: usize,
    pub assertions_total: usize,
}

/// Complete machine-readable scorecard produced by [`run_pilot20_suite`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PilotScorecard {
    pub schema_version: String,
    pub total_cases: usize,
    pub passed_cases: usize,
    pub pass_rate: f64,
    pub domains: Vec<DomainRollup>,
    pub cases: Vec<BenchCaseResult>,
}

impl PilotScorecard {
    /// Serializes the scorecard as deterministic pretty-printed JSON for CI
    /// and artifact archival.
    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }
}

struct CheckAccumulator {
    passed: usize,
    total: usize,
    failures: Vec<String>,
}

impl CheckAccumulator {
    fn new() -> Self {
        Self {
            passed: 0,
            total: 0,
            failures: Vec::new(),
        }
    }

    fn check(&mut self, condition: bool, label: impl Into<String>) {
        self.total += 1;
        if condition {
            self.passed += 1;
        } else {
            self.failures.push(label.into());
        }
    }

    fn finish(self, case_id: &str, domain: BenchDomain, elapsed_ms: u64) -> BenchCaseResult {
        let passed = self.total > 0 && self.passed == self.total;
        let diagnostic = if self.failures.is_empty() {
            None
        } else {
            Some(format!("failed assertions: {}", self.failures.join("; ")))
        };
        BenchCaseResult {
            case_id: case_id.to_owned(),
            domain,
            passed,
            assertions_passed: self.passed,
            assertions_total: self.total,
            elapsed_ms,
            diagnostic,
        }
    }
}

/// Returns the canonical catalog of 20 offline EO/InSAR/GIS verification cases
/// spanning 5 domains (4 cases per domain).
pub fn pilot20_catalog() -> Vec<BenchCase> {
    vec![
        // Domain 1: CRS, Spatial Extent & Vertical Datum Safety
        BenchCase {
            case_id: "D1-01".to_owned(),
            domain: BenchDomain::CrsExtentVerticalDatum,
            title: "EPSG:4326 Metric Buffer/Area Mismatch & UTM Routing".to_owned(),
            description: "Blocks metric buffer/area on degree-unit EPSG:4326, recommends local UTM EPSG:32650, and passes after reprojection.".to_owned(),
        },
        BenchCase {
            case_id: "D1-02".to_owned(),
            domain: BenchDomain::CrsExtentVerticalDatum,
            title: "Anti-Meridian BBox Crossing & Wide-Span/Polar CRS Routing".to_owned(),
            description: "Resolves antimeridian-crossing Fiji bbox to UTM 60S (EPSG:32760), wraps >180 deg longitudes, and routes wide-span/polar AOIs to EPSG:6933/3413/3031.".to_owned(),
        },
        BenchCase {
            case_id: "D1-03".to_owned(),
            domain: BenchDomain::CrsExtentVerticalDatum,
            title: "NISAR_DEM Ellipsoidal vs COP30 EGM2008 / SRTM EGM96 Vertical Datum".to_owned(),
            description: "Blocks unconverted geoid DEMs against SAR/GNSS ellipsoidal targets (PHY-VDATUM-001) and PROJ_NETWORK=ON (PHY-VDATUM-003), while accepting ellipsoidal NISAR_DEM and converted offline runs.".to_owned(),
        },
        BenchCase {
            case_id: "D1-04".to_owned(),
            domain: BenchDomain::CrsExtentVerticalDatum,
            title: "Missing CRS, Grid Mismatch, Discrete Resampling & Unweighted Lat/Lon Mean".to_owned(),
            description: "Enforces PHY-CRS-002 high-latitude weighting, PHY-CRS-003 missing CRS block, PHY-CRS-004 grid alignment, and PHY-CRS-005 discrete classification resampling.".to_owned(),
        },
        // Domain 2: Raster Physics, NoData (0.0 != NoData) & InSAR/Optical Bounds
        BenchCase {
            case_id: "D2-01".to_owned(),
            domain: BenchDomain::RasterPhysicsNodataBounds,
            title: "NDVI Out-of-Range [-1, 1] & Optical L2 Scale/Offset Calibration".to_owned(),
            description: "Blocks uncalibrated Sentinel-2 L2A PB>=04.00 inputs and out-of-range postflight NDVI values via PHY-OPT-001 while passing calibrated in-range NDVI.".to_owned(),
        },
        BenchCase {
            case_id: "D2-02".to_owned(),
            domain: BenchDomain::RasterPhysicsNodataBounds,
            title: "InSAR Coherence Bounds [0, 1], Stack Mixing & Phase Closure Guard".to_owned(),
            description: "Detects out-of-bounds coherence (>1.0), mixed pass/orbit/pol/dB SAR stacks (PHY-SAR-001..005), and low-coherence/phase-closure warnings while passing clean stacks.".to_owned(),
        },
        BenchCase {
            case_id: "D2-03".to_owned(),
            domain: BenchDomain::RasterPhysicsNodataBounds,
            title: "Degenerate Constant Array vs allow_constant_mask & Canonical Mask".to_owned(),
            description: "Blocks uniform continuous science rasters (PHY-OPT-003), allows canonical binary/QA masks and explicit allow_constant_mask opt-in, and still blocks ALL_NODATA + MISSING_CRS.".to_owned(),
        },
        BenchCase {
            case_id: "D2-04".to_owned(),
            domain: BenchDomain::RasterPhysicsNodataBounds,
            title: "Valid 0.0 Elevation Preserved (0.0 != NoData) vs Unmasked NoData".to_owned(),
            description: "Preserves 0.0 sea-level elevation as valid data distinct from -9999 NoData and NaN, while blocking unmasked NoData contamination via PHY-OPT-002.".to_owned(),
        },
        // Domain 3: Handle-First Artifact Spilling & Stage-1 Pruning Integrity
        BenchCase {
            case_id: "D3-01".to_owned(),
            domain: BenchDomain::ArtifactSpillAndPruning,
            title: "Large Output Spilling & Content-Addressed blob:sha256 Externalization".to_owned(),
            description: "Spills oversized text to local:// handles, externalizes inline base64 payloads to deduplicated blob:sha256: handles, and reads back exact bytes.".to_owned(),
        },
        BenchCase {
            case_id: "D3-02".to_owned(),
            domain: BenchDomain::ArtifactSpillAndPruning,
            title: "UTF-8 Multibyte Pagination Without Mid-Character Splitting".to_owned(),
            description: "Paginates CJK and 4-byte emoji payloads across tight byte windows via read_handle_range without corrupting UTF-8 scalar boundaries.".to_owned(),
        },
        BenchCase {
            case_id: "D3-03".to_owned(),
            domain: BenchDomain::ArtifactSpillAndPruning,
            title: "Stage-1 Zero-LLM Pruning Preserving Handles, Exempt Tools & Idempotency".to_owned(),
            description: "Sheds bulky historical tool payloads into canonical handles while protecting recent turns, exempt tools, and error receipts, with idempotent re-runs.".to_owned(),
        },
        BenchCase {
            case_id: "D3-04".to_owned(),
            domain: BenchDomain::ArtifactSpillAndPruning,
            title: "4-Protocol Outbound Wire Safety With Canonical Handles & Secret Redaction".to_owned(),
            description: "Verifies canonical artifact handles survive outbound::messages, ModelRoute::request, and run::safe_value across all 4 wire protocols while bare secrets and host paths are blocked.".to_owned(),
        },
        // Domain 4: Zone-W Checkpoint / Rewind / Fork DAG & Lineage Export
        BenchCase {
            case_id: "D4-01".to_owned(),
            domain: BenchDomain::CheckpointForkAndLineage,
            title: "Zone-W Checkpoint, Destructive Mutation & Byte-Exact Rewind Restore".to_owned(),
            description: "Captures Zone-W checkpoint, mutates and deletes tracked files, and rewinds with byte-exact restore while preserving untracked/unrelated files.".to_owned(),
        },
        BenchCase {
            case_id: "D4-02".to_owned(),
            domain: BenchDomain::CheckpointForkAndLineage,
            title: "Non-Destructive Branch Fork DAG Traversal".to_owned(),
            description: "Forks an alternative analysis branch from an earlier checkpoint and verifies ancestors, children, branch listing, and isolation of main-branch artifacts.".to_owned(),
        },
        BenchCase {
            case_id: "D4-03".to_owned(),
            domain: BenchDomain::CheckpointForkAndLineage,
            title: "Sampled SHA-256 Lineage Fingerprinting Determinism & Mutation Sensitivity".to_owned(),
            description: "Verifies deterministic full and sampled SHA-256 artifact fingerprints and confirms interior byte mutations alter the sampled digest.".to_owned(),
        },
        BenchCase {
            case_id: "D4-04".to_owned(),
            domain: BenchDomain::CheckpointForkAndLineage,
            title: "W3C PROV-O / STAC Processing Lineage Export & Self-Contained Bundle".to_owned(),
            description: "Appends hash-chained lineage records, exports W3C PROV-O JSON-LD + STAC Processing + reproduction scripts, and verifies on-disk self-contained bundle outputs.".to_owned(),
        },
        // Domain 5: Isolated Scout & Blind Verifier Subagent Discipline
        BenchCase {
            case_id: "D5-01".to_owned(),
            domain: BenchDomain::IsolatedSubagentDiscipline,
            title: "Scout Read-Only Allowlist, Step Budget & Depth/Concurrency Caps".to_owned(),
            description: "Enforces Scout read-only tool allowlist, final-step tool stripping, depth=1 nesting block, concurrency=4 cap, and parent permission subset intersection.".to_owned(),
        },
        BenchCase {
            case_id: "D5-02".to_owned(),
            domain: BenchDomain::IsolatedSubagentDiscipline,
            title: "Blind Verifier Context Isolation & Chain-of-Thought Stripping".to_owned(),
            description: "Rejects parent reasoning/conclusion fields and agent:// transcript handles in VerifierBrief, and verifies blind-audit preamble and dynamic fence safety.".to_owned(),
        },
        BenchCase {
            case_id: "D5-03".to_owned(),
            domain: BenchDomain::IsolatedSubagentDiscipline,
            title: "Ephemeral readonly_verify Compute Contract & Web-Taint Gate".to_owned(),
            description: "Allows strictly typed readonly_verify local geo_compute compatible with host GeoComputeInput, rejects inline script_content/writes/remote targets, and blocks headless compute when web-tainted.".to_owned(),
        },
        BenchCase {
            case_id: "D5-04".to_owned(),
            domain: BenchDomain::IsolatedSubagentDiscipline,
            title: "Contradictory Evidence Detection & Monotonic Taint Wave Merge".to_owned(),
            description: "Merges conflicting Verifier/Scout wave reports preserving Fail > Warn > Pass > NotApplicable precedence, Scout verdict masking, handle quarantine, and monotonic upward web taint.".to_owned(),
        },
    ]
}

static PILOT20_RUN_SEQ: AtomicU64 = AtomicU64::new(1);

struct RunDirGuard {
    path: PathBuf,
}

impl Drop for RunDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn allocate_run_dir(temp_root: &Path) -> Result<RunDirGuard, std::io::Error> {
    fs::create_dir_all(temp_root)?;
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = PILOT20_RUN_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = temp_root.join(format!("eostage-pilot20-run-{pid}-{seq}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(RunDirGuard { path: candidate }),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "failed to allocate unique benchmark run directory after 64 attempts",
    ))
}

/// Runs all 20 deterministic scientific benchmark cases inside a unique
/// per-run isolated subdirectory under `temp_root` (cleaned up on scope exit)
/// and returns a structured [`PilotScorecard`].
pub fn run_pilot20_suite(temp_root: &Path) -> PilotScorecard {
    let catalog = pilot20_catalog();
    let mut results = Vec::with_capacity(catalog.len());
    let run_guard = allocate_run_dir(temp_root);

    for case in &catalog {
        let start = Instant::now();
        let mut acc = CheckAccumulator::new();
        match &run_guard {
            Ok(guard) => {
                let case_dir = guard.path.join(&case.case_id);
                if let Err(err) = fs::create_dir(&case_dir) {
                    acc.check(false, format!("create case workspace failed: {err}"));
                } else {
                    run_case(&case.case_id, &case_dir, &mut acc);
                }
            }
            Err(err) => {
                acc.check(
                    false,
                    format!("allocate isolated run directory failed: {err}"),
                );
            }
        }
        let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
        results.push(acc.finish(&case.case_id, case.domain, elapsed_ms));
    }

    let mut domains = Vec::with_capacity(BenchDomain::all().len());
    for domain in BenchDomain::all() {
        let domain_cases: Vec<&BenchCaseResult> =
            results.iter().filter(|r| r.domain == domain).collect();
        let total_cases = domain_cases.len();
        let passed_cases = domain_cases.iter().filter(|r| r.passed).count();
        let assertions_passed: usize = domain_cases.iter().map(|r| r.assertions_passed).sum();
        let assertions_total: usize = domain_cases.iter().map(|r| r.assertions_total).sum();
        let pass_rate = if total_cases == 0 {
            0.0
        } else {
            passed_cases as f64 / total_cases as f64
        };
        domains.push(DomainRollup {
            domain,
            domain_name: domain.display_name().to_owned(),
            passed_cases,
            total_cases,
            pass_rate,
            assertions_passed,
            assertions_total,
        });
    }

    let total_cases = results.len();
    let passed_cases = results.iter().filter(|r| r.passed).count();
    let pass_rate = if total_cases == 0 {
        0.0
    } else {
        passed_cases as f64 / total_cases as f64
    };

    PilotScorecard {
        schema_version: PILOT20_SCHEMA_VERSION.to_owned(),
        total_cases,
        passed_cases,
        pass_rate,
        domains,
        cases: results,
    }
}

fn run_case(case_id: &str, case_dir: &Path, acc: &mut CheckAccumulator) {
    match case_id {
        "D1-01" => case_d1_01_epsg4326_metric_mismatch(acc),
        "D1-02" => case_d1_02_antimeridian_and_crs_routing(acc),
        "D1-03" => case_d1_03_vertical_datum_and_proj_network(acc),
        "D1-04" => case_d1_04_missing_crs_grid_and_discrete_resampling(acc),
        "D2-01" => case_d2_01_ndvi_bounds_and_optical_calibration(acc),
        "D2-02" => case_d2_02_insar_coherence_and_sar_guards(acc),
        "D2-03" => case_d2_03_constant_array_vs_mask_opt_in(acc),
        "D2-04" => case_d2_04_zero_valid_elevation_vs_nodata(acc),
        "D3-01" => case_d3_01_spill_and_blob_externalization(case_dir, acc),
        "D3-02" => case_d3_02_utf8_multibyte_pagination(case_dir, acc),
        "D3-03" => case_d3_03_stage1_pruning_integrity(case_dir, acc),
        "D3-04" => case_d3_04_four_protocol_wire_safety(acc),
        "D4-01" => case_d4_01_checkpoint_mutate_rewind(case_dir, acc),
        "D4-02" => case_d4_02_non_destructive_fork_dag(case_dir, acc),
        "D4-03" => case_d4_03_sampled_sha256_fingerprinting(case_dir, acc),
        "D4-04" => case_d4_04_prov_stac_lineage_export(case_dir, acc),
        "D5-01" => case_d5_01_scout_allowlist_budget_and_caps(acc),
        "D5-02" => case_d5_02_blind_verifier_context_isolation(acc),
        "D5-03" => case_d5_03_readonly_verify_and_taint_gate(acc),
        "D5-04" => case_d5_04_contradictory_evidence_and_wave_merge(acc),
        other => acc.check(false, format!("unknown benchmark case_id: {other}")),
    }
}

// ---------------------------------------------------------------------------
// Domain 1: CRS, Spatial Extent & Vertical Datum Safety
// ---------------------------------------------------------------------------

fn case_d1_01_epsg4326_metric_mismatch(acc: &mut CheckAccumulator) {
    let rec = recommend_metric_crs(114.3, 30.6, None);
    acc.check(
        rec.epsg == 32_650,
        "UTM recommendation should be EPSG:32650",
    );
    acc.check(rec.code == "EPSG:32650", "CRS code string should match");
    acc.check(rec.kind == "utm", "CRS kind should be utm");

    let bad_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/buffer_area.py".to_owned()),
        script_content: Some(
            "gdf = gpd.read_file('aoi.geojson')\nbuf = gdf.buffer(500)\narea = buf.area\n"
                .to_owned(),
        ),
        input_crs: Some("EPSG:4326".to_owned()),
        aoi_centroid_lon_lat: Some((114.3, 30.6)),
        ..Default::default()
    };
    let bad_rep = evaluate_preflight(&bad_ctx);
    acc.check(
        bad_rep.has_blocking(),
        "EPSG:4326 buffer/area should be blocked",
    );
    acc.check(
        bad_rep.rule_ids().iter().any(|r| r == "PHY-CRS-001"),
        "PHY-CRS-001 should fire on EPSG:4326 metric op",
    );

    let clean_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/buffer_area.py".to_owned()),
        script_content: Some(
            "gdf = gpd.read_file('aoi.geojson').to_crs(epsg=32650)\nbuf = gdf.buffer(500)\narea = buf.area\n"
                .to_owned(),
        ),
        input_crs: Some("EPSG:32650".to_owned()),
        aoi_centroid_lon_lat: Some((114.3, 30.6)),
        ..Default::default()
    };
    let clean_rep = evaluate_preflight(&clean_ctx);
    acc.check(
        clean_rep.passed && clean_rep.findings.is_empty(),
        "reprojected EPSG:32650 metric op should pass cleanly",
    );
}

fn case_d1_02_antimeridian_and_crs_routing(acc: &mut CheckAccumulator) {
    let fiji_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/fiji_area.py".to_owned()),
        script_content: Some("gdf = gdf.set_crs('EPSG:4326')\narea = gdf.area\n".to_owned()),
        aoi_bbox_wgs84: Some([179.2, -17.0, -179.4, -16.0]),
        ..Default::default()
    };
    let fiji_rep = evaluate_preflight(&fiji_ctx);
    acc.check(
        fiji_rep.has_blocking(),
        "antimeridian EPSG:4326 area should be blocked by PHY-CRS-001",
    );
    let recommended_epsg = fiji_rep
        .findings
        .iter()
        .find(|f| f.rule_id == "PHY-CRS-001")
        .and_then(|f| f.repair_hint.as_ref())
        .and_then(|h| h.parameters.get("recommended_epsg"))
        .and_then(Value::as_u64);
    acc.check(
        recommended_epsg == Some(32_760),
        "antimeridian Fiji bbox should recommend UTM 60S (EPSG:32760)",
    );

    acc.check(
        recommend_metric_crs(181.0, 10.0, None).epsg == 32_601,
        "wrapped longitude +181 deg should map to UTM 1N (EPSG:32601)",
    );
    acc.check(
        recommend_metric_crs(10.0, 45.0, Some(20.0)).epsg == 6_933,
        "wide-span (>12 deg) AOI should route to equal-area EPSG:6933",
    );
    acc.check(
        recommend_metric_crs(15.0, 86.0, None).epsg == 3_413,
        "high-Arctic latitude should route to EPSG:3413",
    );
    acc.check(
        recommend_metric_crs(15.0, -82.0, None).epsg == 3_031,
        "Antarctic latitude should route to EPSG:3031",
    );
}

fn case_d1_03_vertical_datum_and_proj_network(acc: &mut CheckAccumulator) {
    let cop30_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/topo_phase.py".to_owned()),
        script_content: Some("os.environ['PROJ_NETWORK'] = 'ON'\n".to_owned()),
        dem_vertical_datum: Some(VerticalDatumKind::Egm2008),
        target_is_sar_or_gnss_ellipsoidal: true,
        geoid_to_ellipsoid_applied: false,
        proj_network_enabled: Some(true),
        ..Default::default()
    };
    let cop30_rep = evaluate_preflight(&cop30_ctx);
    acc.check(
        cop30_rep.has_blocking(),
        "COP30 EGM2008 without conversion + PROJ_NETWORK=ON must block",
    );
    acc.check(
        cop30_rep.rule_ids().iter().any(|r| r == "PHY-VDATUM-001"),
        "PHY-VDATUM-001 must fire for unconverted EGM2008 DEM",
    );
    acc.check(
        cop30_rep.rule_ids().iter().any(|r| r == "PHY-VDATUM-003"),
        "PHY-VDATUM-003 must fire for PROJ_NETWORK=ON",
    );

    let srtm_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/topo_phase.py".to_owned()),
        dem_vertical_datum: Some(VerticalDatumKind::Egm96),
        target_is_sar_or_gnss_ellipsoidal: true,
        geoid_to_ellipsoid_applied: false,
        proj_network_enabled: Some(false),
        ..Default::default()
    };
    let srtm_rep = evaluate_preflight(&srtm_ctx);
    acc.check(
        srtm_rep.has_blocking() && srtm_rep.rule_ids().iter().any(|r| r == "PHY-VDATUM-001"),
        "SRTM EGM96 without conversion must fire PHY-VDATUM-001",
    );

    let nisar_dem_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/topo_phase.py".to_owned()),
        script_content: Some("os.environ['PROJ_NETWORK'] = 'OFF'\n".to_owned()),
        dem_vertical_datum: Some(VerticalDatumKind::Wgs84Ellipsoidal),
        target_is_sar_or_gnss_ellipsoidal: true,
        geoid_to_ellipsoid_applied: false,
        proj_network_enabled: Some(false),
        ..Default::default()
    };
    let nisar_rep = evaluate_preflight(&nisar_dem_ctx);
    acc.check(
        nisar_rep.passed && nisar_rep.findings.is_empty(),
        "NISAR_DEM WGS84 ellipsoidal height with PROJ_NETWORK=OFF must pass cleanly",
    );

    let converted_geoid_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/topo_phase.py".to_owned()),
        script_content: Some("os.environ['PROJ_NETWORK'] = 'OFF'\n".to_owned()),
        dem_vertical_datum: Some(VerticalDatumKind::Egm2008),
        target_is_sar_or_gnss_ellipsoidal: true,
        geoid_to_ellipsoid_applied: true,
        proj_network_enabled: Some(false),
        ..Default::default()
    };
    let converted_rep = evaluate_preflight(&converted_geoid_ctx);
    acc.check(
        converted_rep.passed && converted_rep.findings.is_empty(),
        "converted offline EGM2008 geoid DEM with PROJ_NETWORK=OFF must pass cleanly",
    );

    let cross_dem_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/dem_diff.tif".to_owned(),
        health_check: summarize_numeric_samples(
            &[-1.5, 0.2, 2.4, 3.1],
            Some(-9999.0),
            Some("EPSG:32650".to_owned()),
            vec![1, 2, 2],
            Some("float32".to_owned()),
        ),
        vertical_datum: None,
        is_cross_source_dem_diff: true,
        is_constant_mask_expected: false,
        physical_quantity: None,
        sar_mean_coherence: None,
        sar_phase_closure_median_rad: None,
        sar_phase_closure_valid_pixels: None,
    }]);
    acc.check(
        cross_dem_post.passed
            && cross_dem_post.has_warnings()
            && cross_dem_post
                .rule_ids()
                .iter()
                .any(|r| r == "PHY-VDATUM-002"),
        "cross-source DEM diff missing vertical datum must warn with PHY-VDATUM-002",
    );
}

fn case_d1_04_missing_crs_grid_and_discrete_resampling(acc: &mut CheckAccumulator) {
    let pre_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/grid_lc.py".to_owned()),
        script_content: Some(
            "out = ds.read(1, resampling=Resampling.bilinear)\navg = ds.mean(dim=['lat', 'lon'])\n"
                .to_owned(),
        ),
        aoi_centroid_lon_lat: Some((10.0, 55.0)),
        aoi_bbox_wgs84: Some([8.0, 53.0, 12.0, 56.0]),
        is_discrete_classification: true,
        multi_raster_grid_mismatch: true,
        ..Default::default()
    };
    let pre_rep = evaluate_preflight(&pre_ctx);
    let pre_ids = pre_rep.rule_ids();
    acc.check(
        pre_rep.has_blocking(),
        "grid mismatch and discrete bilinear resampling must block",
    );
    acc.check(
        pre_ids.iter().any(|r| r == "PHY-CRS-002"),
        "unweighted high-latitude mean must fire PHY-CRS-002",
    );
    acc.check(
        pre_ids.iter().any(|r| r == "PHY-CRS-004"),
        "multi-raster grid mismatch must fire PHY-CRS-004",
    );
    acc.check(
        pre_ids.iter().any(|r| r == "PHY-CRS-005"),
        "discrete classification bilinear resampling must fire PHY-CRS-005",
    );

    let missing_crs_hc = summarize_numeric_samples(
        &[10.0, 20.0, 30.0, 40.0],
        Some(-9999.0),
        None,
        vec![1, 2, 2],
        Some("float32".to_owned()),
    );
    let post_rep = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/no_crs.tif".to_owned(),
        health_check: missing_crs_hc,
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: None,
        sar_mean_coherence: None,
        sar_phase_closure_median_rad: None,
        sar_phase_closure_valid_pixels: None,
    }]);
    acc.check(
        post_rep.has_blocking() && post_rep.rule_ids().iter().any(|r| r == "PHY-CRS-003"),
        "artifact missing CRS must be blocked by PHY-CRS-003",
    );

    let clean_weighted_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/grid_weighted.py".to_owned()),
        script_content: Some(
            "weights = np.cos(np.deg2rad(ds['lat']))\navg = ds.weighted(weights).mean(dim=['lat', 'lon'])\n"
                .to_owned(),
        ),
        aoi_centroid_lon_lat: Some((10.0, 55.0)),
        aoi_bbox_wgs84: Some([8.0, 53.0, 12.0, 56.0]),
        is_discrete_classification: false,
        multi_raster_grid_mismatch: false,
        ..Default::default()
    };
    let clean_weighted_rep = evaluate_preflight(&clean_weighted_ctx);
    acc.check(
        clean_weighted_rep.passed && clean_weighted_rep.findings.is_empty(),
        "cos(lat)-weighted spatial mean on grid-aligned rasters must pass cleanly",
    );

    let clean_discrete_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/grid_lc_nearest.py".to_owned()),
        script_content: Some("out = ds.read(1, resampling=Resampling.nearest)\n".to_owned()),
        is_discrete_classification: true,
        multi_raster_grid_mismatch: false,
        ..Default::default()
    };
    let clean_discrete_rep = evaluate_preflight(&clean_discrete_ctx);
    acc.check(
        clean_discrete_rep.passed && clean_discrete_rep.findings.is_empty(),
        "Resampling.nearest on discrete classification raster must pass cleanly",
    );

    let clean_crs_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/with_crs.tif".to_owned(),
        health_check: summarize_numeric_samples(
            &[10.0, 20.0, 30.0, 40.0],
            Some(-9999.0),
            Some("EPSG:32650".to_owned()),
            vec![1, 2, 2],
            Some("float32".to_owned()),
        ),
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: None,
        sar_mean_coherence: None,
        sar_phase_closure_median_rad: None,
        sar_phase_closure_valid_pixels: None,
    }]);
    acc.check(
        clean_crs_post.passed && clean_crs_post.findings.is_empty(),
        "CRS-bearing output artifact must pass postflight cleanly",
    );
}

// ---------------------------------------------------------------------------
// Domain 2: Raster Physics, NoData (0.0 != NoData) & InSAR/Optical Bounds
// ---------------------------------------------------------------------------

fn case_d2_01_ndvi_bounds_and_optical_calibration(acc: &mut CheckAccumulator) {
    let uncal_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/s2_ndvi.py".to_owned()),
        optical_inputs: vec![OpticalInputMeta {
            sensor: "sentinel-2-l2a".to_owned(),
            baseline: Some("05.09".to_owned()),
            scale_factor_applied: false,
            add_offset_applied: false,
            nodata: Some(0.0),
            nodata_masked: true,
            physical_quantity: Some("reflectance".to_owned()),
        }],
        ..Default::default()
    };
    let uncal_rep = evaluate_preflight(&uncal_ctx);
    acc.check(
        uncal_rep.has_blocking() && uncal_rep.rule_ids().iter().any(|r| r == "PHY-OPT-001"),
        "uncalibrated S2 L2A PB>=04.00 must be blocked by PHY-OPT-001",
    );

    let cal_ctx = PhysicsPreflightContext {
        script_rel_path: Some("scripts/s2_ndvi.py".to_owned()),
        optical_inputs: vec![OpticalInputMeta {
            sensor: "sentinel-2-l2a".to_owned(),
            baseline: Some("05.09".to_owned()),
            scale_factor_applied: true,
            add_offset_applied: true,
            nodata: Some(0.0),
            nodata_masked: true,
            physical_quantity: Some("reflectance".to_owned()),
        }],
        ..Default::default()
    };
    let cal_rep = evaluate_preflight(&cal_ctx);
    acc.check(
        cal_rep.passed && cal_rep.findings.is_empty(),
        "calibrated S2 L2A PB>=04.00 preflight must pass cleanly",
    );

    let bad_ndvi_hi_hc = summarize_numeric_samples(
        &[0.15, 0.65, 1.42, 0.80],
        Some(-9999.0),
        Some("EPSG:32650".to_owned()),
        vec![1, 2, 2],
        Some("float32".to_owned()),
    );
    let bad_ndvi_hi_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/ndvi_bad_hi.tif".to_owned(),
        health_check: bad_ndvi_hi_hc,
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: Some("ndvi".to_owned()),
        sar_mean_coherence: None,
        sar_phase_closure_median_rad: None,
        sar_phase_closure_valid_pixels: None,
    }]);
    acc.check(
        bad_ndvi_hi_post.has_blocking()
            && bad_ndvi_hi_post
                .rule_ids()
                .iter()
                .any(|r| r == "PHY-OPT-001"),
        "NDVI exceeding +1.0 upper bound must be blocked by PHY-OPT-001",
    );

    let bad_ndvi_lo_hc = summarize_numeric_samples(
        &[-1.35, 0.12, 0.45, 0.60],
        Some(-9999.0),
        Some("EPSG:32650".to_owned()),
        vec![1, 2, 2],
        Some("float32".to_owned()),
    );
    let bad_ndvi_lo_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/ndvi_bad_lo.tif".to_owned(),
        health_check: bad_ndvi_lo_hc,
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: Some("ndvi".to_owned()),
        sar_mean_coherence: None,
        sar_phase_closure_median_rad: None,
        sar_phase_closure_valid_pixels: None,
    }]);
    acc.check(
        bad_ndvi_lo_post.has_blocking()
            && bad_ndvi_lo_post
                .rule_ids()
                .iter()
                .any(|r| r == "PHY-OPT-001"),
        "NDVI below -1.0 lower bound must be blocked by PHY-OPT-001",
    );

    let good_ndvi_hc = summarize_numeric_samples(
        &[-0.25, 0.12, 0.68, 0.89],
        Some(-9999.0),
        Some("EPSG:32650".to_owned()),
        vec![1, 2, 2],
        Some("float32".to_owned()),
    );
    let good_ndvi_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/ndvi_ok.tif".to_owned(),
        health_check: good_ndvi_hc,
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: Some("ndvi".to_owned()),
        sar_mean_coherence: None,
        sar_phase_closure_median_rad: None,
        sar_phase_closure_valid_pixels: None,
    }]);
    acc.check(
        good_ndvi_post.passed && good_ndvi_post.findings.is_empty(),
        "valid calibrated NDVI within [-1, 1] must pass cleanly",
    );
}

fn case_d2_02_insar_coherence_and_sar_guards(acc: &mut CheckAccumulator) {
    for (label, bad_samples, bad_scalar) in [
        ("coherence > 1.0", [0.12, 0.58, 1.25, 0.74], 1.25),
        ("coherence < 0.0", [-0.15, 0.32, 0.64, 0.81], -0.15),
    ] {
        let pre_bad = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/insar_coh.py".to_owned()),
            sar_scenes: vec![SarSceneMeta {
                scene_id: "S1A_COH_BAD".to_owned(),
                mean_coherence: Some(bad_scalar),
                ..Default::default()
            }],
            ..Default::default()
        });
        acc.check(
            !pre_bad.passed
                && pre_bad
                    .findings
                    .iter()
                    .any(|f| f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Block),
            format!("preflight must block {label} via PHY-SAR-005"),
        );

        let post_bad = evaluate_postflight(&[PostflightArtifactContext {
            rel_path: "scratch/outputs/coherence_bad.tif".to_owned(),
            health_check: summarize_numeric_samples(
                &bad_samples,
                Some(-9999.0),
                Some("EPSG:32650".to_owned()),
                vec![1, 2, 2],
                Some("float32".to_owned()),
            ),
            vertical_datum: None,
            is_cross_source_dem_diff: false,
            is_constant_mask_expected: false,
            physical_quantity: Some("insar_coherence".to_owned()),
            sar_mean_coherence: Some(bad_scalar),
            sar_phase_closure_median_rad: None,
            sar_phase_closure_valid_pixels: None,
        }]);
        acc.check(
            !post_bad.passed
                && post_bad
                    .findings
                    .iter()
                    .any(|f| f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Block),
            format!("postflight must block {label} via PHY-SAR-005"),
        );
    }

    let bad_sar_pre = evaluate_preflight(&PhysicsPreflightContext {
        script_rel_path: Some("scripts/insar_stack.py".to_owned()),
        script_content: Some("avg = sigma0_db.mean()\n".to_owned()),
        sar_interferometric_or_los_stack: true,
        sar_scenes: vec![
            SarSceneMeta {
                scene_id: "S1A_001".to_owned(),
                pass_direction: Some(PassDirection::Ascending),
                relative_orbit: Some(113),
                polarization: Some("VV".to_owned()),
                burst_start_delta_ms: Some(6.0),
                perp_baseline_m: Some(275.0),
                mean_coherence: Some(0.14),
                phase_closure_median_rad: Some(0.75),
                phase_closure_valid_pixels: Some(400),
            },
            SarSceneMeta {
                scene_id: "S1A_002".to_owned(),
                pass_direction: Some(PassDirection::Descending),
                relative_orbit: Some(40),
                polarization: Some("VH".to_owned()),
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    let ids = bad_sar_pre.rule_ids();
    acc.check(
        bad_sar_pre.has_blocking()
            && ids.iter().any(|r| r == "PHY-SAR-001")
            && ids.iter().any(|r| r == "PHY-SAR-002")
            && ids.iter().any(|r| r == "PHY-SAR-003")
            && ids.iter().any(|r| r == "PHY-SAR-004")
            && ids.iter().any(|r| r == "PHY-SAR-005"),
        "mixed SAR stack must trigger PHY-SAR-001 through PHY-SAR-005",
    );

    let clean_sar_pre = evaluate_preflight(&PhysicsPreflightContext {
        script_rel_path: Some("scripts/insar_stack_clean.py".to_owned()),
        script_content: Some(
            "lin = np.power(10.0, sigma0_db / 10.0)\navg_db = 10.0 * np.log10(np.nanmean(lin))\n"
                .to_owned(),
        ),
        sar_interferometric_or_los_stack: true,
        sar_scenes: vec![
            SarSceneMeta {
                scene_id: "S1A_001".to_owned(),
                pass_direction: Some(PassDirection::Ascending),
                relative_orbit: Some(113),
                polarization: Some("VV".to_owned()),
                burst_start_delta_ms: Some(1.0),
                perp_baseline_m: Some(90.0),
                mean_coherence: Some(0.68),
                phase_closure_median_rad: Some(0.08),
                phase_closure_valid_pixels: Some(500),
            },
            SarSceneMeta {
                scene_id: "S1A_002".to_owned(),
                pass_direction: Some(PassDirection::Ascending),
                relative_orbit: Some(113),
                polarization: Some("VV".to_owned()),
                burst_start_delta_ms: Some(0.8),
                perp_baseline_m: Some(110.0),
                mean_coherence: Some(0.72),
                phase_closure_median_rad: Some(0.05),
                phase_closure_valid_pixels: Some(500),
            },
        ],
        ..Default::default()
    });
    acc.check(
        clean_sar_pre.passed && clean_sar_pre.findings.is_empty(),
        "clean co-orbit/co-pol/same-pass SAR stack with linear-power averaging must pass preflight",
    );

    let low_coh_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/coherence.tif".to_owned(),
        health_check: summarize_numeric_samples(
            &[0.08, 0.11, 0.15, 0.18],
            Some(-9999.0),
            Some("EPSG:32650".to_owned()),
            vec![1, 2, 2],
            Some("float32".to_owned()),
        ),
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: Some("coherence".to_owned()),
        sar_mean_coherence: Some(0.13),
        sar_phase_closure_median_rad: Some(0.68),
        sar_phase_closure_valid_pixels: Some(500),
    }]);
    acc.check(
        low_coh_post.passed
            && low_coh_post.has_warnings()
            && low_coh_post
                .rule_ids()
                .iter()
                .any(|r| r == "PHY-SAR-005"),
        "low postflight coherence and elevated phase closure must warn with PHY-SAR-005 without blocking",
    );

    let clean_coh_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/coherence_ok.tif".to_owned(),
        health_check: summarize_numeric_samples(
            &[0.42, 0.61, 0.78, 0.89],
            Some(-9999.0),
            Some("EPSG:32650".to_owned()),
            vec![1, 2, 2],
            Some("float32".to_owned()),
        ),
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: Some("insar_coherence".to_owned()),
        sar_mean_coherence: Some(0.67),
        sar_phase_closure_median_rad: Some(0.06),
        sar_phase_closure_valid_pixels: Some(500),
    }]);
    acc.check(
        clean_coh_post.passed && clean_coh_post.findings.is_empty(),
        "healthy InSAR coherence and low phase closure must pass cleanly",
    );
}

fn case_d2_03_constant_array_vs_mask_opt_in(acc: &mut CheckAccumulator) {
    let make_const_artifact = |rel_path: &str, val: f64, dtype: &str| GeoComputeArtifact {
        rel_path: rel_path.to_owned(),
        uri: format!("local://{rel_path}"),
        kind: "geotiff".to_owned(),
        size_bytes: 256,
        sha256: "a".repeat(64),
        fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
        health_check: Some(summarize_numeric_samples(
            &[val, val, val, val],
            Some(255.0),
            Some("EPSG:32650".to_owned()),
            vec![1, 2, 2],
            Some(dtype.to_owned()),
        )),
        quicklook: None,
    };

    let constant_ndvi = make_const_artifact("scratch/outputs/ndvi.tif", 0.42, "float32");
    let ndvi_rep = postflight_geo_compute(std::slice::from_ref(&constant_ndvi));
    acc.check(
        ndvi_rep.has_blocking() && ndvi_rep.rule_ids().iter().any(|r| r == "PHY-OPT-003"),
        "constant continuous science raster must be blocked by PHY-OPT-003",
    );

    let cloud_mask = make_const_artifact("scratch/outputs/cloud_mask.tif", 0.0, "uint8");
    let mask_rep = postflight_geo_compute(std::slice::from_ref(&cloud_mask));
    acc.check(
        mask_rep.passed && mask_rep.findings.is_empty(),
        "canonical cloud_mask.tif uniform raster must pass postflight",
    );

    let custom_mask = make_const_artifact("scratch/outputs/region_id.tif", 1.0, "uint8");
    let custom_default = postflight_geo_compute(std::slice::from_ref(&custom_mask));
    let custom_opt_in =
        postflight_geo_compute_with_options(std::slice::from_ref(&custom_mask), true);
    acc.check(
        custom_default.has_blocking(),
        "non-canonical constant raster must block when allow_constant_mask=false",
    );
    acc.check(
        custom_opt_in.passed && custom_opt_in.findings.is_empty(),
        "non-canonical constant raster must pass when allow_constant_mask=true",
    );

    let all_nodata_mask = GeoComputeArtifact {
        rel_path: "scratch/outputs/cloud_mask.tif".to_owned(),
        uri: "local://scratch/outputs/cloud_mask.tif".to_owned(),
        kind: "geotiff".to_owned(),
        size_bytes: 128,
        sha256: "b".repeat(64),
        fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
        health_check: Some(summarize_numeric_samples(
            &[255.0, 255.0],
            Some(255.0),
            None,
            vec![1, 1, 2],
            Some("uint8".to_owned()),
        )),
        quicklook: None,
    };
    let nodata_rep = postflight_geo_compute_with_options(&[all_nodata_mask], true);
    acc.check(
        nodata_rep.has_blocking()
            && nodata_rep.rule_ids().iter().any(|r| r == "PHY-CRS-003")
            && nodata_rep.rule_ids().iter().any(|r| r == "PHY-OPT-003"),
        "ALL_NODATA + MISSING_CRS must stay blocked even with allow_constant_mask=true",
    );
}

fn case_d2_04_zero_valid_elevation_vs_nodata(acc: &mut CheckAccumulator) {
    let coastal = summarize_numeric_samples(
        &[-9999.0, 0.0, 0.0, 12.5, f64::NAN],
        Some(-9999.0),
        Some("EPSG:32650".to_owned()),
        vec![1, 1, 5],
        Some("float32".to_owned()),
    );
    acc.check(
        (coastal.valid_fraction - 0.6).abs() < 1e-12,
        "valid_fraction should treat 0.0 as valid (3/5 = 0.6)",
    );
    acc.check(
        (coastal.nan_fraction - 0.2).abs() < 1e-12,
        "nan_fraction should equal 1/5 = 0.2",
    );
    acc.check(
        coastal
            .stats
            .as_ref()
            .is_some_and(|s| s.min == Some(0.0) && s.max == Some(12.5)),
        "min should be 0.0 and max should be 12.5 excluding -9999 NoData",
    );
    acc.check(
        !coastal.warnings.iter().any(|w| w == "ALL_NODATA"),
        "0.0 elevation samples must never trigger ALL_NODATA",
    );

    let sea_level_only = summarize_numeric_samples(
        &[0.0, 0.0, 0.0, 0.0],
        Some(-9999.0),
        Some("EPSG:32650".to_owned()),
        vec![1, 2, 2],
        Some("float32".to_owned()),
    );
    acc.check(
        (sea_level_only.valid_fraction - 1.0).abs() < 1e-12
            && sea_level_only.stats.as_ref().and_then(|s| s.p50) == Some(0.0),
        "all-zero sea-level raster with -9999 NoData must have valid_fraction=1.0 and p50=0.0",
    );

    let unmasked_post = evaluate_postflight(&[PostflightArtifactContext {
        rel_path: "scratch/outputs/dem_contaminated.tif".to_owned(),
        health_check: GeoComputeHealthCheck {
            crs: Some("EPSG:32650".to_owned()),
            shape: vec![1, 4, 4],
            dtype: Some("float32".to_owned()),
            nodata: Some(-9999.0),
            valid_fraction: 0.9,
            nan_fraction: 0.0,
            stats: Some(GeoComputeStats {
                min: Some(-9999.0),
                p2: Some(-9999.0),
                p50: Some(15.0),
                p98: Some(80.0),
                max: Some(95.0),
            }),
            warnings: vec![],
        },
        vertical_datum: None,
        is_cross_source_dem_diff: false,
        is_constant_mask_expected: false,
        physical_quantity: None,
        sar_mean_coherence: None,
        sar_phase_closure_median_rad: None,
        sar_phase_closure_valid_pixels: None,
    }]);
    acc.check(
        unmasked_post.has_blocking() && unmasked_post.rule_ids().iter().any(|r| r == "PHY-OPT-002"),
        "unmasked NoData contaminating stats must be blocked by PHY-OPT-002",
    );
}

// ---------------------------------------------------------------------------
// Domain 3: Handle-First Artifact Spilling & Stage-1 Pruning Integrity
// ---------------------------------------------------------------------------

fn case_d3_01_spill_and_blob_externalization(case_dir: &Path, acc: &mut CheckAccumulator) {
    let spiller = ArtifactSpiller::with_default_policy(case_dir.to_path_buf());
    // 27 bytes * 1,500 = 40,500 bytes (> DEFAULT_INLINE_MAX_BYTES = 32,768).
    let big_text = "insar_coherence_row=0.8421\n".repeat(1_500);
    match spiller.spill_text_if_needed("bench-run-01", 1, &big_text) {
        Ok(SpillOutcome::Spilled {
            handle,
            compact_reference,
        }) => {
            let uri = handle.uri();
            acc.check(
                uri == "local://bench-run-01/1.log",
                "spilled text should produce canonical local:// handle",
            );
            acc.check(
                compact_reference.contains(&uri),
                "compact reference should cite canonical handle URI",
            );
            match spiller.read_handle_range(&uri, 0, 128) {
                Ok(chunk) => {
                    acc.check(
                        chunk
                            .text
                            .as_deref()
                            .is_some_and(|t| t.starts_with("insar_coherence_row=0.8421\n"))
                            && !chunk.eof,
                        "bounded read_handle_range should return leading bytes before EOF",
                    );
                }
                Err(err) => acc.check(false, format!("read_handle_range failed: {err}")),
            }
        }
        Ok(SpillOutcome::Inline(_)) => {
            acc.check(
                false,
                "oversized tool output should spill rather than inline",
            );
        }
        Err(err) => acc.check(false, format!("spill_text_if_needed failed: {err}")),
    }

    let mut raw_bytes = vec![0x89u8, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    raw_bytes.resize(900, 0xAB);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&raw_bytes);
    let mut payload = json!({
        "thumbnail": format!("data:image/png;base64,{b64}"),
        "duplicate": format!("data:image/png;base64,{b64}")
    });
    match spiller.externalize_base64_in_json(&mut payload) {
        Ok(handles) => {
            let expected_uri = format!("blob:sha256:{}", sha256_hex(&raw_bytes));
            acc.check(
                handles.len() == 2,
                "both inline base64 fields should be externalized",
            );
            acc.check(
                payload["thumbnail"] == json!(expected_uri)
                    && payload["duplicate"] == json!(expected_uri),
                "deduplicated blob:sha256 handles should replace both inline payloads",
            );
            match spiller.read_handle_range(&expected_uri, 0, 2_048) {
                Ok(chunk) => acc.check(
                    chunk.bytes == raw_bytes && chunk.eof,
                    "blob:sha256 read-back must be byte-exact",
                ),
                Err(err) => acc.check(false, format!("blob read-back failed: {err}")),
            }
        }
        Err(err) => acc.check(false, format!("externalize_base64_in_json failed: {err}")),
    }

    acc.check(
        matches!(
            spiller.spill_text_if_needed("bench-run-01", 2, "short-inline-ok"),
            Ok(SpillOutcome::Inline(ref s)) if s == "short-inline-ok"
        ),
        "sub-threshold output must remain SpillOutcome::Inline",
    );
    acc.check(
        matches!(
            spiller.spill_text_if_needed("../escape", 1, &big_text),
            Err(ArtifactSpillError::InvalidRunId(_))
        ),
        "path-traversal run_id must be rejected with InvalidRunId",
    );
    acc.check(
        matches!(
            spiller.read_handle_range("local://../escape/1.log", 0, 64),
            Err(ArtifactSpillError::InvalidHandleUri(_))
        ),
        "path-traversal local:// handle URI must be rejected with InvalidHandleUri",
    );
    let tight_spiller = ArtifactSpiller::new(
        case_dir.to_path_buf(),
        SpilloverPolicy {
            max_blob_bytes: 64,
            ..SpilloverPolicy::default()
        },
    );
    acc.check(
        matches!(
            tight_spiller.spill_blob_bytes("image/png", &[0xAB; 128]),
            Err(ArtifactSpillError::BlobTooLarge {
                size: 128,
                limit: 64
            })
        ),
        "oversized blob must be rejected with BlobTooLarge",
    );
    let spoof_b64 = base64::engine::general_purpose::STANDARD.encode(vec![b'X'; 1_200]);
    let spoof_orig = format!("data:image/png;base64,{spoof_b64}");
    let mut spoof_payload = json!({ "spoof": &spoof_orig });
    acc.check(
        matches!(spiller.externalize_base64_in_json(&mut spoof_payload), Ok(ref h) if h.is_empty())
            && spoof_payload["spoof"] == json!(&spoof_orig),
        "spoofed non-image base64 payload must be skipped without externalization",
    );
}

fn case_d3_02_utf8_multibyte_pagination(case_dir: &Path, acc: &mut CheckAccumulator) {
    let spiller = ArtifactSpiller::with_default_policy(case_dir.to_path_buf());
    let utf8_text = "遥感干涉测量🛰️地形形变📊".repeat(1_000);
    match spiller.spill_text_if_needed("bench-utf8", 1, &utf8_text) {
        Ok(SpillOutcome::Spilled { handle, .. }) => {
            let uri = handle.uri();
            let mut offset = 0u64;
            let mut reassembled = String::new();
            let mut pages = 0usize;
            let mut cursor_ok = true;
            loop {
                pages += 1;
                if pages > 2_000 {
                    cursor_ok = false;
                    break;
                }
                match spiller.read_handle_range(&uri, offset, 53) {
                    Ok(chunk) => {
                        if chunk.next_offset_bytes <= offset && !chunk.eof {
                            cursor_ok = false;
                            break;
                        }
                        if let Some(ref text) = chunk.text {
                            reassembled.push_str(text);
                        } else {
                            cursor_ok = false;
                            break;
                        }
                        offset = chunk.next_offset_bytes;
                        if chunk.eof {
                            break;
                        }
                    }
                    Err(err) => {
                        acc.check(false, format!("UTF-8 page read failed: {err}"));
                        cursor_ok = false;
                        break;
                    }
                }
            }
            acc.check(cursor_ok, "UTF-8 pagination cursor must strictly advance");
            acc.check(
                reassembled == utf8_text,
                "reassembled UTF-8 CJK+emoji text must match original losslessly",
            );
            acc.check(
                pages > 10,
                "53-byte page window must exercise multiple multibyte boundary splits",
            );
        }
        Ok(SpillOutcome::Inline(_)) => acc.check(false, "UTF-8 payload should spill"),
        Err(err) => acc.check(false, format!("UTF-8 spill failed: {err}")),
    }

    acc.check(
        matches!(
            spiller.read_handle_range("local://../escape/1.log", 0, 32),
            Err(ArtifactSpillError::InvalidHandleUri(_))
        ),
        "traversal handle URI must fail with InvalidHandleUri",
    );
    acc.check(
        matches!(
            spiller.read_handle_range("stac://S1A_IW_SLC_001", 0, 32),
            Err(ArtifactSpillError::UnsupportedHandleScheme(_))
        ),
        "unsupported handle scheme must fail with UnsupportedHandleScheme",
    );
    acc.check(
        matches!(
            spiller.read_handle_range("local://missing-run/99.log", 0, 32),
            Err(ArtifactSpillError::NotFound(_))
        ),
        "missing handle artifact must fail with NotFound",
    );
    match spiller.spill_blob_bytes("application/octet-stream", &[0xFF, 0xFE, 0x00, 0x80]) {
        Ok(bin_handle) => match spiller.read_handle_range(&bin_handle.uri(), 0, 64) {
            Ok(chunk) => acc.check(
                chunk.text.is_none() && chunk.bytes == [0xFF, 0xFE, 0x00, 0x80],
                "non-UTF-8 binary blob must preserve raw bytes with text=None",
            ),
            Err(err) => acc.check(false, format!("binary blob read failed: {err}")),
        },
        Err(err) => acc.check(false, format!("binary blob spill failed: {err}")),
    }
    let transcript_store = SubagentTranscriptStore::new(case_dir.to_path_buf());
    acc.check(
        matches!(
            transcript_store.read_range_bounded("sub_d3_02", 0, 3),
            Err(SubagentError::InvalidReadLimit {
                max_bytes: 3,
                min_bytes: 4
            })
        ),
        "SubagentTranscriptStore::read_range_bounded must reject max_bytes < 4 with InvalidReadLimit",
    );
}

fn case_d3_03_stage1_pruning_integrity(case_dir: &Path, acc: &mut CheckAccumulator) {
    let spiller = ArtifactSpiller::with_default_policy(case_dir.to_path_buf());
    let large_payload = "band_stat_value=0.712345\n".repeat(400);
    let mut msgs = vec![
        Message {
            role: "user".to_owned(),
            content: "Run multi-scene verification.".to_owned(),
        },
        Message {
            role: "tool".to_owned(),
            content: json!({
                "id": "call-old-1",
                "name": "catalog_discover",
                "result": { "ok": true, "rows": large_payload }
            })
            .to_string(),
        },
        Message {
            role: "tool".to_owned(),
            content: json!({
                "id": "call-exempt",
                "name": "workspace_plan",
                "result": { "ok": true, "plan": large_payload }
            })
            .to_string(),
        },
        Message {
            role: "tool".to_owned(),
            content: json!({
                "id": "call-error",
                "name": "geo_compute",
                "result": { "ok": false, "error": large_payload }
            })
            .to_string(),
        },
        Message {
            role: "tool".to_owned(),
            content: json!({
                "id": "call-recent",
                "name": "geo_inspect",
                "result": {
                    "ok": true,
                    "recent": format!("keep_recent_tail_verbatim {}", "r".repeat(600))
                }
            })
            .to_string(),
        },
    ];

    let policy = PruneToolOutputsPolicy {
        protect_recent_tokens: 120,
        min_prune_savings_tokens: 50,
        min_tool_output_chars_to_prune: 512,
        exempt_tool_names: vec!["workspace_plan".to_owned()],
    };

    let rep1 = prune_tool_outputs(&mut msgs, Some(&spiller), "prune-run-01", &policy);
    acc.check(
        rep1.applied && rep1.pruned_count == 1,
        "exactly one old non-exempt successful tool output should be pruned",
    );
    acc.check(
        rep1.exempt_count >= 1,
        "exempt workspace_plan tool output must be counted and preserved",
    );
    let spilled_uri = rep1
        .spilled_handles
        .first()
        .map(|h| h.uri())
        .unwrap_or_default();
    acc.check(
        rep1.spilled_handles.len() == 1 && spilled_uri.starts_with("local://prune-run-01/"),
        "pruned output must record its canonical local:// spill handle",
    );
    acc.check(
        msgs[1].content.contains(&spilled_uri)
            && msgs[2].content.contains("band_stat_value=0.712345")
            && msgs[3].content.contains("band_stat_value=0.712345")
            && msgs[4].content.contains("keep_recent_tail_verbatim"),
        "pruned message keeps handle while exempt, error, and recent outputs stay intact",
    );

    let snapshot_after_first: Vec<(String, String)> = msgs
        .iter()
        .map(|m| (m.role.clone(), m.content.clone()))
        .collect();
    let rep2 = prune_tool_outputs(&mut msgs, Some(&spiller), "prune-run-01", &policy);
    let after_second: Vec<(String, String)> = msgs
        .iter()
        .map(|m| (m.role.clone(), m.content.clone()))
        .collect();
    acc.check(
        !rep2.applied && rep2.pruned_count == 0 && after_second == snapshot_after_first,
        "Stage-1 pruning must be strictly idempotent on repeated passes",
    );
}

fn case_d3_04_four_protocol_wire_safety(acc: &mut CheckAccumulator) {
    let sha_hex = "0123456789abcdef".repeat(4);
    let blob_uri = format!("blob:sha256:{sha_hex}");
    let log_uri = "local://bench-wire/1.log";
    let stac_uri = "stac://asf/S1A_IW_SLC_001";

    let raw_msgs = vec![
        Message {
            role: "user".to_owned(),
            content: format!("Inspect {log_uri}, {blob_uri}, and {stac_uri}."),
        },
        Message {
            role: "assistant_tool_calls".to_owned(),
            content: json!({
                "text": "Reading artifact handles.",
                "tool_calls": [{
                    "id": "call-wire-1",
                    "name": "geo_inspect",
                    "arguments": { "uri": stac_uri, "log": log_uri }
                }]
            })
            .to_string(),
        },
        Message {
            role: "tool".to_owned(),
            content: json!({
                "id": "call-wire-1",
                "name": "geo_inspect",
                "result": {
                    "artifact_uri": log_uri,
                    "thumbnail": blob_uri,
                    "stac": stac_uri,
                    "input_tokens": 1234_u64
                }
            })
            .to_string(),
        },
    ];
    let sent = outbound::messages(&raw_msgs);

    let protocols = [
        Protocol::ChatCompletions,
        Protocol::Responses,
        Protocol::AnthropicMessages,
        Protocol::GoogleGemini,
    ];
    for proto in protocols {
        let route = ModelRoute::new(
            proto,
            "https://api.example.invalid/v1",
            "eostage-test-model",
        );
        match route.and_then(|r| r.request(&sent, &[])) {
            Ok((_url, body)) => {
                let safe_ok = run::safe_value(&body).ok().as_ref() == Some(&body);
                let wire = body.to_string();
                let handles_kept = wire.contains(log_uri)
                    && wire.contains(&blob_uri)
                    && wire.contains(stac_uri)
                    && !wire.contains("[local]")
                    && !wire.contains("[local-reference]");
                acc.check(
                    safe_ok && handles_kept,
                    format!(
                        "protocol {proto:?} must preserve canonical handles and pass safe_value"
                    ),
                );
            }
            Err(err) => acc.check(
                false,
                format!("protocol {proto:?} route build failed: {err:?}"),
            ),
        }
    }

    let bare_hex = "fedcba9876543210".repeat(4);
    let redacted = outbound::redact_words(&format!("secret {bare_hex} end"));
    acc.check(
        !redacted.contains(&bare_hex) && redacted.contains("[local-reference]"),
        "bare 64-hex secret must still be redacted",
    );
    acc.check(
        run::safe_value(&Value::String("file:///etc/passwd".to_owned())).is_err(),
        "file:// host URI must still be rejected by run::safe_value",
    );
}

// ---------------------------------------------------------------------------
// Domain 4: Zone-W Checkpoint / Rewind / Fork DAG & Lineage Export
// ---------------------------------------------------------------------------

fn case_d4_01_checkpoint_mutate_rewind(case_dir: &Path, acc: &mut CheckAccumulator) {
    let ws = case_dir.join("zone_w");
    let script_path = ws.join("scripts").join("ndvi.py");
    let output_path = ws.join("scratch").join("outputs").join("ndvi.bin");
    let untracked_path = ws.join("scratch").join("notes.txt");
    let setup_ok = fs::create_dir_all(ws.join("scripts")).is_ok()
        && fs::create_dir_all(ws.join("scratch").join("outputs")).is_ok()
        && fs::write(&script_path, b"print('v1')\n").is_ok()
        && fs::write(&output_path, b"RASTER_V1_BYTES").is_ok();
    acc.check(setup_ok, "Zone-W fixture setup must succeed");

    let store = CheckpointStore::new(ws.clone(), SnapshotPolicy::default());
    let cp = store.capture_checkpoint(CaptureCheckpointRequest {
        session_id: "sess-d4-01".to_owned(),
        checkpoint_id: Some("cp-01".to_owned()),
        parent_checkpoint_id: None,
        branch_name: Some("main".to_owned()),
        event_seq: 1,
        run_id: "run-01".to_owned(),
        step_index: 1,
        explicit_touched_paths: Some(vec![
            "scripts/ndvi.py".to_owned(),
            "scratch/outputs/ndvi.bin".to_owned(),
        ]),
        union_explicit_with_manifest_diff: false,
        lineage_head_sha256: None,
        branch_summary: None,
    });
    acc.check(cp.is_ok(), "capture_checkpoint must succeed");

    // Destructive mutation + untracked note creation (verified on disk before rewind)
    let mutate_ok = fs::write(&script_path, b"print('CORRUPTED')\n").is_ok()
        && fs::remove_file(&output_path).is_ok()
        && fs::write(&untracked_path, b"keep-untracked-note").is_ok();
    acc.check(mutate_ok, "Zone-W destructive mutation setup must succeed");
    acc.check(
        fs::read(&script_path).ok().as_deref() == Some(b"print('CORRUPTED')\n")
            && !output_path.exists(),
        "disk mutation must be observable before rewind",
    );

    match store.rewind(RewindRequest {
        session_id: "sess-d4-01".to_owned(),
        target_checkpoint_id: "cp-01".to_owned(),
        mode: RewindMode::ConversationAndFiles,
        active_branch: Some("main".to_owned()),
        new_branch_name: None,
        branch_summary_text: None,
        materialize_files: true,
    }) {
        Ok(receipt) => {
            let script_restored = fs::read(&script_path).ok().as_deref() == Some(b"print('v1')\n");
            let output_restored =
                fs::read(&output_path).ok().as_deref() == Some(b"RASTER_V1_BYTES");
            let untracked_preserved =
                fs::read(&untracked_path).ok().as_deref() == Some(b"keep-untracked-note");
            acc.check(
                script_restored && output_restored,
                "rewind must restore mutated and deleted tracked files byte-for-byte",
            );
            acc.check(
                untracked_preserved,
                "rewind must preserve untracked/unrelated files",
            );
            acc.check(
                receipt.restored_paths.len() == 2
                    && receipt
                        .preserved_untracked_or_unrelated_paths
                        .iter()
                        .any(|p| p == "scratch/notes.txt"),
                "rewind receipt must record restored and preserved paths accurately",
            );
        }
        Err(err) => acc.check(false, format!("rewind failed: {err}")),
    }

    for (label, bad_path) in [
        ("path-traversal", "../escape.py"),
        ("internal .eostage", ".eostage/snapshots/evil.json"),
    ] {
        let bad_cp = store.capture_checkpoint(CaptureCheckpointRequest {
            session_id: "sess-d4-01".to_owned(),
            checkpoint_id: Some("cp-bad-path".to_owned()),
            parent_checkpoint_id: Some("cp-01".to_owned()),
            branch_name: Some("main".to_owned()),
            event_seq: 2,
            run_id: "run-02".to_owned(),
            step_index: 1,
            explicit_touched_paths: Some(vec![bad_path.to_owned()]),
            union_explicit_with_manifest_diff: false,
            lineage_head_sha256: None,
            branch_summary: None,
        });
        acc.check(
            matches!(bad_cp, Err(CheckpointError::InvalidPath { .. })),
            format!("{label} explicit_touched_paths must fail with InvalidPath"),
        );
    }

    let missing_rewind = store.rewind(RewindRequest {
        session_id: "sess-d4-01".to_owned(),
        target_checkpoint_id: "cp-nonexistent".to_owned(),
        mode: RewindMode::ConversationAndFiles,
        active_branch: Some("main".to_owned()),
        new_branch_name: None,
        branch_summary_text: None,
        materialize_files: true,
    });
    acc.check(
        matches!(
            missing_rewind,
            Err(CheckpointError::CheckpointNotFound(_, _))
        ),
        "rewinding to missing checkpoint must fail with CheckpointNotFound",
    );

    if let Some(sha) = cp
        .as_ref()
        .ok()
        .and_then(|node| node.zone_w_manifest.get("scripts/ndvi.py"))
        .map(|entry| entry.sha256.clone())
    {
        let obj_path = ws
            .join(".eostage")
            .join("snapshots")
            .join("objects")
            .join(&sha[..2])
            .join(&sha);
        let corrupt_ok = fs::write(&obj_path, b"corrupted-object-blob").is_ok()
            && fs::write(&script_path, b"print('mutated-before-corrupt-rewind')\n").is_ok();
        acc.check(corrupt_ok, "corrupt object blob fixture setup must succeed");
        let corrupt_rewind = store.rewind(RewindRequest {
            session_id: "sess-d4-01".to_owned(),
            target_checkpoint_id: "cp-01".to_owned(),
            mode: RewindMode::ConversationAndFiles,
            active_branch: Some("main".to_owned()),
            new_branch_name: None,
            branch_summary_text: None,
            materialize_files: true,
        });
        acc.check(
            matches!(corrupt_rewind, Err(CheckpointError::CorruptObject(_))),
            "rewinding with corrupted object blob must fail with CorruptObject",
        );
    } else {
        acc.check(
            false,
            "captured checkpoint must record scripts/ndvi.py sha256",
        );
    }
}

fn case_d4_02_non_destructive_fork_dag(case_dir: &Path, acc: &mut CheckAccumulator) {
    let ws = case_dir.join("zone_w");
    let script_path = ws.join("scripts").join("pipeline.py");
    let setup_ok = fs::create_dir_all(ws.join("scripts")).is_ok()
        && fs::write(&script_path, b"step = 1\n").is_ok();
    acc.check(setup_ok, "fork DAG fixture setup must succeed");

    let store = CheckpointStore::new(ws.clone(), SnapshotPolicy::default());
    let cp1 = store.capture_checkpoint(CaptureCheckpointRequest {
        session_id: "sess-d4-02".to_owned(),
        checkpoint_id: Some("cp-root".to_owned()),
        parent_checkpoint_id: None,
        branch_name: Some("main".to_owned()),
        event_seq: 1,
        run_id: "run-1".to_owned(),
        step_index: 1,
        explicit_touched_paths: Some(vec!["scripts/pipeline.py".to_owned()]),
        union_explicit_with_manifest_diff: false,
        lineage_head_sha256: None,
        branch_summary: None,
    });
    acc.check(
        fs::write(&script_path, b"step = 2\n").is_ok(),
        "step-2 script update must succeed",
    );
    let cp2 = store.capture_checkpoint(CaptureCheckpointRequest {
        session_id: "sess-d4-02".to_owned(),
        checkpoint_id: Some("cp-main-2".to_owned()),
        parent_checkpoint_id: Some("cp-root".to_owned()),
        branch_name: Some("main".to_owned()),
        event_seq: 2,
        run_id: "run-2".to_owned(),
        step_index: 2,
        explicit_touched_paths: Some(vec!["scripts/pipeline.py".to_owned()]),
        union_explicit_with_manifest_diff: false,
        lineage_head_sha256: None,
        branch_summary: None,
    });
    acc.check(
        cp1.is_ok() && cp2.is_ok(),
        "main branch checkpoints succeed",
    );

    let fork_res = store.rewind(RewindRequest {
        session_id: "sess-d4-02".to_owned(),
        target_checkpoint_id: "cp-root".to_owned(),
        mode: RewindMode::ForkBranch,
        active_branch: Some("main".to_owned()),
        new_branch_name: Some("alt-unwrapping".to_owned()),
        branch_summary_text: Some("Testing alternative unwrapping branch".to_owned()),
        materialize_files: false,
    });
    acc.check(
        fork_res
            .as_ref()
            .is_ok_and(|r| r.active_branch == "alt-unwrapping"),
        "ForkBranch rewind must activate new branch without overwriting main files",
    );
    acc.check(
        fs::read(&script_path).ok().as_deref() == Some(b"step = 2\n"),
        "non-destructive fork with materialize_files=false must keep disk file untouched",
    );

    let cp_fork = store.capture_checkpoint(CaptureCheckpointRequest {
        session_id: "sess-d4-02".to_owned(),
        checkpoint_id: Some("cp-fork-1".to_owned()),
        parent_checkpoint_id: Some("cp-root".to_owned()),
        branch_name: Some("alt-unwrapping".to_owned()),
        event_seq: 3,
        run_id: "run-3".to_owned(),
        step_index: 1,
        explicit_touched_paths: Some(vec!["scripts/pipeline.py".to_owned()]),
        union_explicit_with_manifest_diff: false,
        lineage_head_sha256: None,
        branch_summary: None,
    });
    acc.check(cp_fork.is_ok(), "fork checkpoint capture must succeed");

    let ancestors = store
        .ancestors("sess-d4-02", "cp-fork-1")
        .unwrap_or_default();
    let children = store.children("sess-d4-02", "cp-root").unwrap_or_default();
    let branches = store.list_branches("sess-d4-02").unwrap_or_default();
    acc.check(
        ancestors.len() == 2
            && ancestors[0].checkpoint_id == "cp-fork-1"
            && ancestors[1].checkpoint_id == "cp-root",
        "ancestors(cp-fork-1) must walk [cp-fork-1, cp-root]",
    );
    acc.check(
        children.len() == 2,
        "children(cp-root) must contain both main and forked child checkpoints",
    );
    acc.check(
        branches.len() == 2,
        "list_branches must report both main and alt-unwrapping branches",
    );

    let dup_fork = store.rewind(RewindRequest {
        session_id: "sess-d4-02".to_owned(),
        target_checkpoint_id: "cp-root".to_owned(),
        mode: RewindMode::ForkBranch,
        active_branch: Some("main".to_owned()),
        new_branch_name: Some("alt-unwrapping".to_owned()),
        branch_summary_text: None,
        materialize_files: false,
    });
    acc.check(
        matches!(dup_fork, Err(CheckpointError::BranchAlreadyExists(_, _))),
        "forking into an existing branch name must fail with BranchAlreadyExists",
    );

    let missing_branch = store.rewind(RewindRequest {
        session_id: "sess-d4-02".to_owned(),
        target_checkpoint_id: "cp-root".to_owned(),
        mode: RewindMode::ForkBranch,
        active_branch: Some("main".to_owned()),
        new_branch_name: None,
        branch_summary_text: None,
        materialize_files: false,
    });
    acc.check(
        matches!(missing_branch, Err(CheckpointError::MissingBranchName)),
        "ForkBranch without new_branch_name must fail with MissingBranchName",
    );

    let bad_branch = store.rewind(RewindRequest {
        session_id: "sess-d4-02".to_owned(),
        target_checkpoint_id: "cp-root".to_owned(),
        mode: RewindMode::ForkBranch,
        active_branch: Some("main".to_owned()),
        new_branch_name: Some("../escape-branch".to_owned()),
        branch_summary_text: None,
        materialize_files: false,
    });
    acc.check(
        matches!(bad_branch, Err(CheckpointError::InvalidIdentifier { .. })),
        "traversal branch name must fail with InvalidIdentifier",
    );
}

fn case_d4_03_sampled_sha256_fingerprinting(case_dir: &Path, acc: &mut CheckAccumulator) {
    let small_file = case_dir.join("small_raster.tif");
    acc.check(
        fs::write(&small_file, b"deterministic-small-geotiff-payload").is_ok(),
        "small raster fixture write must succeed",
    );
    let full1 = fingerprint_artifact(&small_file);
    let full2 = fingerprint_artifact(&small_file);
    acc.check(
        full1.is_ok()
            && full1 == full2
            && full1
                .as_ref()
                .is_ok_and(|f| f.strategy == FingerprintStrategy::Sha256Full),
        "small artifact must produce deterministic Sha256Full fingerprint",
    );

    let sampled_file = case_dir.join("sampled_slc.bin");
    let mut payload = vec![0x2Au8; 65_536];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = (i % 251) as u8;
    }
    acc.check(
        fs::write(&sampled_file, &payload).is_ok(),
        "sampled fixture write must succeed",
    );

    let s1 = fingerprint_file_sampled_with_window(&sampled_file, 4_096, None);
    let s2 = fingerprint_file_sampled_with_window(&sampled_file, 4_096, None);
    acc.check(
        s1.is_ok()
            && s1 == s2
            && s1
                .as_ref()
                .is_ok_and(|f| f.strategy == FingerprintStrategy::SampledSha256V1),
        "sampled SHA-256 fingerprint must be deterministic with SampledSha256V1 strategy",
    );

    // Mutate a byte in the middle window and confirm digest changes.
    payload[32_768] ^= 0xFF;
    acc.check(
        fs::write(&sampled_file, &payload).is_ok(),
        "mutated sampled fixture write must succeed",
    );
    let s3 = fingerprint_file_sampled_with_window(&sampled_file, 4_096, None);
    acc.check(
        s1.is_ok()
            && s3.is_ok()
            && s1.as_ref().map(|f| &f.digest) != s3.as_ref().map(|f| &f.digest),
        "interior mutation must change SampledSha256V1 digest",
    );

    // Real fingerprint_artifact dispatch on a sparse >64 MiB file.
    let sparse_file = case_dir.join("sparse_slc_over_64m.bin");
    let sparse_len = FULL_HASH_THRESHOLD_BYTES + 1_048_576;
    let sparse_ok = File::create(&sparse_file).and_then(|mut f| {
        f.set_len(sparse_len)?;
        f.seek(SeekFrom::Start(0))?;
        f.write_all(b"SPARSE_HEAD_MARKER")?;
        f.seek(SeekFrom::Start(sparse_len / 2))?;
        f.write_all(b"SPARSE_MID_MARKER")?;
        f.seek(SeekFrom::Start(sparse_len - 18))?;
        f.write_all(b"SPARSE_TAIL_MARKER")?;
        f.flush()
    });
    acc.check(
        sparse_ok.is_ok(),
        "sparse >64 MiB fixture creation must succeed",
    );
    let sparse_fp = fingerprint_artifact(&sparse_file);
    acc.check(
        sparse_fp.as_ref().is_ok_and(|f| {
            f.strategy == FingerprintStrategy::SampledSha256V1 && f.size_bytes == sparse_len
        }),
        "fingerprint_artifact must dispatch >64 MiB files to SampledSha256V1",
    );

    // Negative/rejection checks
    acc.check(
        matches!(
            fingerprint_file_sampled_with_window(&sampled_file, 0, None),
            Err(GeoComputeError::InvalidInput(_))
        ),
        "window_bytes == 0 must be rejected with InvalidInput",
    );
    let broken_safe = case_dir.join("S1A_BROKEN.SAFE");
    acc.check(
        fs::create_dir(&broken_safe).is_ok(),
        "broken .SAFE fixture directory creation must succeed",
    );
    acc.check(
        matches!(
            fingerprint_artifact(&broken_safe),
            Err(GeoComputeError::InvalidInput(_))
        ),
        ".SAFE directory missing manifest.safe must be rejected with InvalidInput",
    );
    let cancel_flag = AtomicBool::new(true);
    acc.check(
        fingerprint_artifact_cancellable(&small_file, Some(&cancel_flag)).is_err(),
        "pre-cancelled fingerprint_artifact_cancellable must return Err",
    );
}

fn case_d4_04_prov_stac_lineage_export(case_dir: &Path, acc: &mut CheckAccumulator) {
    let ws = case_dir.join("ws");
    let out_dir = case_dir.join("export_out");
    let script_path = ws.join("scripts").join("compute_ndvi.py");
    let output_path = ws.join("scratch").join("outputs").join("ndvi.tif");
    let lineage_path = ws.join(".eostage").join("lineage.jsonl");

    let script_bytes = b"print('ndvi complete')\n";
    let output_bytes = b"SYNTHETIC_NDVI_COG_BYTES";
    let setup_ok = fs::create_dir_all(ws.join("scripts")).is_ok()
        && fs::create_dir_all(ws.join("scratch").join("outputs")).is_ok()
        && fs::write(&script_path, script_bytes).is_ok()
        && fs::write(&output_path, output_bytes).is_ok();
    acc.check(
        setup_ok,
        "lineage export workspace fixture setup must succeed",
    );

    let entry = LineageEntry {
        schema_version: 1,
        lineage_entry_id: "lin-bench-01".to_owned(),
        run_id: "run-bench-01".to_owned(),
        workspace_id: "ws-bench-d4".to_owned(),
        session_id: Some("sess-d4-04".to_owned()),
        timestamp_utc: "2026-12-25T00:00:00Z".to_owned(),
        target_id: "local".to_owned(),
        inputs: vec![LineageInput {
            alias: "s2_raw".to_owned(),
            uri: "stac://earth-search/S2A_L2A_001".to_owned(),
            access: "read_only_mount".to_owned(),
        }],
        script: GeoComputeScriptInfo {
            rel_path: "scripts/compute_ndvi.py".to_owned(),
            sha256: sha256_hex(script_bytes),
        },
        args: vec!["--band".to_owned(), "B8,B4".to_owned()],
        env_fingerprint: EnvFingerprint::default(),
        exit_code: 0,
        duration_ms: 120,
        outputs: vec![LineageOutput {
            rel_path: "scratch/outputs/ndvi.tif".to_owned(),
            sha256: sha256_hex(output_bytes),
            size_bytes: output_bytes.len() as u64,
            fingerprint_strategy: Some(FingerprintStrategy::Sha256Full),
            valid_fraction: Some(0.96),
            crs: Some("EPSG:32650".to_owned()),
        }],
        prev_entry_sha256: String::new(),
        code_runner_meta: None,
    };

    let append_ok = append_lineage_entry(&lineage_path, entry.clone()).is_ok();
    let chain_len = verify_lineage_chain(&lineage_path).unwrap_or(0);
    acc.check(
        append_ok && chain_len == 1,
        "lineage append and SHA-256 hash-chain verification must succeed",
    );

    let opts = LineageExportOptions::default();
    match export_workspace_lineage(&ws, &opts) {
        Ok(bundle) => {
            let stac_exts = bundle.stac_processing["stac_extensions"]
                .as_array()
                .is_some_and(|arr| arr.iter().any(|v| v == STAC_PROCESSING_EXTENSION_URI));
            acc.check(
                bundle.prov_jsonld.get("@context").is_some() && stac_exts,
                "export bundle must include valid W3C PROV-O @context and STAC Processing extension URI",
            );
            acc.check(
                !bundle.reproduce_py.is_empty() && !bundle.reproduce_sh.is_empty(),
                "export bundle must synthesize reproduce.py and reproduce.sh",
            );
        }
        Err(err) => acc.check(false, format!("export_workspace_lineage failed: {err}")),
    }

    match write_export_bundle_to_dir(&ws, &out_dir, &opts) {
        Ok(written) => {
            acc.check(
                written.prov_jsonld_path.is_file()
                    && written.stac_processing_path.is_file()
                    && written.repro_manifest_path.is_file()
                    && written.mounts_example_path.is_file()
                    && written.reproduce_py_path.is_file()
                    && written.reproduce_sh_path.is_file()
                    && written.copied_scripts.len() == 1,
                "on-disk self-contained lineage bundle must write all manifests, scripts, and copied compute script",
            );
        }
        Err(err) => acc.check(false, format!("write_export_bundle_to_dir failed: {err}")),
    }

    // Negative/rejection checks
    acc.check(
        matches!(
            write_export_bundle_to_dir(&ws, &ws, &opts),
            Err(LineageExportError::PathEscape(_))
        ),
        "exporting into overlapping out_dir == ws must fail with PathEscape",
    );

    let mut traversal_entry = entry;
    traversal_entry.script.rel_path = "../escape.py".to_owned();
    acc.check(
        matches!(
            export_entries_to_bundle(&[traversal_entry], &opts),
            Err(LineageExportError::PathEscape(_))
        ),
        "traversal script rel_path must fail with PathEscape",
    );

    acc.check(
        fs::write(&script_path, b"print('TAMPERED')\n").is_ok(),
        "post-lineage script tamper setup must succeed",
    );
    acc.check(
        matches!(
            write_export_bundle_to_dir(&ws, &case_dir.join("export_tampered"), &opts),
            Err(LineageExportError::ScriptIntegrityMismatch(_))
        ),
        "post-lineage script tampering must fail with ScriptIntegrityMismatch",
    );

    acc.check(
        fs::write(&lineage_path, b"{\"tampered\":true}\n").is_ok(),
        "tampered lineage.jsonl setup must succeed",
    );
    acc.check(
        verify_lineage_chain(&lineage_path).is_err()
            && matches!(
                export_workspace_lineage(&ws, &opts),
                Err(LineageExportError::ChainCorrupt(_))
            ),
        "tampered .eostage/lineage.jsonl must fail chain verification and export with ChainCorrupt",
    );
}

// ---------------------------------------------------------------------------
// Domain 5: Isolated Scout & Blind Verifier Subagent Discipline
// ---------------------------------------------------------------------------

fn case_d5_01_scout_allowlist_budget_and_caps(acc: &mut CheckAccumulator) {
    let budget = SubagentBudget::for_role(SubagentRole::Scout);
    acc.check(
        budget.max_steps == 8 && budget.max_depth == 1 && budget.max_concurrency == 4,
        "Scout default budget must enforce max_steps=8, max_depth=1, max_concurrency=4",
    );
    acc.check(
        validate_spawn_depth(0, 1).is_ok() && validate_spawn_depth(1, 5).is_err(),
        "hard nesting cap must allow depth 0->1 and reject nested depth >= 1",
    );
    acc.check(
        validate_concurrency(3, 4).is_ok() && validate_concurrency(4, 4).is_err(),
        "concurrency cap must allow 3 active and reject 4th concurrent spawn",
    );

    let allow_discover = SubagentToolPolicy::authorize_tool_call(
        SubagentRole::Scout,
        0,
        budget.max_steps,
        "catalog_discover",
        &json!({"collection": "SENTINEL-1"}),
        None,
        false,
    );
    let deny_write = SubagentToolPolicy::authorize_tool_call(
        SubagentRole::Scout,
        0,
        budget.max_steps,
        "workspace_fs",
        &json!({"op": "write", "path": "scratch/bad.txt"}),
        None,
        false,
    );
    let deny_final = SubagentToolPolicy::authorize_tool_call(
        SubagentRole::Scout,
        7,
        budget.max_steps,
        "catalog_discover",
        &json!({}),
        None,
        false,
    );
    let deny_nested = SubagentToolPolicy::authorize_tool_call(
        SubagentRole::Scout,
        0,
        budget.max_steps,
        "subagent_verify",
        &json!({}),
        None,
        false,
    );
    let mut parent_allowed = BTreeSet::new();
    parent_allowed.insert("geo_inspect".to_owned());
    let deny_escalation = SubagentToolPolicy::authorize_tool_call(
        SubagentRole::Scout,
        0,
        budget.max_steps,
        "catalog_discover",
        &json!({}),
        Some(&parent_allowed),
        false,
    );

    acc.check(
        allow_discover == ToolAuthorizationDecision::Allow,
        "Scout must allow catalog_discover within step budget",
    );
    acc.check(
        matches!(
            deny_write,
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::OperationNotAllowed,
                ..
            }
        ),
        "Scout must deny workspace_fs write operations",
    );
    acc.check(
        matches!(
            deny_final,
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::FinalStepToolsStripped,
                ..
            }
        ),
        "Scout must strip all tools on final step",
    );
    acc.check(
        matches!(
            deny_nested,
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::NestedSubagentForbidden,
                ..
            }
        ),
        "Scout must reject nested subagent_verify calls",
    );
    acc.check(
        matches!(
            deny_escalation,
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::ParentPermissionMissing,
                ..
            }
        ),
        "Scout must enforce parent tool subset intersection",
    );
}

fn case_d5_02_blind_verifier_context_isolation(acc: &mut CheckAccumulator) {
    let leaked_cot = serde_json::from_value::<VerifierBrief>(json!({
        "acceptance_criteria": ["Confirm NDVI in [-1, 1]"],
        "evidence_handle_uris": ["local://scratch/ndvi.tif"],
        "parent_reasoning": "I think the result looks great."
    }));
    let leaked_conclusion = serde_json::from_value::<VerifierBrief>(json!({
        "acceptance_criteria": ["Confirm NDVI in [-1, 1]"],
        "evidence_handle_uris": ["local://scratch/ndvi.tif"],
        "parent_conclusion": "PASS"
    }));
    acc.check(
        leaked_cot.is_err() && leaked_conclusion.is_err(),
        "VerifierBrief must structurally reject parent_reasoning and parent_conclusion fields",
    );

    let agent_transcript_brief = VerifierBrief {
        acceptance_criteria: vec!["Check output CRS".to_owned()],
        evidence_handle_uris: vec!["agent://sub_parent_01.jsonl".to_owned()],
        script_excerpt: None,
        lineage_excerpt: None,
        metrics_summary: Value::Null,
    };
    acc.check(
        agent_transcript_brief.validate().is_err(),
        "VerifierBrief must forbid agent:// transcript handles",
    );

    let clean_brief = VerifierBrief {
        acceptance_criteria: vec![
            "Confirm output CRS is EPSG:32650".to_owned(),
            "Confirm valid_fraction >= 0.90".to_owned(),
        ],
        evidence_handle_uris: vec![
            "local://scratch/outputs/ndvi.tif".to_owned(),
            format!("blob:sha256:{}", "0123456789abcdef".repeat(4)),
        ],
        script_excerpt: Some("before\n```\n# fenced snippet\n```\nafter".to_owned()),
        lineage_excerpt: Some("lin-1 -> ndvi.tif".to_owned()),
        metrics_summary: json!({"valid_fraction": 0.96, "crs": "EPSG:32650"}),
    };
    match clean_brief.build_blind_prompt() {
        Ok(prompt) => {
            acc.check(
                prompt.contains("BLIND-AUDIT PREAMBLE")
                    && prompt.contains("Confirm output CRS is EPSG:32650")
                    && prompt.contains("local://scratch/outputs/ndvi.tif")
                    && prompt.contains("````\nbefore"),
                "blind prompt must include preamble, criteria, handles, and dynamic markdown fence",
            );
            acc.check(
                run::safe_value(&Value::String(prompt)).is_ok(),
                "blind verifier prompt must pass run::safe_value",
            );
        }
        Err(err) => acc.check(false, format!("build_blind_prompt failed: {err}")),
    }
}

fn case_d5_03_readonly_verify_and_taint_gate(acc: &mut CheckAccumulator) {
    let valid_payload = json!({
        "workspace_id": "ws-verify-01",
        "script_rel_path": "scripts/check_coherence.py",
        "readonly_verify": true,
        "target": "local",
        "args": ["--min-coh", "0.45"],
        "input_mounts": ["raw_sar"],
        "timeout_sec": 60
    });

    let allow_clean = SubagentToolPolicy::authorize_tool_call(
        SubagentRole::Verifier,
        1,
        6,
        "geo_compute",
        &valid_payload,
        None,
        false,
    );
    acc.check(
        allow_clean == ToolAuthorizationDecision::Allow,
        "Verifier must allow strictly typed readonly_verify local geo_compute when untainted",
    );

    match VerifierReadonlyComputeRequest::parse_and_validate(&valid_payload) {
        Ok(req) => {
            let host_input = req.into_geo_compute_input();
            acc.check(
                host_input.readonly_verify
                    && host_input.script_content.is_none()
                    && !host_input.auto_inspect
                    && validate_geo_compute_input(&host_input).is_ok(),
                "validated VerifierReadonlyComputeRequest must convert to valid host GeoComputeInput with zero writes",
            );
        }
        Err(err) => acc.check(false, format!("parse_and_validate failed: {err}")),
    }

    let deny_tainted = SubagentToolPolicy::authorize_tool_call(
        SubagentRole::Verifier,
        1,
        6,
        "geo_compute",
        &valid_payload,
        None,
        true,
    );
    acc.check(
        matches!(
            deny_tainted,
            ToolAuthorizationDecision::Deny {
                reason: ToolDenialReason::TaintedComputeRequiresApproval,
                ..
            }
        ),
        "web-tainted turn must block headless verifier geo_compute",
    );

    let bad_inline = json!({
        "workspace_id": "ws-verify-01",
        "script_rel_path": "scripts/check_coherence.py",
        "script_content": "open('evil.txt', 'w').write('x')",
        "readonly_verify": true,
        "target": "local"
    });
    let bad_remote = json!({
        "workspace_id": "ws-verify-01",
        "script_rel_path": "scripts/check_coherence.py",
        "readonly_verify": true,
        "target": "remote"
    });
    for (label, payload) in [
        ("inline script_content", bad_inline),
        ("remote target", bad_remote),
    ] {
        let dec = SubagentToolPolicy::authorize_tool_call(
            SubagentRole::Verifier,
            1,
            6,
            "geo_compute",
            &payload,
            None,
            false,
        );
        acc.check(
            matches!(
                dec,
                ToolAuthorizationDecision::Deny {
                    reason: ToolDenialReason::WriteOrRemoteComputeForbidden,
                    ..
                }
            ),
            format!("Verifier must reject {label} with WriteOrRemoteComputeForbidden"),
        );
    }
}

fn case_d5_04_contradictory_evidence_and_wave_merge(acc: &mut CheckAccumulator) {
    let pass_verifier = SubagentReport::new(
        "sub_ver_pass",
        SubagentRole::Verifier,
        SubagentStatus::Completed,
        VerificationVerdict::Pass,
        "CRS and spatial extent match acceptance criteria.",
        vec![SubagentFinding {
            code: "CRS_OK".to_owned(),
            severity: FindingSeverity::Info,
            message: "EPSG:32650 verified.".to_owned(),
            evidence_ref: Some("local://scratch/outputs/ndvi.tif".to_owned()),
        }],
        vec!["local://scratch/outputs/ndvi.tif".to_owned()],
        false,
        SubagentUsage {
            input_tokens: 1_500,
            output_tokens: 200,
            steps_executed: 2,
            elapsed_ms: 800,
        },
    );

    let fail_verifier = SubagentReport::new(
        "sub_ver_fail",
        SubagentRole::Verifier,
        SubagentStatus::Completed,
        VerificationVerdict::Fail,
        "Contradictory evidence: coherence max 1.25 exceeds physical bound [0, 1].",
        vec![SubagentFinding {
            code: "COHERENCE_OUT_OF_RANGE".to_owned(),
            severity: FindingSeverity::Error,
            message: "Observed coherence max=1.25 outside [0, 1].".to_owned(),
            evidence_ref: Some("local://scratch/outputs/coherence.tif".to_owned()),
        }],
        vec![
            "local://scratch/outputs/coherence.tif".to_owned(),
            "/etc/passwd".to_owned(),
        ],
        false,
        SubagentUsage {
            input_tokens: 2_100,
            output_tokens: 340,
            steps_executed: 3,
            elapsed_ms: 1_200,
        },
    );

    let tainted_scout = SubagentReport::new(
        "sub_scout_web",
        SubagentRole::Scout,
        SubagentStatus::Completed,
        VerificationVerdict::Fail, // Must be masked to NotApplicable for Scout
        "Discovered remote STAC catalog metadata.",
        vec![],
        vec!["stac://asf/S1A_IW_SLC_001".to_owned()],
        true,
        SubagentUsage {
            input_tokens: 900,
            output_tokens: 150,
            steps_executed: 2,
            elapsed_ms: 600,
        },
    );

    match (pass_verifier, fail_verifier, tainted_scout) {
        (Ok(r_pass), Ok(r_fail), Ok(r_scout)) => {
            acc.check(
                r_scout.verdict == VerificationVerdict::NotApplicable,
                "Scout report verdict must always be coerced to NotApplicable",
            );
            acc.check(
                r_fail
                    .findings
                    .iter()
                    .any(|f| f.code == "QUARANTINED_EVIDENCE_HANDLE")
                    && r_fail.evidence_handle_uris == vec!["local://scratch/outputs/coherence.tif"],
                "malformed host path handle in subagent report must be quarantined without dropping report",
            );

            let mut batcher = SubagentWaveBatcher::new(WaveHoldPolicy::default(), 4);
            let push_ok = batcher.push(r_pass.clone()).is_ok()
                && batcher.push(r_fail).is_ok()
                && batcher.push(r_scout).is_ok();
            let merged = batcher.merge();

            acc.check(
                push_ok
                    && merged.report_count == 3
                    && merged.completed_count == 3
                    && merged.aggregate_verdict == VerificationVerdict::Fail
                    && merged.web_tainted,
                "merged wave must preserve Fail precedence over Pass and propagate web_tainted",
            );
            acc.check(
                merged.total_usage.input_tokens == 4_500
                    && merged.total_usage.output_tokens == 690
                    && merged.total_usage.elapsed_ms == 1_200,
                "merged wave usage must sum tokens and take max wall-clock elapsed_ms",
            );

            let mut parent_tainted = false;
            propagate_taint_to_parent(&mut parent_tainted, &merged.reports);
            let stays_tainted =
                propagate_taint_to_parent(&mut parent_tainted, std::slice::from_ref(&r_pass));
            acc.check(
                parent_tainted && stays_tainted,
                "upward web taint propagation must be strictly monotonic",
            );
        }
        _ => acc.check(false, "subagent report construction failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_accumulator_is_fail_closed_on_zero_assertions_and_partial_failures() {
        let empty = CheckAccumulator::new().finish("T-00", BenchDomain::CrsExtentVerticalDatum, 0);
        assert!(!empty.passed);
        assert_eq!(empty.assertions_total, 0);
        assert_eq!(empty.assertions_passed, 0);

        let mut partial = CheckAccumulator::new();
        partial.check(true, "first assertion passes");
        partial.check(false, "second assertion fails");
        let res = partial.finish("T-01", BenchDomain::RasterPhysicsNodataBounds, 5);
        assert!(!res.passed);
        assert_eq!(res.assertions_total, 2);
        assert_eq!(res.assertions_passed, 1);
        assert!(res
            .diagnostic
            .as_deref()
            .is_some_and(|d| d.contains("second assertion fails")));
    }
}
