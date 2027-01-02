//! Zero-LLM 4-domain deterministic scientific physics guard (`geo_physics_guard`).
//!
//! Evaluates geospatial scripts, input metadata, and post-execution numeric
//! health summaries against deterministic physical invariants across four
//! scientific domains:
//! - `PHY-VDATUM`: vertical datum compatibility (geoid vs ellipsoidal heights)
//!   and `PROJ_NETWORK=OFF` offline isolation.
//! - `PHY-CRS`: geographic-CRS metric misuse (`EPSG:4326` `.area`/`.buffer`/
//!   distance), high-latitude unweighted spatial means, missing CRS, grid
//!   alignment mismatches, and discrete-classification resampling/averaging.
//! - `PHY-SAR`: ascending/descending orbit mixing, cross-track relative-orbit
//!   mixing, linear-intensity vs dB arithmetic mixing, polarization mismatch,
//!   and burst synchronization / baseline / coherence / phase-closure checks.
//! - `PHY-OPT`: optical radiometric `scale_factor`/`add_offset` calibration,
//!   unmasked `NoData` contamination, degenerate outputs (`ALL_NODATA`,
//!   `CONSTANT_ARRAY`, `valid_fraction < 0.05`), and unsafe serialization
//!   (`pickle`, `marshal`, `shelve`, `torch.load(..., weights_only=False)`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::geo_compute::GeoComputeHealthCheck;

