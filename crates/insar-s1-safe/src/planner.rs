use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::types::{
    BurstGroupKey, GeoPoint, ParsedBurstId, PassDirection, Platform, Polarization, Subswath,
    UtcTimestamp,
};

/// Nominal Sentinel-1 IW burst azimuth spacing in seconds.
pub const DEFAULT_IW_BURST_SPACING_SECS: f64 = 2.758;

/// Default maximum allowed spacing between contiguous IW bursts before reporting a gap.
pub const DEFAULT_MAX_BURST_GAP_SECS: f64 = 3.0;

/// Default |Δazimuth_time| threshold for cross-frame overlap deduplication.
pub const DEFAULT_OVERLAP_DEDUP_THRESHOLD_SECS: f64 = 0.1;

/// Minimum contiguous bursts per subswath required for TOPS ESD coregistration.
pub const ESD_MIN_BURSTS: usize = 2;

/// Sentinel-1 exact repeat-cycle orbital period: (12 days * 86400 s) / 175 orbits.
const SENTINEL1_ORBIT_PERIOD_SECS: f64 = (12.0 * 86_400.0) / 175.0;

/// Paired `.tiff` + `.xml` burst asset on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BurstAssetPair {
    pub tiff_path: PathBuf,
    pub xml_path: PathBuf,
    pub burst_id: Option<String>,
}

/// Validates that every provided burst `.tiff`/`.tif` and `.xml` file forms a unique pair.
///
/// Rejects unpaired/orphan assets, duplicate extensions for the same stem, and
/// unrelated extensions fail-closed without silently dropping any input.
pub fn validate_asset_pairs(paths: &[PathBuf]) -> Result<Vec<BurstAssetPair>, S1SafeError> {
    if paths.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }

    #[derive(Default)]
    struct StemEntry {
        tiff: Option<PathBuf>,
        xml: Option<PathBuf>,
    }

    let mut by_stem: BTreeMap<(PathBuf, String), StemEntry> = BTreeMap::new();

    for path in paths {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .ok_or_else(|| S1SafeError::InvalidAssetPair {
                reason: format!("asset '{}' is missing a file extension", path.display()),
            })?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(ToOwned::to_owned)
            .ok_or_else(|| S1SafeError::InvalidAssetPair {
                reason: format!("asset '{}' is missing a file stem", path.display()),
            })?;
        let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();

        let entry = by_stem.entry((parent, stem.clone())).or_default();
        match ext.as_str() {
            "tiff" | "tif" => {
                if let Some(existing) = &entry.tiff {
                    return Err(S1SafeError::InvalidAssetPair {
                        reason: format!(
                            "duplicate TIFF asset for stem '{stem}': '{}' and '{}'",
                            existing.display(),
                            path.display()
                        ),
                    });
                }
                entry.tiff = Some(path.clone());
            }
            "xml" => {
                if let Some(existing) = &entry.xml {
                    return Err(S1SafeError::InvalidAssetPair {
                        reason: format!(
                            "duplicate XML asset for stem '{stem}': '{}' and '{}'",
                            existing.display(),
                            path.display()
                        ),
                    });
                }
                entry.xml = Some(path.clone());
            }
            other => {
                return Err(S1SafeError::InvalidAssetPair {
                    reason: format!(
                        "unsupported burst asset extension '.{other}' for '{}'",
                        path.display()
                    ),
                });
            }
        }
    }

    let mut pairs = Vec::with_capacity(by_stem.len());
    for ((parent, stem), entry) in by_stem {
        let (tiff_path, xml_path) = match (entry.tiff, entry.xml) {
            (Some(t), Some(x)) => (t, x),
            (Some(t), None) => {
                return Err(S1SafeError::InvalidAssetPair {
                    reason: format!("orphan TIFF asset without paired XML: '{}'", t.display()),
                });
            }
            (None, Some(x)) => {
                return Err(S1SafeError::InvalidAssetPair {
                    reason: format!("orphan XML asset without paired TIFF: '{}'", x.display()),
                });
            }
            (None, None) => continue,
        };

        let burst_id = infer_burst_id_hint(&parent, &stem);
        pairs.push(BurstAssetPair {
            tiff_path,
            xml_path,
            burst_id,
        });
    }

    if pairs.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }

    Ok(pairs)
}

fn infer_burst_id_hint(parent: &Path, stem: &str) -> Option<String> {
    if ParsedBurstId::parse(stem).is_ok() {
        return Some(stem.to_string());
    }
    let dir_name = parent.file_name().and_then(|n| n.to_str())?;
    if ParsedBurstId::parse(dir_name).is_ok() {
        return Some(dir_name.to_string());
    }
    None
}

/// Complete burst metadata required for topology planning and TIFF stitching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BurstMetadata {
    pub platform: Platform,
    pub absolute_orbit: u32,
    pub relative_orbit: Option<u32>,
    pub mission_data_take_id: u32,
    pub subswath: Subswath,
    pub polarization: Polarization,
    pub pass_direction: PassDirection,
    pub relative_burst_id: u32,
    pub absolute_burst_id: Option<u64>,
    pub full_burst_id: Option<String>,
    pub azimuth_time: UtcTimestamp,
    pub azimuth_anx_time: f64,
    pub ascending_node_time: UtcTimestamp,
    pub source_byte_offset: Option<u64>,
    pub slant_range_time: f64,
    pub range_sampling_rate: f64,
    pub lines_per_burst: u32,
    pub samples_per_burst: u32,
    pub center_lon: Option<f64>,
    pub center_lat: Option<f64>,
    pub tiff_path: PathBuf,
    pub xml_path: PathBuf,
    pub source_frame_id: Option<String>,
}

impl BurstMetadata {
    pub fn group_key(&self) -> BurstGroupKey {
        BurstGroupKey {
            platform: self.platform,
            absolute_orbit: self.absolute_orbit,
            mission_data_take_id: self.mission_data_take_id,
            subswath: self.subswath,
            polarization: self.polarization,
        }
    }

    pub fn geo_center(&self) -> Option<GeoPoint> {
        match (self.center_lon, self.center_lat) {
            (Some(lon), Some(lat)) if lon.is_finite() && lat.is_finite() => {
                Some(GeoPoint { lon, lat })
            }
            _ => None,
        }
    }
}

