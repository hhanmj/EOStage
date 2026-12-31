//! Pure-Rust metadata parser, stack consistency preflight, and MintPy-compatible
//! configuration/QC helpers for NASA NISAR Level-2 GUNW products (including online
//! clipped `*_SUBSET.h5` and `*_MOSAIC_SUBSET.h5` subsets).
//!
//! No native C HDF5 library is linked here so cross-platform CI builds remain
//! self-contained; actual HDF5 extraction runs inside the managed Python worker
//! (`insar_mintpy_worker.py --mode adapt_nisar_gunw`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::error::ShellError;

/// Nominal NASA NISAR L-band radar wavelength in meters (center frequency 1.2575 GHz).
pub const NISAR_L_BAND_WAVELENGTH_M: f64 = 0.238_403_545;
/// Nominal NASA NISAR S-band radar wavelength in meters (center frequency 3.2 GHz).
pub const NISAR_S_BAND_WAVELENGTH_M: f64 = 0.093_685_143;
/// Subdirectory under a MintPy workspace where adapted NISAR GUNW pairs are staged atomically.
pub const NISAR_ADAPTED_SUBDIR: &str = "nisar_gunw_adapted";
/// Adaptation format version hashed into `raw_input_signature` for idempotent cache reuse.
pub const NISAR_ADAPTER_VERSION: &str = "3";
/// Filename of the machine-readable adaptation report written next to adapted pair directories.
pub const NISAR_ADAPTATION_MANIFEST_FILENAME: &str = "adaptation_manifest.json";

const MAX_SCAN_DEPTH: usize = 3;
const MAX_SCAN_ENTRIES: usize = 4_000;
#[cfg_attr(not(test), allow(dead_code))]
const PREFERRED_POL_PRIORITY: &[&str] = &["HH", "VV", "HV", "VH"];

fn nisar_err(code: &'static str, message: &str) -> ShellError {
    crate::hyp3::shell_err(code, message)
}

/// Radar band carried by a NISAR L2 GUNW product.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NisarRadarBand {
    L,
    S,
}

impl NisarRadarBand {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::L => "L",
            Self::S => "S",
        }
    }

    #[allow(dead_code)]
    pub fn hdf5_group(self) -> &'static str {
        match self {
            Self::L => "LSAR",
            Self::S => "SSAR",
        }
    }

    pub fn nominal_wavelength_m(self) -> f64 {
        match self {
            Self::L => NISAR_L_BAND_WAVELENGTH_M,
            Self::S => NISAR_S_BAND_WAVELENGTH_M,
        }
    }
}

/// Metadata parsed deterministically from a NISAR L2 GUNW filename without invoking Python.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NisarGunwMetadata {
    pub band: NisarRadarBand,
    pub processing_type: String,
    pub cycle_number: Option<u32>,
    pub relative_orbit: Option<u32>,
    pub pass_direction: Option<String>,
    pub frame_number: Option<u32>,
    pub mode_id: Option<String>,
    pub resolution: Option<String>,
    pub polarization_tag: Option<String>,
    pub frequency_hint: Option<String>,
    pub date1: Option<String>,
    pub date2: Option<String>,
    pub temporal_baseline_days: Option<i64>,
    pub version: Option<String>,
    pub is_subset: bool,
    pub is_mosaic_subset: bool,
    pub nominal_wavelength_m: f64,
}

/// User-configurable options for adapting a NISAR L2 GUNW stack to MintPy-compatible GeoTIFFs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NisarGunwAdapterConfig {
    #[serde(default = "default_frequency")]
    pub frequency: String,
    #[serde(default)]
    pub polarization: Option<String>,
    #[serde(default = "default_true")]
    pub apply_ionosphere_correction: bool,
    #[serde(default)]
    pub min_coherence_mask: Option<f64>,
    #[serde(default)]
    pub dem_path: Option<String>,
}

fn default_frequency() -> String {
    "A".to_owned()
}

fn default_true() -> bool {
    true
}

impl Default for NisarGunwAdapterConfig {
    fn default() -> Self {
        Self {
            frequency: default_frequency(),
            polarization: None,
            apply_ionosphere_correction: true,
            min_coherence_mask: None,
            dem_path: None,
        }
    }
}

impl NisarGunwAdapterConfig {
    /// Normalizes and validates configuration before any filesystem mutation or worker launch.
    pub fn normalized(&self) -> Result<Self, ShellError> {
        let freq_raw = self.frequency.trim().to_ascii_uppercase();
        let frequency = match freq_raw.as_str() {
            "" | "A" | "FREQUENCYA" => "A".to_owned(),
            "B" | "FREQUENCYB" => "B".to_owned(),
            other => {
                return Err(nisar_err(
                    "NISAR_GUNW_INVALID_FREQUENCY",
                    &format!("不支持的 NISAR GUNW 频率标识 `{other}`，仅支持 `A` 或 `B`。"),
                ));
            }
        };

        let polarization = self
            .polarization
            .as_deref()
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty() && s != "AUTO");

        if let Some(ref pol) = polarization {
            let valid_pol = pol.len() == 2 && pol.bytes().all(|b| b == b'H' || b == b'V');
            if !valid_pol {
                return Err(nisar_err(
                    "NISAR_GUNW_MISSING_COMMON_POL",
                    &format!("不支持的 NISAR GUNW 极化标识 `{pol}`，请使用 HH、VV、HV、VH 或留空自动选择。"),
                ));
            }
        }

        let min_coherence_mask = if let Some(val) = self.min_coherence_mask {
            if !val.is_finite() || !(0.0..=1.0).contains(&val) {
                return Err(nisar_err(
                    "NISAR_GUNW_INVALID_COHERENCE_MASK",
                    &format!("相干性掩膜阈值 `{val}` 超出有效范围 [0.0, 1.0]。"),
                ));
            }
            Some(val)
        } else {
            None
        };

        let dem_path = self
            .dem_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        Ok(Self {
            frequency,
            polarization,
            apply_ionosphere_correction: self.apply_ionosphere_correction,
            min_coherence_mask,
            dem_path,
        })
    }
}

/// Per-granule probe descriptor passed into stack consistency preflight.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NisarGunwGranuleProbe {
    pub file_path: String,
    pub filename: String,
    pub band: String,
    #[serde(default)]
    pub epsg: Option<i64>,
    #[serde(default)]
    pub frequencies: Vec<String>,
    #[serde(default)]
    pub polarizations: Vec<String>,
    #[serde(default)]
    pub has_ionosphere: bool,
    #[serde(default)]
    pub ionosphere_pols: Vec<String>,
    #[serde(default)]
    pub pass_direction: Option<String>,
    #[serde(default)]
    pub relative_orbit: Option<u32>,
    #[serde(default)]
    pub date1: Option<String>,
    #[serde(default)]
    pub date2: Option<String>,
}

/// Result returned when a NISAR L2 GUNW stack passes preflight checks.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NisarGunwPreflightResult {
    pub band: String,
    pub frequency: String,
    pub selected_polarization: String,
    pub common_polarizations: Vec<String>,
    pub epsg: Option<i64>,
    pub pair_count: usize,
    pub ionosphere_available_count: usize,
    pub ionosphere_missing_count: usize,
    pub warnings: Vec<String>,
}

/// Machine-readable report written as `nisar_gunw_adapted/adaptation_manifest.json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NisarAdaptationManifest {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub adapter_version: Option<String>,
    #[serde(default)]
    pub raw_input_signature: Option<String>,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub band: String,
    #[serde(default)]
    pub sar_group: String,
    #[serde(default)]
    pub frequency: String,
    #[serde(default)]
    pub polarization: String,
    #[serde(default)]
    pub wavelength_m: Option<f64>,
    #[serde(default)]
    pub center_frequency_hz: Option<f64>,
    #[serde(default)]
    pub epsg: Option<i64>,
    #[serde(default)]
    pub dem_available: Option<bool>,
    #[serde(default)]
    pub alooks: Option<u32>,
    #[serde(default)]
    pub rlooks: Option<u32>,
    #[serde(default)]
    pub ncorrlooks: Option<f64>,
    #[serde(default)]
    pub common_bounds: Option<[f64; 4]>,
    #[serde(default)]
    pub common_dims: Option<[u32; 2]>,
    #[serde(default)]
    pub pixel_size: Option<[f64; 2]>,
    #[serde(default)]
    pub output_files: Vec<String>,
    #[serde(default)]
    pub pair_count: usize,
    #[serde(default)]
    pub epoch_dates: Vec<String>,
    #[serde(default)]
    pub apply_ionosphere_requested: bool,
    #[serde(default)]
    pub ionosphere_applied_count: usize,
    #[serde(default)]
    pub ionosphere_missing_count: usize,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub pairs: Vec<serde_json::Value>,
}