pub const PHYSICS_GUARD_VERSION: &str = "0.2.0-p2a";
pub const DEFAULT_MAX_AUTO_REPAIR_ROUNDS_PER_RULE: u32 = 2;
pub const DEFAULT_MAX_TOTAL_AUTO_REPAIR_ROUNDS: u32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardrailSeverity {
    Warn,
    AutoRepairHint,
    Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicsDomain {
    Vdatum,
    Crs,
    Sar,
    Opt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhysicsStage {
    PreAst,
    PreMeta,
    PostProbe,
    PostReply,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RepairHint {
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_symbol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_snippet: Option<String>,
    #[serde(default)]
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicsFinding {
    pub rule_id: String,
    pub domain: PhysicsDomain,
    pub stage: PhysicsStage,
    pub severity: GuardrailSeverity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_rel_path: Option<String>,
    #[serde(default)]
    pub observed: Value,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_hint: Option<RepairHint>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicsGuardReport {
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub highest_severity: Option<GuardrailSeverity>,
    #[serde(default)]
    pub findings: Vec<PhysicsFinding>,
    #[serde(default)]
    pub circuit_breaker_tripped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_repair_budget_remaining: Option<u32>,
}

impl Default for PhysicsGuardReport {
    fn default() -> Self {
        Self {
            passed: true,
            highest_severity: None,
            findings: Vec::new(),
            circuit_breaker_tripped: false,
            auto_repair_budget_remaining: None,
        }
    }
}

impl PhysicsGuardReport {
    pub fn from_findings(findings: Vec<PhysicsFinding>) -> Self {
        let highest_severity = findings.iter().map(|f| f.severity).max();
        let passed = !findings
            .iter()
            .any(|f| f.severity == GuardrailSeverity::Block);
        Self {
            passed,
            highest_severity,
            findings,
            circuit_breaker_tripped: false,
            auto_repair_budget_remaining: None,
        }
    }

    pub fn has_blocking(&self) -> bool {
        !self.passed
            || self
                .findings
                .iter()
                .any(|f| f.severity == GuardrailSeverity::Block)
    }

    pub fn has_warnings(&self) -> bool {
        self.findings
            .iter()
            .any(|f| f.severity == GuardrailSeverity::Warn)
    }

    pub fn rule_ids(&self) -> Vec<String> {
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for f in &self.findings {
            ids.insert(f.rule_id.clone());
        }
        ids.into_iter().collect()
    }

    pub fn merge(&mut self, other: Self) {
        self.findings.extend(other.findings);
        self.highest_severity = self.findings.iter().map(|f| f.severity).max();
        self.passed = !self
            .findings
            .iter()
            .any(|f| f.severity == GuardrailSeverity::Block);
        self.circuit_breaker_tripped |= other.circuit_breaker_tripped;
        if let Some(rem) = other.auto_repair_budget_remaining {
            self.auto_repair_budget_remaining = Some(
                self.auto_repair_budget_remaining
                    .map_or(rem, |cur| cur.min(rem)),
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CircuitBreakerDecision {
    pub allowed: bool,
    pub attempt: u32,
    pub remaining_for_rule: u32,
    pub remaining_total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tripped_reason: Option<String>,
}

/// Prevents infinite auto-repair loops by capping retries per `(script, rule_id)`
/// (default 2 repair rounds after initial detection) and across the entire run
/// (default 4 repair rounds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicsRepairCircuitBreaker {
    pub max_rounds_per_rule: u32,
    pub max_total_rounds: u32,
    #[serde(default)]
    seen_initial: BTreeSet<(String, String)>,
    rule_attempts: BTreeMap<(String, String), u32>,
    total_attempts: u32,
}

impl Default for PhysicsRepairCircuitBreaker {
    fn default() -> Self {
        Self::new(
            DEFAULT_MAX_AUTO_REPAIR_ROUNDS_PER_RULE,
            DEFAULT_MAX_TOTAL_AUTO_REPAIR_ROUNDS,
        )
    }
}

impl PhysicsRepairCircuitBreaker {
    pub fn new(max_rounds_per_rule: u32, max_total_rounds: u32) -> Self {
        Self {
            max_rounds_per_rule,
            max_total_rounds,
            seen_initial: BTreeSet::new(),
            rule_attempts: BTreeMap::new(),
            total_attempts: 0,
        }
    }

    /// Records a violation observation for `(script_rel_path, rule_id)` and
    /// returns whether another auto-repair round is permitted.
    ///
    /// Initial detection is recorded as attempt 0 (full repair budget
    /// remaining). Subsequent detections count as repair attempts 1..=N and
    /// trip only after `max_rounds_per_rule` or `max_total_rounds` failed
    /// repair attempts.
    pub fn record_and_check(
        &mut self,
        script_rel_path: &str,
        rule_id: &str,
    ) -> CircuitBreakerDecision {
        let key = (script_rel_path.to_owned(), rule_id.to_owned());
        if self.seen_initial.insert(key.clone()) {
            let rem_total = self.max_total_rounds.saturating_sub(self.total_attempts);
            let allowed = self.max_rounds_per_rule > 0 && rem_total > 0;
            return CircuitBreakerDecision {
                allowed,
                attempt: 0,
                remaining_for_rule: self.max_rounds_per_rule,
                remaining_total: rem_total,
                tripped_reason: if allowed {
                    None
                } else {
                    Some("auto-repair budget exhausted".to_owned())
                },
            };
        }
        let next_rule_attempt = self.rule_attempts.get(&key).copied().unwrap_or(0) + 1;
        let next_total_attempt = self.total_attempts.saturating_add(1);

        if next_rule_attempt > self.max_rounds_per_rule {
            return CircuitBreakerDecision {
                allowed: false,
                attempt: next_rule_attempt,
                remaining_for_rule: 0,
                remaining_total: self.max_total_rounds.saturating_sub(self.total_attempts),
                tripped_reason: Some(format!(
                    "auto-repair limit ({}) exhausted for rule {rule_id} on {script_rel_path}",
                    self.max_rounds_per_rule
                )),
            };
        }
        if next_total_attempt > self.max_total_rounds {
            return CircuitBreakerDecision {
                allowed: false,
                attempt: next_rule_attempt,
                remaining_for_rule: self
                    .max_rounds_per_rule
                    .saturating_sub(next_rule_attempt.saturating_sub(1)),
                remaining_total: 0,
                tripped_reason: Some(format!(
                    "run-wide auto-repair budget ({}) exhausted",
                    self.max_total_rounds
                )),
            };
        }

        self.rule_attempts.insert(key, next_rule_attempt);
        self.total_attempts = next_total_attempt;
        CircuitBreakerDecision {
            allowed: true,
            attempt: next_rule_attempt,
            remaining_for_rule: self.max_rounds_per_rule.saturating_sub(next_rule_attempt),
            remaining_total: self.max_total_rounds.saturating_sub(self.total_attempts),
            tripped_reason: None,
        }
    }

    pub fn remaining_for_rule(&self, script_rel_path: &str, rule_id: &str) -> u32 {
        let used = self
            .rule_attempts
            .get(&(script_rel_path.to_owned(), rule_id.to_owned()))
            .copied()
            .unwrap_or(0);
        self.max_rounds_per_rule.saturating_sub(used)
    }

    pub fn total_attempts(&self) -> u32 {
        self.total_attempts
    }

    /// Resets per-script violation tracking after a script executes
    /// successfully while preserving the run-wide `total_attempts` cap for the
    /// active agent run.
    pub fn reset_script(&mut self, script_rel_path: &str) {
        self.seen_initial
            .retain(|(script, _)| script != script_rel_path);
        self.rule_attempts
            .retain(|(script, _), _| script != script_rel_path);
    }

    /// Applies circuit-breaker accounting to a `PhysicsGuardReport`.
    /// When a blocking or repair-hint rule exceeds its retry budget, marks
    /// `circuit_breaker_tripped = true` and upgrades `AutoRepairHint` to `Block`.
    pub fn apply_to_report(&mut self, script_rel_path: &str, report: &mut PhysicsGuardReport) {
        let mut min_remaining: Option<u32> = None;
        let mut seen_rules = BTreeSet::new();

        for finding in &mut report.findings {
            if matches!(
                finding.severity,
                GuardrailSeverity::Block | GuardrailSeverity::AutoRepairHint
            ) && seen_rules.insert(finding.rule_id.clone())
            {
                let decision = self.record_and_check(script_rel_path, &finding.rule_id);
                let rem = decision.remaining_for_rule.min(decision.remaining_total);
                min_remaining = Some(min_remaining.map_or(rem, |cur| cur.min(rem)));
                if !decision.allowed {
                    report.circuit_breaker_tripped = true;
                    finding.severity = GuardrailSeverity::Block;
                    if let Some(reason) = decision.tripped_reason {
                        finding.message =
                            format!("{} [circuit breaker: {reason}]", finding.message);
                    }
                }
            }
        }

        report.highest_severity = report.findings.iter().map(|f| f.severity).max();
        report.passed = !report
            .findings
            .iter()
            .any(|f| f.severity == GuardrailSeverity::Block);
        report.auto_repair_budget_remaining = min_remaining
            .or_else(|| Some(self.max_total_rounds.saturating_sub(self.total_attempts)));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecommendedCrs {
    pub epsg: u32,
    pub code: String,
    pub kind: String,
    pub rationale: String,
}

/// Deterministically recommends a metric/equal-area EPSG code from an AOI
/// centroid `(lon, lat)` in degrees and optional longitudinal span.
///
/// - Normalizes longitude across the antimeridian into `[-180, 180)`.
/// - Uses Polar Stereographic (`EPSG:3413` North / `EPSG:3031` South) beyond
///   UTM latitude bounds (`lat >= 84` or `lat <= -80`).
/// - Uses global equal-area (`EPSG:6933`) when longitudinal span exceeds 12 deg.
/// - Otherwise computes the exact UTM zone (`EPSG:32601..=32660` North,
///   `EPSG:32701..=32760` South).
pub fn recommend_metric_crs(
    centroid_lon: f64,
    centroid_lat: f64,
    lon_span_deg: Option<f64>,
) -> RecommendedCrs {
    if !centroid_lon.is_finite() || !centroid_lat.is_finite() {
        return RecommendedCrs {
            epsg: 6933,
            code: "EPSG:6933".to_owned(),
            kind: "equal_area".to_owned(),
            rationale: "fallback global equal-area projection for non-finite AOI centroid"
                .to_owned(),
        };
    }

    let lat = centroid_lat.clamp(-90.0, 90.0);
    if lat >= 84.0 {
        return RecommendedCrs {
            epsg: 3413,
            code: "EPSG:3413".to_owned(),
            kind: "polar_stereographic_north".to_owned(),
            rationale: "high-Arctic latitude (>= 84N) outside standard UTM bounds".to_owned(),
        };
    }
    if lat <= -80.0 {
        return RecommendedCrs {
            epsg: 3031,
            code: "EPSG:3031".to_owned(),
            kind: "polar_stereographic_south".to_owned(),
            rationale: "Antarctic latitude (<= -80S) outside standard UTM bounds".to_owned(),
        };
    }
    if lon_span_deg.is_some_and(|span| span.is_finite() && span.abs() > 12.0) {
        return RecommendedCrs {
            epsg: 6933,
            code: "EPSG:6933".to_owned(),
            kind: "equal_area".to_owned(),
            rationale: "multi-zone AOI (> 12 deg longitude span) requires equal-area projection"
                .to_owned(),
        };
    }

    // Wrap longitude into [-180.0, 180.0) so antimeridian values (e.g., 180.0 or 181.0)
    // map deterministically to the correct UTM zone.
    let norm_lon = (centroid_lon + 180.0).rem_euclid(360.0) - 180.0;
    let raw_zone = ((norm_lon + 180.0) / 6.0).floor() as i32 + 1;
    let mut zone = raw_zone.clamp(1, 60) as u32;
    // Standard UTM special zones for southwest Norway (32V) and Svalbard (31X/33X/35X/37X).
    if (56.0..64.0).contains(&lat) && (3.0..12.0).contains(&norm_lon) {
        zone = 32;
    } else if (72.0..84.0).contains(&lat) {
        if (0.0..9.0).contains(&norm_lon) {
            zone = 31;
        } else if (9.0..21.0).contains(&norm_lon) {
            zone = 33;
        } else if (21.0..33.0).contains(&norm_lon) {
            zone = 35;
        } else if (33.0..42.0).contains(&norm_lon) {
            zone = 37;
        }
    }
    let epsg = if lat >= 0.0 {
        32_600 + zone
    } else {
        32_700 + zone
    };
    let hemi = if lat >= 0.0 { "N" } else { "S" };
    RecommendedCrs {
        epsg,
        code: format!("EPSG:{epsg}"),
        kind: "utm".to_owned(),
        rationale: format!(
            "local UTM zone {zone}{hemi} computed from AOI centroid ({norm_lon:.3}, {lat:.3})"
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerticalDatumKind {
    Wgs84Ellipsoidal,
    ItrfEllipsoidal,
    Egm2008,
    Egm96,
    Navd88,
    Unknown,
}

impl VerticalDatumKind {
    pub fn is_geoid(self) -> bool {
        matches!(self, Self::Egm2008 | Self::Egm96 | Self::Navd88)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Wgs84Ellipsoidal => "WGS84_ELLIPSOIDAL",
            Self::ItrfEllipsoidal => "ITRF_ELLIPSOIDAL",
            Self::Egm2008 => "EGM2008",
            Self::Egm96 => "EGM96",
            Self::Navd88 => "NAVD88",
            Self::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassDirection {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SarSceneMeta {
    pub scene_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_direction: Option<PassDirection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_orbit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polarization: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub burst_start_delta_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub perp_baseline_m: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_coherence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_closure_median_rad: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase_closure_valid_pixels: Option<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpticalInputMeta {
    pub sensor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<String>,
    #[serde(default)]
    pub scale_factor_applied: bool,
    #[serde(default)]
    pub add_offset_applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nodata: Option<f64>,
    #[serde(default)]
    pub nodata_masked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_quantity: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PhysicsPreflightContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aoi_centroid_lon_lat: Option<(f64, f64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aoi_bbox_wgs84: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dem_vertical_datum: Option<VerticalDatumKind>,
    #[serde(default)]
    pub target_is_sar_or_gnss_ellipsoidal: bool,
    #[serde(default)]
    pub geoid_to_ellipsoid_applied: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proj_network_enabled: Option<bool>,
    #[serde(default)]
    pub sar_scenes: Vec<SarSceneMeta>,
    #[serde(default)]
    pub sar_interferometric_or_los_stack: bool,
    #[serde(default)]
    pub sar_explicit_2d_decomposition: bool,
    #[serde(default)]
    pub optical_inputs: Vec<OpticalInputMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_crs: Option<String>,
    #[serde(default)]
    pub is_discrete_classification: bool,
    #[serde(default)]
    pub multi_raster_grid_mismatch: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PostflightArtifactContext {
    pub rel_path: String,
    pub health_check: GeoComputeHealthCheck,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vertical_datum: Option<VerticalDatumKind>,
    #[serde(default)]
    pub is_cross_source_dem_diff: bool,
    #[serde(default)]
    pub is_constant_mask_expected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_quantity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sar_mean_coherence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sar_phase_closure_median_rad: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sar_phase_closure_valid_pixels: Option<usize>,
}

/// Evaluates all 4 scientific physics domains prior to script execution.
pub fn evaluate_preflight(ctx: &PhysicsPreflightContext) -> PhysicsGuardReport {
    let mut findings = Vec::new();
    let active_code = ctx
        .script_content
        .as_deref()
        .map(strip_python_comments)
        .unwrap_or_default();
    let lower = active_code.to_ascii_lowercase();

    check_vdatum_preflight(ctx, &lower, &mut findings);
    check_crs_preflight(ctx, &lower, &mut findings);
    check_sar_preflight(ctx, &lower, &mut findings);
    check_opt_preflight(ctx, &lower, &mut findings);

    PhysicsGuardReport::from_findings(findings)
}

/// Evaluates deterministic SAR metadata guardrails (`PHY-SAR-001..005`),
/// including TOPS burst synchronization (`|delta_t| >= 5.0 ms`) and wrapped
/// phase triplet closure (`median > 0.50 rad` with `valid_pixels > 100`).
pub fn evaluate_sar_preflight_metrics(
    sar_scenes: &[SarSceneMeta],
    sar_interferometric_or_los_stack: bool,
) -> PhysicsGuardReport {
    let ctx = PhysicsPreflightContext {
        sar_scenes: sar_scenes.to_vec(),
        sar_interferometric_or_los_stack,
        ..PhysicsPreflightContext::default()
    };
    evaluate_preflight(&ctx)
}

/// Evaluates post-flight artifact health summaries and physical invariants.
pub fn evaluate_postflight(artifacts: &[PostflightArtifactContext]) -> PhysicsGuardReport {
    let mut findings = Vec::new();
    for art in artifacts {
        check_artifact_postflight(art, &mut findings);
    }
    PhysicsGuardReport::from_findings(findings)
}

fn strip_python_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut triple = false;
    let mut is_docstring = false;
    let mut at_stmt_start = true;
    let mut paren_depth = 0usize;
    let mut prev_non_ws_is_backslash = false;

    while i < len {
        let b = bytes[i];
        if let Some(q) = quote {
            if triple {
                if b == b'\\' && i + 1 < len {
                    let ch = src[i + 1..].chars().next().unwrap_or(' ');
                    if is_docstring {
                        if ch == '\n' {
                            out.push('\n');
                        }
                    } else {
                        out.push('\\');
                        out.push(ch);
                    }
                    i += 1 + ch.len_utf8();
                    continue;
                }
                if i + 2 < len && bytes[i] == q && bytes[i + 1] == q && bytes[i + 2] == q {
                    if is_docstring {
                        out.push(' ');
                    } else {
                        out.push(q as char);
                        out.push(q as char);
                        out.push(q as char);
                    }
                    quote = None;
                    triple = false;
                    is_docstring = false;
                    i += 3;
                } else {
                    let ch = src[i..].chars().next().unwrap_or(' ');
                    if is_docstring {
                        if ch == '\n' {
                            out.push('\n');
                        }
                    } else {
                        out.push(ch);
                    }
                    i += ch.len_utf8();
                }
            } else {
                if b == b'\\' && i + 1 < len {
                    let ch = src[i + 1..].chars().next().unwrap_or(' ');
                    out.push('\\');
                    out.push(ch);
                    i += 1 + ch.len_utf8();
                    continue;
                }
                let ch = src[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                if b == q || b == b'\n' {
                    quote = None;
                }
                if b == b'\n' {
                    at_stmt_start = true;
                    prev_non_ws_is_backslash = false;
                }
                i += ch.len_utf8();
            }
        } else if b == b'#' {
            prev_non_ws_is_backslash = false;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
        } else if (b == b'"' || b == b'\'') && i + 2 < len && bytes[i + 1] == b && bytes[i + 2] == b
        {
            quote = Some(b);
            triple = true;
            is_docstring = at_stmt_start && paren_depth == 0;
            at_stmt_start = false;
            prev_non_ws_is_backslash = false;
            if is_docstring {
                out.push(' ');
            } else {
                out.push(b as char);
                out.push(b as char);
                out.push(b as char);
            }
            i += 3;
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
            triple = false;
            is_docstring = false;
            at_stmt_start = false;
            prev_non_ws_is_backslash = false;
            out.push(b as char);
            i += 1;
        } else {
            let ch = src[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            match ch {
                '\n' => {
                    at_stmt_start = !prev_non_ws_is_backslash;
                    prev_non_ws_is_backslash = false;
                }
                ' ' | '\t' | '\r' => {}
                '\\' => {
                    at_stmt_start = false;
                    prev_non_ws_is_backslash = true;
                }
                '(' | '[' | '{' => {
                    paren_depth = paren_depth.saturating_add(1);
                    at_stmt_start = false;
                    prev_non_ws_is_backslash = false;
                }
                ')' | ']' | '}' => {
                    paren_depth = paren_depth.saturating_sub(1);
                    at_stmt_start = false;
                    prev_non_ws_is_backslash = false;
                }
                _ => {
                    at_stmt_start = false;
                    prev_non_ws_is_backslash = false;
                }
            }
            i += ch.len_utf8();
        }
    }
    out
}

fn has_db_method_mean(lower_code: &str) -> bool {
    const PAT: &str = "db.mean(";
    let mut offset = 0usize;
    while let Some(rel) = lower_code[offset..].find(PAT) {
        let pos = offset + rel;
        let prev = lower_code[..pos].chars().next_back();
        if prev.is_none_or(|c| c == '_' || !c.is_alphanumeric()) {
            return true;
        }
        offset = pos + PAT.len();
    }
    false
}

fn line_enables_proj_network(line: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains("set_network_enabled(true)") {
        return true;
    }
    let Some(idx) = line.find("proj_network") else {
        return false;
    };
    let rest = &line[idx + "proj_network".len()..];
    let rhs = if let Some(eq) = rest.find('=') {
        &rest[eq + 1..]
    } else if let Some(comma) = rest.find(',') {
        &rest[comma + 1..]
    } else {
        return false;
    };
    let token = rhs
        .trim_start()
        .split([';', ',', ')', ']', ' ', '\t'])
        .next()
        .unwrap_or("")
        .trim_matches(|c| matches!(c, '"' | '\'' | '(' | ')'));
    matches!(token, "on" | "true" | "yes" | "1")
}

fn has_word_bounded_attr(haystack: &str, attr: &str) -> bool {
    let mut offset = 0usize;
    while let Some(pos) = haystack[offset..].find(attr) {
        let end = offset + pos + attr.len();
        let next_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
        if next_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn resolve_aoi_centroid_and_spans(
    ctx: &PhysicsPreflightContext,
) -> (Option<(f64, f64)>, Option<f64>, Option<f64>) {
    if let Some([min_lon, min_lat, max_lon, max_lat]) = ctx.aoi_bbox_wgs84 {
        if min_lon.is_finite() && min_lat.is_finite() && max_lon.is_finite() && max_lat.is_finite()
        {
            let lat_span = (max_lat - min_lat).abs();
            let (lon_span, mid_lon) = if min_lon > max_lon {
                let span = (180.0 - min_lon) + (max_lon + 180.0);
                let mid = ((min_lon + span * 0.5 + 180.0).rem_euclid(360.0)) - 180.0;
                (span, mid)
            } else {
                ((max_lon - min_lon).abs(), (min_lon + max_lon) * 0.5)
            };
            let centroid = ctx
                .aoi_centroid_lon_lat
                .unwrap_or((mid_lon, (min_lat + max_lat) * 0.5));
            return (Some(centroid), Some(lon_span), Some(lat_span));
        }
    }
    (ctx.aoi_centroid_lon_lat, None, None)
}

fn is_geographic_crs(crs: &str) -> bool {
    let upper = crs.trim().to_ascii_uppercase();
    upper == "EPSG:4326"
        || upper == "EPSG:4269"
        || upper == "OGC:CRS84"
        || upper == "CRS84"
        || upper.contains("EPSG:4326")
        || upper.contains("EPSG:4269")
        || upper.contains("OGC:CRS84")
}

fn check_vdatum_preflight(
    ctx: &PhysicsPreflightContext,
    lower_code: &str,
    findings: &mut Vec<PhysicsFinding>,
) {
    // PHY-VDATUM-003: PROJ_NETWORK=ON violation (statement-level check)
    let script_enables_proj_network = lower_code.lines().any(line_enables_proj_network);
    if ctx.proj_network_enabled == Some(true) || script_enables_proj_network {
        findings.push(PhysicsFinding {
            rule_id: "PHY-VDATUM-003".to_owned(),
            domain: PhysicsDomain::Vdatum,
            stage: if script_enables_proj_network {
                PhysicsStage::PreAst
            } else {
                PhysicsStage::PreMeta
            },
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({
                "proj_network_enabled": true,
                "script_enables_proj_network": script_enables_proj_network
            }),
            message: "PROJ_NETWORK=ON is forbidden in isolated scientific compute; offline vertical datum grids must be used with PROJ_NETWORK=OFF.".to_owned(),
            repair_hint: Some(RepairHint {
                action: "enforce_proj_network_off".to_owned(),
                target_symbol: Some("PROJ_NETWORK".to_owned()),
                suggested_snippet: Some(
                    "os.environ[\"PROJ_NETWORK\"] = \"OFF\"  # use local offline geoid grids"
                        .to_owned(),
                ),
                parameters: json!({ "proj_network": "OFF" }),
            }),
        });
    }

    // PHY-VDATUM-001: Geoid DEM combined with SAR/GNSS ellipsoidal height without conversion
    let meta_mismatch = ctx
        .dem_vertical_datum
        .is_some_and(VerticalDatumKind::is_geoid)
        && ctx.target_is_sar_or_gnss_ellipsoidal
        && !ctx.geoid_to_ellipsoid_applied;

    let script_mentions_geoid_dem = lower_code.contains("egm2008")
        || lower_code.contains("egm96")
        || lower_code.contains("navd88")
        || lower_code.contains("glo-30")
        || lower_code.contains("cop_dem")
        || lower_code.contains("srtm");
    let script_mentions_ellipsoidal = lower_code.contains("topo_phase")
        || lower_code.contains("slant_range")
        || lower_code.contains("rdr2geo")
        || lower_code.contains("geo2rdr")
        || lower_code.contains("ellipsoid")
        || lower_code.contains("gnss")
        || lower_code.contains("itrf")
        || lower_code.contains("radar_geometry")
        || lower_code.contains("height_above_ellipsoid");
    let script_has_vdatum_conversion = lower_code.contains("4979")
        || lower_code.contains("geoid_to_ellipsoid")
        || lower_code.contains("geoid_height")
        || lower_code.contains("undulation")
        || lower_code.contains("vgridshift")
        || lower_code.contains("egm2008_to_wgs84");
    let script_mismatch =
        script_mentions_geoid_dem && script_mentions_ellipsoidal && !script_has_vdatum_conversion;

    if meta_mismatch || script_mismatch {
        let datum_label = ctx
            .dem_vertical_datum
            .map_or("GEOID_DEM", VerticalDatumKind::as_str);
        findings.push(PhysicsFinding {
            rule_id: "PHY-VDATUM-001".to_owned(),
            domain: PhysicsDomain::Vdatum,
            stage: if meta_mismatch {
                PhysicsStage::PreMeta
            } else {
                PhysicsStage::PreAst
            },
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({
                "dem_vertical_datum": datum_label,
                "target_is_sar_or_gnss_ellipsoidal": ctx.target_is_sar_or_gnss_ellipsoidal || script_mentions_ellipsoidal,
                "geoid_to_ellipsoid_applied": false
            }),
            message: format!(
                "Vertical datum mismatch: orthometric geoid DEM ({datum_label}) combined with SAR/GNSS ellipsoidal heights (WGS84/ITRF) without geoid-to-ellipsoid conversion."
            ),
            repair_hint: Some(RepairHint {
                action: "convert_geoid_to_ellipsoid".to_owned(),
                target_symbol: Some("vertical_datum".to_owned()),
                suggested_snippet: Some(
                    "pyproj.Transformer.from_crs(\"EPSG:4326+3855\", \"EPSG:4979\", always_xy=True)  # with PROJ_NETWORK=OFF and local geoid grid"
                        .to_owned(),
                ),
                parameters: json!({
                    "source_srs": "EPSG:4326+3855",
                    "target_srs": "EPSG:4979",
                    "proj_network": "OFF"
                }),
            }),
        });
    }
}

fn check_crs_preflight(
    ctx: &PhysicsPreflightContext,
    lower_code: &str,
    findings: &mut Vec<PhysicsFinding>,
) {
    let (centroid, lon_span, lat_span) = resolve_aoi_centroid_and_spans(ctx);
    let rec = centroid.map_or_else(
        || RecommendedCrs {
            epsg: 6933,
            code: "EPSG:6933".to_owned(),
            kind: "equal_area".to_owned(),
            rationale: "default equal-area projection when AOI centroid is not specified"
                .to_owned(),
        },
        |(lon, lat)| recommend_metric_crs(lon, lat, lon_span),
    );

    // PHY-CRS-001: Geographic CRS (EPSG:4326 / CRS84 / degree units) used with metric ops
    let geo_crs_declared = ctx.input_crs.as_deref().is_some_and(is_geographic_crs)
        || lower_code.contains("epsg:4326")
        || lower_code.contains("epsg=4326")
        || lower_code.contains("crs=4326")
        || lower_code.contains("epsg:4269")
        || lower_code.contains("ogc:crs84");

    let matched_op = if has_word_bounded_attr(lower_code, ".area") {
        Some("geometry.area")
    } else if has_word_bounded_attr(lower_code, ".length") {
        Some("geometry.length")
    } else if lower_code.contains(".buffer(") {
        Some("geometry.buffer")
    } else if lower_code.contains(".distance(") {
        Some("geometry.distance")
    } else {
        None
    };
    let has_reprojection = lower_code.contains(".to_crs(")
        || lower_code.contains("reproject(")
        || lower_code.contains("reproject_match(")
        || lower_code.contains("estimate_utm_crs(")
        || lower_code.contains("transformer.from_crs(")
        || lower_code.contains("warpedvrt(")
        || lower_code.contains("gdal.warp(")
        || lower_code.contains("pyproj.geod(")
        || lower_code.contains("geod(")
        || lower_code.contains("geometry_area_perimeter(");

    if geo_crs_declared && !has_reprojection {
        if let Some(op_name) = matched_op {
            findings.push(PhysicsFinding {
                rule_id: "PHY-CRS-001".to_owned(),
                domain: PhysicsDomain::Crs,
                stage: PhysicsStage::PreAst,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: ctx.script_rel_path.clone(),
                observed: json!({
                    "crs": ctx.input_crs.as_deref().unwrap_or("EPSG:4326"),
                    "operation": op_name
                }),
                message: format!(
                    "Metric operation '{op_name}' invoked on geographic degree-unit CRS without reprojecting; results would be in degrees instead of meters. Reproject to {} first.",
                    rec.code
                ),
                repair_hint: Some(RepairHint {
                    action: "reproject_to_metric_crs".to_owned(),
                    target_symbol: Some(op_name.to_owned()),
                    suggested_snippet: Some(format!(
                        "gdf_metric = gdf.to_crs(epsg={})\n# run {op_name} on gdf_metric",
                        rec.epsg
                    )),
                    parameters: json!({
                        "recommended_epsg": rec.epsg,
                        "recommended_crs": rec.code,
                        "projection_kind": rec.kind,
                        "rationale": rec.rationale
                    }),
                }),
            });
        }
    }

    // PHY-CRS-002: Unweighted spatial mean on lat/lon geographic grid
    let has_lat_lon_mean = (lower_code.contains("mean(dim=")
        && (lower_code.contains("lat") || lower_code.contains("latitude")))
        || (geo_crs_declared
            && (lower_code.contains("np.mean(") || lower_code.contains("np.nanmean("))
            && (lower_code.contains("lat") || lower_code.contains("lon")));
    let has_cos_weighting = lower_code.contains("np.cos(")
        || lower_code.contains("math.cos(")
        || lower_code.contains(".weighted(")
        || has_reprojection;

    let high_lat = centroid.is_some_and(|(_, lat)| lat.abs() > 30.0);
    let wide_lat = lat_span.is_some_and(|span| span > 2.0);
    let very_wide_lat = lat_span.is_some_and(|span| span > 5.0);

    if has_lat_lon_mean && !has_cos_weighting && (high_lat || wide_lat || centroid.is_none()) {
        let severity = if very_wide_lat {
            GuardrailSeverity::Block
        } else {
            GuardrailSeverity::Warn
        };
        findings.push(PhysicsFinding {
            rule_id: "PHY-CRS-002".to_owned(),
            domain: PhysicsDomain::Crs,
            stage: PhysicsStage::PreAst,
            severity,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({
                "crs": ctx.input_crs.as_deref().unwrap_or("EPSG:4326"),
                "centroid_lat": centroid.map(|(_, lat)| lat),
                "lat_span_deg": lat_span,
                "cos_phi_weighted": false
            }),
            message: "Unweighted spatial mean over geographic lat/lon grid introduces meridian-convergence bias; apply cos(phi) latitude area weights or reproject to an equal-area CRS.".to_owned(),
            repair_hint: Some(RepairHint {
                action: "apply_cos_lat_weights".to_owned(),
                target_symbol: Some("spatial_mean".to_owned()),
                suggested_snippet: Some(
                    "weights = np.cos(np.deg2rad(ds[\"lat\"]))\narea_mean = ds.weighted(weights).mean(dim=[\"lat\", \"lon\"])"
                        .to_owned(),
                ),
                parameters: json!({
                    "recommended_equal_area_epsg": 6933,
                    "recommended_local_epsg": rec.epsg
                }),
            }),
        });
    }

    // PHY-CRS-004: Multi-raster grid mismatch
    if ctx.multi_raster_grid_mismatch {
        findings.push(PhysicsFinding {
            rule_id: "PHY-CRS-004".to_owned(),
            domain: PhysicsDomain::Crs,
            stage: PhysicsStage::PreMeta,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({ "multi_raster_grid_mismatch": true }),
            message: "Pixelwise multi-raster operation detected across rasters with mismatched shape, affine transform, or CRS.".to_owned(),
            repair_hint: Some(RepairHint {
                action: "reproject_match_grid".to_owned(),
                target_symbol: Some("rasterio.warp.reproject".to_owned()),
                suggested_snippet: Some(
                    "aligned = other_da.rio.reproject_match(reference_da)".to_owned(),
                ),
                parameters: json!({}),
            }),
        });
    }

    // PHY-CRS-005: Discrete classification raster averaged or interpolated with bilinear/cubic
    const DISCRETE_TOKENS: &[&str] = &[
        "worldcover",
        "dynamic_world",
        "landcover",
        "scl_band",
        "classification",
    ];
    let lines: Vec<&str> = lower_code.lines().collect();
    let invalid_discrete_op = if ctx.is_discrete_classification {
        lower_code.contains("resampling.bilinear")
            || lower_code.contains("resampling.cubic")
            || lower_code.contains(".mean(")
            || lower_code.contains("np.mean(")
            || lower_code.contains("np.nanmean(")
    } else {
        let has_discrete_resampling_violation = lines.iter().enumerate().any(|(idx, line)| {
            let has_bad_resamp =
                line.contains("resampling.bilinear") || line.contains("resampling.cubic");
            if !has_bad_resamp {
                return false;
            }
            let prev = idx
                .checked_sub(1)
                .and_then(|p| lines.get(p))
                .copied()
                .unwrap_or("");
            DISCRETE_TOKENS
                .iter()
                .any(|tok| line.contains(tok) || prev.contains(tok))
        });
        let has_discrete_mean_violation = lines.iter().any(|line| {
            DISCRETE_TOKENS.iter().any(|tok| {
                let method_pat = format!("{tok}.mean(");
                if line.contains(&method_pat) {
                    return true;
                }
                for fn_pat in [format!("np.mean({tok}"), format!("np.nanmean({tok}")] {
                    if let Some(pos) = line.find(&fn_pat) {
                        let tail = line[pos + fn_pat.len()..].trim_start();
                        // Allow boolean class-fraction masks like np.mean(scl_band == 6)
                        let is_bool_expr = tail.starts_with("==")
                            || tail.starts_with("!=")
                            || tail.starts_with('<')
                            || tail.starts_with('>');
                        if !is_bool_expr {
                            return true;
                        }
                    }
                }
                false
            })
        });
        has_discrete_resampling_violation || has_discrete_mean_violation
    };
    if invalid_discrete_op {
        findings.push(PhysicsFinding {
            rule_id: "PHY-CRS-005".to_owned(),
            domain: PhysicsDomain::Crs,
            stage: PhysicsStage::PreAst,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({ "discrete_classification": true }),
            message: "Continuous averaging or bilinear/cubic resampling is invalid for discrete classification rasters; use class histograms and Resampling.nearest or Resampling.mode.".to_owned(),
            repair_hint: Some(RepairHint {
                action: "use_nearest_resampling".to_owned(),
                target_symbol: Some("Resampling".to_owned()),
                suggested_snippet: Some("resampling=Resampling.nearest".to_owned()),
                parameters: json!({ "resampling": "nearest" }),
            }),
        });
    }
}

fn check_sar_preflight(
    ctx: &PhysicsPreflightContext,
    lower_code: &str,
    findings: &mut Vec<PhysicsFinding>,
) {
    // PHY-SAR-001: Mixing Ascending & Descending in the same interferometric/LOS stack
    let mut passes = BTreeSet::new();
    let mut orbits = BTreeSet::new();
    let mut polarizations = BTreeSet::new();

    for scene in &ctx.sar_scenes {
        if let Some(pass) = scene.pass_direction {
            passes.insert(pass);
        }
        if let Some(orb) = scene.relative_orbit {
            orbits.insert(orb);
        }
        if let Some(pol) = scene.polarization.as_deref() {
            let trimmed = pol.trim().to_ascii_uppercase();
            if !trimmed.is_empty() {
                polarizations.insert(trimmed);
            }
        }
    }

    if ctx.sar_interferometric_or_los_stack
        && !ctx.sar_explicit_2d_decomposition
        && passes.contains(&PassDirection::Ascending)
        && passes.contains(&PassDirection::Descending)
    {
        findings.push(PhysicsFinding {
            rule_id: "PHY-SAR-001".to_owned(),
            domain: PhysicsDomain::Sar,
            stage: PhysicsStage::PreMeta,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({
                "pass_directions": ["ascending", "descending"],
                "scene_count": ctx.sar_scenes.len()
            }),
            message: "Cannot mix Ascending and Descending SAR geometries in the same interferometric pair or LOS time-series stack without explicit 2D East/Up decomposition.".to_owned(),
            repair_hint: Some(RepairHint {
                action: "split_by_pass_direction".to_owned(),
                target_symbol: Some("pass_direction".to_owned()),
                suggested_snippet: Some(
                    "# Process ASCENDING and DESCENDING stacks independently before LOS-to-2D inversion"
                        .to_owned(),
                ),
                parameters: json!({ "required_grouping": ["pass_direction", "relative_orbit"] }),
            }),
        });
    }

    // PHY-SAR-002: Mixing different relative_orbit / track numbers
    if ctx.sar_interferometric_or_los_stack && orbits.len() > 1 {
        let orbit_list: Vec<u32> = orbits.iter().copied().collect();
        findings.push(PhysicsFinding {
            rule_id: "PHY-SAR-002".to_owned(),
            domain: PhysicsDomain::Sar,
            stage: PhysicsStage::PreMeta,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({
                "relative_orbits": orbit_list,
                "scene_count": ctx.sar_scenes.len()
            }),
            message: format!(
                "Cannot combine different relative_orbit tracks ({orbit_list:?}) in the same interferometric or LOS stack."
            ),
            repair_hint: Some(RepairHint {
                action: "group_by_relative_orbit".to_owned(),
                target_symbol: Some("relative_orbit".to_owned()),
                suggested_snippet: Some(
                    "# Filter stack to a single relative_orbit (prefer track with most unique acquisition dates)"
                        .to_owned(),
                ),
                parameters: json!({ "relative_orbits": orbit_list }),
            }),
        });
    }

    // PHY-SAR-004: Cross-polarization interferometric pair mismatch
    if ctx.sar_interferometric_or_los_stack && polarizations.len() > 1 {
        let pol_list: Vec<String> = polarizations.into_iter().collect();
        findings.push(PhysicsFinding {
            rule_id: "PHY-SAR-004".to_owned(),
            domain: PhysicsDomain::Sar,
            stage: PhysicsStage::PreMeta,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({ "polarizations": pol_list }),
            message: format!(
                "Interferometric stack mixes incompatible polarizations ({pol_list:?}); enforce co-pol consistency (e.g. VV-VV)."
            ),
            repair_hint: Some(RepairHint {
                action: "enforce_matching_polarization".to_owned(),
                target_symbol: Some("polarization".to_owned()),
                suggested_snippet: None,
                parameters: json!({ "polarizations": pol_list }),
            }),
        });
    }

    // PHY-SAR-003: Linear intensity vs dB logarithmic mixing
    let converts_db_to_linear = lower_code.lines().any(|line| {
        let has_pow10 = line.contains("10 **")
            || line.contains("10**")
            || line.contains("10.0 **")
            || line.contains("10.0**")
            || line.contains("np.power(10")
            || line.contains("pow(10");
        let has_div10 = line.contains("/ 10")
            || line.contains("/10")
            || line.contains("* 0.1")
            || line.contains("*0.1");
        has_pow10 && has_div10
    });
    let has_np_mean_db = lower_code.lines().any(|line| {
        for prefix in ["np.mean(", "np.nanmean("] {
            let mut off = 0usize;
            while let Some(pos) = line[off..].find(prefix) {
                let arg_start = off + pos + prefix.len();
                let arg = line[arg_start..]
                    .trim_start()
                    .split([',', ')', ' ', '[', '('])
                    .next()
                    .unwrap_or("");
                if arg == "db" || arg.ends_with("_db") {
                    return true;
                }
                off = arg_start;
            }
        }
        false
    });
    let has_db_mean = !converts_db_to_linear && (has_db_method_mean(lower_code) || has_np_mean_db);
    let mixes_linear_and_db = !converts_db_to_linear
        && (lower_code.contains("sigma0_db - sigma0_lin")
            || lower_code.contains("sigma0_lin - sigma0_db")
            || lower_code.contains("sigma0_db + sigma0_lin")
            || lower_code.contains("beta0_db - beta0_lin")
            || lower_code.contains("beta0_lin - beta0_db")
            || ((lower_code.contains("10 * np.log10(") || lower_code.contains("10*np.log10("))
                && (lower_code.contains(" + sigma0")
                    || lower_code.contains(" - sigma0")
                    || lower_code.contains(" + beta0")
                    || lower_code.contains(" - beta0"))
                && !lower_code.contains("_db")));

    if has_db_mean || mixes_linear_and_db {
        findings.push(PhysicsFinding {
            rule_id: "PHY-SAR-003".to_owned(),
            domain: PhysicsDomain::Sar,
            stage: PhysicsStage::PreAst,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({
                "direct_db_mean": has_db_mean,
                "linear_db_mixed_arithmetic": mixes_linear_and_db
            }),
            message: "Invalid SAR backscatter scale operation: averaging dB values directly or mixing linear intensity (sigma0/beta0) with logarithmic dB values violates radiometric physics.".to_owned(),
            repair_hint: Some(RepairHint {
                action: "convert_db_to_linear_before_averaging".to_owned(),
                target_symbol: Some("backscatter_db".to_owned()),
                suggested_snippet: Some(
                    "linear = np.power(10.0, backscatter_db * 0.1)\nmean_db = 10.0 * np.log10(np.nanmean(linear))"
                        .to_owned(),
                ),
                parameters: json!({}),
            }),
        });
    }

    // PHY-SAR-005: Burst synchronization, perpendicular baseline, coherence, phase closure
    for scene in &ctx.sar_scenes {
        if let Some(dt_ms) = scene.burst_start_delta_ms {
            if dt_ms.is_finite() && dt_ms.abs() >= 5.0 {
                findings.push(PhysicsFinding {
                    rule_id: "PHY-SAR-005".to_owned(),
                    domain: PhysicsDomain::Sar,
                    stage: PhysicsStage::PreMeta,
                    severity: GuardrailSeverity::Block,
                    artifact_rel_path: ctx.script_rel_path.clone(),
                    observed: json!({
                        "scene_id": scene.scene_id,
                        "burst_start_delta_ms": dt_ms,
                        "threshold_ms": 5.0
                    }),
                    message: format!(
                        "TOPS burst synchronization mismatch on '{}' (|delta_t| = {:.2} ms >= 5.0 ms).",
                        scene.scene_id,
                        dt_ms.abs()
                    ),
                    repair_hint: Some(RepairHint {
                        action: "drop_unsynchronized_burst_pair".to_owned(),
                        target_symbol: Some("burst_start_delta_ms".to_owned()),
                        suggested_snippet: None,
                        parameters: json!({ "max_delta_ms": 5.0 }),
                    }),
                });
            }
        }
        if let Some(b_perp) = scene.perp_baseline_m {
            if b_perp.is_finite() && b_perp.abs() > 250.0 {
                findings.push(PhysicsFinding {
                    rule_id: "PHY-SAR-005".to_owned(),
                    domain: PhysicsDomain::Sar,
                    stage: PhysicsStage::PreMeta,
                    severity: GuardrailSeverity::Warn,
                    artifact_rel_path: ctx.script_rel_path.clone(),
                    observed: json!({
                        "scene_id": scene.scene_id,
                        "perp_baseline_m": b_perp,
                        "warning_threshold_m": 250.0
                    }),
                    message: format!(
                        "Large perpendicular baseline on '{}' (|B_perp| = {:.1} m > 250 m); geometric decorrelation risk.",
                        scene.scene_id,
                        b_perp.abs()
                    ),
                    repair_hint: None,
                });
            }
        }
        if let Some(coh) = scene.mean_coherence {
            if !coh.is_finite() || !(-1e-5..=1.0 + 1e-5).contains(&coh) {
                findings.push(PhysicsFinding {
                    rule_id: "PHY-SAR-005".to_owned(),
                    domain: PhysicsDomain::Sar,
                    stage: PhysicsStage::PreMeta,
                    severity: GuardrailSeverity::Block,
                    artifact_rel_path: ctx.script_rel_path.clone(),
                    observed: json!({
                        "scene_id": scene.scene_id,
                        "mean_coherence": coh,
                        "expected_range": [0.0, 1.0]
                    }),
                    message: format!(
                        "Out-of-bounds mean interferometric coherence on '{}' ({coh}); physical coherence must lie within [0.0, 1.0].",
                        scene.scene_id
                    ),
                    repair_hint: Some(RepairHint {
                        action: "enforce_coherence_bounds".to_owned(),
                        target_symbol: Some("mean_coherence".to_owned()),
                        suggested_snippet: None,
                        parameters: json!({ "expected_range": [0.0, 1.0] }),
                    }),
                });
            } else if coh < 0.2 {
                findings.push(PhysicsFinding {
                    rule_id: "PHY-SAR-005".to_owned(),
                    domain: PhysicsDomain::Sar,
                    stage: PhysicsStage::PreMeta,
                    severity: GuardrailSeverity::Warn,
                    artifact_rel_path: ctx.script_rel_path.clone(),
                    observed: json!({
                        "scene_id": scene.scene_id,
                        "mean_coherence": coh,
                        "min_coherence": 0.2
                    }),
                    message: format!(
                        "Low mean interferometric coherence on '{}' ({coh:.3} < 0.20); phase unwrapping may be unreliable.",
                        scene.scene_id
                    ),
                    repair_hint: None,
                });
            }
        }
        if let Some(closure) = scene.phase_closure_median_rad {
            let sufficient_pixels = scene.phase_closure_valid_pixels.unwrap_or(200) > 100;
            if sufficient_pixels && closure.is_finite() && closure.abs() > 0.5 {
                findings.push(PhysicsFinding {
                    rule_id: "PHY-SAR-005".to_owned(),
                    domain: PhysicsDomain::Sar,
                    stage: PhysicsStage::PreMeta,
                    severity: GuardrailSeverity::Warn,
                    artifact_rel_path: ctx.script_rel_path.clone(),
                    observed: json!({
                        "scene_id": scene.scene_id,
                        "phase_closure_median_rad": closure,
                        "valid_pixels": scene.phase_closure_valid_pixels
                    }),
                    message: format!(
                        "Elevated wrapped phase-closure residual on '{}' (median = {:.3} rad > 0.50 rad); inspect triplet consistency before inversion.",
                        scene.scene_id,
                        closure.abs()
                    ),
                    repair_hint: None,
                });
            }
        }
    }
}

fn check_opt_preflight(
    ctx: &PhysicsPreflightContext,
    lower_code: &str,
    findings: &mut Vec<PhysicsFinding>,
) {
    // PHY-OPT-001: Missing L1/L2 scale_factor / add_offset calibration (metadata)
    for opt in &ctx.optical_inputs {
        let sensor = opt.sensor.to_ascii_lowercase();
        let is_s2_l2a =
            sensor.contains("sentinel-2") || sensor.contains("s2_l2a") || sensor.contains("s2_sr");
        let is_landsat_c2 = sensor.contains("landsat")
            && (sensor.contains("c2") || sensor.contains("collection_2") || sensor.contains("l2"));

        let s2_needs_offset = is_s2_l2a
            && opt
                .baseline
                .as_deref()
                .and_then(|b| b.trim().parse::<f64>().ok())
                .is_some_and(|v| v >= 4.0);

        if is_s2_l2a && (!opt.scale_factor_applied || (s2_needs_offset && !opt.add_offset_applied))
        {
            findings.push(PhysicsFinding {
                rule_id: "PHY-OPT-001".to_owned(),
                domain: PhysicsDomain::Opt,
                stage: PhysicsStage::PreMeta,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: ctx.script_rel_path.clone(),
                observed: json!({
                    "sensor": opt.sensor,
                    "baseline": opt.baseline,
                    "scale_factor_applied": opt.scale_factor_applied,
                    "add_offset_applied": opt.add_offset_applied
                }),
                message: "Sentinel-2 L2A reflectance requires scale_factor=0.0001 (and BOA_ADD_OFFSET=-0.1 / -1000 DN for processing baseline >= 04.00).".to_owned(),
                repair_hint: Some(RepairHint {
                    action: "apply_s2_l2a_calibration".to_owned(),
                    target_symbol: Some("reflectance".to_owned()),
                    suggested_snippet: Some(
                        "refl = (dn.astype(np.float32) - 1000.0) * 0.0001  # S2 L2A PB >= 04.00"
                            .to_owned(),
                    ),
                    parameters: json!({ "scale_factor": 0.0001, "add_offset": -0.1 }),
                }),
            });
        } else if is_landsat_c2 && (!opt.scale_factor_applied || !opt.add_offset_applied) {
            findings.push(PhysicsFinding {
                rule_id: "PHY-OPT-001".to_owned(),
                domain: PhysicsDomain::Opt,
                stage: PhysicsStage::PreMeta,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: ctx.script_rel_path.clone(),
                observed: json!({
                    "sensor": opt.sensor,
                    "scale_factor_applied": opt.scale_factor_applied,
                    "add_offset_applied": opt.add_offset_applied
                }),
                message: "Landsat Collection 2 Level-2 requires radiometric scale_factor and add_offset calibration (SR = DN * 0.0000275 - 0.2; ST_C = DN * 0.00341802 + 149.0 - 273.15).".to_owned(),
                repair_hint: Some(RepairHint {
                    action: "apply_landsat_c2_calibration".to_owned(),
                    target_symbol: Some("sr_band".to_owned()),
                    suggested_snippet: Some(
                        "sr = dn.astype(np.float32) * 0.0000275 - 0.2".to_owned(),
                    ),
                    parameters: json!({ "scale_factor": 0.0000275, "add_offset": -0.2 }),
                }),
            });
        }

        // PHY-OPT-002: Unmasked NoData declared in metadata
        if opt.nodata.is_some() && !opt.nodata_masked {
            findings.push(PhysicsFinding {
                rule_id: "PHY-OPT-002".to_owned(),
                domain: PhysicsDomain::Opt,
                stage: PhysicsStage::PreMeta,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: ctx.script_rel_path.clone(),
                observed: json!({
                    "sensor": opt.sensor,
                    "nodata": opt.nodata,
                    "nodata_masked": false
                }),
                message: "Source optical raster declares NoData value but masking is not applied prior to statistics.".to_owned(),
                repair_hint: Some(RepairHint {
                    action: "mask_nodata".to_owned(),
                    target_symbol: Some("rasterio.open".to_owned()),
                    suggested_snippet: Some(
                        "arr = src.read(1, masked=True).filled(np.nan)".to_owned(),
                    ),
                    parameters: json!({ "nodata": opt.nodata }),
                }),
            });
        }
    }

    // PHY-OPT-001 (static script check when optical_inputs metadata is not populated)
    if ctx.optical_inputs.is_empty() {
        let mentions_s2_or_landsat = lower_code.contains("sentinel-2")
            || lower_code.contains("s2_l2a")
            || lower_code.contains("s2_sr")
            || lower_code.contains("landsat")
            || lower_code.contains("sr_b4")
            || lower_code.contains("st_b10");
        let computes_physical_product = lower_code.contains("reflectance")
            || lower_code.contains("surface_temp")
            || lower_code.contains("lst_c");
        let has_calibration = lower_code.contains("0.0001")
            || lower_code.contains("1e-4")
            || lower_code.contains("0.0000275")
            || lower_code.contains("2.75e-5")
            || lower_code.contains("0.00341802")
            || lower_code.contains("scale_factor")
            || lower_code.contains("add_offset");
        if mentions_s2_or_landsat && computes_physical_product && !has_calibration {
            findings.push(PhysicsFinding {
                rule_id: "PHY-OPT-001".to_owned(),
                domain: PhysicsDomain::Opt,
                stage: PhysicsStage::PreAst,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: ctx.script_rel_path.clone(),
                observed: json!({ "calibration_detected": false }),
                message: "Optical L2 script computes physical reflectance or surface temperature without applying sensor scale_factor/add_offset calibration.".to_owned(),
                repair_hint: Some(RepairHint {
                    action: "apply_optical_scale_offset".to_owned(),
                    target_symbol: Some("scale_factor".to_owned()),
                    suggested_snippet: Some(
                        "# Sentinel-2 L2A: (dn - 1000.0) * 0.0001 | Landsat C2 SR: dn * 0.0000275 - 0.2"
                            .to_owned(),
                    ),
                    parameters: json!({}),
                }),
            });
        }
    }

    // PHY-OPT-004: Forbidden unsafe serialization (`pickle`, `_pickle`, `dill`,
    // `joblib.load`, `read_pickle`, `allow_pickle=True`, `marshal`, `shelve`,
    // `torch.load(..., weights_only=False)` or bare `torch.load` without `weights_only=True`)
    let uses_pickle = lower_code.contains("import pickle")
        || lower_code.contains("from pickle ")
        || lower_code.contains("pickle.load")
        || lower_code.contains("pickle.dump")
        || lower_code.contains("import _pickle")
        || lower_code.contains("from _pickle ")
        || lower_code.contains("_pickle.load")
        || lower_code.contains("_pickle.dump")
        || lower_code.contains("import dill")
        || lower_code.contains("from dill ")
        || lower_code.contains("dill.load")
        || lower_code.contains("dill.dump")
        || lower_code.contains("joblib.load(")
        || lower_code.contains("read_pickle(")
        || lower_code.contains("allow_pickle=true")
        || lower_code.contains("allow_pickle = true")
        || lower_code.contains("import marshal")
        || lower_code.contains("import shelve");
    let unsafe_torch_load = lower_code.contains("torch.load(")
        && (lower_code.contains("weights_only=false")
            || lower_code.contains("weights_only = false")
            || (!lower_code.contains("weights_only=true")
                && !lower_code.contains("weights_only = true")));

    if uses_pickle || unsafe_torch_load {
        findings.push(PhysicsFinding {
            rule_id: "PHY-OPT-004".to_owned(),
            domain: PhysicsDomain::Opt,
            stage: PhysicsStage::PreAst,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: ctx.script_rel_path.clone(),
            observed: json!({
                "uses_pickle_or_marshal": uses_pickle,
                "unsafe_torch_load": unsafe_torch_load
            }),
            message: "Unsafe serialization detected (pickle/marshal/shelve or torch.load without weights_only=True); use JSON, GeoTIFF, HDF5, Parquet, or torch.load(..., weights_only=True).".to_owned(),
            repair_hint: Some(RepairHint {
                action: "replace_unsafe_serialization".to_owned(),
                target_symbol: Some(if unsafe_torch_load {
                    "torch.load".to_owned()
                } else {
                    "pickle".to_owned()
                }),
                suggested_snippet: Some(if unsafe_torch_load {
                    "state = torch.load(path, map_location=\"cpu\", weights_only=True)".to_owned()
                } else {
                    "json.dump(payload, fh)  # or save scientific arrays as GeoTIFF / HDF5 / Parquet"
                        .to_owned()
                }),
                parameters: json!({}),
            }),
        });
    }
}

fn check_artifact_postflight(art: &PostflightArtifactContext, findings: &mut Vec<PhysicsFinding>) {
    let hc = &art.health_check;

    // PHY-CRS-003: Missing CRS on produced geospatial artifact
    let missing_crs = hc.crs.as_deref().is_none_or(|c| c.trim().is_empty())
        || hc.warnings.iter().any(|w| w == "MISSING_CRS");
    if missing_crs {
        findings.push(PhysicsFinding {
            rule_id: "PHY-CRS-003".to_owned(),
            domain: PhysicsDomain::Crs,
            stage: PhysicsStage::PostProbe,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: Some(art.rel_path.clone()),
            observed: json!({ "crs": hc.crs }),
            message: format!(
                "Output artifact '{}' is missing CRS metadata and cannot be safely registered.",
                art.rel_path
            ),
            repair_hint: Some(RepairHint {
                action: "preserve_source_crs".to_owned(),
                target_symbol: Some("rasterio.open".to_owned()),
                suggested_snippet: Some(
                    "profile = src.profile.copy()\nwith rasterio.open(out_path, \"w\", **profile) as dst: ..."
                        .to_owned(),
                ),
                parameters: json!({}),
            }),
        });
    }

    // PHY-VDATUM-002: Missing vertical datum on cross-source DEM differencing output
    if art.is_cross_source_dem_diff
        && matches!(art.vertical_datum, None | Some(VerticalDatumKind::Unknown))
    {
        findings.push(PhysicsFinding {
            rule_id: "PHY-VDATUM-002".to_owned(),
            domain: PhysicsDomain::Vdatum,
            stage: PhysicsStage::PostProbe,
            severity: GuardrailSeverity::Warn,
            artifact_rel_path: Some(art.rel_path.clone()),
            observed: json!({ "vertical_datum": null, "is_cross_source_dem_diff": true }),
            message: format!(
                "Cross-source DEM difference '{}' lacks explicit vertical datum metadata; verify both source DEMs share the same datum (e.g. EGM2008 vs EGM96).",
                art.rel_path
            ),
            repair_hint: None,
        });
    }

    // PHY-OPT-003: Degenerate output (`ALL_NODATA`, `CONSTANT_ARRAY`, `valid_fraction < 0.05`)
    let is_all_nodata = hc.valid_fraction <= 0.0 || hc.warnings.iter().any(|w| w == "ALL_NODATA");
    let is_constant = !art.is_constant_mask_expected
        && (hc.warnings.iter().any(|w| w == "CONSTANT_ARRAY")
            || hc.stats.as_ref().is_some_and(|s| match (s.min, s.max) {
                (Some(lo), Some(hi)) => (hi - lo).abs() == 0.0,
                _ => false,
            }));

    if is_all_nodata || is_constant || hc.valid_fraction < 0.05 {
        let reason = if is_all_nodata {
            "ALL_NODATA"
        } else if is_constant {
            "CONSTANT_ARRAY"
        } else {
            "LOW_VALID_FRACTION"
        };
        findings.push(PhysicsFinding {
            rule_id: "PHY-OPT-003".to_owned(),
            domain: PhysicsDomain::Opt,
            stage: PhysicsStage::PostProbe,
            severity: GuardrailSeverity::Block,
            artifact_rel_path: Some(art.rel_path.clone()),
            observed: json!({
                "reason": reason,
                "valid_fraction": hc.valid_fraction,
                "nan_fraction": hc.nan_fraction,
                "warnings": hc.warnings
            }),
            message: format!(
                "Degenerate output '{}' detected ({reason}, valid_fraction={:.4}); verify AOI overlap, cloud mask thresholds, or division-by-zero.",
                art.rel_path, hc.valid_fraction
            ),
            repair_hint: Some(RepairHint {
                action: "inspect_aoi_and_mask".to_owned(),
                target_symbol: Some(art.rel_path.clone()),
                suggested_snippet: None,
                parameters: json!({ "valid_fraction": hc.valid_fraction, "reason": reason }),
            }),
        });
    } else if hc.valid_fraction < 0.20 {
        findings.push(PhysicsFinding {
            rule_id: "PHY-OPT-003".to_owned(),
            domain: PhysicsDomain::Opt,
            stage: PhysicsStage::PostProbe,
            severity: GuardrailSeverity::Warn,
            artifact_rel_path: Some(art.rel_path.clone()),
            observed: json!({
                "valid_fraction": hc.valid_fraction,
                "threshold": 0.20
            }),
            message: format!(
                "Low valid pixel coverage on '{}' (valid_fraction={:.3} < 0.20); disclose partial coverage in summary.",
                art.rel_path, hc.valid_fraction
            ),
            repair_hint: None,
        });
    }

    // PHY-OPT-002: Unmasked NoData contaminating output statistics
    if let (Some(nd), Some(stats)) = (hc.nodata, hc.stats.as_ref()) {
        if nd.is_finite() {
            let eps = f64::EPSILON * nd.abs().max(1.0) * 16.0;
            let min_hit = stats.min.is_some_and(|v| (v - nd).abs() <= eps);
            let max_hit = stats.max.is_some_and(|v| (v - nd).abs() <= eps);
            if min_hit || max_hit {
                findings.push(PhysicsFinding {
                    rule_id: "PHY-OPT-002".to_owned(),
                    domain: PhysicsDomain::Opt,
                    stage: PhysicsStage::PostProbe,
                    severity: GuardrailSeverity::Block,
                    artifact_rel_path: Some(art.rel_path.clone()),
                    observed: json!({
                        "nodata": nd,
                        "min": stats.min,
                        "max": stats.max
                    }),
                    message: format!(
                        "Unmasked NoData value ({nd}) contaminated output statistics for '{}'.",
                        art.rel_path
                    ),
                    repair_hint: Some(RepairHint {
                        action: "mask_nodata".to_owned(),
                        target_symbol: Some(art.rel_path.clone()),
                        suggested_snippet: Some(
                            "arr = src.read(1, masked=True).filled(np.nan)".to_owned(),
                        ),
                        parameters: json!({ "nodata": nd }),
                    }),
                });
            }
        }
    }

    // PHY-OPT-001 (post-flight physical range check)
    if let (Some(qty), Some(stats)) = (art.physical_quantity.as_deref(), hc.stats.as_ref()) {
        let bounds = match qty.to_ascii_lowercase().as_str() {
            "reflectance" | "sr" | "boa_reflectance" => Some((-0.2_f64, 1.5_f64)),
            "surface_temperature_c" | "lst_c" => Some((-90.0_f64, 85.0_f64)),
            "ndvi" | "ndwi" | "ndbi" => Some((-1.05_f64, 1.05_f64)),
            _ => None,
        };
        if let Some((lo_bound, hi_bound)) = bounds {
            let out_of_range =
                stats.min.is_some_and(|v| v < lo_bound) || stats.max.is_some_and(|v| v > hi_bound);
            if out_of_range {
                findings.push(PhysicsFinding {
                    rule_id: "PHY-OPT-001".to_owned(),
                    domain: PhysicsDomain::Opt,
                    stage: PhysicsStage::PostProbe,
                    severity: GuardrailSeverity::Block,
                    artifact_rel_path: Some(art.rel_path.clone()),
                    observed: json!({
                        "physical_quantity": qty,
                        "min": stats.min,
                        "max": stats.max,
                        "expected_range": [lo_bound, hi_bound]
                    }),
                    message: format!(
                        "Physical range violation for {qty} in '{}': observed [{:?}, {:?}] exceeds [{lo_bound}, {hi_bound}] (likely missing scale_factor/add_offset).",
                        art.rel_path, stats.min, stats.max
                    ),
                    repair_hint: Some(RepairHint {
                        action: "apply_optical_scale_offset".to_owned(),
                        target_symbol: Some(qty.to_owned()),
                        suggested_snippet: None,
                        parameters: json!({ "expected_range": [lo_bound, hi_bound] }),
                    }),
                });
            }
        }
    }

    // PHY-SAR-005 (post-flight coherence & phase-closure sanity checks)
    if let (Some(qty), Some(stats)) = (art.physical_quantity.as_deref(), hc.stats.as_ref()) {
        let is_coherence = matches!(
            qty.to_ascii_lowercase().as_str(),
            "coherence" | "insar_coherence" | "interferometric_coherence"
        );
        let out_of_range = stats.min.is_some_and(|v| !v.is_finite() || v < -1e-5)
            || stats.max.is_some_and(|v| !v.is_finite() || v > 1.0 + 1e-5);
        if is_coherence && out_of_range {
            findings.push(PhysicsFinding {
                rule_id: "PHY-SAR-005".to_owned(),
                domain: PhysicsDomain::Sar,
                stage: PhysicsStage::PostProbe,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: Some(art.rel_path.clone()),
                observed: json!({
                    "physical_quantity": qty,
                    "min": stats.min,
                    "max": stats.max,
                    "expected_range": [0.0, 1.0]
                }),
                message: format!(
                    "Physical range violation for {qty} in '{}': observed [{:?}, {:?}] exceeds [0.0, 1.0].",
                    art.rel_path, stats.min, stats.max
                ),
                repair_hint: Some(RepairHint {
                    action: "enforce_coherence_bounds".to_owned(),
                    target_symbol: Some(qty.to_owned()),
                    suggested_snippet: None,
                    parameters: json!({ "expected_range": [0.0, 1.0] }),
                }),
            });
        }
    }
    if let Some(coh) = art.sar_mean_coherence {
        if !coh.is_finite() || !(-1e-5..=1.0 + 1e-5).contains(&coh) {
            findings.push(PhysicsFinding {
                rule_id: "PHY-SAR-005".to_owned(),
                domain: PhysicsDomain::Sar,
                stage: PhysicsStage::PostProbe,
                severity: GuardrailSeverity::Block,
                artifact_rel_path: Some(art.rel_path.clone()),
                observed: json!({
                    "mean_coherence": coh,
                    "expected_range": [0.0, 1.0]
                }),
                message: format!(
                    "Post-flight SAR coherence on '{}' ({coh}) falls outside physical bounds [0.0, 1.0].",
                    art.rel_path
                ),
                repair_hint: Some(RepairHint {
                    action: "enforce_coherence_bounds".to_owned(),
                    target_symbol: Some("sar_mean_coherence".to_owned()),
                    suggested_snippet: None,
                    parameters: json!({ "expected_range": [0.0, 1.0] }),
                }),
            });
        } else if coh < 0.2 {
            findings.push(PhysicsFinding {
                rule_id: "PHY-SAR-005".to_owned(),
                domain: PhysicsDomain::Sar,
                stage: PhysicsStage::PostProbe,
                severity: GuardrailSeverity::Warn,
                artifact_rel_path: Some(art.rel_path.clone()),
                observed: json!({ "mean_coherence": coh, "min_coherence": 0.2 }),
                message: format!(
                    "Post-flight SAR coherence on '{}' is below 0.20 ({coh:.3}).",
                    art.rel_path
                ),
                repair_hint: None,
            });
        }
    }
    if let Some(closure) = art.sar_phase_closure_median_rad {
        let sufficient = art.sar_phase_closure_valid_pixels.unwrap_or(200) > 100;
        if sufficient && closure.is_finite() && closure.abs() > 0.5 {
            findings.push(PhysicsFinding {
                rule_id: "PHY-SAR-005".to_owned(),
                domain: PhysicsDomain::Sar,
                stage: PhysicsStage::PostProbe,
                severity: GuardrailSeverity::Warn,
                artifact_rel_path: Some(art.rel_path.clone()),
                observed: json!({
                    "phase_closure_median_rad": closure,
                    "valid_pixels": art.sar_phase_closure_valid_pixels
                }),
                message: format!(
                    "Post-flight wrapped phase-closure median on '{}' exceeds 0.50 rad ({:.3} rad).",
                    art.rel_path,
                    closure.abs()
                ),
                repair_hint: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo_compute::GeoComputeStats;

    fn healthy_check(
        crs: Option<&str>,
        valid_fraction: f64,
        min: f64,
        max: f64,
    ) -> GeoComputeHealthCheck {
        GeoComputeHealthCheck {
            crs: crs.map(str::to_owned),
            shape: vec![1, 64, 64],
            dtype: Some("float32".to_owned()),
            nodata: Some(-9999.0),
            valid_fraction,
            nan_fraction: 1.0 - valid_fraction,
            stats: Some(GeoComputeStats {
                min: Some(min),
                p2: Some(min),
                p50: Some((min + max) * 0.5),
                p98: Some(max),
                max: Some(max),
            }),
            warnings: vec![],
        }
    }

    #[test]
    fn utm_epsg_recommendation_covers_north_south_polar_wide_and_antimeridian() {
        // Northern hemisphere: Tokyo (~139.7E, 35.7N) -> Zone 54N = EPSG:32654
        let tokyo = recommend_metric_crs(139.7, 35.7, None);
        assert_eq!(tokyo.epsg, 32654);
        assert_eq!(tokyo.code, "EPSG:32654");

        // Southern hemisphere: Sydney (~151.2E, -33.9S) -> Zone 56S = EPSG:32756
        let sydney = recommend_metric_crs(151.2, -33.9, None);
        assert_eq!(sydney.epsg, 32756);

        // Western Northern hemisphere: San Francisco (-122.4W, 37.8N) -> Zone 10N = EPSG:32610
        let sf = recommend_metric_crs(-122.4, 37.8, None);
        assert_eq!(sf.epsg, 32610);

        // Antimeridian east (+179.9E, -16.5S) -> Zone 60S = EPSG:32760
        let fiji_e = recommend_metric_crs(179.9, -16.5, None);
        assert_eq!(fiji_e.epsg, 32760);

        // Antimeridian west (-179.9W, -16.5S) -> Zone 1S = EPSG:32701
        let fiji_w = recommend_metric_crs(-179.9, -16.5, None);
        assert_eq!(fiji_w.epsg, 32701);

        // Wrapped antimeridian (+181.0 -> -179.0) -> Zone 1N = EPSG:32601
        let wrapped = recommend_metric_crs(181.0, 10.0, None);
        assert_eq!(wrapped.epsg, 32601);

        // Polar North / South
        assert_eq!(recommend_metric_crs(15.0, 86.0, None).epsg, 3413);
        assert_eq!(recommend_metric_crs(15.0, -82.0, None).epsg, 3031);

        // Multi-zone wide AOI -> Equal-Area EPSG:6933
        assert_eq!(recommend_metric_crs(10.0, 45.0, Some(20.0)).epsg, 6933);
    }

    #[test]
    fn vdatum_rules_block_geoid_sar_mismatch_and_proj_network_on_and_pass_when_converted() {
        let bad_ctx = PhysicsPreflightContext {
            script_rel_path: Some("scripts/topo_phase.py".into()),
            script_content: Some("os.environ['PROJ_NETWORK'] = 'ON'\n".into()),
            dem_vertical_datum: Some(VerticalDatumKind::Egm2008),
            target_is_sar_or_gnss_ellipsoidal: true,
            geoid_to_ellipsoid_applied: false,
            proj_network_enabled: Some(true),
            ..Default::default()
        };
        let report = evaluate_preflight(&bad_ctx);
        assert!(report.has_blocking());
        let ids = report.rule_ids();
        assert!(ids.contains(&"PHY-VDATUM-001".to_owned()));
        assert!(ids.contains(&"PHY-VDATUM-003".to_owned()));

        let clean_ctx = PhysicsPreflightContext {
            script_rel_path: Some("scripts/topo_phase.py".into()),
            script_content: Some("os.environ['PROJ_NETWORK'] = 'OFF'\n".into()),
            dem_vertical_datum: Some(VerticalDatumKind::Egm2008),
            target_is_sar_or_gnss_ellipsoidal: true,
            geoid_to_ellipsoid_applied: true,
            proj_network_enabled: Some(false),
            ..Default::default()
        };
        let clean = evaluate_preflight(&clean_ctx);
        assert!(clean.passed, "{clean:?}");
        assert!(clean.findings.is_empty());

        // Post-flight PHY-VDATUM-002 warning on cross-source DEM diff missing vertical datum
        let post = evaluate_postflight(&[PostflightArtifactContext {
            rel_path: "scratch/outputs/dem_diff.tif".into(),
            health_check: healthy_check(Some("EPSG:32648"), 0.9, -2.5, 4.0),
            vertical_datum: None,
            is_cross_source_dem_diff: true,
            is_constant_mask_expected: false,
            physical_quantity: None,
            sar_mean_coherence: None,
            sar_phase_closure_median_rad: None,
            sar_phase_closure_valid_pixels: None,
        }]);
        assert!(post.passed);
        assert!(post.has_warnings());
        assert!(post.rule_ids().contains(&"PHY-VDATUM-002".to_owned()));
    }

    #[test]
    fn crs_rules_block_4326_metric_ops_warn_unweighted_mean_and_pass_clean_reprojected() {
        let bad_area = PhysicsPreflightContext {
            script_rel_path: Some("scripts/area.py".into()),
            script_content: Some(
                "gdf = gpd.read_file('a.geojson')\ngdf = gdf.set_crs('EPSG:4326')\narea = gdf.area\n"
                    .into(),
            ),
            aoi_centroid_lon_lat: Some((114.3, 30.6)),
            ..Default::default()
        };
        let r_area = evaluate_preflight(&bad_area);
        assert!(r_area.has_blocking());
        assert_eq!(r_area.findings[0].rule_id, "PHY-CRS-001");
        assert_eq!(
            r_area.findings[0].repair_hint.as_ref().unwrap().parameters["recommended_epsg"],
            json!(32650)
        );

        let clean_area = PhysicsPreflightContext {
            script_rel_path: Some("scripts/area.py".into()),
            script_content: Some(
                "gdf = gpd.read_file('a.geojson').set_crs('EPSG:4326')\narea = gdf.to_crs(epsg=32650).area\n"
                    .into(),
            ),
            aoi_centroid_lon_lat: Some((114.3, 30.6)),
            ..Default::default()
        };
        assert!(evaluate_preflight(&clean_area).passed);

        // PHY-CRS-002: unweighted spatial mean at high latitude
        let bad_mean = PhysicsPreflightContext {
            script_rel_path: Some("scripts/temp.py".into()),
            script_content: Some("avg = ds.mean(dim=['lat', 'lon'])\n".into()),
            aoi_centroid_lon_lat: Some((10.0, 55.0)),
            aoi_bbox_wgs84: Some([8.0, 53.0, 12.0, 56.0]),
            ..Default::default()
        };
        let r_mean = evaluate_preflight(&bad_mean);
        assert!(r_mean.has_warnings());
        assert!(r_mean.rule_ids().contains(&"PHY-CRS-002".to_owned()));

        let clean_mean = PhysicsPreflightContext {
            script_rel_path: Some("scripts/temp.py".into()),
            script_content: Some(
                "weights = np.cos(np.deg2rad(ds['lat']))\navg = ds.weighted(weights).mean(dim=['lat', 'lon'])\n"
                    .into(),
            ),
            aoi_centroid_lon_lat: Some((10.0, 55.0)),
            aoi_bbox_wgs84: Some([8.0, 53.0, 12.0, 56.0]),
            ..Default::default()
        };
        assert!(evaluate_preflight(&clean_mean).findings.is_empty());

        // PHY-CRS-004 & PHY-CRS-005
        let grid_and_discrete = PhysicsPreflightContext {
            script_rel_path: Some("scripts/lc.py".into()),
            script_content: Some("out = ds.read(1, resampling=Resampling.bilinear)\n".into()),
            is_discrete_classification: true,
            multi_raster_grid_mismatch: true,
            ..Default::default()
        };
        let r_gd = evaluate_preflight(&grid_and_discrete);
        assert!(r_gd.rule_ids().contains(&"PHY-CRS-004".to_owned()));
        assert!(r_gd.rule_ids().contains(&"PHY-CRS-005".to_owned()));
    }

    #[test]
    fn sar_rules_block_pass_orbit_db_pol_and_burst_sync_violations_and_pass_clean_stack() {
        let bad_sar = PhysicsPreflightContext {
            script_rel_path: Some("scripts/insar_stack.py".into()),
            script_content: Some("avg_db = sigma0_db.mean()\n".into()),
            sar_interferometric_or_los_stack: true,
            sar_scenes: vec![
                SarSceneMeta {
                    scene_id: "S1A_1".into(),
                    pass_direction: Some(PassDirection::Ascending),
                    relative_orbit: Some(113),
                    polarization: Some("VV".into()),
                    burst_start_delta_ms: Some(6.2),
                    perp_baseline_m: Some(280.0),
                    mean_coherence: Some(0.14),
                    phase_closure_median_rad: Some(0.72),
                    phase_closure_valid_pixels: Some(450),
                },
                SarSceneMeta {
                    scene_id: "S1A_2".into(),
                    pass_direction: Some(PassDirection::Descending),
                    relative_orbit: Some(40),
                    polarization: Some("VH".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let report = evaluate_preflight(&bad_sar);
        assert!(report.has_blocking());
        let ids = report.rule_ids();
        assert!(ids.contains(&"PHY-SAR-001".to_owned()));
        assert!(ids.contains(&"PHY-SAR-002".to_owned()));
        assert!(ids.contains(&"PHY-SAR-003".to_owned()));
        assert!(ids.contains(&"PHY-SAR-004".to_owned()));
        assert!(ids.contains(&"PHY-SAR-005".to_owned()));

        let clean_sar = PhysicsPreflightContext {
            script_rel_path: Some("scripts/insar_stack.py".into()),
            script_content: Some(
                "lin = np.power(10.0, sigma0_db / 10.0)\navg_db = 10.0 * np.log10(np.nanmean(lin))\n"
                    .into(),
            ),
            sar_interferometric_or_los_stack: true,
            sar_scenes: vec![
                SarSceneMeta {
                    scene_id: "S1A_1".into(),
                    pass_direction: Some(PassDirection::Ascending),
                    relative_orbit: Some(113),
                    polarization: Some("VV".into()),
                    burst_start_delta_ms: Some(1.1),
                    perp_baseline_m: Some(85.0),
                    mean_coherence: Some(0.68),
                    phase_closure_median_rad: Some(0.08),
                    phase_closure_valid_pixels: Some(500),
                },
                SarSceneMeta {
                    scene_id: "S1A_2".into(),
                    pass_direction: Some(PassDirection::Ascending),
                    relative_orbit: Some(113),
                    polarization: Some("VV".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let clean = evaluate_preflight(&clean_sar);
        assert!(clean.passed, "{clean:?}");
        assert!(clean.findings.is_empty());
    }

    #[test]
    fn opt_rules_catch_missing_calibration_unmasked_nodata_degenerate_outputs_and_pickle_torch() {
        let bad_pre = PhysicsPreflightContext {
            script_rel_path: Some("scripts/opt.py".into()),
            script_content: Some(
                "import pickle\nmodel = torch.load('m.pt', weights_only=False)\n".into(),
            ),
            optical_inputs: vec![OpticalInputMeta {
                sensor: "sentinel-2-l2a".into(),
                baseline: Some("05.09".into()),
                scale_factor_applied: false,
                add_offset_applied: false,
                nodata: Some(0.0),
                nodata_masked: false,
                physical_quantity: Some("reflectance".into()),
            }],
            ..Default::default()
        };
        let pre = evaluate_preflight(&bad_pre);
        assert!(pre.has_blocking());
        let pre_ids = pre.rule_ids();
        assert!(pre_ids.contains(&"PHY-OPT-001".to_owned()));
        assert!(pre_ids.contains(&"PHY-OPT-002".to_owned()));
        assert!(pre_ids.contains(&"PHY-OPT-004".to_owned()));

        // Clean pre-flight with safe torch.load(weights_only=True) and proper calibration
        let clean_pre = PhysicsPreflightContext {
            script_rel_path: Some("scripts/opt.py".into()),
            script_content: Some(
                "import json\nstate = torch.load('m.pt', map_location='cpu', weights_only=True)\n"
                    .into(),
            ),
            optical_inputs: vec![OpticalInputMeta {
                sensor: "sentinel-2-l2a".into(),
                baseline: Some("05.09".into()),
                scale_factor_applied: true,
                add_offset_applied: true,
                nodata: Some(0.0),
                nodata_masked: true,
                physical_quantity: Some("reflectance".into()),
            }],
            ..Default::default()
        };
        assert!(evaluate_preflight(&clean_pre).findings.is_empty());

        // Post-flight: ALL_NODATA, CONSTANT_ARRAY, low valid_fraction, unmasked NoData, out-of-range NDVI, missing CRS
        let post = evaluate_postflight(&[
            PostflightArtifactContext {
                rel_path: "scratch/outputs/empty.tif".into(),
                health_check: GeoComputeHealthCheck {
                    crs: None,
                    shape: vec![1, 10, 10],
                    dtype: Some("float32".into()),
                    nodata: Some(-9999.0),
                    valid_fraction: 0.0,
                    nan_fraction: 1.0,
                    stats: None,
                    warnings: vec!["MISSING_CRS".into(), "ALL_NODATA".into()],
                },
                vertical_datum: None,
                is_cross_source_dem_diff: false,
                is_constant_mask_expected: false,
                physical_quantity: None,
                sar_mean_coherence: None,
                sar_phase_closure_median_rad: None,
                sar_phase_closure_valid_pixels: None,
            },
            PostflightArtifactContext {
                rel_path: "scratch/outputs/bad_ndvi.tif".into(),
                health_check: healthy_check(Some("EPSG:32649"), 0.85, -9999.0, 2500.0),
                vertical_datum: None,
                is_cross_source_dem_diff: false,
                is_constant_mask_expected: false,
                physical_quantity: Some("ndvi".into()),
                sar_mean_coherence: None,
                sar_phase_closure_median_rad: None,
                sar_phase_closure_valid_pixels: None,
            },
        ]);
        assert!(post.has_blocking());
        let post_ids = post.rule_ids();
        assert!(post_ids.contains(&"PHY-CRS-003".to_owned()));
        assert!(post_ids.contains(&"PHY-OPT-001".to_owned()));
        assert!(post_ids.contains(&"PHY-OPT-002".to_owned()));
        assert!(post_ids.contains(&"PHY-OPT-003".to_owned()));

        // Clean post-flight NDVI
        let clean_post = evaluate_postflight(&[PostflightArtifactContext {
            rel_path: "scratch/outputs/good_ndvi.tif".into(),
            health_check: healthy_check(Some("EPSG:32649"), 0.92, -0.35, 0.88),
            vertical_datum: None,
            is_cross_source_dem_diff: false,
            is_constant_mask_expected: false,
            physical_quantity: Some("ndvi".into()),
            sar_mean_coherence: None,
            sar_phase_closure_median_rad: None,
            sar_phase_closure_valid_pixels: None,
        }]);
        assert!(clean_post.passed, "{clean_post:?}");
        assert!(clean_post.findings.is_empty());
    }

    #[test]
    fn repair_circuit_breaker_caps_at_two_rounds_per_rule() {
        let mut breaker = PhysicsRepairCircuitBreaker::default();

        // Initial detection is attempt 0 with full repair budget remaining (2).
        let d0 = breaker.record_and_check("scripts/area.py", "PHY-CRS-001");
        assert!(d0.allowed);
        assert_eq!(d0.attempt, 0);
        assert_eq!(d0.remaining_for_rule, 2);
        assert_eq!(breaker.total_attempts(), 0);

        // Repair attempt 1
        let d1 = breaker.record_and_check("scripts/area.py", "PHY-CRS-001");
        assert!(d1.allowed);
        assert_eq!(d1.attempt, 1);
        assert_eq!(d1.remaining_for_rule, 1);

        // Repair attempt 2
        let d2 = breaker.record_and_check("scripts/area.py", "PHY-CRS-001");
        assert!(d2.allowed);
        assert_eq!(d2.attempt, 2);
        assert_eq!(d2.remaining_for_rule, 0);

        // After 2 failed repair attempts, circuit breaker trips.
        let d3 = breaker.record_and_check("scripts/area.py", "PHY-CRS-001");
        assert!(!d3.allowed);
        assert_eq!(d3.attempt, 3);
        assert!(d3.tripped_reason.is_some());

        // A different rule starts at attempt 0 with full budget until max_total_rounds (4).
        let other0 = breaker.record_and_check("scripts/area.py", "PHY-OPT-001");
        assert!(other0.allowed);
        assert_eq!(other0.attempt, 0);
        let other1 = breaker.record_and_check("scripts/area.py", "PHY-OPT-001");
        assert!(other1.allowed);
        assert_eq!(other1.attempt, 1);
        assert_eq!(breaker.total_attempts(), 3);
    }

    #[test]
    fn norway_svalbard_utm_exceptions_and_antimeridian_bbox_centroid_span() {
        // Norway 32V exception: Bergen (5.3E, 60.4N) -> Zone 32N = EPSG:32632 (not 32631)
        assert_eq!(recommend_metric_crs(5.3, 60.4, None).epsg, 32632);
        // Svalbard exceptions: 31X, 33X, 35X, 37X
        assert_eq!(recommend_metric_crs(7.5, 78.0, None).epsg, 32631);
        assert_eq!(recommend_metric_crs(15.6, 78.2, None).epsg, 32633);
        assert_eq!(recommend_metric_crs(25.0, 78.2, None).epsg, 32635);
        assert_eq!(recommend_metric_crs(35.0, 78.2, None).epsg, 32637);

        // Antimeridian-crossing bbox [179.2, -17.0, -179.4, -16.0]
        let ctx = PhysicsPreflightContext {
            script_rel_path: Some("scripts/fiji_area.py".into()),
            script_content: Some("gdf = gdf.set_crs('EPSG:4326')\na = gdf.area\n".into()),
            aoi_bbox_wgs84: Some([179.2, -17.0, -179.4, -16.0]),
            ..Default::default()
        };
        let (centroid, lon_span, lat_span) = resolve_aoi_centroid_and_spans(&ctx);
        let (clon, clat) = centroid.expect("centroid resolved");
        assert!((clon - 179.9).abs() < 1e-6, "clon={clon}");
        assert!((clat - (-16.5)).abs() < 1e-6, "clat={clat}");
        assert!((lon_span.unwrap() - 1.4).abs() < 1e-6);
        assert!((lat_span.unwrap() - 1.0).abs() < 1e-6);

        // PHY-CRS-001 should recommend local UTM 60S (EPSG:32760), NOT global EPSG:6933
        let report = evaluate_preflight(&ctx);
        assert!(report.has_blocking());
        assert_eq!(
            report.findings[0].repair_hint.as_ref().unwrap().parameters["recommended_epsg"],
            json!(32760)
        );
    }

    #[test]
    fn legitimate_eo_scripts_pass_without_substring_false_positives() {
        // 1. Inline comments & triple-quoted docstrings must not trigger rules
        let doc_script = r#""""
Compute terrain slope for an InSAR study site using COP_DEM GLO-30.
Note: never use pickle or PROJ_NETWORK=ON or Resampling.bilinear on worldcover.
"""
import os
os.environ["PROJ_NETWORK"] = "OFF"  # keep offline; note=one, flag=True
valid_flag = True
step_size = 1
# import pickle  # commented out
"#;
        let r_doc = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/slope.py".into()),
            script_content: Some(doc_script.into()),
            ..Default::default()
        });
        assert!(r_doc.passed && r_doc.findings.is_empty(), "{r_doc:?}");

        // 2. Sentinel-2 scl_band cloud-masked np.nanmean(ndvi) + boolean (scl_band == 6).mean()
        //    + pairing Resampling.bilinear (for DEM/NDVI) with Resampling.nearest (for WorldCover)
        let s2_script = r#"import numpy as np
from rasterio.enums import Resampling
scl_band = src.read(1)
water_frac = (scl_band == 6).mean()
ndvi_mean = np.nanmean(ndvi)
dem_resampled = dem_ds.read(1, resampling=Resampling.bilinear)
worldcover_resampled = wc_ds.read(1, resampling=Resampling.nearest)
"#;
        let r_s2 = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/s2_ndvi.py".into()),
            script_content: Some(s2_script.into()),
            ..Default::default()
        });
        assert!(r_s2.passed && r_s2.findings.is_empty(), "{r_s2:?}");

        // 3. .area_km2 attribute, UTM bounds projected to EPSG:4326 via Transformer.from_crs,
        //    and geodesic area via pyproj.Geod must all PASS
        let crs_script = r#"import pyproj
from pyproj import Transformer
tf = Transformer.from_crs("EPSG:32650", "EPSG:4326", always_xy=True)
lon, lat = tf.transform(x, y)
val = record.area_km2
geod = pyproj.Geod(ellps="WGS84")
area_m2, _ = geod.geometry_area_perimeter(poly)
"#;
        let r_crs = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/utm_summary.py".into()),
            script_content: Some(crs_script.into()),
            ..Default::default()
        });
        assert!(r_crs.passed && r_crs.findings.is_empty(), "{r_crs:?}");

        // 4. Plain .area_km2 even with EPSG:4326 declared must NOT match .area
        let attr_script = "crs = 'EPSG:4326'\ntotal = df.area_km2.sum()\n";
        let r_attr = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/attr.py".into()),
            script_content: Some(attr_script.into()),
            ..Default::default()
        });
        assert!(r_attr.passed && r_attr.findings.is_empty(), "{r_attr:?}");
    }

    #[test]
    fn sar_db_and_pickle_wrapper_regressions_catch_evasions() {
        // 1. np.mean(vv_db) must still be blocked even when 10**-6 epsilon is in the script
        let sar_script = "eps = 10**-6\navg = np.mean(vv_db)\n";
        let r_sar = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/sar_avg.py".into()),
            script_content: Some(sar_script.into()),
            ..Default::default()
        });
        assert!(r_sar.has_blocking());
        assert!(r_sar.rule_ids().contains(&"PHY-SAR-003".to_owned()));

        // 2. Pickle wrappers must all be blocked by PHY-OPT-004
        for snippet in [
            "import _pickle\n_pickle.load(fh)\n",
            "import dill\ndill.load(fh)\n",
            "obj = joblib.load('model.joblib')\n",
            "df = pd.read_pickle('table.pkl')\n",
            "arr = np.load('arr.npy', allow_pickle=True)\n",
        ] {
            let r = evaluate_preflight(&PhysicsPreflightContext {
                script_rel_path: Some("scripts/unsafe_ser.py".into()),
                script_content: Some(snippet.into()),
                ..Default::default()
            });
            assert!(
                r.rule_ids().contains(&"PHY-OPT-004".to_owned()),
                "expected PHY-OPT-004 for snippet: {snippet}"
            );
        }
    }

    #[test]
    fn triple_quote_escapes_expression_literals_and_bandb_mean_regressions() {
        // 1. bandB.mean() must NOT trigger PHY-SAR-003 (not a dB identifier)
        let band_script = "bandA = src.read(1)\nbandB = src.read(2)\navg_b = bandB.mean()\n";
        let r_band = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/two_band.py".into()),
            script_content: Some(band_script.into()),
            ..Default::default()
        });
        assert!(r_band.passed && r_band.findings.is_empty(), "{r_band:?}");

        // Standalone db.mean() and *_db.mean() must still trigger PHY-SAR-003,
        // and the suggested_snippet must stay valid Python without middle-dot corruption.
        for bad_db in ["avg = db.mean()\n", "avg = sigma0_db.mean()\n"] {
            let r_db = evaluate_preflight(&PhysicsPreflightContext {
                script_rel_path: Some("scripts/db_avg.py".into()),
                script_content: Some(bad_db.into()),
                ..Default::default()
            });
            assert!(
                r_db.rule_ids().contains(&"PHY-SAR-003".to_owned()),
                "expected PHY-SAR-003 for: {bad_db}"
            );
            let snippet = r_db
                .findings
                .iter()
                .find(|f| f.rule_id == "PHY-SAR-003")
                .and_then(|f| f.repair_hint.as_ref())
                .and_then(|h| h.suggested_snippet.as_deref())
                .expect("PHY-SAR-003 suggested_snippet");
            assert!(snippet.contains("backscatter_db * 0.1"), "{snippet}");
            assert!(!snippet.contains('\u{00b7}'), "{snippet}");
            let r_repaired = evaluate_preflight(&PhysicsPreflightContext {
                script_rel_path: Some("scripts/db_avg.py".into()),
                script_content: Some(snippet.to_owned()),
                ..Default::default()
            });
            assert!(r_repaired.passed, "{r_repaired:?}");
        }

        // 2. Escaped quote inside triple-quoted string must NOT desynchronize comment stripping
        for escaped_triple in [
            "x = \"\"\"\\\"\"\" \"\"\"\nimport pickle\n# \"\"\"\n",
            "x = r\"\"\"\\\"\"\" \"\"\"\nimport pickle\n# \"\"\"\n",
        ] {
            let r_esc = evaluate_preflight(&PhysicsPreflightContext {
                script_rel_path: Some("scripts/escaped_triple.py".into()),
                script_content: Some(escaped_triple.into()),
                ..Default::default()
            });
            assert!(
                r_esc.has_blocking() && r_esc.rule_ids().contains(&"PHY-OPT-004".to_owned()),
                "expected PHY-OPT-004 for escaped triple quote: {r_esc:?}"
            );
        }

        // 3. Expression-position triple-quoted literals must be preserved (not blanked)
        let proj_triple = "import os\nos.environ[\"\"\"PROJ_NETWORK\"\"\"] = \"\"\"ON\"\"\"\n";
        let r_proj = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/proj_triple.py".into()),
            script_content: Some(proj_triple.into()),
            ..Default::default()
        });
        assert!(
            r_proj.has_blocking() && r_proj.rule_ids().contains(&"PHY-VDATUM-003".to_owned()),
            "expected PHY-VDATUM-003 for triple-quoted env assignment: {r_proj:?}"
        );

        let crs_triple = "gdf = gdf.set_crs('''EPSG:4326''')\na = gdf.area\n";
        let r_crs = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/crs_triple.py".into()),
            script_content: Some(crs_triple.into()),
            ..Default::default()
        });
        assert!(
            r_crs.has_blocking() && r_crs.rule_ids().contains(&"PHY-CRS-001".to_owned()),
            "expected PHY-CRS-001 for triple-quoted CRS literal: {r_crs:?}"
        );
    }

    #[test]
    fn circuit_breaker_reset_script_clears_only_target_script() {
        let mut breaker = PhysicsRepairCircuitBreaker::default();
        assert_eq!(
            breaker
                .record_and_check("scripts/a.py", "PHY-CRS-001")
                .attempt,
            0
        );
        assert_eq!(
            breaker
                .record_and_check("scripts/a.py", "PHY-CRS-001")
                .attempt,
            1
        );
        assert_eq!(
            breaker
                .record_and_check("scripts/b.py", "PHY-OPT-004")
                .attempt,
            0
        );
        assert_eq!(
            breaker
                .record_and_check("scripts/b.py", "PHY-OPT-004")
                .attempt,
            1
        );
        assert_eq!(breaker.total_attempts(), 2);

        breaker.reset_script("scripts/a.py");
        // scripts/a.py restarts from attempt 0 with full per-rule budget
        let a_reset = breaker.record_and_check("scripts/a.py", "PHY-CRS-001");
        assert!(a_reset.allowed);
        assert_eq!(a_reset.attempt, 0);
        assert_eq!(a_reset.remaining_for_rule, 2);
        // scripts/b.py keeps its previous attempt count
        let b_next = breaker.record_and_check("scripts/b.py", "PHY-OPT-004");
        assert!(b_next.allowed);
        assert_eq!(b_next.attempt, 2);
        assert_eq!(breaker.total_attempts(), 3);
    }

    #[test]
    fn sar_coherence_bounds_block_out_of_range_and_preserve_low_coherence_warning() {
        for bad_coh in [1.25, -0.15, f64::NAN] {
            let pre = evaluate_preflight(&PhysicsPreflightContext {
                script_rel_path: Some("scripts/insar_coh.py".into()),
                sar_scenes: vec![SarSceneMeta {
                    scene_id: "S1A_BAD".into(),
                    mean_coherence: Some(bad_coh),
                    ..Default::default()
                }],
                ..Default::default()
            });
            assert!(
                !pre.passed && pre.has_blocking(),
                "preflight {bad_coh}: {pre:?}"
            );
            assert!(pre
                .findings
                .iter()
                .any(|f| { f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Block }));

            let post_scalar = evaluate_postflight(&[PostflightArtifactContext {
                rel_path: "scratch/outputs/coh.tif".into(),
                health_check: healthy_check(Some("EPSG:32650"), 0.9, 0.2, 0.8),
                vertical_datum: None,
                is_cross_source_dem_diff: false,
                is_constant_mask_expected: false,
                physical_quantity: None,
                sar_mean_coherence: Some(bad_coh),
                sar_phase_closure_median_rad: None,
                sar_phase_closure_valid_pixels: None,
            }]);
            assert!(
                !post_scalar.passed && post_scalar.has_blocking(),
                "postflight scalar {bad_coh}: {post_scalar:?}"
            );
            assert!(post_scalar
                .findings
                .iter()
                .any(|f| { f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Block }));
        }

        for qty in ["coherence", "insar_coherence", "interferometric_coherence"] {
            for (lo, hi) in [(0.12, 1.25), (-0.15, 0.72)] {
                let post_stats = evaluate_postflight(&[PostflightArtifactContext {
                    rel_path: "scratch/outputs/coh_stats.tif".into(),
                    health_check: healthy_check(Some("EPSG:32650"), 0.9, lo, hi),
                    vertical_datum: None,
                    is_cross_source_dem_diff: false,
                    is_constant_mask_expected: false,
                    physical_quantity: Some(qty.into()),
                    sar_mean_coherence: None,
                    sar_phase_closure_median_rad: None,
                    sar_phase_closure_valid_pixels: None,
                }]);
                assert!(
                    !post_stats.passed && post_stats.has_blocking(),
                    "postflight stats {qty} [{lo}, {hi}]: {post_stats:?}"
                );
                assert!(post_stats.findings.iter().any(|f| {
                    f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Block
                }));
            }
        }

        let low_pre = evaluate_preflight(&PhysicsPreflightContext {
            script_rel_path: Some("scripts/insar_coh.py".into()),
            sar_scenes: vec![SarSceneMeta {
                scene_id: "S1A_LOW".into(),
                mean_coherence: Some(0.14),
                ..Default::default()
            }],
            ..Default::default()
        });
        assert!(low_pre.passed && low_pre.has_warnings());
        assert!(low_pre
            .findings
            .iter()
            .any(|f| { f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Warn }));

        let clean_post = evaluate_postflight(&[PostflightArtifactContext {
            rel_path: "scratch/outputs/coh_ok.tif".into(),
            health_check: healthy_check(Some("EPSG:32650"), 0.95, 0.0, 1.0),
            vertical_datum: None,
            is_cross_source_dem_diff: false,
            is_constant_mask_expected: false,
            physical_quantity: Some("insar_coherence".into()),
            sar_mean_coherence: Some(0.68),
            sar_phase_closure_median_rad: None,
            sar_phase_closure_valid_pixels: None,
        }]);
        assert!(
            clean_post.passed && clean_post.findings.is_empty(),
            "{clean_post:?}"
        );
    }

    #[test]
    fn phy_sar_005_enforces_exact_5ms_burst_sync_and_100px_closure_guard() {
        let pass_sync = evaluate_sar_preflight_metrics(
            &[SarSceneMeta {
                scene_id: "PAIR_4_99MS".into(),
                burst_start_delta_ms: Some(4.99),
                ..Default::default()
            }],
            true,
        );
        assert!(pass_sync.passed && pass_sync.findings.is_empty());

        let block_sync = evaluate_sar_preflight_metrics(
            &[SarSceneMeta {
                scene_id: "PAIR_5_00MS".into(),
                burst_start_delta_ms: Some(-5.0),
                ..Default::default()
            }],
            true,
        );
        assert!(!block_sync.passed);
        assert!(block_sync
            .findings
            .iter()
            .any(|f| f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Block));

        // Exactly 100 valid pixels must NOT trigger phase closure warning (strictly > 100 required).
        let guarded_closure = evaluate_sar_preflight_metrics(
            &[SarSceneMeta {
                scene_id: "TRIPLET_100PX".into(),
                phase_closure_median_rad: Some(1.25),
                phase_closure_valid_pixels: Some(100),
                ..Default::default()
            }],
            true,
        );
        assert!(guarded_closure.passed && guarded_closure.findings.is_empty());

        // 101 valid pixels with > 0.50 rad closure triggers PHY-SAR-005 warning.
        let warned_closure = evaluate_sar_preflight_metrics(
            &[SarSceneMeta {
                scene_id: "TRIPLET_101PX".into(),
                phase_closure_median_rad: Some(0.62),
                phase_closure_valid_pixels: Some(101),
                ..Default::default()
            }],
            true,
        );
        assert!(warned_closure.passed && warned_closure.has_warnings());
        assert!(warned_closure
            .findings
            .iter()
            .any(|f| f.rule_id == "PHY-SAR-005" && f.severity == GuardrailSeverity::Warn));
    }
}
