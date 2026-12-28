//! Read-only Sentinel-1 `SLC-BURST` → `.SAFE` preflight topology & SBAS planner.
//!
//! Computes acquisition grouping, predicted `.SAFE` count, TOPS ESD `>= 2`
//! burst warnings (with deterministic contiguous neighbor suggestions from the
//! candidate batch), and multi-date SBAS common-stack alignment without touching
//! the network or mutating Store state.

use std::collections::{BTreeMap, BTreeSet};

use insar_s1_safe::{
    align_sbas_stacks, ParsedBurstId, PassDirection, Platform, Polarization, SbasAlignmentOptions,
    SbasBurstObservation, SbasTrackKey, Subswath, UtcTimestamp, ESD_MIN_BURSTS,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct S1BurstSafePlanBurstInput {
    pub burst_id: String,
    #[serde(default)]
    pub acquisition_date: Option<String>,
    #[serde(default)]
    pub subswath: Option<String>,
    #[serde(default)]
    pub polarization: Option<String>,
    #[serde(default)]
    pub relative_burst_id: Option<u32>,
    #[serde(default)]
    pub absolute_burst_id: Option<u64>,
    #[serde(default)]
    pub relative_orbit: Option<u32>,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub pass_direction: Option<String>,
    #[serde(default)]
    pub mission_data_take_id: Option<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct S1BurstSafePlanRequest {
    pub selected_bursts: Vec<S1BurstSafePlanBurstInput>,
    #[serde(default)]
    pub candidate_batch_bursts: Vec<S1BurstSafePlanBurstInput>,
    #[serde(default)]
    pub source_batch_id: Option<String>,
    #[serde(default)]
    pub enforce_esd_min_bursts: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct S1BurstSafeEsdWarning {
    pub group_key: String,
    pub acquisition_date: String,
    pub subswath: String,
    pub polarization: String,
    pub burst_count: u64,
    pub min_required: u64,
    pub suggested_neighbor_burst_ids: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct S1BurstSafeSbasIncompleteDate {
    pub acquisition_date: String,
    pub missing_relative_burst_ids: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct S1BurstSafeSbasTrackSummary {
    pub track_number: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pass_direction: Option<String>,
    pub subswath: String,
    pub polarization: String,
    pub recommended_common_burst_ids: Vec<u32>,
    pub total_dates: u64,
    pub complete_date_count: u64,
    pub incomplete_dates: Vec<S1BurstSafeSbasIncompleteDate>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct S1BurstSafePlanReport {
    pub acquisition_group_count: u64,
    pub predicted_safe_count: u64,
    pub selected_burst_count: u64,
    pub subswaths: Vec<String>,
    pub polarizations: Vec<String>,
    pub esd_warnings: Vec<S1BurstSafeEsdWarning>,
    pub sbas_tracks: Vec<S1BurstSafeSbasTrackSummary>,
    pub requires_paired_assets: bool,
    pub unparseable_burst_ids: Vec<String>,
}

#[derive(Clone, Debug)]
struct NormalizedBurst {
    burst_id: String,
    platform: Platform,
    relative_orbit: u32,
    relative_burst_id: u32,
    subswath: Subswath,
    polarization: Polarization,
    pass_direction: Option<PassDirection>,
    acquisition_date: String,
    azimuth_time: UtcTimestamp,
    group_key: String,
}

const ASF_SLC_BURST_PREFIX: &str = "ASF::SLC-BURST::";

fn strip_asf_burst_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    let prefix_len = ASF_SLC_BURST_PREFIX.len();
    if trimmed
        .get(..prefix_len)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(ASF_SLC_BURST_PREFIX))
    {
        trimmed[prefix_len..].trim()
    } else {
        trimmed
    }
}

fn normalize_burst(input: &S1BurstSafePlanBurstInput) -> Option<NormalizedBurst> {
    let trimmed_id = strip_asf_burst_prefix(&input.burst_id);
    if trimmed_id.is_empty() {
        return None;
    }

    if let Ok(parsed) = ParsedBurstId::parse(trimmed_id) {
        let acquisition_date = input
            .acquisition_date
            .as_deref()
            .map(str::trim)
            .filter(|s| s.len() >= 10)
            .map(|s| s[..10].to_owned())
            .unwrap_or_else(|| format_date_from_timestamp(parsed.acquisition_timestamp));
        let platform = parsed
            .platform_hint
            .or_else(|| {
                input
                    .platform
                    .as_deref()
                    .and_then(|s| Platform::parse(s).ok())
            })
            .unwrap_or(Platform::S1A);
        let relative_orbit = input.relative_orbit.unwrap_or(0);
        let pass_direction = input
            .pass_direction
            .as_deref()
            .and_then(|s| PassDirection::parse(s).ok());
        let group_key = match input.mission_data_take_id {
            Some(mdt) => format!("{}:{mdt:06}", platform.as_str()),
            None => format!(
                "{}:{:03}:{}",
                platform.as_str(),
                relative_orbit,
                acquisition_date
            ),
        };
        return Some(NormalizedBurst {
            burst_id: trimmed_id.to_owned(),
            platform,
            relative_orbit,
            relative_burst_id: input.relative_burst_id.unwrap_or(parsed.relative_burst_id),
            subswath: parsed.subswath,
            polarization: parsed.polarization,
            pass_direction,
            acquisition_date,
            azimuth_time: parsed.acquisition_timestamp,
            group_key,
        });
    }

    // Fallback when caller provides explicit fields alongside an opaque ID.
    let platform = Platform::parse(input.platform.as_deref().unwrap_or("S1A")).ok()?;
    let subswath = Subswath::parse(input.subswath.as_deref()?).ok()?;
    let polarization = Polarization::parse(input.polarization.as_deref()?).ok()?;
    let relative_burst_id = input.relative_burst_id?;
    let relative_orbit = input.relative_orbit.unwrap_or(0);
    let acquisition_date = input
        .acquisition_date
        .as_deref()
        .map(str::trim)
        .filter(|s| s.len() >= 10)
        .map(|s| s[..10].to_owned())?;
    let pass_direction = input
        .pass_direction
        .as_deref()
        .and_then(|s| PassDirection::parse(s).ok());
    let azimuth_time = UtcTimestamp::parse(&format!("{acquisition_date}T00:00:00.000000"))
        .unwrap_or_else(|_| UtcTimestamp::from_epoch_micros(0));
    let group_key = match input.mission_data_take_id {
        Some(mdt) => format!("{}:{mdt:06}", platform.as_str()),
        None => format!(
            "{}:{:03}:{}",
            platform.as_str(),
            relative_orbit,
            acquisition_date
        ),
    };

    Some(NormalizedBurst {
        burst_id: trimmed_id.to_owned(),
        platform,
        relative_orbit,
        relative_burst_id,
        subswath,
        polarization,
        pass_direction,
        acquisition_date,
        azimuth_time,
        group_key,
    })
}

fn format_date_from_timestamp(ts: UtcTimestamp) -> String {
    let iso = ts.format_iso_micros();
    iso.get(..10).unwrap_or("0000-00-00").to_owned()
}

pub fn plan_s1_burst_safe(request: &S1BurstSafePlanRequest) -> S1BurstSafePlanReport {
    let mut selected = Vec::new();
    let mut unparseable_burst_ids = Vec::new();
    for item in &request.selected_bursts {
        if let Some(norm) = normalize_burst(item) {
            selected.push(norm);
        } else if !item.burst_id.trim().is_empty() {
            unparseable_burst_ids.push(item.burst_id.trim().to_owned());
        }
    }

    let candidate_batch: Vec<NormalizedBurst> = request
        .candidate_batch_bursts
        .iter()
        .filter_map(normalize_burst)
        .collect();

    let mut subswaths = BTreeSet::new();
    let mut polarizations = BTreeSet::new();
    let mut acquisition_groups: BTreeMap<String, Vec<&NormalizedBurst>> = BTreeMap::new();
    let mut selected_ids: BTreeSet<&str> = BTreeSet::new();

    for burst in &selected {
        subswaths.insert(burst.subswath.as_str().to_owned());
        polarizations.insert(burst.polarization.as_str().to_owned());
        selected_ids.insert(burst.burst_id.as_str());
        acquisition_groups
            .entry(burst.group_key.clone())
            .or_default()
            .push(burst);
    }

    let mut esd_warnings = Vec::new();
    for (group_key, group_bursts) in &acquisition_groups {
        let mut by_stream: BTreeMap<(Subswath, Polarization), Vec<&NormalizedBurst>> =
            BTreeMap::new();
        for burst in group_bursts {
            by_stream
                .entry((burst.subswath, burst.polarization))
                .or_default()
                .push(*burst);
        }
        for ((subswath, polarization), stream_bursts) in by_stream {
            let distinct_rel_ids: BTreeSet<u32> =
                stream_bursts.iter().map(|b| b.relative_burst_id).collect();
            if distinct_rel_ids.len() < ESD_MIN_BURSTS {
                let anchor = stream_bursts[0];
                let mut neighbor_candidates: Vec<(u32, String)> = candidate_batch
                    .iter()
                    .filter(|cand| {
                        cand.platform == anchor.platform
                            && cand.acquisition_date == anchor.acquisition_date
                            && cand.subswath == subswath
                            && cand.polarization == polarization
                            && !selected_ids.contains(cand.burst_id.as_str())
                            && !distinct_rel_ids.contains(&cand.relative_burst_id)
                            && distinct_rel_ids
                                .iter()
                                .any(|&id| id.abs_diff(cand.relative_burst_id) == 1)
                    })
                    .map(|cand| (cand.relative_burst_id, cand.burst_id.clone()))
                    .collect();
                neighbor_candidates.sort();
                neighbor_candidates.dedup_by(|a, b| a.1 == b.1);
                let suggested_neighbor_burst_ids =
                    neighbor_candidates.into_iter().map(|(_, id)| id).collect();

                esd_warnings.push(S1BurstSafeEsdWarning {
                    group_key: group_key.clone(),
                    acquisition_date: anchor.acquisition_date.clone(),
                    subswath: subswath.as_str().to_owned(),
                    polarization: polarization.as_str().to_owned(),
                    burst_count: distinct_rel_ids.len() as u64,
                    min_required: ESD_MIN_BURSTS as u64,
                    suggested_neighbor_burst_ids,
                });
            }
        }
    }

    // Multi-date SBAS alignment (only meaningful when >= 2 distinct dates exist).
    let distinct_dates: BTreeSet<&str> = selected
        .iter()
        .map(|b| b.acquisition_date.as_str())
        .collect();
    let mut sbas_tracks = Vec::new();
    if distinct_dates.len() >= 2 {
        let mut known_pass_by_key: BTreeMap<SbasTrackKey, bool> = BTreeMap::new();
        let observations: Vec<SbasBurstObservation> = selected
            .iter()
            .map(|b| {
                let key_pass = b.pass_direction.unwrap_or(PassDirection::Descending);
                let track_key = SbasTrackKey {
                    relative_orbit: b.relative_orbit,
                    pass_direction: key_pass,
                    subswath: b.subswath,
                    polarization: b.polarization,
                };
                let entry = known_pass_by_key.entry(track_key).or_insert(false);
                if b.pass_direction.is_some() {
                    *entry = true;
                }
                SbasBurstObservation {
                    acquisition_date: b.acquisition_date.clone(),
                    track: track_key,
                    relative_burst_id: b.relative_burst_id,
                    azimuth_time: b.azimuth_time,
                    center_lon: None,
                    center_lat: None,
                    burst_id: Some(b.burst_id.clone()),
                }
            })
            .collect();
        if let Ok(report) = align_sbas_stacks(&observations, &SbasAlignmentOptions::default()) {
            for track in report.tracks {
                let total_dates = track.date_coverage_matrix.len() as u64;
                if total_dates < 2 {
                    continue;
                }
                let pass_direction = if known_pass_by_key
                    .get(&track.track)
                    .copied()
                    .unwrap_or(false)
                {
                    Some(track.track.pass_direction.as_str().to_ascii_uppercase())
                } else {
                    None
                };
                sbas_tracks.push(S1BurstSafeSbasTrackSummary {
                    track_number: track.track.relative_orbit,
                    pass_direction,
                    subswath: track.track.subswath.as_str().to_owned(),
                    polarization: track.track.polarization.as_str().to_owned(),
                    recommended_common_burst_ids: track.recommended_contiguous_burst_ids,
                    total_dates,
                    complete_date_count: track.complete_dates.len() as u64,
                    incomplete_dates: track
                        .incomplete_dates
                        .into_iter()
                        .map(|inc| S1BurstSafeSbasIncompleteDate {
                            acquisition_date: inc.acquisition_date,
                            missing_relative_burst_ids: inc.missing_relative_burst_ids,
                        })
                        .collect(),
                });
            }
        }
    }

    let acquisition_group_count = acquisition_groups.len() as u64;
    S1BurstSafePlanReport {
        acquisition_group_count,
        predicted_safe_count: acquisition_group_count,
        selected_burst_count: selected.len() as u64,
        subswaths: subswaths.into_iter().collect(),
        polarizations: polarizations.into_iter().collect(),
        esd_warnings,
        sbas_tracks,
        requires_paired_assets: true,
        unparseable_burst_ids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn burst(id: &str) -> S1BurstSafePlanBurstInput {
        S1BurstSafePlanBurstInput {
            burst_id: id.to_owned(),
            acquisition_date: None,
            subswath: None,
            polarization: None,
            relative_burst_id: None,
            absolute_burst_id: None,
            relative_orbit: None,
            platform: None,
            pass_direction: None,
            mission_data_take_id: None,
        }
    }

    #[test]
    fn flags_single_burst_esd_warning_with_deterministic_neighbor_suggestions() {
        let req = S1BurstSafePlanRequest {
            selected_bursts: vec![burst("S1A_135523_IW1_20230502T100931_VV_E764-BURST")],
            candidate_batch_bursts: vec![
                burst("S1A_135524_IW1_20230502T100934_VV_E764-BURST"),
                burst("S1A_135522_IW1_20230502T100928_VV_E764-BURST"),
                burst("S1A_135526_IW1_20230502T100940_VV_E764-BURST"),
            ],
            source_batch_id: None,
            enforce_esd_min_bursts: false,
        };
        let report = plan_s1_burst_safe(&req);
        assert_eq!(report.acquisition_group_count, 1);
        assert_eq!(report.predicted_safe_count, 1);
        assert_eq!(report.esd_warnings.len(), 1);
        assert_eq!(report.esd_warnings[0].subswath, "IW1");
        assert_eq!(report.esd_warnings[0].burst_count, 1);
        assert_eq!(
            report.esd_warnings[0].suggested_neighbor_burst_ids,
            vec![
                "S1A_135522_IW1_20230502T100928_VV_E764-BURST".to_owned(),
                "S1A_135524_IW1_20230502T100934_VV_E764-BURST".to_owned(),
            ]
        );
    }

    #[test]
    fn strips_asf_slc_burst_prefix_case_insensitively() {
        let req = S1BurstSafePlanRequest {
            selected_bursts: vec![burst(
                "ASF::SLC-BURST::S1A_135523_IW1_20230502T100931_VV_E764-BURST",
            )],
            candidate_batch_bursts: vec![
                burst("asf::slc-burst::S1A_135524_IW1_20230502T100934_VV_E764-BURST"),
                burst("ASF::SLC-BURST::S1A_135523_IW1_20230502T100931_VV_E764-BURST"),
            ],
            source_batch_id: None,
            enforce_esd_min_bursts: false,
        };
        let report = plan_s1_burst_safe(&req);
        assert_eq!(report.selected_burst_count, 1);
        assert!(report.unparseable_burst_ids.is_empty());
        assert_eq!(report.esd_warnings.len(), 1);
        assert_eq!(
            report.esd_warnings[0].suggested_neighbor_burst_ids,
            vec!["S1A_135524_IW1_20230502T100934_VV_E764-BURST".to_owned()]
        );
    }

    #[test]
    fn computes_sbas_common_stack_and_surfaces_incomplete_dates() {
        let req = S1BurstSafePlanRequest {
            selected_bursts: vec![
                burst("S1A_135522_IW1_20230502T100928_VV_E764-BURST"),
                burst("S1A_135523_IW1_20230502T100931_VV_E764-BURST"),
                burst("S1A_135524_IW1_20230502T100934_VV_E764-BURST"),
                burst("S1A_135522_IW1_20230514T100928_VV_A111-BURST"),
                burst("S1A_135523_IW1_20230514T100931_VV_A111-BURST"),
                burst("S1A_135524_IW1_20230514T100934_VV_A111-BURST"),
                burst("S1A_135522_IW1_20230526T100928_VV_B222-BURST"),
                burst("S1A_135523_IW1_20230526T100931_VV_B222-BURST"),
            ],
            candidate_batch_bursts: Vec::new(),
            source_batch_id: None,
            enforce_esd_min_bursts: false,
        };
        let report = plan_s1_burst_safe(&req);
        assert_eq!(report.acquisition_group_count, 3);
        assert_eq!(report.predicted_safe_count, 3);
        assert!(report.esd_warnings.is_empty());
        assert_eq!(report.sbas_tracks.len(), 1);
        assert_eq!(
            report.sbas_tracks[0].recommended_common_burst_ids,
            vec![135522, 135523]
        );
        assert_eq!(report.sbas_tracks[0].total_dates, 3);
        assert_eq!(report.sbas_tracks[0].complete_date_count, 3);
        assert_eq!(
            report.sbas_tracks[0].pass_direction, None,
            "missing pass_direction must remain None instead of fabricating Descending"
        );
    }

    #[test]
    fn preserves_explicit_pass_direction_in_sbas_track_summary() {
        let mut b1 = burst("S1A_135522_IW1_20230502T100928_VV_E764-BURST");
        b1.relative_orbit = Some(84);
        b1.pass_direction = Some("ASCENDING".to_owned());
        let mut b2 = burst("S1A_135523_IW1_20230502T100931_VV_E764-BURST");
        b2.relative_orbit = Some(84);
        b2.pass_direction = Some("ASCENDING".to_owned());
        let mut b3 = burst("S1A_135522_IW1_20230514T100928_VV_A111-BURST");
        b3.relative_orbit = Some(84);
        b3.pass_direction = Some("ASCENDING".to_owned());
        let mut b4 = burst("S1A_135523_IW1_20230514T100931_VV_A111-BURST");
        b4.relative_orbit = Some(84);
        b4.pass_direction = Some("ASCENDING".to_owned());
        let report = plan_s1_burst_safe(&S1BurstSafePlanRequest {
            selected_bursts: vec![b1, b2, b3, b4],
            candidate_batch_bursts: Vec::new(),
            source_batch_id: None,
            enforce_esd_min_bursts: false,
        });
        assert_eq!(report.sbas_tracks.len(), 1);
        assert_eq!(report.sbas_tracks[0].track_number, 84);
        assert_eq!(
            report.sbas_tracks[0].pass_direction.as_deref(),
            Some("ASCENDING")
        );
    }
}