/// Returns `true` when `filename` is a NASA NISAR L2 GUNW HDF5 product or EOStage online subset.
pub fn is_nisar_gunw_filename(filename: &str) -> bool {
    parse_nisar_gunw_filename(filename).is_some()
}

/// Parses metadata from an official or EOStage-clipped NISAR L2 GUNW filename.
///
/// Recognized examples:
/// - `NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001.h5`
/// - `NISAR_S2_PR_GUNW_037_092_D_070_038_2500_CR_20261205T141053_20261205T141130_20261217T141054_20261217T141131_P00500_M_F_I_001_MOSAIC_SUBSET.h5`
/// - `NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261218T225743_001_SUBSET.h5`
pub fn parse_nisar_gunw_filename(filename: &str) -> Option<NisarGunwMetadata> {
    let trimmed = filename.trim();
    if trimmed.is_empty() || trimmed.starts_with("._") || trimmed.starts_with('.') {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let stem = if lower.ends_with(".h5") {
        &trimmed[..trimmed.len() - 3]
    } else if lower.ends_with(".hdf5") {
        &trimmed[..trimmed.len() - 5]
    } else {
        return None;
    };

    // Strip optional EOStage collision-avoidance `-<8hex>` suffix after `_SUBSET` / `_MOSAIC_SUBSET`.
    let (stem_no_hash, has_subset_hash) = strip_optional_hex8_suffix(stem);
    let upper_stem = stem_no_hash.to_ascii_uppercase();
    let is_mosaic_subset = upper_stem.ends_with("_MOSAIC_SUBSET");
    let is_subset = is_mosaic_subset || upper_stem.ends_with("_SUBSET");
    let core = if is_mosaic_subset {
        &stem_no_hash[..stem_no_hash.len() - "_MOSAIC_SUBSET".len()]
    } else if is_subset {
        &stem_no_hash[..stem_no_hash.len() - "_SUBSET".len()]
    } else if has_subset_hash {
        // Unrecognized `-<8hex>` suffix without `_SUBSET`; restore original stem.
        stem
    } else {
        stem_no_hash
    };

    let parts: Vec<&str> = core.split('_').collect();
    if parts.len() < 5 {
        return None;
    }
    if !parts[0].eq_ignore_ascii_case("NISAR") {
        return None;
    }

    let band = match parts[1].to_ascii_uppercase().as_str() {
        "L2" | "LSAR" => NisarRadarBand::L,
        "S2" | "SSAR" => NisarRadarBand::S,
        _ => return None,
    };

    let processing_type = parts[2].to_ascii_uppercase();
    if !parts[3].eq_ignore_ascii_case("GUNW") {
        return None;
    }

    // Parse optional standard positional tokens after `GUNW`.
    let mut cycle_number = None;
    let mut relative_orbit = None;
    let mut pass_direction = None;
    let mut frame_number = None;
    let mut mode_id = None;
    let mut resolution = None;
    let mut polarization_tag = None;
    let mut frequency_hint = None;
    let mut version = None;

    if parts.len() >= 8
        && parts[4].len() == 3
        && parts[4].bytes().all(|b| b.is_ascii_digit())
        && parts[5].len() == 3
        && parts[5].bytes().all(|b| b.is_ascii_digit())
        && (parts[6].eq_ignore_ascii_case("A") || parts[6].eq_ignore_ascii_case("D"))
    {
        cycle_number = parts[4].parse::<u32>().ok();
        relative_orbit = parts[5].parse::<u32>().ok();
        pass_direction = Some(if parts[6].eq_ignore_ascii_case("A") {
            "ASCENDING".to_owned()
        } else {
            "DESCENDING".to_owned()
        });

        if let Some(parsed_frame) = parse_nisar_frame_token(parts[7]) {
            frame_number = Some(parsed_frame);
            let mut cursor = 8;
            if cursor < parts.len()
                && !looks_like_yyyymmdd_token(parts[cursor])
                && parts[cursor].bytes().all(|b| b.is_ascii_digit())
            {
                mode_id = Some(parts[cursor].to_owned());
                cursor += 1;
            }
            if cursor < parts.len()
                && !looks_like_yyyymmdd_token(parts[cursor])
                && parts[cursor].bytes().all(|b| b.is_ascii_digit())
            {
                resolution = Some(parts[cursor].to_owned());
                cursor += 1;
            }
            if cursor < parts.len()
                && (parts[cursor].len() == 2 || parts[cursor].len() == 4)
                && parts[cursor].bytes().all(|b| b.is_ascii_alphabetic())
            {
                polarization_tag = Some(parts[cursor].to_ascii_uppercase());
                cursor += 1;
            }
            if cursor < parts.len()
                && parts[cursor].len() == 1
                && (parts[cursor].eq_ignore_ascii_case("A")
                    || parts[cursor].eq_ignore_ascii_case("B"))
            {
                frequency_hint = Some(parts[cursor].to_ascii_uppercase());
            }
        }
    }

    // Extract unique sorted acquisition dates from `YYYYMMDD` or `YYYYMMDDTHHMMSS` tokens.
    let mut distinct_dates: Vec<String> = Vec::new();
    for tok in &parts[4..] {
        if let Some(d) = extract_yyyymmdd_prefix(tok) {
            if distinct_dates.last().is_none_or(|prev| prev != &d) {
                distinct_dates.push(d);
            }
        }
    }
    let date1 = distinct_dates.first().cloned();
    let date2 = if distinct_dates.len() >= 2 {
        distinct_dates.get(1).cloned()
    } else {
        None
    };
    let temporal_baseline_days = match (&date1, &date2) {
        (Some(d1), Some(d2)) => compute_temporal_baseline_days(d1, d2),
        _ => None,
    };

    if let Some(last) = parts.last() {
        if last.len() == 3 && last.bytes().all(|b| b.is_ascii_digit()) && parts.len() >= 10 {
            version = Some((*last).to_owned());
        }
    }

    Some(NisarGunwMetadata {
        band,
        processing_type,
        cycle_number,
        relative_orbit,
        pass_direction,
        frame_number,
        mode_id,
        resolution,
        polarization_tag,
        frequency_hint,
        date1,
        date2,
        temporal_baseline_days,
        version,
        is_subset,
        is_mosaic_subset,
        nominal_wavelength_m: band.nominal_wavelength_m(),
    })
}

fn strip_optional_hex8_suffix(stem: &str) -> (&str, bool) {
    if stem.len() > 9 {
        let sep_idx = stem.len() - 9;
        if stem.as_bytes()[sep_idx] == b'-'
            && stem[sep_idx + 1..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return (&stem[..sep_idx], true);
        }
    }
    (stem, false)
}

fn parse_nisar_frame_token(tok: &str) -> Option<u32> {
    let body = tok
        .strip_prefix('F')
        .or_else(|| tok.strip_prefix('f'))
        .unwrap_or(tok);
    if body.len() == 3 && body.bytes().all(|b| b.is_ascii_digit()) {
        return body.parse::<u32>().ok();
    }
    if body.len() == 7
        && body.as_bytes()[3] == b'-'
        && body[..3].bytes().all(|b| b.is_ascii_digit())
        && body[4..].bytes().all(|b| b.is_ascii_digit())
    {
        return body[..3].parse::<u32>().ok();
    }
    None
}

fn looks_like_yyyymmdd_token(tok: &str) -> bool {
    extract_yyyymmdd_prefix(tok).is_some()
}

fn extract_yyyymmdd_prefix(tok: &str) -> Option<String> {
    if tok.len() < 8 {
        return None;
    }
    let prefix = &tok[..8];
    if !(prefix.starts_with("20") || prefix.starts_with("19"))
        || !prefix.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    if tok.len() > 8 {
        let rest = &tok[8..];
        if !(rest.starts_with('T')
            && rest.len() == 7
            && rest[1..].bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
    }
    let y = prefix[0..4].parse::<i32>().ok()?;
    let m = prefix[4..6].parse::<u32>().ok()?;
    let d = prefix[6..8].parse::<u32>().ok()?;
    NaiveDate::from_ymd_opt(y, m, d)?;
    Some(prefix.to_owned())
}

fn compute_temporal_baseline_days(d1: &str, d2: &str) -> Option<i64> {
    let parse = |s: &str| {
        if s.len() != 8 {
            return None;
        }
        NaiveDate::from_ymd_opt(
            s[0..4].parse::<i32>().ok()?,
            s[4..6].parse::<u32>().ok()?,
            s[6..8].parse::<u32>().ok()?,
        )
    };
    let dt1 = parse(d1)?;
    let dt2 = parse(d2)?;
    Some((dt2 - dt1).num_days())
}

/// Validates that a NISAR L2 GUNW stack shares a compatible radar band, UTM EPSG zone,
/// frequency, and at least one common polarization before any adaptation or inversion runs.
#[cfg_attr(not(test), allow(dead_code))]
pub fn validate_nisar_gunw_stack_preflight(
    probes: &[NisarGunwGranuleProbe],
    config: &NisarGunwAdapterConfig,
) -> Result<NisarGunwPreflightResult, ShellError> {
    if probes.is_empty() {
        return Err(nisar_err(
            "NISAR_GUNW_EMPTY_STACK",
            "未在输入目录中找到任何 NISAR L2 GUNW HDF5 文件（*.h5）。",
        ));
    }

    let cfg = config.normalized()?;

    // 1. Radar band consistency (`L` vs `S`).
    let mut bands: BTreeSet<String> = BTreeSet::new();
    for p in probes {
        let norm_band = match p.band.trim().to_ascii_uppercase().as_str() {
            "L" | "LSAR" | "L2" => "L".to_owned(),
            "S" | "SSAR" | "S2" => "S".to_owned(),
            other => other.to_owned(),
        };
        bands.insert(norm_band);
    }
    if bands.len() > 1 {
        let listed = bands.into_iter().collect::<Vec<_>>().join(", ");
        return Err(nisar_err(
            "NISAR_GUNW_MIXED_BAND",
            &format!("检测到混合雷达波段 ({listed})，禁止将 L 波段与 S 波段 GUNW 混入同一时序栈。"),
        ));
    }
    let band = bands.into_iter().next().unwrap_or_else(|| "L".to_owned());

    // 1b. Orbit pass direction consistency (`ASCENDING` vs `DESCENDING`).
    let mut pass_dirs: BTreeSet<String> = BTreeSet::new();
    for p in probes {
        if let Some(ref pd) = p.pass_direction {
            let norm = pd.trim().to_ascii_uppercase();
            if !norm.is_empty() {
                pass_dirs.insert(norm);
            }
        }
    }
    if pass_dirs.len() > 1 {
        let listed = pass_dirs.into_iter().collect::<Vec<_>>().join(", ");
        return Err(nisar_err(
            "NISAR_GUNW_MIXED_ORBIT_DIRECTION",
            &format!(
                "检测到升轨与降轨混用 ({listed})，禁止将不同观察几何的 GUNW 混入同一 LOS 时序栈。"
            ),
        ));
    }

    // 1c. Relative orbit / track consistency.
    let mut tracks: BTreeSet<u32> = BTreeSet::new();
    for p in probes {
        if let Some(trk) = p.relative_orbit {
            tracks.insert(trk);
        }
    }
    if tracks.len() > 1 {
        let listed = tracks
            .into_iter()
            .map(|t| t.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(nisar_err(
            "NISAR_GUNW_MIXED_TRACK",
            &format!("检测到不同相对轨道号 ({listed})，请按相同轨道拆分后再执行 MintPy 时序反演。"),
        ));
    }

    // 2. UTM EPSG consistency.
    let mut epsgs: BTreeSet<i64> = BTreeSet::new();
    for p in probes {
        if let Some(code) = p.epsg {
            epsgs.insert(code);
        }
    }
    if epsgs.len() > 1 {
        let listed = epsgs
            .into_iter()
            .map(|c| format!("EPSG:{c}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(nisar_err(
            "NISAR_GUNW_MIXED_UTM",
            &format!(
                "检测到不同投影坐标系 ({listed})，请按相同 UTM 带拆分后再执行 MintPy 时序反演。"
            ),
        ));
    }
    let epsg = epsgs.into_iter().next();
    if let Some(code) = epsg {
        let supported =
            code == 4326 || (32601..=32660).contains(&code) || (32701..=32760).contains(&code);
        if !supported {
            return Err(nisar_err(
                "NISAR_GUNW_UNSUPPORTED_CRS",
                &format!(
                    "MintPy 坐标转换仅支持 EPSG:4326 与 UTM（EPSG:32601..32660 / 32701..32760），暂不支持投影 EPSG:{code}。"
                ),
            ));
        }
    }

    // 3. Requested frequency availability across stack.
    let target_freq = cfg.frequency.clone();
    for p in probes {
        if !p.frequencies.is_empty() {
            let norm_freqs: BTreeSet<String> = p
                .frequencies
                .iter()
                .map(|f| {
                    let up = f.trim().to_ascii_uppercase();
                    if up == "FREQUENCYA" {
                        "A".to_owned()
                    } else if up == "FREQUENCYB" {
                        "B".to_owned()
                    } else {
                        up
                    }
                })
                .collect();
            if !norm_freqs.contains(&target_freq) {
                return Err(nisar_err(
                    "NISAR_GUNW_MIXED_FREQUENCY",
                    &format!(
                        "文件 `{}` 不包含请求频率 `frequency{target_freq}`（可用: {}）。",
                        p.filename,
                        norm_freqs.into_iter().collect::<Vec<_>>().join(", ")
                    ),
                ));
            }
        }
    }

    // 4. Common polarization intersection across stack.
    let mut common_pols: Option<BTreeSet<String>> = None;
    for p in probes {
        let pol_set: BTreeSet<String> = p
            .polarizations
            .iter()
            .map(|pol| pol.trim().to_ascii_uppercase())
            .filter(|pol| !pol.is_empty())
            .collect();
        if pol_set.is_empty() {
            return Err(nisar_err(
                "NISAR_GUNW_MISSING_COMMON_POL",
                &format!("文件 `{}` 未检测到可用极化通道。", p.filename),
            ));
        }
        common_pols = Some(match common_pols {
            None => pol_set,
            Some(prev) => prev.intersection(&pol_set).cloned().collect(),
        });
    }
    let common_set = common_pols.unwrap_or_default();
    if common_set.is_empty() {
        return Err(nisar_err(
            "NISAR_GUNW_MISSING_COMMON_POL",
            "干涉栈各景之间没有共有极化通道，禁止混用不同极化进行时序反演。",
        ));
    }
    let selected_polarization = if let Some(ref requested) = cfg.polarization {
        if !common_set.contains(requested) {
            let avail = common_set.into_iter().collect::<Vec<_>>().join(", ");
            return Err(nisar_err(
                "NISAR_GUNW_MISSING_COMMON_POL",
                &format!(
                    "请求的极化 `{requested}` 未在全部 GUNW 文件中共存（共有极化: {avail}）。"
                ),
            ));
        }
        requested.clone()
    } else {
        PREFERRED_POL_PRIORITY
            .iter()
            .find(|p| common_set.contains(**p))
            .map(|s| (*s).to_owned())
            .or_else(|| common_set.iter().next().cloned())
            .ok_or_else(|| {
                nisar_err(
                    "NISAR_GUNW_MISSING_COMMON_POL",
                    "未找到可用的共有极化通道。",
                )
            })?
    };

    let ionosphere_available_count = probes
        .iter()
        .filter(|p| {
            if !p.ionosphere_pols.is_empty() {
                p.ionosphere_pols
                    .iter()
                    .any(|pol| pol.eq_ignore_ascii_case(&selected_polarization))
            } else {
                p.has_ionosphere
            }
        })
        .count();
    let ionosphere_missing_count = probes.len().saturating_sub(ionosphere_available_count);
    let mut warnings = Vec::new();
    if cfg.apply_ionosphere_correction && ionosphere_missing_count > 0 {
        warnings.push(format!(
            "已开启官方电离层相位屏改正，但有 {ionosphere_missing_count}/{} 对干涉图缺少 ionospherePhaseScreen，这些像对将保留原始解缠相位并显式降级标记。",
            probes.len()
        ));
    }

    Ok(NisarGunwPreflightResult {
        band,
        frequency: target_freq,
        selected_polarization,
        common_polarizations: common_set.into_iter().collect(),
        epsg,
        pair_count: probes.len(),
        ionosphere_available_count,
        ionosphere_missing_count,
        warnings,
    })
}

/// Scans `dir` (bounded depth, symlink-safe, ignoring `._*` AppleDouble files) for NISAR L2 GUNW `.h5` files.
pub fn discover_nisar_gunw_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut scanned = 0usize;
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    collect_nisar_gunw_recursive(dir, 0, &mut scanned, &mut seen, &mut out);
    out.sort();
    out
}

fn collect_nisar_gunw_recursive(
    dir: &Path,
    depth: usize,
    scanned: &mut usize,
    seen: &mut BTreeSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if depth > MAX_SCAN_DEPTH || *scanned >= MAX_SCAN_ENTRIES {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    children.sort();
    for child in children {
        if *scanned >= MAX_SCAN_ENTRIES {
            break;
        }
        *scanned += 1;
        let Ok(meta) = fs::symlink_metadata(&child) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let Some(name) = child.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        if meta.is_file() {
            if is_nisar_gunw_filename(name) {
                let canon = fs::canonicalize(&child).unwrap_or(child);
                if seen.insert(canon.clone()) {
                    out.push(canon);
                }
            }
        } else if meta.is_dir()
            && !matches!(
                name,
                "inputs"
                    | "pic"
                    | "derived"
                    | "exports"
                    | "mintpy"
                    | "aligned"
                    | "nisar_gunw_adapted"
                    | "__pycache__"
            )
        {
            collect_nisar_gunw_recursive(&child, depth + 1, scanned, seen, out);
        }
    }
}

/// Discovers a companion 2-D DEM GeoTIFF (`dem.tif` / `*_dem.tif`) in `workspace_dir`
/// or `input_dir` (direct children only, symlink-safe, ignoring AppleDouble dotfiles).
pub fn discover_companion_dem(input_dir: &Path, workspace_dir: &Path) -> Option<PathBuf> {
    for dir in [workspace_dir, input_dir] {
        let Ok(rd) = fs::read_dir(dir) else {
            continue;
        };
        let mut candidates: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        candidates.sort();
        for p in candidates {
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if lower == "dem.tif"
                || lower == "dem.tiff"
                || lower.ends_with("_dem.tif")
                || lower.ends_with("_dem.tiff")
            {
                return Some(fs::canonicalize(&p).unwrap_or(p));
            }
        }
    }
    None
}

/// Computes a stable signature over the raw NISAR GUNW inputs and normalized adapter config
/// so unchanged stacks reuse `nisar_gunw_adapted/` without rewriting GeoTIFF timestamps.
pub fn compute_nisar_raw_input_signature(
    files: &[PathBuf],
    config: &NisarGunwAdapterConfig,
) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"eostage-nisar-adapt-v:");
    hasher.update(NISAR_ADAPTER_VERSION.as_bytes());
    let dem_sig = config
        .dem_path
        .as_deref()
        .map(Path::new)
        .map(|p| {
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            let (size, secs, nanos) = fs::metadata(p)
                .map(|m| {
                    let (s, n) = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| (d.as_secs(), d.subsec_nanos()))
                        .unwrap_or((0, 0));
                    (m.len(), s, n)
                })
                .unwrap_or((0, 0, 0));
            format!("{fname}:{size}:{secs}:{nanos}")
        })
        .unwrap_or_else(|| "none".to_owned());
    hasher.update(format!(
        "|freq={}|pol={}|iono={}|coh={}|dem={dem_sig}",
        config.frequency.trim().to_ascii_uppercase(),
        config
            .polarization
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| "AUTO".to_owned()),
        config.apply_ionosphere_correction,
        config
            .min_coherence_mask
            .map(|v| format!("{v:.6}"))
            .unwrap_or_else(|| "none".to_owned())
    ));

    let mut rows: Vec<String> = files
        .iter()
        .map(|p| {
            let fname = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            let (size, secs, nanos) = fs::metadata(p)
                .map(|m| {
                    let (s, n) = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| (d.as_secs(), d.subsec_nanos()))
                        .unwrap_or((0, 0));
                    (m.len(), s, n)
                })
                .unwrap_or((0, 0, 0));
            format!("{fname}:{size}:{secs}:{nanos}")
        })
        .collect();
    rows.sort();
    for r in rows {
        hasher.update(b"|in:");
        hasher.update(r.as_bytes());
    }
    let digest = hasher.finalize();
    digest.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// Returns `true` when `adapted_dir` contains a valid `adaptation_manifest.json` matching
