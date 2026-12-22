//! NISAR same-pass adjacent-frame detection, grouping, canonical mosaic naming,
//! and pass-grouped manifest types shared across Rust crates and IPC boundaries.
//!
//! Supports both NASA ASF L-Band (`LSAR`, `NISAR_L1_...` / `NISAR_L2_...`) and
//! ISRO Bhoonidhi S-Band (`SSAR`, `NISAR_S1_...` / `NISAR_S2_...`) granules for
//! Level-1 (`RSLC`, `RIFG`, `RUNW`, `ROFF`) and Level-2 (`GSLC`, `GCOV`, `GUNW`,
//! `GOFF`) products.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Product processing level class for NISAR multi-frame handling.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum NisarProductClass {
    L1,
    L2,
}

impl NisarProductClass {
    pub fn from_level(level: &str) -> Option<Self> {
        match level.trim().to_ascii_uppercase().as_str() {
            "RSLC" | "RIFG" | "RUNW" | "ROFF" => Some(Self::L1),
            "GSLC" | "GCOV" | "GUNW" | "GOFF" => Some(Self::L2),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L1 => "L1",
            Self::L2 => "L2",
        }
    }
}

/// Parsed metadata tokens from a canonical NISAR L-Band or S-Band granule identifier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NisarGranuleTokens {
    pub raw_id: String,
    /// Stripped stem without `.h5` or trailing `_SUBSET`.
    pub clean_stem: String,
    /// `"L"` (ASF L-Band / LSAR) or `"S"` (Bhoonidhi S-Band / SSAR).
    pub band: String,
    /// `"RSLC"`, `"GSLC"`, `"GCOV"`, `"GUNW"`, `"GOFF"`, `"RIFG"`, `"RUNW"`, `"ROFF"`.
    pub product_level: String,
    pub product_class: NisarProductClass,
    /// Reference/primary repeat cycle number.
    pub cycle: u32,
    /// Secondary cycle number for interferometric / offset pair products (`GUNW`, `GOFF`, etc.).
    pub secondary_cycle: Option<u32>,
    /// Relative orbit track number.
    pub track: u32,
    /// Orbit pass direction: `'A'` (ascending) or `'D'` (descending).
    pub direction: char,
    /// Frame number along track.
    pub frame: u32,
    /// Original raw frame token as it appeared in the filename (e.g. `"073"`).
    pub raw_frame_token: String,
    /// Index of the frame token when split on `'_'`.
    pub frame_token_index: usize,
    /// Optional bandwidth/range-mode code (e.g. `"2005"`, `"4005"`, `"2500"`).
    pub bandwidth_or_mode: Option<String>,
    /// Polarization mode token (e.g. `"DHDH"`, `"SHNA"`, `"CRNA"`, `"SH"`).
    pub polarization_mode: String,
    /// Primary start UTC token (`YYYYMMDDTHHMMSS`).
    pub start_utc: String,
    /// Primary end UTC token (`YYYYMMDDTHHMMSS`), if present.
    pub end_utc: Option<String>,
    /// Primary pass date (`YYYYMMDD`).
    pub pass_date: String,
    /// Secondary pass date (`YYYYMMDD`) for pair products, if present.
    pub secondary_pass_date: Option<String>,
    /// Composite Release ID (e.g. `"P05036"`, `"P00500"`), if present.
    pub crid: Option<String>,
    /// True when the granule originates from S-Band (ISRO Bhoonidhi / `SSAR`).
    pub is_bhoonidhi_s_band: bool,
}

fn is_ascii_digits(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit())
}

fn is_nisar_utc_token(token: &str) -> bool {
    // Format: YYYYMMDDTHHMMSS (15 ASCII chars)
    let bytes = token.as_bytes();
    bytes.len() == 15
        && bytes[8] == b'T'
        && bytes[0..8].iter().all(u8::is_ascii_digit)
        && bytes[9..15].iter().all(u8::is_ascii_digit)
}

fn is_crid_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 4
        && (bytes[0] == b'P' || bytes[0] == b'R' || bytes[0] == b'T')
        && bytes[1..].iter().all(u8::is_ascii_digit)
}

fn strip_nisar_stem(raw: &str) -> &str {
    // Strip URL query strings and fragments BEFORE splitting on path separators
    // so `?token=...` or `?id=...` parameters are never parsed or leaked.
    let without_query = raw.split(['?', '#']).next().unwrap_or(raw).trim();
    let base = without_query
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(without_query)
        .trim();
    let unwrapped = if let Some(idx) = base.find("NISAR_") {
        let boundary_ok = idx == 0 || !base.as_bytes()[idx - 1].is_ascii_alphanumeric();
        if boundary_ok {
            &base[idx..]
        } else {
            base
        }
    } else if let Some(idx) = base.to_ascii_uppercase().find("NISAR_") {
        let boundary_ok = idx == 0 || !base.as_bytes()[idx - 1].is_ascii_alphanumeric();
        if boundary_ok {
            &base[idx..]
        } else {
            base
        }
    } else {
        base
    };
    let without_ext = unwrapped
        .strip_suffix(".h5")
        .or_else(|| unwrapped.strip_suffix(".H5"))
        .or_else(|| unwrapped.strip_suffix(".zip"))
        .or_else(|| unwrapped.strip_suffix(".ZIP"))
        .unwrap_or(unwrapped);
    without_ext
        .strip_suffix("_MOSAIC_SUBSET")
        .or_else(|| without_ext.strip_suffix("_CONCAT_SUBSET"))
        .or_else(|| without_ext.strip_suffix("_MOSAIC"))
        .or_else(|| without_ext.strip_suffix("_CONCAT"))
        .or_else(|| without_ext.strip_suffix("_SUBSET"))
        .unwrap_or(without_ext)
}

/// Normalizes a raw granule identifier, filename, path, or provider-wrapped ID
/// (e.g. `bhoonidhi:NISAR_S1_...`, `isro.nrsc.bhoonidhi/NISAR_S1_...`) to its
/// bare canonical NISAR granule stem, stripping any URL query/fragment first.
pub fn normalize_canonical_nisar_id(raw: &str) -> String {
    strip_nisar_stem(raw).to_owned()
}