/// Options controlling burst topology planning.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlannerOptions {
    /// Maximum allowed `azimuth_time` delta between consecutive bursts (seconds).
    pub max_burst_gap_secs: f64,
    /// `|Δazimuth_time|` threshold below which two entries are treated as the same physical burst.
    pub overlap_dedup_threshold_secs: f64,
    /// Emit structured ESD guardrail warning whenever a subswath has fewer than 2 bursts.
    pub enforce_esd_min_bursts: bool,
    /// When `true` together with `enforce_esd_min_bursts`, fail closed with an error instead of warning.
    pub strict_esd_error: bool,
}

impl Default for PlannerOptions {
    fn default() -> Self {
        Self {
            max_burst_gap_secs: DEFAULT_MAX_BURST_GAP_SECS,
            overlap_dedup_threshold_secs: DEFAULT_OVERLAP_DEDUP_THRESHOLD_SECS,
            enforce_esd_min_bursts: true,
            strict_esd_error: false,
        }
    }
}

/// A burst with normalized ascending-node timing ready for ESA `.SAFE` reconstruction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedBurst {
    pub metadata: BurstMetadata,
    pub normalized_anx_time: f64,
    pub delta_from_prev_secs: Option<f64>,
}

/// Reason why a duplicate burst entry was deduplicated during cross-frame merging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DedupReason {
    AzimuthTimeOverlap,
    IdenticalAbsoluteBurstId,
    IdenticalFullBurstId,
    IdenticalRelativeBurstAndByteOffset,
    IdenticalFrameAndByteOffset,
}

/// Record of a duplicate burst dropped in favor of a canonical winner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeduplicatedBurst {
    pub kept_tiff_path: PathBuf,
    pub dropped_tiff_path: PathBuf,
    pub relative_burst_id: u32,
    pub delta_azimuth_secs: f64,
    pub reason: DedupReason,
}

/// Warning raised when a subswath contains fewer than 2 bursts for TOPS ESD coregistration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EsdGuardrailWarning {
    pub group_key: BurstGroupKey,
    pub burst_count: usize,
    pub relative_burst_ids: Vec<u32>,
    pub message: String,
}

/// Planned contiguous burst stack for one `(platform, orbit, data_take, subswath, polarization)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedSwathGroup {
    pub group_key: BurstGroupKey,
    pub anchor_ascending_node_time: UtcTimestamp,
    pub bursts: Vec<PlannedBurst>,
    pub deduplicated: Vec<DeduplicatedBurst>,
    pub esd_warning: Option<EsdGuardrailWarning>,
    pub anx_rollover_adjusted: bool,
}

/// Complete topology plan across all discovered swath/polarization groups.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TopologyPlan {
    pub groups: Vec<PlannedSwathGroup>,
}

/// Plans, sorts, deduplicates, normalizes ANX rollover, and validates burst groups.
pub fn plan_burst_topology(
    bursts: Vec<BurstMetadata>,
    options: &PlannerOptions,
) -> Result<TopologyPlan, S1SafeError> {
    if bursts.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }
    if !options.max_burst_gap_secs.is_finite() || options.max_burst_gap_secs <= 0.0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "max_burst_gap_secs".to_string(),
            value: options.max_burst_gap_secs.to_string(),
            reason: "must be finite and > 0".to_string(),
        });
    }
    if !options.overlap_dedup_threshold_secs.is_finite()
        || options.overlap_dedup_threshold_secs < 0.0
    {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "overlap_dedup_threshold_secs".to_string(),
            value: options.overlap_dedup_threshold_secs.to_string(),
            reason: "must be finite and >= 0".to_string(),
        });
    }

    // Group continuous datatake bursts by (platform, mission_data_take_id, subswath, polarization)
    // so Ascending slices crossing the equator (ANX orbit O -> O + 1) merge into one swath group.
    let mut grouped: BTreeMap<(Platform, u32, Subswath, Polarization), Vec<BurstMetadata>> =
        BTreeMap::new();
    for burst in bursts {
        validate_burst_metadata(&burst)?;
        grouped
            .entry(burst.group_key().datatake_key())
            .or_default()
            .push(burst);
    }

    let mut groups = Vec::with_capacity(grouped.len());
    for ((platform, mission_data_take_id, subswath, polarization), mut members) in grouped {
        // Strict temporal sorting by azimuth_time ascending (NEVER by latitude!).
        members.sort_by(|a, b| {
            a.azimuth_time
                .cmp(&b.azimuth_time)
                .then_with(|| a.relative_burst_id.cmp(&b.relative_burst_id))
                .then_with(|| a.absolute_burst_id.cmp(&b.absolute_burst_id))
                .then_with(|| a.source_byte_offset.cmp(&b.source_byte_offset))
                .then_with(|| a.tiff_path.cmp(&b.tiff_path))
        });

        // Anchor group_key.absolute_orbit to the earliest burst's orbit and allow only O or O + 1
        // across a cross-equator ANX rollover (fail closed on larger orbit jumps or backward orbit).
        let anchor_orbit = members[0].absolute_orbit;
        for member in &members {
            let orbit_ok = member.absolute_orbit == anchor_orbit
                || anchor_orbit.checked_add(1) == Some(member.absolute_orbit);
            if !orbit_ok {
                return Err(S1SafeError::IncompatibleBurstGroup {
                    field: "absolute_orbit".to_string(),
                    expected: format!("{anchor_orbit} or {}", anchor_orbit.saturating_add(1)),
                    actual: member.absolute_orbit.to_string(),
                });
            }
        }
        let group_key = BurstGroupKey {
            platform,
            absolute_orbit: anchor_orbit,
            mission_data_take_id,
            subswath,
            polarization,
        };

        let (unique_members, deduplicated) =
            deduplicate_group(members, options.overlap_dedup_threshold_secs)?;

        // Anchor ANX time to the earliest frame's ascending_node_time for rollover monotonicity.
        let anchor_anx_ts = unique_members[0].ascending_node_time;
        let mut anx_rollover_adjusted = false;
        let mut planned_bursts = Vec::with_capacity(unique_members.len());
        let mut prev_planned: Option<(UtcTimestamp, f64, u32)> = None;

        for member in unique_members {
            let anx_offset_secs = member.ascending_node_time.seconds_since(anchor_anx_ts);
            let mut normalized_anx = member.azimuth_anx_time + anx_offset_secs;
            if anx_offset_secs.abs() > 0.0 {
                anx_rollover_adjusted = true;
            }

            let delta_from_prev_secs = if let Some((prev_az, prev_norm_anx, prev_id)) = prev_planned
            {
                let delta_az = member.azimuth_time.seconds_since(prev_az);
                if delta_az <= 0.0 {
                    return Err(S1SafeError::NonMonotonicAzimuthTime {
                        group_key: group_key.to_string(),
                        prev_burst_id: prev_id,
                        next_burst_id: member.relative_burst_id,
                    });
                }
                if delta_az > options.max_burst_gap_secs {
                    return Err(S1SafeError::BurstGapDetected {
                        group_key: group_key.to_string(),
                        prev_burst_id: prev_id,
                        next_burst_id: member.relative_burst_id,
                        delta_secs: delta_az,
                        max_allowed_secs: options.max_burst_gap_secs,
                    });
                }

                // Guard against equator wrap where azimuth_anx_time reset while ascending_node_time
                // was not bumped across the slice boundary.
                while normalized_anx <= prev_norm_anx {
                    normalized_anx += SENTINEL1_ORBIT_PERIOD_SECS;
                    anx_rollover_adjusted = true;
                }
                Some(delta_az)
            } else {
                None
            };

            prev_planned = Some((
                member.azimuth_time,
                normalized_anx,
                member.relative_burst_id,
            ));
            planned_bursts.push(PlannedBurst {
                metadata: member,
                normalized_anx_time: normalized_anx,
                delta_from_prev_secs,
            });
        }

        let esd_warning = if options.enforce_esd_min_bursts && planned_bursts.len() < ESD_MIN_BURSTS
        {
            if options.strict_esd_error {
                return Err(S1SafeError::EsdInsufficientBursts {
                    group_key: group_key.to_string(),
                    burst_count: planned_bursts.len(),
                });
            }
            let relative_burst_ids: Vec<u32> = planned_bursts
                .iter()
                .map(|b| b.metadata.relative_burst_id)
                .collect();
            Some(EsdGuardrailWarning {
                group_key,
                burst_count: planned_bursts.len(),
                relative_burst_ids,
                message: format!(
                    "Subswath {group_key} contains only {} burst(s); TOPS Enhanced Spectral Diversity (ESD) requires at least {ESD_MIN_BURSTS} contiguous bursts.",
                    planned_bursts.len()
                ),
            })
        } else {
            None
        };

        groups.push(PlannedSwathGroup {
            group_key,
            anchor_ascending_node_time: anchor_anx_ts,
            bursts: planned_bursts,
            deduplicated,
            esd_warning,
            anx_rollover_adjusted,
        });
    }

    groups.sort_by_key(|g| g.group_key);
    Ok(TopologyPlan { groups })
}