/// `expected_sig` and every recorded adapted GeoTIFF output still exists as a regular file.
pub fn nisar_adaptation_cache_is_valid(adapted_dir: &Path, expected_sig: &str) -> bool {
    let Some(manifest) = read_adaptation_manifest(adapted_dir) else {
        return false;
    };
    if manifest.source_kind != "nisar_gunw"
        || manifest.pair_count == 0
        || manifest.adapter_version.as_deref() != Some(NISAR_ADAPTER_VERSION)
        || manifest.raw_input_signature.as_deref() != Some(expected_sig)
    {
        return false;
    }
    if !manifest.output_files.is_empty() {
        return manifest.output_files.iter().all(|rel| {
            let rel_path = Path::new(rel);
            if rel_path.is_absolute()
                || rel_path
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return false;
            }
            let full = adapted_dir.join(rel_path);
            fs::symlink_metadata(&full)
                .ok()
                .is_some_and(|m| !m.file_type().is_symlink() && m.is_file())
        });
    }
    if manifest.pairs.is_empty() {
        return false;
    }
    manifest.pairs.iter().all(|pair| {
        let Some(stem) = pair.get("pair_stem").and_then(|v| v.as_str()) else {
            return false;
        };
        let pdir = adapted_dir.join(stem);
        let unw = pdir.join(format!("{stem}_unw_phase.tif"));
        let corr = pdir.join(format!("{stem}_corr.tif"));
        fs::symlink_metadata(&unw)
            .ok()
            .is_some_and(|m| !m.file_type().is_symlink() && m.is_file())
            && fs::symlink_metadata(&corr)
                .ok()
                .is_some_and(|m| !m.file_type().is_symlink() && m.is_file())
    })
}

