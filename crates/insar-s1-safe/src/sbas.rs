use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::planner::ESD_MIN_BURSTS;
use crate::types::{GeoPoint, PassDirection, Polarization, Subswath, UtcTimestamp};

/// Multi-temporal SBAS track identity key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SbasTrackKey {
    pub relative_orbit: u32,
    pub pass_direction: PassDirection,
    pub subswath: Subswath,
    pub polarization: Polarization,
}

/// One burst observation discovered for an acquisition date in an SBAS stack search.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SbasBurstObservation {
    pub acquisition_date: String,
    pub track: SbasTrackKey,
    pub relative_burst_id: u32,
    pub azimuth_time: UtcTimestamp,
    pub center_lon: Option<f64>,
    pub center_lat: Option<f64>,
    pub burst_id: Option<String>,
}

impl SbasBurstObservation {
    pub fn geo_center(&self) -> Option<GeoPoint> {
        match (self.center_lon, self.center_lat) {
            (Some(lon), Some(lat)) if lon.is_finite() && lat.is_finite() => {
                Some(GeoPoint { lon, lat })
            }
            _ => None,
        }
    }
}

/// Options controlling SBAS common-stack burst alignment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SbasAlignmentOptions {
    /// Optional AOI centroid used to break ties toward the bursts closest to the study area.
    pub aoi_centroid: Option<GeoPoint>,
    /// Optional explicit set of relative burst IDs that must be covered by the aligned stack.
    pub aoi_required_burst_ids: Vec<u32>,
    /// Minimum contiguous burst count desired per date (default 2 for TOPS ESD).
    pub min_bursts_per_date: usize,
}

impl Default for SbasAlignmentOptions {
    fn default() -> Self {
        Self {
            aoi_centroid: None,
            aoi_required_burst_ids: Vec::new(),
            min_bursts_per_date: ESD_MIN_BURSTS,
        }
    }
}

/// An acquisition date missing one or more bursts of the target common contiguous stack.
///
/// Explicitly surfaced so callers can preview and exclude partial dates without silent drops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncompleteAcquisitionDate {
    pub acquisition_date: String,
    pub present_relative_burst_ids: Vec<u32>,
    pub missing_relative_burst_ids: Vec<u32>,
}

/// Coverage matrix and aligned common contiguous burst stack for one SBAS track/subswath.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SbasTrackAlignment {
    pub track: SbasTrackKey,
    /// Complete `Date -> sorted relativeBurstID set` coverage matrix across all input dates.
    pub date_coverage_matrix: BTreeMap<String, BTreeSet<u32>>,
    /// Exact intersection of `relativeBurstID` across every observed acquisition date (may be non-contiguous).
    pub full_intersection_burst_ids: Vec<u32>,
    /// Maximal contiguous run selected as the common stack for this track/subswath.
    pub recommended_contiguous_burst_ids: Vec<u32>,
    /// Acquisition dates containing every burst in `recommended_contiguous_burst_ids`.
    pub complete_dates: Vec<String>,
    /// Acquisition dates missing at least one burst from `recommended_contiguous_burst_ids`.
    pub incomplete_dates: Vec<IncompleteAcquisitionDate>,
    /// True when `recommended_contiguous_burst_ids.len() < options.min_bursts_per_date`.
    pub below_min_burst_count: bool,
}

/// Complete SBAS common-stack alignment report across all discovered tracks/subswaths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SbasAlignmentReport {
    pub tracks: Vec<SbasTrackAlignment>,
}