/// Validates and returns the bare canonical NISAR granule stem when `raw`
/// parses as a legal NISAR L1/L2/S1/S2 identifier (URL query/fragment stripped
/// first and never trusted).
pub fn validate_canonical_nisar_id(raw: &str) -> Option<String> {
    let normalized = normalize_canonical_nisar_id(raw);
    parse_nisar_granule_tokens(&normalized).map(|_| normalized)
}

/// Parses an official NISAR L-Band (ASF) or S-Band (Bhoonidhi) granule ID or filename.
///
/// Handles both single-date products (`RSLC`, `GSLC`, `GCOV`) and interferometric/offset
/// pair products (`GUNW`, `GOFF`, `RIFG`, `RUNW`, `ROFF`).
pub fn parse_nisar_granule_tokens(raw_id: &str) -> Option<NisarGranuleTokens> {
    let clean_stem = strip_nisar_stem(raw_id);
    if clean_stem
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '?' | '#' | '&' | '='))
    {
        return None;
    }
    let tokens: Vec<&str> = clean_stem.split('_').collect();
    // Minimum structure: NISAR _ {L1|L2|S1|S2} _ {PT} _ {LEVEL} _ {CYC} _ {TRK} _ {DIR} _ {FRM} _ ...
    if tokens.len() < 8 || !tokens[0].eq_ignore_ascii_case("NISAR") {
        return None;
    }

    let band_level_tok = tokens[1].to_ascii_uppercase();
    let (band, fallback_class) = match band_level_tok.as_str() {
        "L1" => ("L".to_owned(), Some(NisarProductClass::L1)),
        "L2" => ("L".to_owned(), Some(NisarProductClass::L2)),
        "S1" => ("S".to_owned(), Some(NisarProductClass::L1)),
        "S2" => ("S".to_owned(), Some(NisarProductClass::L2)),
        _ => return None,
    };

    // Processing type token (`PR`, `RR`, `UR`, etc.) must be 2 ASCII letters.
    if tokens[2].len() != 2 || !tokens[2].bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }

    let product_level = tokens[3].to_ascii_uppercase();
    let product_class = NisarProductClass::from_level(&product_level).or(fallback_class)?;

    if !is_ascii_digits(tokens[4]) || !is_ascii_digits(tokens[5]) || !is_ascii_digits(tokens[7]) {
        return None;
    }
    let cycle: u32 = tokens[4].parse().ok()?;
    let track: u32 = tokens[5].parse().ok()?;
    let dir_upper = tokens[6].to_ascii_uppercase();
    let direction = match dir_upper.as_str() {
        "A" => 'A',
        "D" => 'D',
        _ => return None,
    };
    let frame: u32 = tokens[7].parse().ok()?;
    let raw_frame_token = tokens[7].to_owned();
    let frame_token_index = 7usize;

    let mut cursor = 8usize;
    let is_pair_level = matches!(
        product_level.as_str(),
        "GUNW" | "GOFF" | "RIFG" | "RUNW" | "ROFF"
    );

    // Optional secondary cycle (3 digits) for pair products.
    let secondary_cycle = if is_pair_level
        && cursor < tokens.len()
        && tokens[cursor].len() == 3
        && is_ascii_digits(tokens[cursor])
    {
        let val = tokens[cursor].parse::<u32>().ok();
        if val.is_some() {
            cursor += 1;
        }
        val
    } else {
        None
    };

    // Optional bandwidth/range-mode code (4 digits, e.g., 2005, 4005, 2500, 7700).
    let bandwidth_or_mode =
        if cursor < tokens.len() && tokens[cursor].len() == 4 && is_ascii_digits(tokens[cursor]) {
            let val = tokens[cursor].to_owned();
            cursor += 1;
            Some(val)
        } else {
            None
        };

    // Optional polarization mode token (2-4 ASCII uppercase letters, e.g., DHDH, SHNA, SH, DH).
    let mut polarization_mode = String::new();
    if cursor < tokens.len()
        && (2..=4).contains(&tokens[cursor].len())
        && tokens[cursor].bytes().all(|b| b.is_ascii_alphabetic())
    {
        polarization_mode = tokens[cursor].to_ascii_uppercase();
        cursor += 1;
    }

    // Collect UTC timestamps and optional CRID from remaining tokens.
    let mut timestamps: Vec<&str> = Vec::new();
    let mut crid: Option<String> = None;
    let mut center_is_isro = false;
    for &tok in &tokens[cursor..] {
        if is_nisar_utc_token(tok) {
            timestamps.push(tok);
        } else if crid.is_none() && is_crid_token(tok) {
            crid = Some(tok.to_ascii_uppercase());
        } else if tok.eq_ignore_ascii_case("I") && crid.is_some() {
            center_is_isro = true;
        }
    }

    let start_utc = (*timestamps.first()?).to_owned();
    let pass_date = start_utc[0..8].to_owned();
    let (end_utc, secondary_pass_date) = match timestamps.as_slice() {
        [_, end] => (Some((*end).to_owned()), None),
        [_, end, sec_start, ..] => (Some((*end).to_owned()), Some(sec_start[0..8].to_owned())),
        _ => (None, None),
    };

    let is_bhoonidhi_s_band = band == "S" || center_is_isro;

    Some(NisarGranuleTokens {
        raw_id: raw_id.to_owned(),
        clean_stem: clean_stem.to_owned(),
        band,
        product_level,
        product_class,
        cycle,
        secondary_cycle,
        track,
        direction,
        frame,
        raw_frame_token,
        frame_token_index,
        bandwidth_or_mode,
        polarization_mode,
        start_utc,
        end_utc,
        pass_date,
        secondary_pass_date,
        crid,
        is_bhoonidhi_s_band,
    })
}

/// Formats a contiguous frame span token like `"F073-074"` or `"F073-075"`.
pub fn format_nisar_frame_span_token(frames: &[u32]) -> String {
    match frames {
        [] => "F000".to_owned(),
        [single] => format!("F{single:03}"),
        [first, .., last] => format!("F{first:03}-{last:03}"),
    }
}