fn validate_burst_metadata(burst: &BurstMetadata) -> Result<(), S1SafeError> {
    if !burst.azimuth_anx_time.is_finite() || burst.azimuth_anx_time < 0.0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "azimuth_anx_time".to_string(),
            value: burst.azimuth_anx_time.to_string(),
            reason: "must be finite and >= 0".to_string(),
        });
    }
    if !burst.slant_range_time.is_finite() || burst.slant_range_time <= 0.0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "slant_range_time".to_string(),
            value: burst.slant_range_time.to_string(),
            reason: "must be finite and > 0".to_string(),
        });
    }
    if !burst.range_sampling_rate.is_finite() || burst.range_sampling_rate <= 0.0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "range_sampling_rate".to_string(),
            value: burst.range_sampling_rate.to_string(),
            reason: "must be finite and > 0".to_string(),
        });
    }
    if burst.lines_per_burst == 0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "lines_per_burst".to_string(),
            value: "0".to_string(),
            reason: "must be > 0".to_string(),
        });
    }
    if burst.samples_per_burst == 0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "samples_per_burst".to_string(),
            value: "0".to_string(),
            reason: "must be > 0".to_string(),
        });
    }
    Ok(())
}

fn deduplicate_group(
    sorted_members: Vec<BurstMetadata>,
    overlap_threshold_secs: f64,
) -> Result<(Vec<BurstMetadata>, Vec<DeduplicatedBurst>), S1SafeError> {
    let mut kept: Vec<BurstMetadata> = Vec::with_capacity(sorted_members.len());
    let mut deduped: Vec<DeduplicatedBurst> = Vec::new();

    for candidate in sorted_members {
        let mut matched: Option<(usize, DedupReason, f64)> = None;
        for (idx, existing) in kept.iter().enumerate() {
            if let Some(reason) = detect_duplicate(existing, &candidate, overlap_threshold_secs) {
                let delta = candidate
                    .azimuth_time
                    .seconds_since(existing.azimuth_time)
                    .abs();
                if delta >= overlap_threshold_secs {
                    return Err(S1SafeError::DuplicateBurstConflict {
                        burst_key: format!("rel={}", candidate.relative_burst_id),
                        reason: format!(
                            "{reason:?} matched bursts whose azimuth_time diverges by {delta:.6}s (>= threshold {overlap_threshold_secs:.6}s)"
                        ),
                    });
                }
                matched = Some((idx, reason, delta));
                break;
            }
        }

        if let Some((idx, reason, delta_azimuth_secs)) = matched {
            if candidate_outranks(&candidate, &kept[idx]) {
                let dropped = std::mem::replace(&mut kept[idx], candidate);
                deduped.push(DeduplicatedBurst {
                    kept_tiff_path: kept[idx].tiff_path.clone(),
                    dropped_tiff_path: dropped.tiff_path,
                    relative_burst_id: dropped.relative_burst_id,
                    delta_azimuth_secs,
                    reason,
                });
            } else {
                deduped.push(DeduplicatedBurst {
                    kept_tiff_path: kept[idx].tiff_path.clone(),
                    dropped_tiff_path: candidate.tiff_path,
                    relative_burst_id: candidate.relative_burst_id,
                    delta_azimuth_secs,
                    reason,
                });
            }
        } else {
            kept.push(candidate);
        }
    }

    // Fail closed if any duplicate relative_burst_id remains in the same group after dedup.
    let mut seen_rel_ids: BTreeMap<u32, UtcTimestamp> = BTreeMap::new();
    for b in &kept {
        if let Some(prev_az) = seen_rel_ids.insert(b.relative_burst_id, b.azimuth_time) {
            let delta = b.azimuth_time.seconds_since(prev_az).abs();
            return Err(S1SafeError::DuplicateBurstConflict {
                burst_key: format!("rel={}", b.relative_burst_id),
                reason: format!(
                    "duplicate relative_burst_id {} remains in group after deduplication (|Δazimuth_time| = {delta:.6}s)",
                    b.relative_burst_id
                ),
            });
        }
    }

    // Re-sort kept bursts by azimuth_time ascending so winner replacement never breaks ordering.
    kept.sort_by(|a, b| {
        a.azimuth_time
            .cmp(&b.azimuth_time)
            .then_with(|| a.relative_burst_id.cmp(&b.relative_burst_id))
            .then_with(|| a.absolute_burst_id.cmp(&b.absolute_burst_id))
            .then_with(|| a.source_byte_offset.cmp(&b.source_byte_offset))
            .then_with(|| a.tiff_path.cmp(&b.tiff_path))
    });

    Ok((kept, deduped))
}