/// Reads `adaptation_manifest.json` from an adapted NISAR GUNW directory when present.
pub fn read_adaptation_manifest(adapted_dir: &Path) -> Option<NisarAdaptationManifest> {
    let path = adapted_dir.join(NISAR_ADAPTATION_MANIFEST_FILENAME);
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<NisarAdaptationManifest>(&raw).ok()
}

/// Parameters for generating a portable relative-path MintPy `smallbaselineApp.cfg`
/// targeting an adapted NISAR L2 GUNW or local NISAR L2 GSLC directory.
#[derive(Default)]
pub struct NisarMintpyCfgOptions<'a> {
    pub rel_root: &'a str,
    pub manifest: Option<&'a NisarAdaptationManifest>,
    pub has_conncomp_any: bool,
    pub has_lv_phi: bool,
    pub coh_based: bool,
    pub min_coh: f64,
    pub keep_mst: bool,
    pub network_temp_base_max: Option<f64>,
    pub network_perp_base_max: Option<f64>,
    pub network_conn_num_max: Option<u32>,
    pub ref_lalo: &'a str,
    pub reference_min_coherence: Option<f64>,
    pub unwrap_method: &'a str,
    pub unwrap_conn_comp_min_area: Option<f64>,
    pub unwrap_error_bridge_pts_radius: Option<u32>,
    pub unwrap_error_ramp: Option<&'a str>,
    pub weight_func: &'a str,
    pub mask_dataset: &'a str,
    pub mask_thresh: f64,
    pub min_temp_coh: Option<f64>,
    pub shadow_mask: Option<bool>,
    pub tropo_method: &'a str,
    pub is_gslc: bool,
    pub solid_earth_tides: bool,
    pub ionospheric_delay_method: Option<&'a str>,
    pub deramp: &'a str,
    pub topographic_residual: bool,
    pub topographic_residual_poly_order: Option<u32>,
    pub topographic_residual_step_func_date: Option<&'a str>,
    pub residual_rms_cutoff: Option<f64>,
    pub time_func_polynomial: Option<u32>,
    pub time_func_periodic: Option<&'a str>,
    pub time_func_log: Option<&'a str>,
}