/// Builds the canonical NISAR mosaic HDF5 filename preserving official tokens.
///
/// Replaces the single frame token (e.g. `_073_`) with a span token (e.g. `_F073-074_`)
/// and appends `_MOSAIC_SUBSET.h5` (or custom suffix) so GAMMA / SARscape / isce3 /
/// MintPy / GDAL recognize the mission, level, cycle, track, direction, polarization,
/// and acquisition timestamp directly from the filename.
pub fn canonical_nisar_mosaic_filename(lead_granule_id: &str, frames: &[u32]) -> String {
    let span = format_nisar_frame_span_token(frames);
    let stem = canonical_nisar_mosaic_stem(lead_granule_id, frames);
    if stem.ends_with("_MOSAIC_SUBSET") {
        format!("{stem}.h5")
    } else if stem.contains(&span) {
        format!("{stem}_MOSAIC_SUBSET.h5")
    } else {
        format!("{stem}_{span}_MOSAIC_SUBSET.h5")
    }
}

/// Builds the canonical NISAR mosaic stem (without `.h5`).
pub fn canonical_nisar_mosaic_stem(lead_granule_id: &str, frames: &[u32]) -> String {
    let span = format_nisar_frame_span_token(frames);
    if let Some(tokens) = parse_nisar_granule_tokens(lead_granule_id) {
        let mut parts: Vec<String> = tokens
            .clean_stem
            .split('_')
            .map(ToOwned::to_owned)
            .collect();
        if tokens.frame_token_index < parts.len() {
            parts[tokens.frame_token_index] = span;
        }
        format!("{}_MOSAIC_SUBSET", parts.join("_"))
    } else {
        let clean = strip_nisar_stem(lead_granule_id);
        format!("{clean}_{span}_MOSAIC_SUBSET")
    }
}

/// Builds the canonical NISAR L1 RSLC along-track concatenation HDF5 filename.
///
/// Replaces the single frame token (e.g. `_073_`) with a span token (e.g. `_F073-074_`)
/// and appends `_CONCAT_SUBSET.h5`.
pub fn canonical_nisar_concat_filename(lead_granule_id: &str, frames: &[u32]) -> String {
    let stem = canonical_nisar_concat_stem(lead_granule_id, frames);
    format!("{stem}.h5")
}

/// Builds the canonical NISAR L1 RSLC along-track concatenation stem (without `.h5`).
pub fn canonical_nisar_concat_stem(lead_granule_id: &str, frames: &[u32]) -> String {
    let span = format_nisar_frame_span_token(frames);
    if let Some(tokens) = parse_nisar_granule_tokens(lead_granule_id) {
        let mut parts: Vec<String> = tokens
            .clean_stem
            .split('_')
            .map(ToOwned::to_owned)
            .collect();
        if tokens.frame_token_index < parts.len() {
            parts[tokens.frame_token_index] = span;
        }
        format!("{}_CONCAT_SUBSET", parts.join("_"))
    } else {
        let clean = strip_nisar_stem(lead_granule_id);
        format!("{clean}_{span}_CONCAT_SUBSET")
    }
}

/// Builds a collision-safe variant filename `<stem>-<suffix_hex>.h5` when another
/// distinct subset already occupies the canonical path.
pub fn collision_safe_nisar_filename(canonical_stem: &str, suffix_hex: &str) -> String {
    format!("{canonical_stem}-{suffix_hex}.h5")
}

/// A contiguous group of same-pass adjacent NISAR frames (e.g., F073 + F074).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NisarAdjacentFrameGroup {
    pub group_id: String,
    pub band: String,
    pub product_level: String,
    pub product_class: NisarProductClass,
    pub cycle: u32,
    pub secondary_cycle: Option<u32>,
    pub track: u32,
    pub direction: char,
    pub frames: Vec<u32>,
    pub frame_span_token: String,
    pub pass_date: String,
    pub secondary_pass_date: Option<String>,
    pub bandwidth_or_mode: Option<String>,
    pub polarization_mode: String,
    /// Member granule IDs ordered strictly by ascending frame number.
    pub member_ids: Vec<String>,
    pub canonical_mosaic_stem: String,
    pub canonical_mosaic_filename: String,
    /// True when `product_class == L2` and the group contains at least 2 adjacent frames.
    pub can_seamless_mosaic: bool,
    pub canonical_concat_stem: String,
    pub canonical_concat_filename: String,
    /// True when `product_level == "RSLC"` and the group contains at least 2 adjacent frames.
    pub can_along_track_concat: bool,
}

/// Describes an ambiguous duplicate frame slot where multiple distinct granules
/// share the same `(band, product_level, cycle, secondary_cycle, track, direction,
/// pass_date, secondary_pass_date, bandwidth_or_mode, polarization_mode, frame)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NisarAmbiguousFrameSlot {
    pub band: String,
    pub product_level: String,
    pub cycle: u32,
    pub secondary_cycle: Option<u32>,
    pub track: u32,
    pub direction: char,
    pub pass_date: String,
    pub secondary_pass_date: Option<String>,
    pub bandwidth_or_mode: Option<String>,
    pub polarization_mode: String,
    pub frame: u32,
    pub conflicting_ids: Vec<String>,
}

/// Error returned by [`group_same_pass_adjacent_frames_checked`] when ambiguous
/// duplicate granules collide on the same frame slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NisarMultiframeGroupError {
    pub code: String,
    pub message: String,
    pub ambiguous_slots: Vec<NisarAmbiguousFrameSlot>,
}

impl std::fmt::Display for NisarMultiframeGroupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for NisarMultiframeGroupError {}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PassGroupKey {
    band: String,
    product_level: String,
    cycle: u32,
    secondary_cycle: Option<u32>,
    track: u32,
    direction: char,
    pass_date: String,
    secondary_pass_date: Option<String>,
    bandwidth_or_mode: Option<String>,
    polarization_mode: String,
}

enum FrameSlotState {
    Unique(String, Box<NisarGranuleTokens>),
    Ambiguous(Vec<String>),
}