fn detect_duplicate(
    existing: &BurstMetadata,
    candidate: &BurstMetadata,
    overlap_threshold_secs: f64,
) -> Option<DedupReason> {
    if let (Some(a), Some(b)) = (existing.absolute_burst_id, candidate.absolute_burst_id) {
        if a == b {
            return Some(DedupReason::IdenticalAbsoluteBurstId);
        }
    }
    if let (Some(a), Some(b)) = (&existing.full_burst_id, &candidate.full_burst_id) {
        if a.eq_ignore_ascii_case(b) {
            return Some(DedupReason::IdenticalFullBurstId);
        }
    }
    if let (Some(off_a), Some(off_b)) = (existing.source_byte_offset, candidate.source_byte_offset)
    {
        if off_a == off_b && existing.relative_burst_id == candidate.relative_burst_id {
            return Some(DedupReason::IdenticalRelativeBurstAndByteOffset);
        }
        if off_a == off_b {
            if let (Some(fa), Some(fb)) = (&existing.source_frame_id, &candidate.source_frame_id) {
                let ids_absent = existing.absolute_burst_id.is_none()
                    && candidate.absolute_burst_id.is_none()
                    && existing.full_burst_id.is_none()
                    && candidate.full_burst_id.is_none();
                if ids_absent && !fa.is_empty() && fa == fb {
                    return Some(DedupReason::IdenticalFrameAndByteOffset);
                }
            }
        }
    }
    let delta = candidate
        .azimuth_time
        .seconds_since(existing.azimuth_time)
        .abs();
    if delta < overlap_threshold_secs {
        return Some(DedupReason::AzimuthTimeOverlap);
    }
    None
}

/// Deterministic canonical winner ordering for duplicate physical bursts across adjacent frames.
fn candidate_outranks(candidate: &BurstMetadata, existing: &BurstMetadata) -> bool {
    fn rank_key(b: &BurstMetadata) -> (bool, bool, &str, &std::ffi::OsStr) {
        (
            b.full_burst_id.is_none(),
            b.absolute_burst_id.is_none(),
            b.source_frame_id.as_deref().unwrap_or("~"),
            b.tiff_path.as_os_str(),
        )
    }
    rank_key(candidate) < rank_key(existing)
}

/// Direction of an ESD neighbor burst relative to the current selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NeighborDirection {
    Before,
    After,
}

/// Suggested contiguous neighbor burst to satisfy TOPS ESD `>= 2` burst constraint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EsdNeighborSuggestion {
    pub direction: NeighborDirection,
    pub delta_secs: f64,
    pub distance_to_aoi_km: Option<f64>,
    pub candidate: BurstMetadata,
}

/// Suggests contiguous neighbor bursts for a single-burst (or narrow) selection without mutating input.
///
/// Ranks immediate contiguous neighbors (`<= max_gap_secs`) first by shortest haversine distance
/// to `aoi_centroid` when both candidate coordinates and centroid are available, and otherwise
/// by smallest `|Δazimuth_time|` gap, then deterministically by `relative_burst_id`.
pub fn suggest_esd_neighbor_bursts(
    selected: &[BurstMetadata],
    candidates: &[BurstMetadata],
    aoi_centroid: Option<GeoPoint>,
    max_gap_secs: f64,
) -> Vec<EsdNeighborSuggestion> {
    if selected.is_empty()
        || candidates.is_empty()
        || !max_gap_secs.is_finite()
        || max_gap_secs <= 0.0
    {
        return Vec::new();
    }

    let datatake_key = selected[0].group_key().datatake_key();
    let min_selected_orbit = selected.iter().map(|b| b.absolute_orbit).min().unwrap_or(0);
    let max_selected_orbit = selected.iter().map(|b| b.absolute_orbit).max().unwrap_or(0);
    if max_selected_orbit.abs_diff(min_selected_orbit) > 1
        || selected
            .iter()
            .any(|b| b.group_key().datatake_key() != datatake_key)
    {
        return Vec::new();
    }

    let min_az = selected.iter().map(|b| b.azimuth_time).min();
    let max_az = selected.iter().map(|b| b.azimuth_time).max();
    let (Some(min_az), Some(max_az)) = (min_az, max_az) else {
        return Vec::new();
    };

    let selected_rel_ids: BTreeSet<u32> = selected.iter().map(|b| b.relative_burst_id).collect();
    let mut suggestions = Vec::new();

    for cand in candidates {
        if cand.group_key().datatake_key() != datatake_key {
            continue;
        }
        if selected
            .iter()
            .any(|s| cand.absolute_orbit.abs_diff(s.absolute_orbit) > 1)
        {
            continue;
        }
        if selected_rel_ids.contains(&cand.relative_burst_id) {
            continue;
        }
        if cand.azimuth_time.seconds_since(min_az).abs() < DEFAULT_OVERLAP_DEDUP_THRESHOLD_SECS
            || cand.azimuth_time.seconds_since(max_az).abs() < DEFAULT_OVERLAP_DEDUP_THRESHOLD_SECS
        {
            continue;
        }

        let (direction, delta_secs) = if cand.azimuth_time < min_az {
            (
                NeighborDirection::Before,
                min_az.seconds_since(cand.azimuth_time),
            )
        } else if cand.azimuth_time > max_az {
            (
                NeighborDirection::After,
                cand.azimuth_time.seconds_since(max_az),
            )
        } else {
            continue;
        };

        if delta_secs > DEFAULT_OVERLAP_DEDUP_THRESHOLD_SECS && delta_secs <= max_gap_secs {
            let distance_to_aoi_km = match (aoi_centroid, cand.geo_center()) {
                (Some(aoi), Some(center)) => Some(aoi.haversine_km(center)),
                _ => None,
            };
            suggestions.push(EsdNeighborSuggestion {
                direction,
                delta_secs,
                distance_to_aoi_km,
                candidate: cand.clone(),
            });
        }
    }

    suggestions.sort_by(|a, b| {
        match (a.distance_to_aoi_km, b.distance_to_aoi_km) {
            (Some(da), Some(db)) => da.total_cmp(&db),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| a.delta_secs.total_cmp(&b.delta_secs))
        .then_with(|| {
            a.candidate
                .relative_burst_id
                .cmp(&b.candidate.relative_burst_id)
        })
        .then_with(|| a.candidate.tiff_path.cmp(&b.candidate.tiff_path))
    });

    suggestions
}