/// Aligns multi-date Sentinel-1 burst observations into maximal contiguous common stacks
/// per `(relative_orbit, pass_direction, subswath, polarization)`.
///
/// Never silently drops partial acquisition dates: incomplete dates are explicitly returned
/// with exact `missing_relative_burst_ids`.
pub fn align_sbas_stacks(
    observations: &[SbasBurstObservation],
    options: &SbasAlignmentOptions,
) -> Result<SbasAlignmentReport, S1SafeError> {
    if observations.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }

    let mut by_track: BTreeMap<SbasTrackKey, Vec<&SbasBurstObservation>> = BTreeMap::new();
    for obs in observations {
        if obs.acquisition_date.trim().is_empty() {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "acquisition_date".to_string(),
                value: obs.acquisition_date.clone(),
                reason: "must not be empty".to_string(),
            });
        }
        by_track.entry(obs.track).or_default().push(obs);
    }

    let required_set: BTreeSet<u32> = options.aoi_required_burst_ids.iter().copied().collect();
    let mut tracks = Vec::with_capacity(by_track.len());

    for (track, track_obs) in by_track {
        let mut date_coverage_matrix: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        let mut burst_centers: BTreeMap<u32, Vec<GeoPoint>> = BTreeMap::new();
        let mut union_bursts: BTreeSet<u32> = BTreeSet::new();

        for obs in track_obs {
            date_coverage_matrix
                .entry(obs.acquisition_date.clone())
                .or_default()
                .insert(obs.relative_burst_id);
            union_bursts.insert(obs.relative_burst_id);
            if let Some(pt) = obs.geo_center() {
                burst_centers
                    .entry(obs.relative_burst_id)
                    .or_default()
                    .push(pt);
            }
        }

        let mut iter = date_coverage_matrix.values();
        let full_intersection: BTreeSet<u32> = match iter.next() {
            Some(first) => iter.fold(first.clone(), |acc, set| {
                acc.intersection(set).copied().collect()
            }),
            None => BTreeSet::new(),
        };
        let full_intersection_burst_ids: Vec<u32> = full_intersection.iter().copied().collect();
        let full_runs = contiguous_runs(&full_intersection);
        let union_runs = contiguous_runs(&union_bursts);

        let recommended_contiguous_burst_ids = select_recommended_run(
            &date_coverage_matrix,
            &full_runs,
            &union_runs,
            &required_set,
            &burst_centers,
            options,
        );

        let target_set: BTreeSet<u32> = recommended_contiguous_burst_ids.iter().copied().collect();
        let mut complete_dates = Vec::new();
        let mut incomplete_dates = Vec::new();

        for (date, present) in &date_coverage_matrix {
            let missing: Vec<u32> = target_set.difference(present).copied().collect();
            if missing.is_empty() && !target_set.is_empty() {
                complete_dates.push(date.clone());
            } else {
                incomplete_dates.push(IncompleteAcquisitionDate {
                    acquisition_date: date.clone(),
                    present_relative_burst_ids: present.iter().copied().collect(),
                    missing_relative_burst_ids: missing,
                });
            }
        }

        let below_min_burst_count =
            recommended_contiguous_burst_ids.len() < options.min_bursts_per_date;

        tracks.push(SbasTrackAlignment {
            track,
            date_coverage_matrix,
            full_intersection_burst_ids,
            recommended_contiguous_burst_ids,
            complete_dates,
            incomplete_dates,
            below_min_burst_count,
        });
    }

    Ok(SbasAlignmentReport { tracks })
}