/// Generates a portable relative-path MintPy `smallbaselineApp.cfg` for an adapted NISAR L2 GUNW stack.
pub fn generate_nisar_mintpy_cfg(opts: &NisarMintpyCfgOptions<'_>) -> String {
    let rel_root = opts.rel_root;
    let manifest = opts.manifest;
    let has_conncomp_any = opts.has_conncomp_any;
    let has_lv_phi = opts.has_lv_phi;
    let coh_based = opts.coh_based;
    let min_coh = opts.min_coh;
    let keep_mst = opts.keep_mst;
    let ref_lalo = opts.ref_lalo;
    let unwrap_method = opts.unwrap_method;
    let unwrap_conn_comp_min_area = opts.unwrap_conn_comp_min_area;
    let weight_func = opts.weight_func;
    let mask_dataset = opts.mask_dataset;
    let mask_thresh = opts.mask_thresh;
    let tropo_method = opts.tropo_method;
    let freq = manifest
        .map(|m| m.frequency.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("A");
    let band = manifest
        .map(|m| m.band.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("L");
    let pol = manifest
        .map(|m| m.polarization.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("HH");
    let wavelength_line = manifest
        .and_then(|m| m.wavelength_m)
        .filter(|w| w.is_finite() && *w > 0.0)
        .map(|w| format!("# EOStage-Wavelength-M: {w:.9}"))
        .unwrap_or_else(|| "# EOStage-Wavelength-M: auto".to_owned());

    let (header_line, source_line) = if opts.is_gslc {
        (
            "# Generated by EOStage Local InSAR Engine (NISAR L2 GSLC local, portable relative layout)".to_owned(),
            "# EOStage-Source: nisar_l2_gslc".to_owned(),
        )
    } else {
        (
            "# Generated by EOStage Local InSAR Engine (NISAR L2 GUNW adapted, portable relative layout)".to_owned(),
            "# EOStage-Source: nisar_l2_gunw".to_owned(),
        )
    };

    let mut lines = vec![
        header_line,
        source_line,
        format!("# EOStage-Band: {band}"),
        format!("# EOStage-Frequency: {freq}"),
        format!("# EOStage-Polarization: {pol}"),
        wavelength_line,
        "mintpy.load.processor         = nisar".to_owned(),
        "mintpy.load.updateMode        = no".to_owned(),
        "mintpy.load.autoPath          = no".to_owned(),
        format!("mintpy.load.frequency         = {freq}"),
        format!("mintpy.load.unwFile           = {rel_root}/[!.]*/[!.]*_unw_phase.tif"),
        format!("mintpy.load.corFile           = {rel_root}/[!.]*/[!.]*_corr.tif"),
        if has_conncomp_any {
            format!("mintpy.load.connCompFile      = {rel_root}/[!.]*/[!.]*_conncomp.tif")
        } else {
            "mintpy.load.connCompFile      = None".to_owned()
        },
        format!("mintpy.load.demFile           = {rel_root}/[!.]*/[!.]*_dem.tif"),
        format!("mintpy.load.incAngleFile      = {rel_root}/[!.]*/[!.]*_lv_theta.tif"),
        if has_lv_phi {
            format!("mintpy.load.azAngleFile       = {rel_root}/[!.]*/[!.]*_lv_phi.tif")
        } else {
            "mintpy.load.azAngleFile       = None".to_owned()
        },
        format!(
            "mintpy.network.coherenceBased = {}",
            if coh_based { "yes" } else { "no" }
        ),
        format!("mintpy.network.minCoherence   = {:.3}", min_coh),
        format!(
            "mintpy.network.keepMinSpanTree = {}",
            if keep_mst { "yes" } else { "no" }
        ),
    ];
    if let Some(temp_max) = opts
        .network_temp_base_max
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        lines.push(format!("mintpy.network.tempBaseMax    = {temp_max:.1}"));
    }
    if let Some(perp_max) = opts
        .network_perp_base_max
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        lines.push(format!("mintpy.network.perpBaseMax    = {perp_max:.1}"));
    }
    if let Some(conn_max) = opts.network_conn_num_max.filter(|v| *v > 0) {
        lines.push(format!("mintpy.network.connNumMax     = {conn_max}"));
    }
    lines.push(format!("mintpy.reference.lalo         = {ref_lalo}"));
    if let Some(ref_coh) = opts
        .reference_min_coherence
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        lines.push(format!("mintpy.reference.minCoherence = {ref_coh:.3}"));
    }
    lines.push(format!("mintpy.unwrapError.method     = {unwrap_method}"));
    if unwrap_method.starts_with("bridging") {
        lines.push(format!(
            "mintpy.unwrapError.connCompMinArea = {:.0}",
            unwrap_conn_comp_min_area
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(100.0)
        ));
        let radius = opts
            .unwrap_error_bridge_pts_radius
            .filter(|v| *v > 0)
            .unwrap_or(5);
        lines.push(format!("mintpy.unwrapError.bridgePtsRadius = {radius}"));
    }
    if unwrap_method != "no" {
        if let Some(ramp) = opts
            .unwrap_error_ramp
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("no"))
        {
            lines.push(format!(
                "mintpy.unwrapError.ramp       = {}",
                ramp.to_ascii_lowercase()
            ));
        }
    }
    let tropo_lines = match tropo_method {
        "pyaps" => vec![
            "mintpy.troposphericDelay.method = pyaps".to_owned(),
            "mintpy.troposphericDelay.weatherModel = ERA5".to_owned(),
        ],
        "opera" => vec!["mintpy.troposphericDelay.method = opera".to_owned()],
        "gacos" => vec![
            "mintpy.troposphericDelay.method = gacos".to_owned(),
            "mintpy.troposphericDelay.gacosDir = ../GACOS".to_owned(),
        ],
        "height_correlation" => {
            vec!["mintpy.troposphericDelay.method = height_correlation".to_owned()]
        }
        _ => vec!["mintpy.troposphericDelay.method = no".to_owned()],
    };
    let solid_earth_tides = if opts.solid_earth_tides { "yes" } else { "no" };
    let deramp = match opts.deramp.trim().to_ascii_lowercase().as_str() {
        "linear" => "linear",
        "quadratic" => "quadratic",
        _ => "no",
    };
    let topo_residual = if opts.topographic_residual {
        "yes"
    } else {
        "no"
    };
    lines.extend([
        format!("mintpy.networkInversion.weightFunc = {weight_func}"),
        "mintpy.networkInversion.minNormVelocity = yes".to_owned(),
        format!("mintpy.networkInversion.maskDataset = {mask_dataset}"),
        format!("mintpy.networkInversion.maskThreshold = {:.3}", mask_thresh),
    ]);
    if let Some(min_temp_coh) = opts
        .min_temp_coh
        .filter(|v| v.is_finite() && (0.0..=1.0).contains(v))
    {
        lines.push(format!(
            "mintpy.networkInversion.minTempCoh = {min_temp_coh:.3}"
        ));
    }
    if let Some(shadow_mask) = opts.shadow_mask {
        lines.push(format!(
            "mintpy.networkInversion.shadowMask = {}",
            if shadow_mask { "yes" } else { "no" }
        ));
    }
    lines.push(format!(
        "mintpy.solidEarthTides        = {solid_earth_tides}"
    ));
    if let Some(iono) = opts
        .ionospheric_delay_method
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if iono.eq_ignore_ascii_case("split_spectrum") {
            lines.push(
                "# Note: mintpy.ionosphericDelay.method = split_spectrum requires ISCE2 ionStack.h5; NISAR GUNW stacks pre-apply native ionospherePhaseScreen during adaptation."
                    .to_owned(),
            );
        }
        lines.push("mintpy.ionosphericDelay.method = no".to_owned());
    }
    lines.extend(tropo_lines);
    lines.extend([
        format!("mintpy.deramp                 = {deramp}"),
        format!("mintpy.topographicResidual    = {topo_residual}"),
    ]);
    if opts.topographic_residual {
        if let Some(poly_order) = opts
            .topographic_residual_poly_order
            .filter(|v| (1..=4).contains(v))
        {
            lines.push(format!(
                "mintpy.topographicResidual.polyOrder = {poly_order}"
            ));
        }
        if let Some(step_dates) = opts
            .topographic_residual_step_func_date
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            lines.push(format!(
                "mintpy.topographicResidual.stepFuncDate = {step_dates}"
            ));
        }
    }
    if let Some(cutoff) = opts
        .residual_rms_cutoff
        .filter(|v| v.is_finite() && *v > 0.0)
    {
        lines.push(format!("mintpy.residualRMS.cutoff     = {cutoff:.2}"));
    }
    if let Some(tf_poly) = opts.time_func_polynomial.filter(|v| (1..=4).contains(v)) {
        lines.push(format!("mintpy.timeFunc.polynomial    = {tf_poly}"));
    }
    if let Some(periodic) = opts
        .time_func_periodic
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("no"))
    {
        lines.push(format!("mintpy.timeFunc.periodic      = {periodic}"));
    }
    if let Some(log_spec) = opts
        .time_func_log
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("no"))
    {
        lines.push(format!("mintpy.timeFunc.log           = {log_spec}"));
    }
    lines.join("\n") + "\n"
}