/// Optional burst selector when parsing an ASF multi-swath burst XML file.
#[derive(Debug, Clone, Default)]
pub struct XmlBurstSelector {
    pub subswath: Option<Subswath>,
    pub polarization: Option<Polarization>,
    pub relative_burst_id: Option<u32>,
    pub full_burst_id: Option<String>,
    /// Zero-based burst index under `<swathTiming><burstList>` (useful for pre-IPF-3.40 XMLs lacking `<burstId>`).
    pub burst_index: Option<usize>,
    /// Target burst azimuth time (used as a fallback selector when `<burstId>` is absent in pre-IPF-3.40 XMLs).
    pub azimuth_time: Option<UtcTimestamp>,
}

impl XmlBurstSelector {
    pub fn from_burst_id(raw: &str) -> Result<Self, S1SafeError> {
        let parsed = ParsedBurstId::parse(raw)?;
        Ok(Self {
            subswath: Some(parsed.subswath),
            polarization: Some(parsed.polarization),
            relative_burst_id: Some(parsed.relative_burst_id),
            full_burst_id: Some(parsed.canonical_id),
            burst_index: None,
            azimuth_time: Some(parsed.acquisition_timestamp),
        })
    }
}

/// Parses burst metadata from an ASF SLC-BURST `.xml` file on disk using streaming `quick-xml`.
pub fn parse_asf_burst_xml_file(
    xml_path: &Path,
    tiff_path: &Path,
    selector: &XmlBurstSelector,
) -> Result<BurstMetadata, S1SafeError> {
    let file = File::open(xml_path)
        .map_err(|e| S1SafeError::io(format!("open XML '{}'", xml_path.display()), e))?;
    let reader = BufReader::new(file);
    parse_asf_burst_xml_reader(reader, xml_path, tiff_path, selector)
}