fn collect_pass_buckets(
    granule_ids: &[String],
) -> BTreeMap<PassGroupKey, BTreeMap<u32, FrameSlotState>> {
    let mut buckets: BTreeMap<PassGroupKey, BTreeMap<u32, FrameSlotState>> = BTreeMap::new();

    for id in granule_ids {
        let Some(tokens) = parse_nisar_granule_tokens(id) else {
            continue;
        };
        let key = PassGroupKey {
            band: tokens.band.clone(),
            product_level: tokens.product_level.clone(),
            cycle: tokens.cycle,
            secondary_cycle: tokens.secondary_cycle,
            track: tokens.track,
            direction: tokens.direction,
            pass_date: tokens.pass_date.clone(),
            secondary_pass_date: tokens.secondary_pass_date.clone(),
            bandwidth_or_mode: tokens.bandwidth_or_mode.clone(),
            polarization_mode: tokens.polarization_mode.clone(),
        };
        let frame_map = buckets.entry(key).or_default();
        match frame_map.get_mut(&tokens.frame) {
            None => {
                frame_map.insert(
                    tokens.frame,
                    FrameSlotState::Unique(id.clone(), Box::new(tokens)),
                );
            }
            Some(FrameSlotState::Unique(existing_id, existing_tokens)) => {
                if existing_tokens
                    .clean_stem
                    .eq_ignore_ascii_case(&tokens.clean_stem)
                {
                    // Exact duplicate reference to the same granule; keep idempotently.
                    continue;
                }
                let mut conflicts = vec![existing_id.clone(), id.clone()];
                conflicts.sort();
                conflicts.dedup();
                frame_map.insert(tokens.frame, FrameSlotState::Ambiguous(conflicts));
            }
            Some(FrameSlotState::Ambiguous(conflicts)) => {
                if !conflicts.contains(id) {
                    conflicts.push(id.clone());
                    conflicts.sort();
                }
            }
        }
    }

    buckets
}

/// Returns all ambiguous duplicate frame slots where multiple distinct granules
/// collide on the same pass/bandwidth/polarization/frame identity.
pub fn find_ambiguous_nisar_frame_slots(granule_ids: &[String]) -> Vec<NisarAmbiguousFrameSlot> {
    let buckets = collect_pass_buckets(granule_ids);
    let mut ambiguous = Vec::new();
    for (key, frame_map) in buckets {
        for (frame, state) in frame_map {
            if let FrameSlotState::Ambiguous(conflicting_ids) = state {
                ambiguous.push(NisarAmbiguousFrameSlot {
                    band: key.band.clone(),
                    product_level: key.product_level.clone(),
                    cycle: key.cycle,
                    secondary_cycle: key.secondary_cycle,
                    track: key.track,
                    direction: key.direction,
                    pass_date: key.pass_date.clone(),
                    secondary_pass_date: key.secondary_pass_date.clone(),
                    bandwidth_or_mode: key.bandwidth_or_mode.clone(),
                    polarization_mode: key.polarization_mode.clone(),
                    frame,
                    conflicting_ids,
                });
            }
        }
    }
    ambiguous
}

/// Strictly groups contiguous same-pass adjacent-frame runs, returning an error
/// if any frame slot has multiple distinct conflicting granules.
pub fn group_same_pass_adjacent_frames_checked(
    granule_ids: &[String],
) -> Result<Vec<NisarAdjacentFrameGroup>, NisarMultiframeGroupError> {
    let (groups, ambiguous) = group_with_ambiguities(granule_ids);
    if !ambiguous.is_empty() {
        let slots = ambiguous
            .iter()
            .map(|a| format!("T{:03}_{}_F{:03}", a.track, a.direction, a.frame))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(NisarMultiframeGroupError {
            code: "NISAR_MULTIFRAME_AMBIGUOUS_DUPLICATE_FRAME".to_owned(),
            message: format!("检测到同一过境帧号存在多个冲突景 ({slots})，已拒绝自动选择与拼接"),
            ambiguous_slots: ambiguous,
        });
    }
    Ok(groups)
}

/// Detects and returns contiguous same-pass adjacent-frame groups containing >= 2 frames.
///
/// Scenes are grouped by `(band, product_level, cycle, secondary_cycle, track, direction,
/// pass_date, secondary_pass_date, bandwidth_or_mode, polarization_mode)` and then split
/// into maximal consecutive runs where `frame[i + 1] == frame[i] + 1`.
///
/// Singletons and non-NISAR IDs are excluded. Exact duplicate references to the same
/// granule stem are deduplicated idempotently; conflicting distinct granules sharing the
/// same frame slot mark that slot ambiguous, exclude it, and split any adjacent run so
/// no caller silently picks an arbitrary duplicate.
pub fn group_same_pass_adjacent_frames(granule_ids: &[String]) -> Vec<NisarAdjacentFrameGroup> {
    group_with_ambiguities(granule_ids).0
}

fn group_with_ambiguities(
    granule_ids: &[String],
) -> (Vec<NisarAdjacentFrameGroup>, Vec<NisarAmbiguousFrameSlot>) {
    let buckets = collect_pass_buckets(granule_ids);
    let mut groups = Vec::new();
    let mut ambiguous = Vec::new();
    for (key, frame_map) in buckets {
        let mut run: Vec<(u32, String, NisarGranuleTokens)> = Vec::new();
        for (frame, state) in frame_map {
            match state {
                FrameSlotState::Unique(id, tok) => {
                    if let Some(prev) = run.last() {
                        if frame != prev.0.saturating_add(1) {
                            push_group_if_multi(&key, &run, &mut groups);
                            run.clear();
                        }
                    }
                    run.push((frame, id, *tok));
                }
                FrameSlotState::Ambiguous(conflicting_ids) => {
                    // Reject the ambiguous slot explicitly and break any contiguous chain.
                    push_group_if_multi(&key, &run, &mut groups);
                    run.clear();
                    ambiguous.push(NisarAmbiguousFrameSlot {
                        band: key.band.clone(),
                        product_level: key.product_level.clone(),
                        cycle: key.cycle,
                        secondary_cycle: key.secondary_cycle,
                        track: key.track,
                        direction: key.direction,
                        pass_date: key.pass_date.clone(),
                        secondary_pass_date: key.secondary_pass_date.clone(),
                        bandwidth_or_mode: key.bandwidth_or_mode.clone(),
                        polarization_mode: key.polarization_mode.clone(),
                        frame,
                        conflicting_ids,
                    });
                }
            }
        }
        push_group_if_multi(&key, &run, &mut groups);
    }

    (groups, ambiguous)
}