/// Formats a deterministic Markdown QC section summarizing NISAR L2 GUNW adaptation provenance.
pub fn format_nisar_qc_section(manifest: &NisarAdaptationManifest) -> String {
    let mut md = String::new();
    md.push_str("## NISAR L2 GUNW 适配与电离层改正\n\n");
    let band = if manifest.band.is_empty() {
        "unknown"
    } else {
        manifest.band.as_str()
    };
    let wavelength = manifest
        .wavelength_m
        .filter(|w| w.is_finite() && *w > 0.0)
        .map(|w| format!("{w:.6} m"))
        .unwrap_or_else(|| "unknown".to_owned());
    let freq = if manifest.frequency.is_empty() {
        "A"
    } else {
        manifest.frequency.as_str()
    };
    let pol = if manifest.polarization.is_empty() {
        "unknown"
    } else {
        manifest.polarization.as_str()
    };
    md.push_str(&format!(
        "- 雷达波段: `{band}-band` (波长 `{wavelength}`)\n"
    ));
    md.push_str(&format!("- 频率 / 极化: `frequency{freq}` / `{pol}`\n"));
    if let Some(epsg) = manifest.epsg {
        md.push_str(&format!("- 投影坐标系 EPSG: `{epsg}`\n"));
    }
    md.push_str(&format!("- 干涉对数量: `{}`\n", manifest.pair_count));
    let iono_status = if !manifest.apply_ionosphere_requested {
        format!("未启用 (请求关闭，共 {} 对)", manifest.pair_count)
    } else if manifest.ionosphere_missing_count > 0 {
        format!(
            "部分降级 (已改正 {} 对，缺少电离层层 {} 对)",
            manifest.ionosphere_applied_count, manifest.ionosphere_missing_count
        )
    } else {
        format!(
            "已应用 ({}/{} 对)",
            manifest.ionosphere_applied_count, manifest.pair_count
        )
    };
    md.push_str(&format!("- 电离层相位屏改正: `{iono_status}`\n"));
    if !manifest.warnings.is_empty() {
        md.push_str("\n### 适配告警\n\n");
        for w in &manifest.warnings {
            md.push_str(&format!("- {w}\n"));
        }
    }
    md.push('\n');
    md
}

