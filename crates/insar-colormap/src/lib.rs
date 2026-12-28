//! Fabio Crameri Scientific Colour Maps v8.0.1 single source of truth (SSOT)
//! 256-level LUT registry, zero-anchored linear stretch, and signal-aware InSAR
//! dynamic range estimator.
//!
//! Attribution:
//! Crameri, F., Shephard, G. E., & Heron, P. J. (2020). The misuse of colour
//! in science communication. Nature Communications, 11, 5444.
//! Scientific colour maps v8.0.1 (MIT License, DOI: 10.5281/zenodo.8409685).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::OnceLock;

/// Raw compiled-in Crameri v8.0.1 SSOT JSON contract.
pub const CRAMERI_V801_JSON: &str =
    include_str!("../../../contracts/colormaps/crameri-v8.0.1.json");

pub const DEFAULT_DEFORMATION_COLORMAP: &str = "roma";
pub const DEFAULT_COHERENCE_COLORMAP: &str = "oslo";
pub const DEFAULT_WRAPPED_PHASE_COLORMAP: &str = "romaO";
pub const DEFAULT_SCALAR_COLORMAP: &str = "batlow";
pub const DEFAULT_TOPO_BATHY_COLORMAP: &str = "oleron";

pub const NOISE_FLOOR_VELOCITY_MM_YR: f64 = 2.0;
pub const NOISE_FLOOR_DISPLACEMENT_MM: f64 = 2.0;
pub const ACTIVE_EPSILON_VELOCITY_MM_YR: f64 = 0.5;
pub const ACTIVE_EPSILON_DISPLACEMENT_MM: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColormapCategory {
    Diverging,
    Sequential,
    Cyclic,
    MultiSequential,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColormapPolarity {
    pub negative_color_key: String,
    pub neutral_color_key: String,
    pub positive_color_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColormapPreset {
    pub id: String,
    pub base: String,
    pub reversed: bool,
    pub category: ColormapCategory,
    pub zero_anchored: bool,
    pub recommended_dark_mode: bool,
    #[serde(default)]
    pub default_for: Vec<String>,
    #[serde(default)]
    pub polarity: Option<ColormapPolarity>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColormapSourceMetadata {
    pub name: String,
    pub version: String,
    pub doi: String,
    pub license: String,
    pub citation: String,
    #[serde(default)]
    pub software_citation: String,
    pub archive_filename: String,
    #[serde(default)]
    pub archive_md5: String,
    pub archive_sha256: String,
}

#[derive(Debug, Deserialize)]
struct RawBaseLut {
    category: ColormapCategory,
    samples: usize,
    rgb_hex: String,
}

#[derive(Debug, Deserialize)]
struct RawSsotDocument {
    schema_version: String,
    source: ColormapSourceMetadata,
    #[serde(default)]
    legacy_aliases: BTreeMap<String, String>,
    base_luts: BTreeMap<String, RawBaseLut>,
    presets: Vec<ColormapPreset>,
}

/// Parsed immutable registry of all 19 official Crameri v8.0.1 base LUTs,
/// presets, and legacy alias mappings.
#[derive(Debug)]
pub struct ColormapRegistry {
    pub schema_version: String,
    pub source: ColormapSourceMetadata,
    base_luts: BTreeMap<String, [[u8; 3]; 256]>,
    base_categories: BTreeMap<String, ColormapCategory>,
    presets: Vec<ColormapPreset>,
    legacy_aliases: BTreeMap<String, String>,
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn decode_rgb_hex_256(hex: &str) -> Option<[[u8; 3]; 256]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 1536 {
        return None;
    }
    let (chunks, remainder) = bytes.as_chunks::<6>();
    if !remainder.is_empty() || chunks.len() != 256 {
        return None;
    }
    let mut lut = [[0u8; 3]; 256];
    for (dst, chunk) in lut.iter_mut().zip(chunks.iter()) {
        let r_hi = hex_nibble(chunk[0])?;
        let r_lo = hex_nibble(chunk[1])?;
        let g_hi = hex_nibble(chunk[2])?;
        let g_lo = hex_nibble(chunk[3])?;
        let b_hi = hex_nibble(chunk[4])?;
        let b_lo = hex_nibble(chunk[5])?;
        *dst = [(r_hi << 4) | r_lo, (g_hi << 4) | g_lo, (b_hi << 4) | b_lo];
    }
    Some(lut)
}

fn fallback_grayscale_lut() -> [[u8; 3]; 256] {
    let mut lut = [[0u8; 3]; 256];
    for (idx, rgb) in lut.iter_mut().enumerate() {
        let v = idx as u8;
        *rgb = [v, v, v];
    }
    lut
}

impl ColormapRegistry {
    fn from_embedded_json() -> Self {
        let parsed = serde_json::from_str::<RawSsotDocument>(CRAMERI_V801_JSON);
        match parsed {
            Ok(doc) => {
                let mut base_luts = BTreeMap::new();
                let mut base_categories = BTreeMap::new();
                for (name, raw) in doc.base_luts {
                    if raw.samples == 256 {
                        if let Some(lut) = decode_rgb_hex_256(&raw.rgb_hex) {
                            base_luts.insert(name.clone(), lut);
                            base_categories.insert(name, raw.category);
                        }
                    }
                }
                let mut legacy_aliases = BTreeMap::new();
                for (k, v) in doc.legacy_aliases {
                    legacy_aliases.insert(k.to_ascii_lowercase(), v);
                }
                Self {
                    schema_version: doc.schema_version,
                    source: doc.source,
                    base_luts,
                    base_categories,
                    presets: doc.presets,
                    legacy_aliases,
                }
            }
            Err(_) => Self {
                schema_version: "eostage.colormaps.v1".to_string(),
                source: ColormapSourceMetadata {
                    name: "Fabio Crameri Scientific Colour Maps".to_string(),
                    version: "8.0.1".to_string(),
                    doi: "10.5281/zenodo.8409685".to_string(),
                    license: "MIT".to_string(),
                    citation: "Crameri, F., Shephard, G. E., & Heron, P. J. (2020). The misuse of colour in science communication. Nature Communications, 11, 5444.".to_string(),
                    software_citation: String::new(),
                    archive_filename: "ScientificColourMaps8.zip".to_string(),
                    archive_md5: String::new(),
                    archive_sha256: String::new(),
                },
                base_luts: BTreeMap::new(),
                base_categories: BTreeMap::new(),
                presets: Vec::new(),
                legacy_aliases: BTreeMap::new(),
            },
        }
    }

    pub fn presets(&self) -> &[ColormapPreset] {
        &self.presets
    }

    pub fn base_names(&self) -> Vec<&str> {
        self.base_luts.keys().map(String::as_str).collect()
    }

    /// Resolve a user/legacy colormap identifier (case-insensitive) to a canonical
    /// Crameri ID (`<base>` or `<base>_r`).
    pub fn resolve_id(&self, raw: Option<&str>, fallback: &str) -> String {
        if let Some(candidate) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(resolved) = self.try_resolve_known(candidate) {
                return resolved;
            }
        }
        if let Some(resolved) = self.try_resolve_known(fallback.trim()) {
            return resolved;
        }
        DEFAULT_DEFORMATION_COLORMAP.to_string()
    }

    fn try_resolve_known(&self, candidate: &str) -> Option<String> {
        let lower = candidate.to_ascii_lowercase();
        if let Some(mapped) = self.legacy_aliases.get(&lower) {
            return Some(mapped.clone());
        }
        for preset in &self.presets {
            if preset.id.eq_ignore_ascii_case(candidate) {
                return Some(preset.id.clone());
            }
        }
        let (base_candidate, reversed) = if let Some(stripped) = candidate
            .strip_suffix("_r")
            .or_else(|| candidate.strip_suffix("_R"))
        {
            (stripped, true)
        } else {
            (candidate, false)
        };
        for base_name in self.base_luts.keys() {
            if base_name.eq_ignore_ascii_case(base_candidate) {
                return Some(if reversed {
                    format!("{base_name}_r")
                } else {
                    base_name.clone()
                });
            }
        }
        None
    }

    pub fn category_of(&self, id: &str) -> ColormapCategory {
        let canonical = self.resolve_id(Some(id), DEFAULT_DEFORMATION_COLORMAP);
        if let Some(preset) = self.presets.iter().find(|p| p.id == canonical) {
            return preset.category;
        }
        let base = canonical.strip_suffix("_r").unwrap_or(&canonical);
        self.base_categories
            .get(base)
            .copied()
            .unwrap_or(ColormapCategory::Diverging)
    }

    pub fn is_zero_anchored(&self, id: &str) -> bool {
        matches!(
            self.category_of(id),
            ColormapCategory::Diverging | ColormapCategory::MultiSequential
        )
    }

    /// Return the exact 256-entry RGB LUT for any canonical or legacy ID
    /// (deterministically reversing base LUTs when `_r` is requested).
    pub fn lut_256(&self, id: &str) -> [[u8; 3]; 256] {
        let canonical = self.resolve_id(Some(id), DEFAULT_DEFORMATION_COLORMAP);
        let (base, reversed) = match canonical.strip_suffix("_r") {
            Some(stripped) => (stripped, true),
            None => (canonical.as_str(), false),
        };
        let Some(base_lut) = self.base_luts.get(base) else {
            return fallback_grayscale_lut();
        };
        if !reversed {
            return *base_lut;
        }
        let mut out = [[0u8; 3]; 256];
        for i in 0..256 {
            out[i] = base_lut[255 - i];
        }
        out
    }

    /// Sample RGB via linear interpolation on the 256-level LUT at `u in [0.0, 1.0]`.
    pub fn sample_rgb(&self, id: &str, u: f64) -> [u8; 3] {
        let lut = self.lut_256(id);
        sample_lut_rgb(&lut, u)
    }
}

/// Global lazily-initialized Crameri v8.0.1 registry.
pub fn registry() -> &'static ColormapRegistry {
    static REGISTRY: OnceLock<ColormapRegistry> = OnceLock::new();
    REGISTRY.get_or_init(ColormapRegistry::from_embedded_json)
}

/// Resolve any canonical or legacy colormap identifier to a canonical Crameri ID.
pub fn resolve_colormap_id(raw: Option<&str>, fallback: &str) -> String {
    registry().resolve_id(raw, fallback)
}

/// Return true if `id` is a diverging or multi-sequential colormap whose neutral
/// pivot must be anchored at `0.0`.
pub fn is_zero_anchored(id: &str) -> bool {
    registry().is_zero_anchored(id)
}

/// Return the 256-entry `[R, G, B]` LUT for `id` (with deterministic `_r` reversal).
pub fn lut_256(id: &str) -> [[u8; 3]; 256] {
    registry().lut_256(id)
}

/// Sample an RGB triple from a pre-fetched 256-entry LUT at normalized `u in [0.0, 1.0]`.
pub fn sample_lut_rgb(lut: &[[u8; 3]; 256], u: f64) -> [u8; 3] {
    let u_clamped = if u.is_finite() {
        u.clamp(0.0, 1.0)
    } else {
        0.5
    };
    let pos = u_clamped * 255.0;
    let i0 = (pos.floor() as usize).min(255);
    let i1 = (i0 + 1).min(255);
    let frac = pos - i0 as f64;
    let c0 = lut[i0];
    let c1 = lut[i1];
    let lerp = |a: u8, b: u8| -> u8 {
        ((1.0 - frac) * a as f64 + frac * b as f64)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    [lerp(c0[0], c1[0]), lerp(c0[1], c1[1]), lerp(c0[2], c1[2])]
}

/// Sample RGB from the SSOT registry at normalized `u in [0.0, 1.0]`.
pub fn sample_rgb(id: &str, u: f64) -> [u8; 3] {
    registry().sample_rgb(id, u)
}

/// Sample RGBA from the SSOT registry. Only invalid/masked pixels receive
/// `alpha = 0`; valid pixels (including `value == 0.0`) always remain opaque
/// at `alpha_when_valid` (no `|v| < 2*sigma` transparency cutout).
pub fn sample_rgba(id: &str, u: f64, valid: bool, alpha_when_valid: u8) -> [u8; 4] {
    if !valid {
        return [0, 0, 0, 0];
    }
    let [r, g, b] = sample_rgb(id, u);
    [r, g, b, alpha_when_valid]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StretchMode {
    Auto,
    Symmetric,
    Asymmetric,
}

impl StretchMode {
    pub fn parse_lossy(raw: Option<&str>) -> Self {
        match raw.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
            Some("symmetric") => Self::Symmetric,
            Some("asymmetric") => Self::Asymmetric,
            _ => Self::Auto,
        }
    }
}

/// Zero-anchored linear stretch supporting both symmetric `[-V, +V]` and
/// piecewise zero-pivot asymmetric `[Vmin, Vmax]` (`Vmin < 0 < Vmax`), plus
/// plain linear mapping for sequential or single-sign ranges.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZeroAnchoredStretch {
    pub vmin: f64,
    pub vmax: f64,
    pub zero_anchored: bool,
}

impl ZeroAnchoredStretch {
    pub fn symmetric(vabs: f64) -> Self {
        let v = if vabs.is_finite() && vabs > 1e-6 {
            vabs
        } else {
            NOISE_FLOOR_VELOCITY_MM_YR
        };
        Self {
            vmin: -v,
            vmax: v,
            zero_anchored: true,
        }
    }

    pub fn asymmetric(vmin: f64, vmax: f64) -> Self {
        let (lo, hi) = if vmin.is_finite() && vmax.is_finite() && vmin < vmax {
            (vmin, vmax)
        } else if vmin.is_finite() && vmax.is_finite() && vmax < vmin {
            (vmax, vmin)
        } else {
            (-NOISE_FLOOR_VELOCITY_MM_YR, NOISE_FLOOR_VELOCITY_MM_YR)
        };
        Self {
            vmin: lo,
            vmax: hi,
            zero_anchored: lo < 0.0 && hi > 0.0,
        }
    }

    pub fn linear(vmin: f64, vmax: f64) -> Self {
        let (lo, hi) = if vmin.is_finite() && vmax.is_finite() && vmin < vmax {
            (vmin, vmax)
        } else {
            (0.0, 1.0)
        };
        Self {
            vmin: lo,
            vmax: hi,
            zero_anchored: false,
        }
    }

    /// Map a physical data value to normalized `u in [0.0, 1.0]`.
    /// When `zero_anchored` is active and `vmin < 0 < vmax`, `value == 0.0`
    /// maps strictly to `u == 0.5` (LUT index 127.5) with continuous linear
    /// slopes on both sides and zero dead-zone flattening.
    pub fn normalize(&self, value: f64) -> f64 {
        if !value.is_finite() {
            return 0.5;
        }
        if self.zero_anchored && self.vmin < 0.0 && self.vmax > 0.0 {
            if value < 0.0 {
                (0.5 * (1.0 + value / self.vmin.abs())).clamp(0.0, 0.5)
            } else if value > 0.0 {
                (0.5 + 0.5 * (value / self.vmax)).clamp(0.5, 1.0)
            } else {
                0.5
            }
        } else {
            let span = (self.vmax - self.vmin).max(1e-12);
            ((value - self.vmin) / span).clamp(0.0, 1.0)
        }
    }

    /// Inverse mapping from normalized `u in [0.0, 1.0]` back to physical data value.
    pub fn value_at_u(&self, u: f64) -> f64 {
        let uc = u.clamp(0.0, 1.0);
        if self.zero_anchored && self.vmin < 0.0 && self.vmax > 0.0 {
            if uc <= 0.5 {
                self.vmin * (1.0 - 2.0 * uc)
            } else {
                self.vmax * (2.0 * uc - 1.0)
            }
        } else {
            self.vmin + uc * (self.vmax - self.vmin)
        }
    }

    /// Generate exact 256-level (or 257-stop with explicit `0.0` anchor)
    /// `(value, [r, g, b])` stops for QGIS `.qml` `colorrampshader`.
    pub fn qml_color_ramp_stops(&self, colormap_id: &str) -> Vec<(f64, [u8; 3])> {
        let lut = lut_256(colormap_id);
        let insert_zero_anchor = self.zero_anchored && self.vmin < 0.0 && self.vmax > 0.0;
        let mut stops = Vec::with_capacity(if insert_zero_anchor { 257 } else { 256 });
        for (idx, &rgb) in lut.iter().enumerate() {
            let u = idx as f64 / 255.0;
            let val = self.value_at_u(u);
            stops.push((val, rgb));
            if insert_zero_anchor && idx == 127 {
                stops.push((0.0, sample_lut_rgb(&lut, 0.5)));
            }
        }
        stops
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundsKind {
    VelocityMmYr,
    DisplacementMm,
}

impl BoundsKind {
    pub fn active_epsilon(self) -> f64 {
        match self {
            Self::VelocityMmYr => ACTIVE_EPSILON_VELOCITY_MM_YR,
            Self::DisplacementMm => ACTIVE_EPSILON_DISPLACEMENT_MM,
        }
    }

    pub fn noise_floor(self) -> f64 {
        match self {
            Self::VelocityMmYr => NOISE_FLOOR_VELOCITY_MM_YR,
            Self::DisplacementMm => NOISE_FLOOR_DISPLACEMENT_MM,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RobustBoundsEstimate {
    pub vabs_auto: f64,
    pub vabs_raw: f64,
    pub vmin: f64,
    pub vmax: f64,
    pub sigma_bg: f64,
    pub p95_abs: f64,
    pub p98_abs: f64,
    pub p995_abs: f64,
    pub p999_abs: f64,
    pub active_fraction: f64,
}

/// Linear-interpolation percentile matching `numpy.percentile(..., method="linear")`.
pub fn percentile_sorted(sorted: &[f64], pct: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let p = pct.clamp(0.0, 100.0) / 100.0;
    let pos = p * (sorted.len() - 1) as f64;
    let lo = (pos.floor() as usize).min(sorted.len() - 1);
    let hi = (lo + 1).min(sorted.len() - 1);
    let frac = pos - lo as f64;
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

/// Round a positive scale value upward to a clean scientific legend tick.
pub fn nice_ceil_scale(value: f64) -> f64 {
    if !value.is_finite() || value <= 0.0 {
        return NOISE_FLOOR_VELOCITY_MM_YR;
    }
    let exp = value.log10().floor();
    let decade = 10.0_f64.powf(exp);
    let mantissa = value / decade;
    const STEPS: &[f64] = &[1.0, 1.2, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 7.5, 8.0, 10.0];
    for &step in STEPS {
        if mantissa <= step + 1e-9 {
            return (step * decade * 1_000_000.0).round() / 1_000_000.0;
        }
    }
    (10.0 * decade * 1_000_000.0).round() / 1_000_000.0
}

/// Signal-aware robust InSAR dynamic range estimator.
///
/// Replaces blind global `p98` clipping and `10.0 mm/yr` hard floors:
/// 1. Estimates background noise scale via `sigma_bg = 1.4826 * MAD(S)`.
/// 2. Separates active deformation pixels `S_sig = { v : |v| > max(2.5 * sigma_bg, epsilon) }`.
/// 3. If at least 0.2% of pixels are active, anchors `v_raw` to `min(max(p99.5(|S|), p95(|S_sig|)), p99.9(|S|))`;
///    otherwise uses `max(3.5 * sigma_bg, p99.5(|S|))`.
/// 4. Applies the physical noise floor (`2.0 mm/yr` or `2.0 mm`) and rounds up to a clean scientific tick.
pub fn estimate_robust_insar_bounds(samples: &[f64], kind: BoundsKind) -> RobustBoundsEstimate {
    let mut signed: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
    let floor = kind.noise_floor();
    if signed.is_empty() {
        return RobustBoundsEstimate {
            vabs_auto: floor,
            vabs_raw: floor,
            vmin: -floor,
            vmax: floor,
            sigma_bg: 0.0,
            p95_abs: 0.0,
            p98_abs: 0.0,
            p995_abs: 0.0,
            p999_abs: 0.0,
            active_fraction: 0.0,
        };
    }

    signed.sort_by(f64::total_cmp);
    let median_v = percentile_sorted(&signed, 50.0);

    let mut abs_dev: Vec<f64> = signed.iter().map(|&v| (v - median_v).abs()).collect();
    abs_dev.sort_by(f64::total_cmp);
    let sigma_bg = 1.4826 * percentile_sorted(&abs_dev, 50.0);

    let mut abs_vals: Vec<f64> = signed.iter().map(|&v| v.abs()).collect();
    abs_vals.sort_by(f64::total_cmp);

    let p95_abs = percentile_sorted(&abs_vals, 95.0);
    let p98_abs = percentile_sorted(&abs_vals, 98.0);
    let p995_abs = percentile_sorted(&abs_vals, 99.5);
    let p999_abs = percentile_sorted(&abs_vals, 99.9);

    let threshold = (2.5 * sigma_bg).max(kind.active_epsilon());
    let sig_abs: Vec<f64> = abs_vals
        .iter()
        .copied()
        .filter(|&a| a > threshold)
        .collect();
    let active_fraction = sig_abs.len() as f64 / abs_vals.len() as f64;

    let vabs_raw = if active_fraction >= 0.002 && !sig_abs.is_empty() {
        let sig_p95 = percentile_sorted(&sig_abs, 95.0);
        sig_p95.max(p995_abs).min(p999_abs)
    } else {
        (3.5 * sigma_bg).max(p995_abs).min(p999_abs)
    };

    let vabs_auto = nice_ceil_scale(vabs_raw.max(floor));

    RobustBoundsEstimate {
        vabs_auto,
        vabs_raw,
        vmin: -vabs_auto,
        vmax: vabs_auto,
        sigma_bg,
        p95_abs,
        p98_abs,
        p995_abs,
        p999_abs,
        active_fraction,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative_luminance(rgb: [u8; 3]) -> f64 {
        0.2126 * (rgb[0] as f64 / 255.0)
            + 0.7152 * (rgb[1] as f64 / 255.0)
            + 0.0722 * (rgb[2] as f64 / 255.0)
    }

    #[test]
    fn registry_loads_all_19_official_crameri_v801_colormaps() {
        let reg = registry();
        assert_eq!(reg.schema_version, "eostage.colormaps.v1");
        assert_eq!(reg.source.version, "8.0.1");
        assert_eq!(reg.source.doi, "10.5281/zenodo.8409685");
        assert_eq!(reg.source.license, "MIT");
        assert_eq!(reg.base_names().len(), 19);
        assert_eq!(reg.presets().len(), 19);
    }

    #[test]
    fn diverging_polarities_match_insar_red_negative_blue_positive_convention() {
        for id in ["roma", "vik_r", "berlin_r", "broc_r"] {
            let lut = lut_256(id);
            assert!(
                lut[0][0] > lut[0][2],
                "{id}: negative endpoint must be warm/red (R > B), got {:?}",
                lut[0]
            );
            assert!(
                lut[255][2] > lut[255][0],
                "{id}: positive endpoint must be cool/blue (B > R), got {:?}",
                lut[255]
            );
        }

        let cork = lut_256("cork_r");
        assert!(cork[0][1] > cork[0][2], "cork_r negative must be green");
        assert!(
            cork[255][2] > cork[255][1] && cork[255][2] > cork[255][0],
            "cork_r positive must be blue"
        );

        let bam = lut_256("bam");
        assert!(
            bam[0][0] > bam[0][1] && bam[0][2] > bam[0][1],
            "bam negative must be magenta"
        );
        assert!(
            bam[255][1] > bam[255][0] && bam[255][1] > bam[255][2],
            "bam positive must be green"
        );

        // Dark center for berlin_r, light neutral center for the rest.
        let berlin = lut_256("berlin_r");
        assert!(relative_luminance(berlin[127]) < 0.15);
        assert!(relative_luminance(berlin[128]) < 0.15);
        for id in ["roma", "vik_r", "broc_r", "cork_r", "bam"] {
            let lut = lut_256(id);
            assert!(relative_luminance(lut[127]) > 0.75, "{id} idx 127");
            assert!(relative_luminance(lut[128]) > 0.75, "{id} idx 128");
        }
    }

    #[test]
    fn reversal_is_exact_mirror_of_base_lut() {
        let vik = lut_256("vik");
        let vik_r = lut_256("vik_r");
        for i in 0..256 {
            assert_eq!(vik_r[i], vik[255 - i]);
        }
    }

    #[test]
    fn legacy_aliases_resolve_deterministically() {
        assert_eq!(resolve_colormap_id(Some("rdbu_r"), "roma"), "vik_r");
        assert_eq!(resolve_colormap_id(Some("RdBu"), "roma"), "vik_r");
        assert_eq!(resolve_colormap_id(Some("turbo_r"), "roma"), "roma");
        assert_eq!(resolve_colormap_id(Some("jet_r"), "roma"), "roma");
        assert_eq!(resolve_colormap_id(Some("viridis"), "roma"), "batlow");
        assert_eq!(
            resolve_colormap_id(Some("twilight_shifted"), "roma"),
            "romaO"
        );
        assert_eq!(resolve_colormap_id(Some("hydro"), "roma"), "oslo");
        assert_eq!(resolve_colormap_id(Some("unknown_xyz"), "romaO"), "romaO");
        assert_eq!(resolve_colormap_id(None, "roma"), "roma");
    }

    #[test]
    fn asymmetric_zero_anchored_stretch_pins_zero_to_exact_midpoint() {
        let stretch = ZeroAnchoredStretch::asymmetric(-80.0, 20.0);
        assert!(stretch.zero_anchored);
        assert!((stretch.normalize(-80.0) - 0.0).abs() < 1e-12);
        assert!((stretch.normalize(-40.0) - 0.25).abs() < 1e-12);
        assert!((stretch.normalize(0.0) - 0.5).abs() < 1e-12);
        assert!((stretch.normalize(10.0) - 0.75).abs() < 1e-12);
        assert!((stretch.normalize(20.0) - 1.0).abs() < 1e-12);

        let stops = stretch.qml_color_ramp_stops("roma");
        assert_eq!(stops.len(), 257);
        assert!((stops[0].0 - (-80.0)).abs() < 1e-9);
        assert!((stops[128].0 - 0.0).abs() < 1e-12);
        assert_eq!(stops[128].1, sample_rgb("roma", 0.5));
        assert!((stops[256].0 - 20.0).abs() < 1e-9);
    }

    #[test]
    fn zero_value_remains_opaque_and_continuous_with_no_dead_zone_or_alpha_cutout() {
        let stretch = ZeroAnchoredStretch::symmetric(50.0);
        let rgba_zero = sample_rgba("roma", stretch.normalize(0.0), true, 255);
        assert_eq!(rgba_zero[3], 255, "v=0.0 must never be transparent");
        let rgba_small = sample_rgba("roma", stretch.normalize(0.5), true, 255);
        assert_eq!(
            rgba_small[3], 255,
            "small |v| < 2*sigma must never be cut out"
        );
        let rgba_invalid = sample_rgba("roma", stretch.normalize(0.0), false, 255);
        assert_eq!(rgba_invalid[3], 0, "only invalid/masked pixels get alpha=0");

        // Verify continuous gradient near zero (no flat white dead-zone kink).
        let c_neg = sample_rgb("vik_r", stretch.normalize(-5.0));
        let c_zero = sample_rgb("vik_r", stretch.normalize(0.0));
        let c_pos = sample_rgb("vik_r", stretch.normalize(5.0));
        assert_ne!(c_neg, c_zero, "negative side near zero must not be flat");
        assert_ne!(c_pos, c_zero, "positive side near zero must not be flat");
        assert!(
            c_neg[0] > c_neg[2] && c_pos[2] > c_pos[0],
            "smooth continuous polarity transition across zero"
        );
    }

    #[test]
    fn robust_bounds_preserves_localized_subsidence_and_weak_signals() {
        // 96% stable background (~0.5 mm/yr noise) + 4% localized -60 mm/yr subsidence bowl.
        let mut samples = Vec::with_capacity(10_000);
        for i in 0..9_600 {
            let noise = ((i % 11) as f64 - 5.0) * 0.1; // [-0.5, +0.5]
            samples.push(noise);
        }
        for i in 0..400 {
            let depth = -20.0 - (i as f64 / 400.0) * 45.0; // -20 .. -65 mm/yr
            samples.push(depth);
        }
        let est = estimate_robust_insar_bounds(&samples, BoundsKind::VelocityMmYr);
        assert!(
            est.vabs_auto >= 50.0 && est.vabs_auto <= 75.0,
            "expected signal-aware bound near 60 mm/yr, got {}",
            est.vabs_auto
        );

        // Weak slow deformation (4 mm/yr) must NOT be crushed by a 10 mm/yr hard floor.
        let mut weak = Vec::with_capacity(1_000);
        for i in 0..900 {
            weak.push(((i % 5) as f64 - 2.0) * 0.15);
        }
        for _ in 0..100 {
            weak.push(-4.2);
        }
        let weak_est = estimate_robust_insar_bounds(&weak, BoundsKind::VelocityMmYr);
        assert!(
            weak_est.vabs_auto >= 4.0 && weak_est.vabs_auto <= 6.0,
            "weak 4.2 mm/yr signal should get ~5 mm/yr bound, got {}",
            weak_est.vabs_auto
        );

        // Pure sub-millimeter noise respects the 2.0 mm/yr physical noise floor.
        let flat = vec![0.1, -0.1, 0.2, -0.2, 0.0, 0.05];
        let flat_est = estimate_robust_insar_bounds(&flat, BoundsKind::VelocityMmYr);
        assert!((flat_est.vabs_auto - 2.0).abs() < 1e-9);
    }
}