/// Parses burst metadata from any `Read` stream (supports ASF `<burst>` wrapper and standalone ESA `<product>`).
pub fn parse_asf_burst_xml_reader<R: Read>(
    reader: R,
    xml_path: &Path,
    tiff_path: &Path,
    selector: &XmlBurstSelector,
) -> Result<BurstMetadata, S1SafeError> {
    let context = xml_path.display().to_string();
    let mut xml = Reader::from_reader(BufReader::new(reader));
    xml.config_mut().trim_text(true);

    #[derive(Default)]
    struct RawBurstEntry {
        azimuth_time: Option<String>,
        azimuth_anx_time: Option<String>,
        byte_offset: Option<String>,
        relative_burst_id: Option<String>,
        absolute_burst_id: Option<String>,
    }

    #[derive(Default)]
    struct RawGeoGridPoint {
        line: Option<u64>,
        latitude: Option<f64>,
        longitude: Option<f64>,
    }

    #[derive(Default)]
    struct RawProduct {
        source_filename: Option<String>,
        mission_id: Option<String>,
        polarisation: Option<String>,
        swath: Option<String>,
        absolute_orbit: Option<String>,
        mission_data_take_id: Option<String>,
        pass: Option<String>,
        ascending_node_time: Option<String>,
        range_sampling_rate: Option<String>,
        slant_range_time: Option<String>,
        lines_per_burst: Option<String>,
        samples_per_burst: Option<String>,
        bursts: Vec<RawBurstEntry>,
        geo_grid_points: Vec<RawGeoGridPoint>,
    }

    let mut stack: Vec<String> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut products: Vec<RawProduct> = Vec::new();
    let mut current_product: Option<RawProduct> = None;
    let mut product_depth: usize = 0;
    let mut current_burst: Option<RawBurstEntry> = None;
    let mut current_geo_point: Option<RawGeoGridPoint> = None;
    let mut manifest_relative_orbit: Option<u32> = None;
    let mut manifest_ascending_node_time: Option<String> = None;
    let mut current_rel_orbit_is_start = false;
    let mut current_burst_abs_attr: Option<String> = None;

    loop {
        match xml.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_tag_name(e.name().as_ref());
                if name == "product" {
                    if product_depth == 0 {
                        let mut prod = RawProduct::default();
                        for attr in e.attributes().flatten() {
                            if local_tag_name(attr.key.as_ref()) == "source_filename" {
                                if let Ok(val) =
                                    attr.normalized_value(quick_xml::XmlVersion::Explicit1_0)
                                {
                                    prod.source_filename = Some(val.into_owned());
                                }
                            }
                        }
                        current_product = Some(prod);
                    }
                    product_depth += 1;
                } else if name == "burst" && current_product.is_some() {
                    if stack.last().map(String::as_str) == Some("burstList") {
                        current_burst = Some(RawBurstEntry::default());
                    }
                } else if name == "geolocationGridPoint" && current_product.is_some() {
                    current_geo_point = Some(RawGeoGridPoint::default());
                } else if name == "burstId" && current_burst.is_some() {
                    current_burst_abs_attr = None;
                    for attr in e.attributes().flatten() {
                        if local_tag_name(attr.key.as_ref()) == "absolute" {
                            if let Ok(val) =
                                attr.normalized_value(quick_xml::XmlVersion::Explicit1_0)
                            {
                                current_burst_abs_attr = Some(val.into_owned());
                            }
                        }
                    }
                } else if name == "relativeOrbitNumber" {
                    current_rel_orbit_is_start = false;
                    for attr in e.attributes().flatten() {
                        if local_tag_name(attr.key.as_ref()) == "type" {
                            if let Ok(val) =
                                attr.normalized_value(quick_xml::XmlVersion::Explicit1_0)
                            {
                                if val.as_ref() == "start" {
                                    current_rel_orbit_is_start = true;
                                }
                            }
                        }
                    }
                }
                stack.push(name);
            }
            Ok(Event::Empty(e)) => {
                let name = local_tag_name(e.name().as_ref());
                if name == "burstId" {
                    if let Some(b) = current_burst.as_mut() {
                        for attr in e.attributes().flatten() {
                            if local_tag_name(attr.key.as_ref()) == "absolute" {
                                if let Ok(val) =
                                    attr.normalized_value(quick_xml::XmlVersion::Explicit1_0)
                                {
                                    b.absolute_burst_id = Some(val.into_owned());
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                let text = e.decode().map_err(|err| S1SafeError::Xml {
                    context: context.clone(),
                    message: err.to_string(),
                })?;
                let text = text.trim();
                if text.is_empty() {
                    buf.clear();
                    continue;
                }
                let len = stack.len();
                let leaf = stack.last().map(String::as_str).unwrap_or("");
                let parent = if len >= 2 {
                    stack[len - 2].as_str()
                } else {
                    ""
                };

                if parent == "orbitProperties" {
                    if leaf == "ascendingNodeTime" && manifest_ascending_node_time.is_none() {
                        manifest_ascending_node_time = Some(text.to_string());
                    } else if leaf == "relativeOrbitNumber" && current_rel_orbit_is_start {
                        if let Ok(v) = text.parse::<u32>() {
                            manifest_relative_orbit = Some(v);
                        }
                    }
                }

                if let Some(prod) = current_product.as_mut() {
                    match (parent, leaf) {
                        ("adsHeader", "missionId") => prod.mission_id = Some(text.to_string()),
                        ("adsHeader", "polarisation") => prod.polarisation = Some(text.to_string()),
                        ("adsHeader", "swath") => prod.swath = Some(text.to_string()),
                        ("adsHeader", "absoluteOrbitNumber") => {
                            prod.absolute_orbit = Some(text.to_string());
                        }
                        ("adsHeader", "missionDataTakeId") => {
                            prod.mission_data_take_id = Some(text.to_string());
                        }
                        ("productInformation", "pass") => prod.pass = Some(text.to_string()),
                        ("productInformation", "rangeSamplingRate") => {
                            prod.range_sampling_rate = Some(text.to_string());
                        }
                        ("imageInformation", "ascendingNodeTime") => {
                            prod.ascending_node_time = Some(text.to_string());
                        }
                        ("imageInformation", "slantRangeTime") => {
                            prod.slant_range_time = Some(text.to_string());
                        }
                        ("swathTiming", "linesPerBurst") => {
                            prod.lines_per_burst = Some(text.to_string());
                        }
                        ("swathTiming", "samplesPerBurst") => {
                            prod.samples_per_burst = Some(text.to_string());
                        }
                        ("burst", "azimuthTime") => {
                            if let Some(b) = current_burst.as_mut() {
                                b.azimuth_time = Some(text.to_string());
                            }
                        }
                        ("burst", "azimuthAnxTime") => {
                            if let Some(b) = current_burst.as_mut() {
                                b.azimuth_anx_time = Some(text.to_string());
                            }
                        }
                        ("burst", "byteOffset") => {
                            if let Some(b) = current_burst.as_mut() {
                                b.byte_offset = Some(text.to_string());
                            }
                        }
                        ("burst", "burstId") => {
                            if let Some(b) = current_burst.as_mut() {
                                b.relative_burst_id = Some(text.to_string());
                                if current_burst_abs_attr.is_some() {
                                    b.absolute_burst_id = current_burst_abs_attr.take();
                                }
                            }
                        }
                        ("geolocationGridPoint", "line") => {
                            if let Some(pt) = current_geo_point.as_mut() {
                                if let Ok(v) = text.parse::<u64>() {
                                    pt.line = Some(v);
                                }
                            }
                        }
                        ("geolocationGridPoint", "latitude") => {
                            if let Some(pt) = current_geo_point.as_mut() {
                                if let Ok(v) = text.parse::<f64>() {
                                    if v.is_finite() {
                                        pt.latitude = Some(v);
                                    }
                                }
                            }
                        }
                        ("geolocationGridPoint", "longitude") => {
                            if let Some(pt) = current_geo_point.as_mut() {
                                if let Ok(v) = text.parse::<f64>() {
                                    if v.is_finite() {
                                        pt.longitude = Some(v);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = local_tag_name(e.name().as_ref());
                if name == "burstId" {
                    current_burst_abs_attr = None;
                } else if name == "relativeOrbitNumber" {
                    current_rel_orbit_is_start = false;
                } else if name == "geolocationGridPoint" && current_geo_point.is_some() {
                    if let (Some(prod), Some(pt)) =
                        (current_product.as_mut(), current_geo_point.take())
                    {
                        prod.geo_grid_points.push(pt);
                    }
                } else if name == "burst" && current_burst.is_some() {
                    if let (Some(prod), Some(b)) = (current_product.as_mut(), current_burst.take())
                    {
                        prod.bursts.push(b);
                    }
                } else if name == "product" && product_depth > 0 {
                    product_depth -= 1;
                    if product_depth == 0 {
                        if let Some(prod) = current_product.take() {
                            products.push(prod);
                        }
                    }
                }
                stack.pop();
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(S1SafeError::Xml {
                    context,
                    message: err.to_string(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    if products.is_empty() {
        return Err(S1SafeError::MissingRequiredMetadata {
            field: "product".to_string(),
        });
    }

    let mut matching_products: Vec<RawProduct> = products
        .into_iter()
        .filter(|p| {
            let sw_ok = match (selector.subswath, p.swath.as_deref()) {
                (Some(want), Some(have)) => Subswath::parse(have).ok() == Some(want),
                (None, _) => true,
                _ => false,
            };
            let pol_ok = match (selector.polarization, p.polarisation.as_deref()) {
                (Some(want), Some(have)) => Polarization::parse(have).ok() == Some(want),
                (None, _) => true,
                _ => false,
            };
            sw_ok && pol_ok
        })
        .collect();

    if matching_products.is_empty() {
        return Err(S1SafeError::MissingRequiredMetadata {
            field: format!(
                "matching product for subswath={:?} polarization={:?}",
                selector.subswath, selector.polarization
            ),
        });
    }
    if matching_products.len() > 1 {
        let candidates: Vec<String> = matching_products
            .iter()
            .map(|p| {
                format!(
                    "{}/{}",
                    p.swath.as_deref().unwrap_or("?"),
                    p.polarisation.as_deref().unwrap_or("?")
                )
            })
            .collect();
        return Err(S1SafeError::AmbiguousXmlSelection {
            context,
            reason: format!(
                "matched {} <product> entries ({}) for subswath={:?} polarization={:?}; specify subswath and polarization explicitly",
                matching_products.len(),
                candidates.join(", "),
                selector.subswath,
                selector.polarization
            ),
        });
    }
    let selected_prod =
        matching_products
            .pop()
            .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
                field: "product".to_string(),
            })?;

    let platform = Platform::parse(req_field(&selected_prod.mission_id, "adsHeader/missionId")?)?;
    let subswath = Subswath::parse(req_field(&selected_prod.swath, "adsHeader/swath")?)?;
    let polarization = Polarization::parse(req_field(
        &selected_prod.polarisation,
        "adsHeader/polarisation",
    )?)?;
    let pass_direction =
        PassDirection::parse(req_field(&selected_prod.pass, "productInformation/pass")?)?;

    let absolute_orbit = parse_required_u32(
        req_field(
            &selected_prod.absolute_orbit,
            "adsHeader/absoluteOrbitNumber",
        )?,
        "adsHeader/absoluteOrbitNumber",
    )?;
    let mission_data_take_id = parse_required_u32(
        req_field(
            &selected_prod.mission_data_take_id,
            "adsHeader/missionDataTakeId",
        )?,
        "adsHeader/missionDataTakeId",
    )?;
    let lines_per_burst = parse_required_u32(
        req_field(&selected_prod.lines_per_burst, "swathTiming/linesPerBurst")?,
        "swathTiming/linesPerBurst",
    )?;
    let samples_per_burst = parse_required_u32(
        req_field(
            &selected_prod.samples_per_burst,
            "swathTiming/samplesPerBurst",
        )?,
        "swathTiming/samplesPerBurst",
    )?;
    let slant_range_time = parse_required_f64(
        req_field(
            &selected_prod.slant_range_time,
            "imageInformation/slantRangeTime",
        )?,
        "imageInformation/slantRangeTime",
    )?;
    let range_sampling_rate = parse_required_f64(
        req_field(
            &selected_prod.range_sampling_rate,
            "productInformation/rangeSamplingRate",
        )?,
        "productInformation/rangeSamplingRate",
    )?;
    let ascending_node_time_raw = selected_prod
        .ascending_node_time
        .as_deref()
        .or(manifest_ascending_node_time.as_deref())
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "imageInformation/ascendingNodeTime".to_string(),
        })?;
    let ascending_node_time = UtcTimestamp::parse(ascending_node_time_raw)?;

    let total_bursts_in_product = selected_prod.bursts.len();
    if total_bursts_in_product == 0 {
        return Err(S1SafeError::MissingRequiredMetadata {
            field: "swathTiming/burstList/burst".to_string(),
        });
    }

    let match_by_azimuth_time =
        |bursts: &[RawBurstEntry], want_az: UtcTimestamp| -> Result<Vec<usize>, S1SafeError> {
            let mut hits = Vec::new();
            for (idx, b) in bursts.iter().enumerate() {
                if let Some(raw_az) = b.azimuth_time.as_deref() {
                    if let Ok(parsed_az) = UtcTimestamp::parse(raw_az) {
                        if parsed_az.seconds_since(want_az).abs() < 1.0 {
                            hits.push(idx);
                        }
                    }
                }
            }
            Ok(hits)
        };

    let selected_burst_idx = if let Some(idx) = selector.burst_index {
        if idx >= total_bursts_in_product {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "burst_index".to_string(),
                value: idx.to_string(),
                reason: format!("out of bounds for burstList of length {total_bursts_in_product}"),
            });
        }
        if let (Some(want_id), Some(have_raw)) = (
            selector.relative_burst_id,
            selected_prod.bursts[idx].relative_burst_id.as_deref(),
        ) {
            let have_id = parse_required_u32(have_raw, "burst/burstId")?;
            if have_id != want_id {
                return Err(S1SafeError::InvalidBurstParameter {
                    field: "burst_index".to_string(),
                    value: idx.to_string(),
                    reason: format!(
                        "burst at index {idx} has burstId={have_id}, expected {want_id}"
                    ),
                });
            }
        }
        idx
    } else if let Some(want_id) = selector.relative_burst_id {
        let any_has_burst_id = selected_prod
            .bursts
            .iter()
            .any(|b| b.relative_burst_id.is_some());
        if any_has_burst_id {
            let mut id_hits: Vec<usize> = selected_prod
                .bursts
                .iter()
                .enumerate()
                .filter_map(|(idx, b)| {
                    (b.relative_burst_id
                        .as_deref()
                        .and_then(|s| s.parse::<u32>().ok())
                        == Some(want_id))
                    .then_some(idx)
                })
                .collect();
            if id_hits.is_empty() {
                return Err(S1SafeError::MissingRequiredMetadata {
                    field: format!("swathTiming/burstList/burst[burstId={want_id}]"),
                });
            }
            if id_hits.len() > 1 {
                return Err(S1SafeError::AmbiguousXmlSelection {
                    context,
                    reason: format!(
                        "matched {} bursts with burstId={want_id}; specify burst_index explicitly",
                        id_hits.len()
                    ),
                });
            }
            id_hits.pop().unwrap()
        } else if let Some(want_az) = selector.azimuth_time {
            // Pre-IPF-3.40 (2014-Nov 2021) XMLs lack <burstId>; fall back to azimuth_time match.
            let mut az_hits = match_by_azimuth_time(&selected_prod.bursts, want_az)?;
            if az_hits.len() == 1 {
                az_hits.pop().unwrap()
            } else if az_hits.len() > 1 {
                return Err(S1SafeError::AmbiguousXmlSelection {
                    context,
                    reason: format!(
                        "matched {} pre-IPF-3.40 bursts within 1s of azimuth_time={want_az}",
                        az_hits.len()
                    ),
                });
            } else if total_bursts_in_product == 1 {
                0
            } else {
                return Err(S1SafeError::MissingRequiredMetadata {
                    field: format!(
                        "swathTiming/burstList/burst[azimuthTime~={want_az}] (pre-IPF-3.40 XML without <burstId>)"
                    ),
                });
            }
        } else if total_bursts_in_product == 1 {
            0
        } else {
            return Err(S1SafeError::AmbiguousXmlSelection {
                context,
                reason: format!(
                    "pre-IPF-3.40 product XML has {total_bursts_in_product} bursts without <burstId>; specify burst_index or azimuth_time"
                ),
            });
        }
    } else if let Some(want_az) = selector.azimuth_time {
        let mut az_hits = match_by_azimuth_time(&selected_prod.bursts, want_az)?;
        if az_hits.is_empty() {
            return Err(S1SafeError::MissingRequiredMetadata {
                field: format!("swathTiming/burstList/burst[azimuthTime~={want_az}]"),
            });
        }
        if az_hits.len() > 1 {
            return Err(S1SafeError::AmbiguousXmlSelection {
                context,
                reason: format!(
                    "matched {} bursts within 1s of azimuth_time={want_az}",
                    az_hits.len()
                ),
            });
        }
        az_hits.pop().unwrap()
    } else if total_bursts_in_product == 1 {
        0
    } else {
        return Err(S1SafeError::AmbiguousXmlSelection {
            context,
            reason: format!(
                "multi-burst product XML has {total_bursts_in_product} bursts; specify relative_burst_id, burst_index, or azimuth_time"
            ),
        });
    };

    let selected_burst = &selected_prod.bursts[selected_burst_idx];

    let azimuth_time = UtcTimestamp::parse(req_field(
        &selected_burst.azimuth_time,
        "burst/azimuthTime",
    )?)?;
    let azimuth_anx_time = parse_required_f64(
        req_field(&selected_burst.azimuth_anx_time, "burst/azimuthAnxTime")?,
        "burst/azimuthAnxTime",
    )?;
    let relative_burst_id = match selected_burst.relative_burst_id.as_deref() {
        Some(raw) => parse_required_u32(raw, "burst/burstId")?,
        None => match selector.relative_burst_id {
            Some(id) => id,
            None => u32::try_from(selected_burst_idx)
                .map_err(|_| S1SafeError::overflow("burst_index u32"))?,
        },
    };
    let absolute_burst_id = match selected_burst.absolute_burst_id.as_deref() {
        Some(raw) => Some(
            raw.parse::<u64>()
                .map_err(|_| S1SafeError::InvalidBurstParameter {
                    field: "burst/burstId@absolute".to_string(),
                    value: raw.to_string(),
                    reason: "expected unsigned integer".to_string(),
                })?,
        ),
        None => None,
    };
    let source_byte_offset = match selected_burst.byte_offset.as_deref() {
        Some(raw) => Some(
            raw.parse::<u64>()
                .map_err(|_| S1SafeError::InvalidBurstParameter {
                    field: "burst/byteOffset".to_string(),
                    value: raw.to_string(),
                    reason: "expected unsigned integer".to_string(),
                })?,
        ),
        None => None,
    };

    // Compute burst center_lon / center_lat by averaging the burst's top/bottom geolocationGridPoints.
    let top_line = (selected_burst_idx as u64).saturating_mul(u64::from(lines_per_burst));
    let bottom_line = ((selected_burst_idx as u64) + 1).saturating_mul(u64::from(lines_per_burst));
    let mut matched_coords: Vec<(f64, f64)> = selected_prod
        .geo_grid_points
        .iter()
        .filter_map(|pt| {
            let line = pt.line?;
            if line >= top_line && line <= bottom_line {
                Some((pt.longitude?, pt.latitude?))
            } else {
                None
            }
        })
        .collect();
    if matched_coords.is_empty() && total_bursts_in_product == 1 {
        matched_coords = selected_prod
            .geo_grid_points
            .iter()
            .filter_map(|pt| Some((pt.longitude?, pt.latitude?)))
            .collect();
    }
    let (center_lon, center_lat) = if matched_coords.is_empty() {
        (None, None)
    } else {
        let count = matched_coords.len() as f64;
        let sum_lon: f64 = matched_coords.iter().map(|(lon, _)| *lon).sum();
        let sum_lat: f64 = matched_coords.iter().map(|(_, lat)| *lat).sum();
        (Some(sum_lon / count), Some(sum_lat / count))
    };

    let metadata = BurstMetadata {
        platform,
        absolute_orbit,
        relative_orbit: manifest_relative_orbit,
        mission_data_take_id,
        subswath,
        polarization,
        pass_direction,
        relative_burst_id,
        absolute_burst_id,
        full_burst_id: selector.full_burst_id.clone(),
        azimuth_time,
        azimuth_anx_time,
        ascending_node_time,
        source_byte_offset,
        slant_range_time,
        range_sampling_rate,
        lines_per_burst,
        samples_per_burst,
        center_lon,
        center_lat,
        tiff_path: tiff_path.to_path_buf(),
        xml_path: xml_path.to_path_buf(),
        source_frame_id: selected_prod.source_filename,
    };
    validate_burst_metadata(&metadata)?;
    Ok(metadata)
}

fn local_tag_name(raw: &[u8]) -> String {
    let slice = match raw.iter().rposition(|&b| b == b':') {
        Some(pos) => &raw[pos + 1..],
        None => raw,
    };
    String::from_utf8_lossy(slice).into_owned()
}

fn req_field<'a>(value: &'a Option<String>, field: &str) -> Result<&'a str, S1SafeError> {
    value
        .as_deref()
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: field.to_string(),
        })
}

fn parse_required_u32(raw: &str, field: &str) -> Result<u32, S1SafeError> {
    raw.parse::<u32>()
        .map_err(|_| S1SafeError::InvalidBurstParameter {
            field: field.to_string(),
            value: raw.to_string(),
            reason: "expected unsigned 32-bit integer".to_string(),
        })
}

fn parse_required_f64(raw: &str, field: &str) -> Result<f64, S1SafeError> {
    let val = raw
        .parse::<f64>()
        .map_err(|_| S1SafeError::InvalidBurstParameter {
            field: field.to_string(),
            value: raw.to_string(),
            reason: "expected floating-point number".to_string(),
        })?;
    if !val.is_finite() {
        return Err(S1SafeError::InvalidBurstParameter {
            field: field.to_string(),
            value: raw.to_string(),
            reason: "value must be finite".to_string(),
        });
    }
    Ok(val)
}