/// Builds a concise per-stack summary map from filename-only metadata without touching HDF5 bytes.
pub fn summarize_nisar_stack_from_filenames(filenames: &[&str]) -> BTreeMap<String, String> {
    let mut bands = BTreeSet::new();
    let mut freqs = BTreeSet::new();
    let mut subset_count = 0usize;
    for name in filenames {
        if let Some(meta) = parse_nisar_gunw_filename(name) {
            bands.insert(meta.band.as_str().to_owned());
            if let Some(f) = meta.frequency_hint {
                freqs.insert(f);
            }
            if meta.is_subset {
                subset_count += 1;
            }
        }
    }
    let mut out = BTreeMap::new();
    if !bands.is_empty() {
        out.insert(
            "bands".to_owned(),
            bands.into_iter().collect::<Vec<_>>().join(","),
        );
    }
    if !freqs.is_empty() {
        out.insert(
            "frequencies".to_owned(),
            freqs.into_iter().collect::<Vec<_>>().join(","),
        );
    }
    out.insert("subset_count".to_owned(), subset_count.to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_and_subset_nisar_gunw_filenames() {
        let full = "NISAR_L2_PR_GUNW_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001.h5";
        let m = parse_nisar_gunw_filename(full).expect("should parse full L2 GUNW");
        assert_eq!(m.band, NisarRadarBand::L);
        assert_eq!(m.processing_type, "PR");
        assert_eq!(m.cycle_number, Some(37));
        assert_eq!(m.relative_orbit, Some(163));
        assert_eq!(m.pass_direction.as_deref(), Some("DESCENDING"));
        assert_eq!(m.frame_number, Some(73));
        assert_eq!(m.mode_id.as_deref(), Some("038"));
        assert_eq!(m.resolution.as_deref(), Some("2005"));
        assert_eq!(m.polarization_tag.as_deref(), Some("SH"));
        assert_eq!(m.frequency_hint.as_deref(), Some("A"));
        assert_eq!(m.date1.as_deref(), Some("20261206"));
        assert_eq!(m.date2.as_deref(), Some("20261218"));
        assert_eq!(m.temporal_baseline_days, Some(12));
        assert_eq!(m.version.as_deref(), Some("001"));
        assert!(!m.is_subset);
        assert!(!m.is_mosaic_subset);
        assert!((m.nominal_wavelength_m - NISAR_L_BAND_WAVELENGTH_M).abs() < 1e-9);

        let mosaic = "NISAR_S2_PR_GUNW_037_092_D_070_038_2500_CR_20261205T141053_20261205T141130_20261217T141054_20261217T141131_P00500_M_F_I_001_MOSAIC_SUBSET.h5";
        let ms = parse_nisar_gunw_filename(mosaic).expect("should parse S2 MOSAIC_SUBSET");
        assert_eq!(ms.band, NisarRadarBand::S);
        assert_eq!(ms.relative_orbit, Some(92));
        assert_eq!(ms.frame_number, Some(70));
        assert_eq!(ms.polarization_tag.as_deref(), Some("CR"));
        assert_eq!(ms.frequency_hint, None);
        assert_eq!(ms.date1.as_deref(), Some("20261205"));
        assert_eq!(ms.date2.as_deref(), Some("20261217"));
        assert_eq!(ms.temporal_baseline_days, Some(12));
        assert!(ms.is_subset);
        assert!(ms.is_mosaic_subset);
        assert!((ms.nominal_wavelength_m - NISAR_S_BAND_WAVELENGTH_M).abs() < 1e-9);

        let subset = "NISAR_L2_PR_GUNW_038_045_A_012_038_2005_DH_B_20261210T010000_20261222T010000_002_SUBSET.h5";
        let sub = parse_nisar_gunw_filename(subset).expect("should parse ascending subset");
        assert_eq!(sub.pass_direction.as_deref(), Some("ASCENDING"));
        assert_eq!(sub.frequency_hint.as_deref(), Some("B"));
        assert!(sub.is_subset);
        assert!(!sub.is_mosaic_subset);
    }

    #[test]
    fn rejects_non_gunw_and_appledouble_filenames() {
        assert!(!is_nisar_gunw_filename(
            "NISAR_L2_PR_GSLC_037_163_D_073_20261206_SUBSET.h5"
        ));
        assert!(!is_nisar_gunw_filename(
            "._NISAR_L2_PR_GUNW_037_163_D_073_20261206_20261218.h5"
        ));
        assert!(!is_nisar_gunw_filename(
            "S1-GUNW-D-R-071-tops-20260101_20260113.nc"
        ));
        assert!(!is_nisar_gunw_filename(
            "NISAR_L2_PR_GUNW_037_163_D_073_20261206_20261218.tif"
        ));
        assert!(!is_nisar_gunw_filename(
            "OPERA_L3_DISP-S1_IW_F001_20260101.h5"
        ));
    }

    fn sample_probe(
        name: &str,
        band: &str,
        epsg: Option<i64>,
        freqs: &[&str],
        pols: &[&str],
        has_iono: bool,
    ) -> NisarGunwGranuleProbe {
        NisarGunwGranuleProbe {
            file_path: format!("/tmp/{name}"),
            filename: name.to_owned(),
            band: band.to_owned(),
            epsg,
            frequencies: freqs.iter().map(|s| (*s).to_owned()).collect(),
            polarizations: pols.iter().map(|s| (*s).to_owned()).collect(),
            has_ionosphere: has_iono,
            ionosphere_pols: if has_iono {
                pols.iter().map(|s| (*s).to_owned()).collect()
            } else {
                Vec::new()
            },
            pass_direction: Some("DESCENDING".to_owned()),
            relative_orbit: Some(163),
            date1: Some("20260101".to_owned()),
            date2: Some("20260113".to_owned()),
        }
    }

    #[test]
    fn parses_multiframe_and_hashed_subset_filenames() {
        let hashed_mosaic = "NISAR_L2_PR_GUNW_001_005_A_073-074_2000_SHNA_A_20260101T000000_20260101T000100_20260113T000000_20260113T000100_P05006_F_N_J_001_MOSAIC_SUBSET-1a2b3c4d.h5";
        let m =
            parse_nisar_gunw_filename(hashed_mosaic).expect("should parse hashed mosaic subset");
        assert_eq!(m.band, NisarRadarBand::L);
        assert_eq!(m.cycle_number, Some(1));
        assert_eq!(m.relative_orbit, Some(5));
        assert_eq!(m.pass_direction.as_deref(), Some("ASCENDING"));
        assert_eq!(m.frame_number, Some(73));
        assert_eq!(m.polarization_tag.as_deref(), Some("SHNA"));
        assert_eq!(m.frequency_hint.as_deref(), Some("A"));
        assert!(m.is_subset);
        assert!(m.is_mosaic_subset);

        let f_prefixed = "NISAR_L2_PR_GUNW_037_163_D_F073-074_2005_SH_A_20261206T225743_20261218T225743_001_SUBSET-deadbeef.h5";
        let mf = parse_nisar_gunw_filename(f_prefixed)
            .expect("should parse F-prefixed multiframe subset");
        assert_eq!(mf.pass_direction.as_deref(), Some("DESCENDING"));
        assert_eq!(mf.frame_number, Some(73));
        assert!(mf.is_subset);
        assert!(!mf.is_mosaic_subset);
    }

    #[test]
    fn preflight_rejects_mixed_orbit_direction_and_mixed_track() {
        let cfg = NisarGunwAdapterConfig::default();
        let mut p_asc = sample_probe("a.h5", "L", Some(32649), &["A"], &["HH"], true);
        p_asc.pass_direction = Some("ASCENDING".to_owned());
        let p_desc = sample_probe("b.h5", "L", Some(32649), &["A"], &["HH"], true);
        assert_eq!(
            validate_nisar_gunw_stack_preflight(&[p_asc, p_desc], &cfg)
                .unwrap_err()
                .code,
            "NISAR_GUNW_MIXED_ORBIT_DIRECTION"
        );

        let mut p_t2 = sample_probe("c.h5", "L", Some(32649), &["A"], &["HH"], true);
        p_t2.relative_orbit = Some(164);
        let p_t1 = sample_probe("d.h5", "L", Some(32649), &["A"], &["HH"], true);
        assert_eq!(
            validate_nisar_gunw_stack_preflight(&[p_t1, p_t2], &cfg)
                .unwrap_err()
                .code,
            "NISAR_GUNW_MIXED_TRACK"
        );
    }

    #[test]
    fn adaptation_cache_validates_signature_and_output_files() {
        let dir =
            std::env::temp_dir().join(format!("eostage_nisar_cache_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let raw_dir = dir.join("raw");
        let adapted_dir = dir.join("nisar_gunw_adapted");
        let pair_dir = adapted_dir.join("pair1");
        fs::create_dir_all(&raw_dir).unwrap();
        fs::create_dir_all(&pair_dir).unwrap();

        let h5_file = raw_dir.join("NISAR_L2_PR_GUNW_037_163_D_073_20260101_20260113_001.h5");
        fs::write(&h5_file, b"synthetic").unwrap();
        let cfg = NisarGunwAdapterConfig::default();
        let sig = compute_nisar_raw_input_signature(std::slice::from_ref(&h5_file), &cfg);

        let unw = pair_dir.join("pair1_unw_phase.tif");
        fs::write(&unw, b"tif").unwrap();
        let manifest = NisarAdaptationManifest {
            schema_version: 2,
            adapter_version: Some(NISAR_ADAPTER_VERSION.to_owned()),
            raw_input_signature: Some(sig.clone()),
            source_kind: "nisar_gunw".to_owned(),
            pair_count: 1,
            output_files: vec!["pair1/pair1_unw_phase.tif".to_owned()],
            ..Default::default()
        };
        fs::write(
            adapted_dir.join(NISAR_ADAPTATION_MANIFEST_FILENAME),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        assert!(nisar_adaptation_cache_is_valid(&adapted_dir, &sig));

        // Changing adapter config invalidates cache signature.
        let cfg_off = NisarGunwAdapterConfig {
            apply_ionosphere_correction: false,
            ..Default::default()
        };
        let sig_off = compute_nisar_raw_input_signature(&[h5_file], &cfg_off);
        assert!(!nisar_adaptation_cache_is_valid(&adapted_dir, &sig_off));

        // Removing a listed output invalidates cache.
        fs::remove_file(&unw).unwrap();
        assert!(!nisar_adaptation_cache_is_valid(&adapted_dir, &sig));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preflight_validates_empty_band_utm_freq_and_common_pol() {
        let cfg = NisarGunwAdapterConfig::default();

        let err = validate_nisar_gunw_stack_preflight(&[], &cfg).unwrap_err();
        assert_eq!(err.code, "NISAR_GUNW_EMPTY_STACK");

        let mixed_band = vec![
            sample_probe("a.h5", "L", Some(32649), &["A"], &["HH"], true),
            sample_probe("b.h5", "S", Some(32649), &["A"], &["HH"], true),
        ];
        assert_eq!(
            validate_nisar_gunw_stack_preflight(&mixed_band, &cfg)
                .unwrap_err()
                .code,
            "NISAR_GUNW_MIXED_BAND"
        );

        let mixed_utm = vec![
            sample_probe("a.h5", "L", Some(32649), &["A"], &["HH"], true),
            sample_probe("b.h5", "L", Some(32650), &["A"], &["HH"], true),
        ];
        assert_eq!(
            validate_nisar_gunw_stack_preflight(&mixed_utm, &cfg)
                .unwrap_err()
                .code,
            "NISAR_GUNW_MIXED_UTM"
        );

        let mixed_pol = vec![
            sample_probe("a.h5", "L", Some(32649), &["A"], &["HH"], true),
            sample_probe("b.h5", "L", Some(32649), &["A"], &["VV"], true),
        ];
        assert_eq!(
            validate_nisar_gunw_stack_preflight(&mixed_pol, &cfg)
                .unwrap_err()
                .code,
            "NISAR_GUNW_MISSING_COMMON_POL"
        );

        let mixed_freq = vec![
            sample_probe("a.h5", "L", Some(32649), &["A", "B"], &["HH"], true),
            sample_probe("b.h5", "L", Some(32649), &["A"], &["HH"], true),
        ];
        let cfg_b = NisarGunwAdapterConfig {
            frequency: "B".to_owned(),
            ..Default::default()
        };
        assert_eq!(
            validate_nisar_gunw_stack_preflight(&mixed_freq, &cfg_b)
                .unwrap_err()
                .code,
            "NISAR_GUNW_MIXED_FREQUENCY"
        );

        let ok_stack = vec![
            sample_probe("a.h5", "L", Some(32649), &["A"], &["VV", "HH"], true),
            sample_probe("b.h5", "L", Some(32649), &["A"], &["VV"], false),
        ];
        let ok = validate_nisar_gunw_stack_preflight(&ok_stack, &cfg).expect("should pass");
        assert_eq!(ok.selected_polarization, "VV");
        assert_eq!(ok.ionosphere_available_count, 1);
        assert_eq!(ok.ionosphere_missing_count, 1);
        assert_eq!(ok.warnings.len(), 1);
        assert!(ok.warnings[0].contains("1/2"));
    }

    #[test]
    fn config_rejects_invalid_frequency_and_coherence_mask() {
        let bad_freq = NisarGunwAdapterConfig {
            frequency: "C".to_owned(),
            ..Default::default()
        };
        assert_eq!(
            bad_freq.normalized().unwrap_err().code,
            "NISAR_GUNW_INVALID_FREQUENCY"
        );

        let bad_coh = NisarGunwAdapterConfig {
            min_coherence_mask: Some(1.5),
            ..Default::default()
        };
        assert_eq!(
            bad_coh.normalized().unwrap_err().code,
            "NISAR_GUNW_INVALID_COHERENCE_MASK"
        );
    }

    #[test]
    fn qc_section_and_cfg_generation_include_wavelength_and_iono_state() {
        let manifest = NisarAdaptationManifest {
            schema_version: 2,
            adapter_version: Some(NISAR_ADAPTER_VERSION.to_owned()),
            raw_input_signature: Some("sig123".to_owned()),
            source_kind: "nisar_gunw".to_owned(),
            band: "L".to_owned(),
            sar_group: "LSAR".to_owned(),
            frequency: "A".to_owned(),
            polarization: "HH".to_owned(),
            wavelength_m: Some(NISAR_L_BAND_WAVELENGTH_M),
            center_frequency_hz: Some(1_257_500_000.0),
            epsg: Some(32649),
            dem_available: Some(false),
            alooks: Some(4),
            rlooks: Some(2),
            ncorrlooks: Some(8.0),
            common_bounds: None,
            common_dims: None,
            pixel_size: None,
            output_files: Vec::new(),
            pair_count: 3,
            epoch_dates: vec!["20260101".to_owned(), "20260113".to_owned()],
            apply_ionosphere_requested: true,
            ionosphere_applied_count: 2,
            ionosphere_missing_count: 1,
            warnings: vec!["pair 3 lacks ionospherePhaseScreen".to_owned()],
            pairs: Vec::new(),
        };
        let qc = format_nisar_qc_section(&manifest);
        assert!(qc.contains("L-band"));
        assert!(qc.contains("0.238404 m"));
        assert!(qc.contains("部分降级"));
        assert!(qc.contains("EPSG: `32649`"));

        let cfg = generate_nisar_mintpy_cfg(&NisarMintpyCfgOptions {
            rel_root: "../nisar_gunw_adapted",
            manifest: Some(&manifest),
            has_conncomp_any: true,
            has_lv_phi: true,
            coh_based: true,
            min_coh: 0.45,
            keep_mst: true,
            ref_lalo: "auto",
            unwrap_method: "no",
            unwrap_conn_comp_min_area: None,
            unwrap_error_bridge_pts_radius: None,
            unwrap_error_ramp: None,
            weight_func: "var",
            mask_dataset: "coherence",
            mask_thresh: 0.4,
            tropo_method: "no",
            is_gslc: false,
            solid_earth_tides: false,
            deramp: "no",
            topographic_residual: false,
            topographic_residual_step_func_date: None,
            ..Default::default()
        });
        assert!(cfg.contains("mintpy.load.processor         = nisar"));
        assert!(cfg.contains("# EOStage-Source: nisar_l2_gunw"));
        assert!(!cfg.contains("# EOStage-Source: nisar_l2_gslc"));
        assert!(cfg.contains("0.238403545"));

        let gslc_cfg = generate_nisar_mintpy_cfg(&NisarMintpyCfgOptions {
            rel_root: "../interferograms",
            manifest: None,
            has_conncomp_any: true,
            has_lv_phi: false,
            coh_based: true,
            min_coh: 0.45,
            keep_mst: true,
            ref_lalo: "auto",
            unwrap_method: "no",
            unwrap_conn_comp_min_area: None,
            unwrap_error_bridge_pts_radius: None,
            unwrap_error_ramp: None,
            weight_func: "var",
            mask_dataset: "coherence",
            mask_thresh: 0.4,
            tropo_method: "no",
            is_gslc: true,
            solid_earth_tides: false,
            deramp: "no",
            topographic_residual: false,
            topographic_residual_step_func_date: None,
            ..Default::default()
        });
        assert!(gslc_cfg.contains("# EOStage-Source: nisar_l2_gslc"));
        assert!(!gslc_cfg.contains("# EOStage-Source: nisar_l2_gunw"));

        let extended_cfg = generate_nisar_mintpy_cfg(&NisarMintpyCfgOptions {
            rel_root: "../nisar_gunw_adapted",
            manifest: Some(&manifest),
            has_conncomp_any: true,
            has_lv_phi: true,
            coh_based: true,
            min_coh: 0.4,
            keep_mst: true,
            network_temp_base_max: Some(144.0),
            network_perp_base_max: Some(600.0),
            network_conn_num_max: Some(5),
            ref_lalo: "auto",
            reference_min_coherence: Some(0.85),
            unwrap_method: "bridging+phase_closure",
            weight_func: "var",
            mask_dataset: "coherence",
            mask_thresh: 0.4,
            min_temp_coh: Some(0.65),
            shadow_mask: Some(true),
            tropo_method: "pyaps",
            is_gslc: false,
            solid_earth_tides: true,
            ionospheric_delay_method: Some("split_spectrum"),
            deramp: "no",
            topographic_residual: true,
            topographic_residual_poly_order: Some(2),
            topographic_residual_step_func_date: Some("20260115"),
            residual_rms_cutoff: Some(3.0),
            time_func_polynomial: Some(1),
            time_func_periodic: Some("1.0,0.5"),
            time_func_log: Some("20260115,30;20260120,60"),
            ..Default::default()
        });
        assert!(extended_cfg.contains("mintpy.network.tempBaseMax    = 144.0"));
        assert!(extended_cfg.contains("mintpy.network.perpBaseMax    = 600.0"));
        assert!(extended_cfg.contains("mintpy.network.connNumMax     = 5"));
        assert!(extended_cfg.contains("mintpy.reference.minCoherence = 0.850"));
        assert!(extended_cfg.contains("mintpy.networkInversion.minTempCoh = 0.650"));
        assert!(extended_cfg.contains("mintpy.networkInversion.shadowMask = yes"));
        assert!(extended_cfg.contains("mintpy.ionosphericDelay.method = no"));
        assert!(!extended_cfg.contains("mintpy.ionosphericDelay.method = split_spectrum"));
        assert!(extended_cfg.contains("mintpy.topographicResidual.polyOrder = 2"));
        assert!(extended_cfg.contains("mintpy.residualRMS.cutoff     = 3.00"));
        assert!(extended_cfg.contains("mintpy.timeFunc.polynomial    = 1"));
        assert!(extended_cfg.contains("mintpy.timeFunc.periodic      = 1.0,0.5"));
        assert!(extended_cfg.contains("mintpy.timeFunc.log           = 20260115,30;20260120,60"));
    }

    #[test]
    fn preflight_rejects_unsupported_polar_crs() {
        let cfg = NisarGunwAdapterConfig::default();
        for epsg in [3413_i64, 3031_i64] {
            let p = sample_probe("polar.h5", "L", Some(epsg), &["A"], &["HH"], true);
            assert_eq!(
                validate_nisar_gunw_stack_preflight(&[p], &cfg)
                    .unwrap_err()
                    .code,
                "NISAR_GUNW_UNSUPPORTED_CRS"
            );
        }
    }
}