fn push_group_if_multi(
    key: &PassGroupKey,
    run: &[(u32, String, NisarGranuleTokens)],
    out: &mut Vec<NisarAdjacentFrameGroup>,
) {
    if run.len() < 2 {
        return;
    }
    let frames: Vec<u32> = run.iter().map(|(f, _, _)| *f).collect();
    let frame_span_token = format_nisar_frame_span_token(&frames);
    let member_ids: Vec<String> = run.iter().map(|(_, id, _)| id.clone()).collect();
    let lead = &run[0];
    let band_dir = if key.band == "S" { "SSAR" } else { "LSAR" };
    let bw_suffix = key
        .bandwidth_or_mode
        .as_deref()
        .map(|bw| format!("_BW{bw}"))
        .unwrap_or_default();
    let group_id = match (&key.secondary_cycle, &key.secondary_pass_date) {
        (Some(sc), Some(sd)) => format!(
            "{band_dir}_{}_C{:03}-{sc:03}_T{:03}_{}_{frame_span_token}_{}_{sd}{bw_suffix}",
            key.product_level, key.cycle, key.track, key.direction, key.pass_date
        ),
        _ => format!(
            "{band_dir}_{}_C{:03}_T{:03}_{}_{frame_span_token}_{}{bw_suffix}",
            key.product_level, key.cycle, key.track, key.direction, key.pass_date
        ),
    };
    let canonical_mosaic_stem = canonical_nisar_mosaic_stem(&lead.1, &frames);
    let canonical_mosaic_filename = canonical_nisar_mosaic_filename(&lead.1, &frames);
    let canonical_concat_stem = canonical_nisar_concat_stem(&lead.1, &frames);
    let canonical_concat_filename = canonical_nisar_concat_filename(&lead.1, &frames);
    let product_class = lead.2.product_class;
    let can_seamless_mosaic = product_class == NisarProductClass::L2;
    let can_along_track_concat = key.product_level.eq_ignore_ascii_case("RSLC");

    out.push(NisarAdjacentFrameGroup {
        group_id,
        band: key.band.clone(),
        product_level: key.product_level.clone(),
        product_class,
        cycle: key.cycle,
        secondary_cycle: key.secondary_cycle,
        track: key.track,
        direction: key.direction,
        frames,
        frame_span_token,
        pass_date: key.pass_date.clone(),
        secondary_pass_date: key.secondary_pass_date.clone(),
        bandwidth_or_mode: key.bandwidth_or_mode.clone(),
        polarization_mode: key.polarization_mode.clone(),
        member_ids,
        canonical_mosaic_stem,
        canonical_mosaic_filename,
        can_seamless_mosaic,
        canonical_concat_stem,
        canonical_concat_filename,
        can_along_track_concat,
    });
}

/// Candidate frame metrics used to select the primary mosaic anchor deterministically.
///
/// Strict total ordering:
/// `(aoi_overlap_area_desc, valid_pixel_count_desc, frame_number_asc, granule_id_asc)`.
#[derive(Clone, Debug, PartialEq)]
pub struct NisarFrameAnchorMetrics {
    pub frame_index: usize,
    pub frame_number: u32,
    pub granule_id: String,
    pub aoi_overlap_area: f64,
    pub valid_pixel_count: usize,
}

/// Result of deterministic primary anchor selection across candidate frames.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NisarAnchorOrdering {
    /// Original `frame_index` values ordered from primary anchor (index 0) to secondary frames.
    pub ordered_indices: Vec<usize>,
    /// Short deterministic tie-break reason explaining why index 0 was selected.
    pub selection_reason: String,
}

/// Quantization scale for converting floating-point AOI overlap areas into a
/// strict total-order integer bucket key (avoids non-transitive pairwise epsilon comparisons).
const ANCHOR_AREA_QUANTIZE_SCALE: f64 = 1_000_000.0;

fn quantized_area_bucket(area: f64) -> u128 {
    if !area.is_finite() || area <= 0.0 {
        return 0;
    }
    let scaled = area * ANCHOR_AREA_QUANTIZE_SCALE;
    if !scaled.is_finite() || scaled >= (u128::MAX as f64) {
        u128::MAX
    } else {
        scaled.round() as u128
    }
}

/// Orders mosaic candidate frames by the owner-mandated strict total order:
/// 1. Largest quantized AOI overlap area (`desc`)
/// 2. Largest valid pixel count (`desc`)
/// 3. Lowest frame number (`asc`)
/// 4. Lexicographically smallest granule ID (`asc`)
pub fn order_nisar_mosaic_anchors(candidates: &[NisarFrameAnchorMetrics]) -> NisarAnchorOrdering {
    if candidates.len() <= 1 {
        return NisarAnchorOrdering {
            ordered_indices: candidates.iter().map(|c| c.frame_index).collect(),
            selection_reason: "single_frame".to_owned(),
        };
    }

    let mut ranked: Vec<&NisarFrameAnchorMetrics> = candidates.iter().collect();
    ranked.sort_by_key(|c| {
        (
            std::cmp::Reverse(quantized_area_bucket(c.aoi_overlap_area)),
            std::cmp::Reverse(c.valid_pixel_count),
            c.frame_number,
            c.granule_id.as_str(),
            c.frame_index,
        )
    });

    let first = ranked[0];
    let second = ranked[1];
    let selection_reason = if quantized_area_bucket(first.aoi_overlap_area)
        != quantized_area_bucket(second.aoi_overlap_area)
    {
        "largest_aoi_overlap"
    } else if first.valid_pixel_count != second.valid_pixel_count {
        "tie_valid_pixel_count"
    } else if first.frame_number != second.frame_number {
        "tie_frame_number"
    } else {
        "tie_granule_id"
    }
    .to_owned();

    NisarAnchorOrdering {
        ordered_indices: ranked.into_iter().map(|c| c.frame_index).collect(),
        selection_reason,
    }
}