fn contiguous_runs(ids: &BTreeSet<u32>) -> Vec<Vec<u32>> {
    let mut runs: Vec<Vec<u32>> = Vec::new();
    let mut current: Vec<u32> = Vec::new();

    for &id in ids {
        if let Some(&prev) = current.last() {
            if prev.checked_add(1) == Some(id) {
                current.push(id);
                continue;
            }
            runs.push(std::mem::take(&mut current));
        }
        current.push(id);
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

fn select_recommended_run(
    matrix: &BTreeMap<String, BTreeSet<u32>>,
    full_runs: &[Vec<u32>],
    union_runs: &[Vec<u32>],
    required: &BTreeSet<u32>,
    burst_centers: &BTreeMap<u32, Vec<GeoPoint>>,
    options: &SbasAlignmentOptions,
) -> Vec<u32> {
    let min_len = options.min_bursts_per_date;

    if !required.is_empty() {
        // Prefer a full-date contiguous intersection that covers all required AOI bursts.
        if let Some(best) = full_runs
            .iter()
            .filter(|run| run_covers(run, required))
            .max_by(|a, b| compare_runs_len_and_aoi(a, b, burst_centers, options.aoi_centroid))
        {
            return best.clone();
        }
        // Otherwise take the minimal contiguous span covering all required bursts so partial
        // dates are surfaced explicitly with their exact missing relativeBurstIDs.
        let (Some(&min_req), Some(&max_req)) = (required.first(), required.last()) else {
            return Vec::new();
        };
        if let Some(run) = union_runs.iter().find(|r| {
            r.first().is_some_and(|&s| s <= min_req) && r.last().is_some_and(|&e| e >= max_req)
        }) {
            let slice: Vec<u32> = run
                .iter()
                .copied()
                .filter(|&id| id >= min_req && id <= max_req)
                .collect();
            return slice;
        }
        return (min_req..=max_req).collect();
    }

    // No explicit required AOI bursts: prefer longest full-date contiguous intersection meeting min_len.
    if let Some(best) = full_runs
        .iter()
        .filter(|run| run.len() >= min_len)
        .max_by(|a, b| compare_runs_len_and_aoi(a, b, burst_centers, options.aoi_centroid))
    {
        return best.clone();
    }

    // Fall back to evaluating all contiguous sub-runs of `union_runs` with `len >= min_len`
    // so a single partial/shifted date does not drag `complete_date_count` down to 0.
    let effective_min = min_len.max(1);
    let mut best_subrun: Option<&[u32]> = None;
    for run in union_runs {
        if run.len() < effective_min {
            continue;
        }
        for i in 0..run.len() {
            for j in (i + effective_min - 1)..run.len() {
                let candidate = &run[i..=j];
                let should_replace = match best_subrun {
                    None => true,
                    Some(current) => {
                        let cand_complete = complete_date_count(matrix, candidate);
                        let curr_complete = complete_date_count(matrix, current);
                        cand_complete
                            .cmp(&curr_complete)
                            .then_with(|| {
                                compare_runs_len_and_aoi(
                                    candidate,
                                    current,
                                    burst_centers,
                                    options.aoi_centroid,
                                )
                            })
                            .is_gt()
                    }
                };
                if should_replace {
                    best_subrun = Some(candidate);
                }
            }
        }
    }
    if let Some(best) = best_subrun {
        return best.to_vec();
    }

    if let Some(best) = union_runs.iter().max_by(|a, b| {
        let a_complete = complete_date_count(matrix, a);
        let b_complete = complete_date_count(matrix, b);
        a_complete
            .cmp(&b_complete)
            .then_with(|| compare_runs_len_and_aoi(a, b, burst_centers, options.aoi_centroid))
    }) {
        return best.clone();
    }

    full_runs.first().cloned().unwrap_or_default()
}

fn run_covers(run: &[u32], required: &BTreeSet<u32>) -> bool {
    let run_set: BTreeSet<u32> = run.iter().copied().collect();
    required.is_subset(&run_set)
}

fn complete_date_count(matrix: &BTreeMap<String, BTreeSet<u32>>, run: &[u32]) -> usize {
    if run.is_empty() {
        return 0;
    }
    matrix
        .values()
        .filter(|present| run.iter().all(|id| present.contains(id)))
        .count()
}

fn compare_runs_len_and_aoi(
    a: &[u32],
    b: &[u32],
    burst_centers: &BTreeMap<u32, Vec<GeoPoint>>,
    aoi_centroid: Option<GeoPoint>,
) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| {
        match (
            run_min_distance_km(a, burst_centers, aoi_centroid),
            run_min_distance_km(b, burst_centers, aoi_centroid),
        ) {
            // Smaller distance is better.
            (Some(da), Some(db)) => db.total_cmp(&da),
            _ => b.first().cmp(&a.first()),
        }
    })
}

fn run_min_distance_km(
    run: &[u32],
    burst_centers: &BTreeMap<u32, Vec<GeoPoint>>,
    aoi_centroid: Option<GeoPoint>,
) -> Option<f64> {
    let aoi = aoi_centroid?;
    let mut best: Option<f64> = None;
    for id in run {
        if let Some(pts) = burst_centers.get(id) {
            for pt in pts {
                let d = aoi.haversine_km(*pt);
                best = Some(match best {
                    Some(cur) => cur.min(d),
                    None => d,
                });
            }
        }
    }
    best
}