/// Manifest written to the output directory (`multiframe_manifest.json`) linking
/// same-pass adjacent frames for L1 pass-grouped crops or L2 mosaics/fallbacks.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NisarMultiframeManifest {
    pub schema_version: u32,
    pub product_level: String,
    pub band: String,
    pub product_class: NisarProductClass,
    pub bbox_wgs84: [f64; 4],
    pub groups: Vec<NisarMultiframeManifestGroup>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NisarMultiframeManifestGroup {
    pub group_id: String,
    pub cycle: u32,
    pub track: u32,
    pub direction: char,
    pub frames: Vec<u32>,
    pub frame_span_token: String,
    pub pass_date: String,
    /// `"pass_grouped_separate"`, `"l2_mosaic_completed"`, `"rslc_concat_completed"`, or `"fallback_separate"`.
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mosaic_output_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diagnostic: Option<String>,
    pub members: Vec<NisarMultiframeManifestMember>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NisarMultiframeManifestMember {
    pub granule_id: String,
    pub frame: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
}

impl NisarMultiframeManifest {
    pub const SCHEMA_VERSION: u32 = 1;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_asf_lband_l1_and_l2_single_date_granules() {
        let rslc = "NISAR_L1_PR_RSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001.h5";
        let tok = parse_nisar_granule_tokens(rslc).expect("should parse L1 RSLC");
        assert_eq!(tok.band, "L");
        assert_eq!(tok.product_level, "RSLC");
        assert_eq!(tok.product_class, NisarProductClass::L1);
        assert_eq!(tok.cycle, 37);
        assert_eq!(tok.track, 163);
        assert_eq!(tok.direction, 'D');
        assert_eq!(tok.frame, 73);
        assert_eq!(tok.bandwidth_or_mode.as_deref(), Some("2005"));
        assert_eq!(tok.polarization_mode, "DHDH");
        assert_eq!(tok.pass_date, "20261206");
        assert_eq!(tok.crid.as_deref(), Some("P05036"));
        assert!(!tok.is_bhoonidhi_s_band);

        let gslc = "NISAR_L2_PR_GSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001_SUBSET.h5";
        let tok2 = parse_nisar_granule_tokens(gslc).expect("should parse L2 GSLC subset");
        assert_eq!(tok2.band, "L");
        assert_eq!(tok2.product_level, "GSLC");
        assert_eq!(tok2.product_class, NisarProductClass::L2);
        assert_eq!(tok2.frame, 74);
        assert_eq!(tok2.raw_frame_token, "074");
    }

    #[test]
    fn parses_bhoonidhi_sband_granules() {
        let ssar = "NISAR_S1_PR_RSLC_029_053_A_140_2500_CRNA_A_20260831T053450_20260831T053520_P00500_N_P_I_001";
        let tok = parse_nisar_granule_tokens(ssar).expect("should parse S-band RSLC");
        assert_eq!(tok.band, "S");
        assert_eq!(tok.product_level, "RSLC");
        assert_eq!(tok.product_class, NisarProductClass::L1);
        assert_eq!(tok.cycle, 29);
        assert_eq!(tok.track, 53);
        assert_eq!(tok.direction, 'A');
        assert_eq!(tok.frame, 140);
        assert_eq!(tok.polarization_mode, "CRNA");
        assert!(tok.is_bhoonidhi_s_band);

        let sgcov = "NISAR_S2_PR_GCOV_029_053_A_141_2500_CRNA_A_20260831T053520_20260831T053550_P00500_N_P_I_001";
        let tok2 = parse_nisar_granule_tokens(sgcov).expect("should parse S-band GCOV");
        assert_eq!(tok2.band, "S");
        assert_eq!(tok2.product_level, "GCOV");
        assert_eq!(tok2.product_class, NisarProductClass::L2);
        assert_eq!(tok2.frame, 141);
        assert!(tok2.is_bhoonidhi_s_band);
    }

    #[test]
    fn parses_gunw_pair_granules_and_groups_matching_pairs_only() {
        let f73_p1 = "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001";
        let f74_p1 = "NISAR_L2_PR_GUNW_037_163_D_074_038_2005_SH_A_20261206T225818_20261206T225853_20261218T225818_20261218T225853_P05036_N_F_J_001";
        let f74_p2 = "NISAR_L2_PR_GUNW_037_163_D_074_039_2005_SH_A_20261206T225818_20261206T225853_20261230T225818_20261230T225853_P05036_N_F_J_001";

        let groups = group_same_pass_adjacent_frames(&[
            f74_p1.to_owned(),
            f73_p1.to_owned(),
            f74_p2.to_owned(),
        ]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].frames, vec![73, 74]);
        assert_eq!(groups[0].secondary_cycle, Some(38));
        assert_eq!(groups[0].secondary_pass_date.as_deref(), Some("20261218"));
        assert!(groups[0].can_seamless_mosaic);
        assert_eq!(groups[0].member_ids, vec![f73_p1, f74_p1]);
    }

    #[test]
    fn groups_contiguous_runs_and_splits_gaps() {
        let ids = vec![
            "NISAR_L2_PR_GSLC_037_163_D_075_2005_DHDH_A_20261206T225853_20261206T225928_P05036_N_F_J_001".to_owned(),
            "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001".to_owned(),
            "NISAR_L2_PR_GSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001".to_owned(),
            // gap at 076
            "NISAR_L2_PR_GSLC_037_163_D_077_2005_DHDH_A_20261206T230003_20261206T230038_P05036_N_F_J_001".to_owned(),
            "NISAR_L2_PR_GSLC_037_163_D_078_2005_DHDH_A_20261206T230038_20261206T230113_P05036_N_F_J_001".to_owned(),
            // singleton different track
            "NISAR_L2_PR_GSLC_037_112_D_016_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001".to_owned(),
        ];

        let groups = group_same_pass_adjacent_frames(&ids);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].frames, vec![73, 74, 75]);
        assert_eq!(groups[0].frame_span_token, "F073-075");
        assert!(groups[0].canonical_mosaic_filename.contains("_F073-075_"));
        assert!(groups[0]
            .canonical_mosaic_filename
            .ends_with("_MOSAIC_SUBSET.h5"));
        assert_eq!(groups[1].frames, vec![77, 78]);
        assert_eq!(groups[1].frame_span_token, "F077-078");
    }

    #[test]
    fn canonical_mosaic_filename_preserves_official_tokens() {
        let lead = "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let name = canonical_nisar_mosaic_filename(lead, &[73, 74]);
        assert_eq!(
            name,
            "NISAR_L2_PR_GSLC_037_163_D_F073-074_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001_MOSAIC_SUBSET.h5"
        );
    }

    #[test]
    fn l1_rslc_group_enables_along_track_concat_only() {
        let f16 = "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001";
        let f17 = "NISAR_L1_PR_RSLC_037_112_A_017_4005_DHDH_A_20261206T225818_P05036_N_P_J_001";
        let groups = group_same_pass_adjacent_frames(&[f16.to_owned(), f17.to_owned()]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].product_class, NisarProductClass::L1);
        assert!(!groups[0].can_seamless_mosaic);
        assert!(groups[0].can_along_track_concat);
        assert_eq!(
            groups[0].canonical_concat_filename,
            "NISAR_L1_PR_RSLC_037_112_A_F016-017_4005_DHDH_A_20261206T225743_P05036_N_P_J_001_CONCAT_SUBSET.h5"
        );
        // Strip `_CONCAT_SUBSET` round-trip
        let tok = parse_nisar_granule_tokens(&groups[0].canonical_concat_filename);
        assert!(tok.is_none(), "span token F016-017 is not a single frame");
        let single_concat = format!("{f16}_CONCAT_SUBSET.h5");
        let tok_single = parse_nisar_granule_tokens(&single_concat).expect("strip CONCAT_SUBSET");
        assert_eq!(tok_single.frame, 16);

        // Non-RSLC L1 products remain pass-grouped only
        let r1 = "NISAR_L1_PR_RIFG_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001";
        let r2 = "NISAR_L1_PR_RIFG_037_163_D_074_038_2005_SH_A_20261206T225818_20261206T225853_20261218T225818_20261218T225853_P05036_N_F_J_001";
        let rgroups = group_same_pass_adjacent_frames(&[r1.to_owned(), r2.to_owned()]);
        assert_eq!(rgroups.len(), 1);
        assert!(!rgroups[0].can_seamless_mosaic);
        assert!(!rgroups[0].can_along_track_concat);
    }

    #[test]
    fn collision_safe_filename_appends_hex_suffix() {
        let lead = "NISAR_L1_PR_RSLC_037_163_D_073_4005_DHDH_A_20261210T122428_20261210T122457_P05036_N_F_J_001";
        let stem = canonical_nisar_concat_stem(lead, &[73, 74]);
        let col = collision_safe_nisar_filename(&stem, "a1b2c3d4");
        assert!(col.ends_with("_CONCAT_SUBSET-a1b2c3d4.h5"));
        assert!(col.contains("_F073-074_"));
    }

    #[test]
    fn rejects_different_cycle_or_direction_or_band() {
        let a = "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
        let diff_cycle = "NISAR_L2_PR_GSLC_038_163_D_074_2005_DHDH_A_20261218T225818_20261218T225853_P05036_N_F_J_001";
        let diff_dir = "NISAR_L2_PR_GSLC_037_163_A_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let diff_band = "NISAR_S2_PR_GSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
        let groups = group_same_pass_adjacent_frames(&[
            a.to_owned(),
            diff_cycle.to_owned(),
            diff_dir.to_owned(),
            diff_band.to_owned(),
        ]);
        assert!(groups.is_empty());
    }

    #[test]
    fn anchor_ordering_prefers_largest_aoi_overlap_then_deterministic_tie_break() {
        // Asymmetric overlap: Frame 74 covers 70% vs Frame 73 covers 30% -> Frame 74 wins.
        let asym = order_nisar_mosaic_anchors(&[
            NisarFrameAnchorMetrics {
                frame_index: 0,
                frame_number: 73,
                granule_id: "G73".to_owned(),
                aoi_overlap_area: 0.30,
                valid_pixel_count: 500,
            },
            NisarFrameAnchorMetrics {
                frame_index: 1,
                frame_number: 74,
                granule_id: "G74".to_owned(),
                aoi_overlap_area: 0.70,
                valid_pixel_count: 100,
            },
        ]);
        assert_eq!(asym.ordered_indices, vec![1, 0]);
        assert_eq!(asym.selection_reason, "largest_aoi_overlap");

        // Exact 50/50 tie -> valid_pixel_count_desc wins.
        let tie_pixels = order_nisar_mosaic_anchors(&[
            NisarFrameAnchorMetrics {
                frame_index: 0,
                frame_number: 73,
                granule_id: "G73".to_owned(),
                aoi_overlap_area: 0.50,
                valid_pixel_count: 120,
            },
            NisarFrameAnchorMetrics {
                frame_index: 1,
                frame_number: 74,
                granule_id: "G74".to_owned(),
                aoi_overlap_area: 0.50,
                valid_pixel_count: 240,
            },
        ]);
        assert_eq!(tie_pixels.ordered_indices, vec![1, 0]);
        assert_eq!(tie_pixels.selection_reason, "tie_valid_pixel_count");

        // Exact 50/50 tie and equal valid pixels -> frame_number_asc wins regardless of input order.
        let tie_frame_fwd = order_nisar_mosaic_anchors(&[
            NisarFrameAnchorMetrics {
                frame_index: 0,
                frame_number: 74,
                granule_id: "G74".to_owned(),
                aoi_overlap_area: 0.50,
                valid_pixel_count: 100,
            },
            NisarFrameAnchorMetrics {
                frame_index: 1,
                frame_number: 73,
                granule_id: "G73".to_owned(),
                aoi_overlap_area: 0.50,
                valid_pixel_count: 100,
            },
        ]);
        assert_eq!(tie_frame_fwd.ordered_indices, vec![1, 0]);
        assert_eq!(tie_frame_fwd.selection_reason, "tie_frame_number");

        // Exact tie down to granule_id -> granule_id_asc breaks tie deterministically.
        let tie_id = order_nisar_mosaic_anchors(&[
            NisarFrameAnchorMetrics {
                frame_index: 0,
                frame_number: 73,
                granule_id: "G73_B".to_owned(),
                aoi_overlap_area: 0.50,
                valid_pixel_count: 100,
            },
            NisarFrameAnchorMetrics {
                frame_index: 1,
                frame_number: 73,
                granule_id: "G73_A".to_owned(),
                aoi_overlap_area: 0.50,
                valid_pixel_count: 100,
            },
        ]);
        assert_eq!(tie_id.ordered_indices, vec![1, 0]);
        assert_eq!(tie_id.selection_reason, "tie_granule_id");
    }

    #[test]
    fn normalizes_provider_wrapped_sband_granule_ids() {
        let bare = "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001";
        assert_eq!(
            normalize_canonical_nisar_id(&format!("bhoonidhi:{bare}")),
            bare
        );
        assert_eq!(
            normalize_canonical_nisar_id(&format!("isro.nrsc.bhoonidhi/{bare}.h5")),
            bare
        );
        assert_eq!(
            normalize_canonical_nisar_id(&format!("/data/tmp/{bare}_SUBSET.h5")),
            bare
        );
        assert_eq!(normalize_canonical_nisar_id(&format!("{bare}.zip")), bare);
    }

    #[test]
    fn splits_bandwidth_transitions_and_rejects_mismatched_bandwidth_pairs() {
        // Real live Bhoonidhi S-Band bandwidth transition observed on cycle 032 track 077 D.
        let f74_3700 = "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001";
        let f75_3700 = "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131529_P00500_M_P_I_001";
        let f75_2500 = "NISAR_S1_PR_RSLC_032_077_D_075_2500_CRNA_A_20261005T131530_20261005T131600_P00500_M_P_I_001";
        let f76_2500 = "NISAR_S1_PR_RSLC_032_077_D_076_2500_CRNA_A_20261005T131557_20261005T131626_P00500_M_F_I_001";

        // Mismatched bandwidth adjacent pair MUST NOT group.
        assert!(
            group_same_pass_adjacent_frames(&[f74_3700.to_owned(), f75_2500.to_owned(),])
                .is_empty()
        );

        // Full transition separates cleanly into two bandwidth-coherent groups.
        let groups = group_same_pass_adjacent_frames_checked(&[
            f74_3700.to_owned(),
            f75_2500.to_owned(),
            f75_3700.to_owned(),
            f76_2500.to_owned(),
        ])
        .expect("different bandwidths are disjoint groups, not ambiguous duplicates");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].bandwidth_or_mode.as_deref(), Some("2500"));
        assert_eq!(groups[0].frames, vec![75, 76]);
        assert!(groups[0].can_along_track_concat);
        assert_eq!(groups[1].bandwidth_or_mode.as_deref(), Some("3700"));
        assert_eq!(groups[1].frames, vec![74, 75]);
        assert_ne!(groups[0].group_id, groups[1].group_id);
    }

    #[test]
    fn rejects_ambiguous_duplicate_frames_and_breaks_adjacent_chain() {
        let f74 = "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001";
        let f75_a = "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131559_P00500_M_F_I_001";
        let f75_b = "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131559_P00501_M_F_I_001";
        let f76 = "NISAR_S1_PR_RSLC_032_077_D_076_3700_CRNA_A_20261005T131557_20261005T131633_P00500_M_F_I_001";

        // Exact duplicate reference deduplicates cleanly.
        let deduped = group_same_pass_adjacent_frames_checked(&[
            f74.to_owned(),
            f75_a.to_owned(),
            format!("{f75_a}.h5"),
        ])
        .expect("identical canonical stems deduplicate");
        assert_eq!(deduped.len(), 1);
        assert_eq!(deduped[0].frames, vec![74, 75]);

        // Conflicting distinct versions on frame 75 MUST be rejected and break chain [74, 75, 76].
        let groups = group_same_pass_adjacent_frames(&[
            f74.to_owned(),
            f75_a.to_owned(),
            f75_b.to_owned(),
            f76.to_owned(),
        ]);
        assert!(groups.is_empty());

        let err = group_same_pass_adjacent_frames_checked(&[
            f74.to_owned(),
            f75_a.to_owned(),
            f75_b.to_owned(),
            f76.to_owned(),
        ])
        .unwrap_err();
        assert_eq!(err.code, "NISAR_MULTIFRAME_AMBIGUOUS_DUPLICATE_FRAME");
        assert_eq!(err.ambiguous_slots.len(), 1);
        assert_eq!(err.ambiguous_slots[0].frame, 75);
        assert_eq!(err.ambiguous_slots[0].conflicting_ids.len(), 2);
    }

    #[test]
    fn parses_live_bhoonidhi_s2_compact_pol_gunw_pairs() {
        let g70 = "NISAR_S2_PR_GUNW_037_092_D_070_038_2500_CR_20261205T141053_20261205T141130_20261217T141054_20261217T141131_P00500_M_F_I_001";
        let g71 = "NISAR_S2_PR_GUNW_037_092_D_071_038_2500_CR_20261205T141127_20261205T141204_20261217T141128_20261217T141205_P00500_M_F_I_001";
        let groups = group_same_pass_adjacent_frames_checked(&[g71.to_owned(), g70.to_owned()])
            .expect("live S2 GUNW CR pair");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].band, "S");
        assert_eq!(groups[0].polarization_mode, "CR");
        assert_eq!(groups[0].bandwidth_or_mode.as_deref(), Some("2500"));
        assert_eq!(groups[0].secondary_cycle, Some(38));
        assert!(groups[0].can_seamless_mosaic);
        assert!(groups[0].canonical_mosaic_filename.contains("_F070-071_"));
    }

    #[test]
    fn validate_canonical_nisar_id_strips_url_query_and_never_parses_query_params() {
        let bare = "NISAR_S2_UR_GCOV_038_127_A_011_3700_DHNA_A_20261219T235311_20261219T235348_P00500_N_F_I_001";
        let with_query =
            format!("https://bhoonidhi.nrsc.gov.in/stac/{bare}.h5?token=SUPER_SECRET&sig=xyz#frag");
        let validated = validate_canonical_nisar_id(&with_query).expect("valid path stem");
        assert_eq!(validated, bare);
        assert!(!validated.contains("SECRET"));
        assert!(!validated.contains('?'));
        assert!(!validated.contains('#'));

        // Query-only ID MUST be rejected (never trust or parse URL query parameters).
        let query_only = format!("https://bhoonidhi.nrsc.gov.in/download?id={bare}&token=SECRET");
        assert_eq!(validate_canonical_nisar_id(&query_only), None);
        assert_eq!(validate_canonical_nisar_id("bhoonidhi-opaque-123"), None);
    }
}
