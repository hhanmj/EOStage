//! Pure-Rust, I/O-free tropospheric delay physics kernel for InSAR.
//!
//! Implements:
//! - Saastamoinen / Davis hydrostatic zenith delay (ZHD)
//! - Askne & Nordius / Bevis fast wet zenith delay (ZWD) from TCWV + 2m temperature
//! - 37-level (or arbitrary pressure-level) vertical refractivity integration
//! - Radar line-of-sight (LOS) differential projection
//! - Topographic stratified delay gradient & `STRATIFIED_TROPO_HIGH` flagging
//! - GACOS vs. ARCO-ERA5 cross-check residual statistics

use serde::{Deserialize, Serialize};

use super::WeatherError;

/// WMO standard gravity (m s^-2) used to convert geopotential (m^2 s^-2) to height (m).
pub const G0_M_S2: f64 = 9.80665;

/// Ratio of dry-air to water-vapor gas constants (M_w / M_d = R_d / R_v).
pub const EPSILON_MOLAR_RATIO: f64 = 0.62198;

/// Specific gas constant for water vapor (J kg^-1 K^-1).
pub const RV_J_PER_KG_K: f64 = 461.525;

/// Density of liquid water (kg m^-3).
pub const RHO_WATER_KG_M3: f64 = 1000.0;

/// Thayer / Bevis refractivity constant k1 (K / hPa).
pub const K1_K_PER_HPA: f64 = 77.60;

/// Thayer / Bevis refractivity constant k2' (K / hPa).
pub const K2_PRIME_K_PER_HPA: f64 = 23.3;

/// Thayer / Bevis refractivity constant k3 (K^2 / hPa).
pub const K3_K2_PER_HPA: f64 = 3.75e5;

/// Stratified delay risk threshold across AOI relief (mm).
pub const STRATIFIED_TROPO_HIGH_THRESHOLD_MM: f64 = 15.0;

/// Canonical risk flag emitted when stratified differential delay exceeds threshold.
pub const STRATIFIED_TROPO_HIGH_FLAG: &str = "STRATIFIED_TROPO_HIGH";

/// Epoch-level absolute difference threshold (mm) for flagging GACOS vs. ERA5 outliers.
pub const GACOS_ERA5_OUTLIER_THRESHOLD_MM: f64 = 25.0;

/// Single atmospheric pressure-level sample for vertical refractivity integration.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PressureLevelSample {
    pub pressure_hpa: f64,
    pub geopotential_m2_s2: f64,
    pub temperature_k: f64,
    pub specific_humidity_kg_kg: f64,
}

impl PressureLevelSample {
    /// Geopotential height $z = \Phi / g_0$ in meters.
    pub fn height_m(&self) -> f64 {
        self.geopotential_m2_s2 / G0_M_S2
    }
}

/// Output of vertical refractivity integration from `surface_elevation_m` to model top.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VerticalDelayProfile {
    pub zhd_mm: f64,
    pub zwd_mm: f64,
    pub ztd_mm: f64,
    pub surface_elevation_m: f64,
    pub top_elevation_m: f64,
    pub level_count: usize,
}

/// Stratified topographic delay risk assessment across an AOI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StratifiedDelayAssessment {
    pub gradient_mm_per_km: f64,
    pub relief_m: f64,
    pub differential_delay_mm: f64,
    pub risk_flag: Option<String>,
}

/// Residual statistics comparing GACOS ZTD against ARCO-ERA5 ZTD across SAR epochs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GacosEra5CrossCheck {
    pub sample_count: usize,
    pub pearson_r: Option<f64>,
    pub rmse_mm: f64,
    pub mean_bias_mm: f64,
    pub max_abs_diff_mm: f64,
    pub outlier_epoch_indices: Vec<usize>,
    pub outlier_threshold_mm: f64,
}

/// Computes hydrostatic zenith delay (ZHD) in millimeters via the Saastamoinen / Davis model:
///
/// $$\text{ZHD}_{\text{m}} = \frac{0.0022768 \cdot P_s}{1 - 0.00266 \cos(2\phi) - 0.00028 \cdot H_{\text{km}}}$$
pub fn saastamoinen_zhd_mm(
    surface_pressure_hpa: f64,
    latitude_deg: f64,
    elevation_m: f64,
) -> Result<f64, WeatherError> {
    if !(surface_pressure_hpa.is_finite()
        && latitude_deg.is_finite()
        && elevation_m.is_finite())
    {
        return Err(WeatherError::PhysicsError(
            "Saastamoinen ZHD inputs must be finite".to_owned(),
        ));
    }
    if surface_pressure_hpa <= 0.0 || surface_pressure_hpa > 1200.0 {
        return Err(WeatherError::PhysicsError(format!(
            "surface_pressure_hpa out of physical range: {surface_pressure_hpa}"
        )));
    }
    if !(-90.0..=90.0).contains(&latitude_deg) {
        return Err(WeatherError::PhysicsError(format!(
            "latitude_deg out of range [-90, 90]: {latitude_deg}"
        )));
    }
    let elevation_km = elevation_m / 1000.0;
    let denom = 1.0 - 0.00266 * (2.0 * latitude_deg.to_radians()).cos() - 0.00028 * elevation_km;
    if !denom.is_finite() || denom <= 0.1 {
        return Err(WeatherError::PhysicsError(format!(
            "Saastamoinen gravity denominator is non-physical: {denom}"
        )));
    }
    let zhd_m = (0.0022768 * surface_pressure_hpa) / denom;
    Ok(zhd_m * 1000.0)
}

/// Bevis et al. (1992) empirical weighted mean atmospheric temperature $T_m \approx 70.2 + 0.72 T_{2\text{m}}$.
pub fn bevis_weighted_mean_temp_k(t2m_k: f64) -> Result<f64, WeatherError> {
    if !t2m_k.is_finite() || !(150.0..=360.0).contains(&t2m_k) {
        return Err(WeatherError::PhysicsError(format!(
            "2m temperature out of physical range [150, 360] K: {t2m_k}"
        )));
    }
    Ok(70.2 + 0.72 * t2m_k)
}

/// Fast single-level wet zenith delay (ZWD) in millimeters from TCWV ($\text{kg m}^{-2}$)
/// and 2m temperature ($T_{2\text{m}}$ in K) using Askne & Nordius / Bevis:
///
/// $$\text{ZWD}_{\text{mm}} = \Pi^{-1}(T_m) \cdot \text{TCWV}, \quad
/// \Pi^{-1}(T_m) = 10^{-6} \rho_w R_v \left(\frac{k_{3,\text{Pa}}}{T_m} + k_{2,\text{Pa}}'\right)$$
pub fn fast_zwd_from_tcwv_mm(tcwv_kg_m2: f64, t2m_k: f64) -> Result<f64, WeatherError> {
    if !tcwv_kg_m2.is_finite() || tcwv_kg_m2 < 0.0 {
        return Err(WeatherError::PhysicsError(format!(
            "TCWV must be finite and non-negative, got {tcwv_kg_m2}"
        )));
    }
    let tm = bevis_weighted_mean_temp_k(t2m_k)?;
    // Convert k2' and k3 from per-hPa to per-Pa (divide by 100) for SI consistency with R_v.
    let k2_prime_pa = K2_PRIME_K_PER_HPA / 100.0;
    let k3_pa = K3_K2_PER_HPA / 100.0;
    let pi_inv = 1e-6 * RHO_WATER_KG_M3 * RV_J_PER_KG_K * (k3_pa / tm + k2_prime_pa);
    Ok(pi_inv * tcwv_kg_m2)
}

/// Water vapor partial pressure $e(p)$ in hPa from total pressure $p$ (hPa) and
/// specific humidity $q$ ($\text{kg kg}^{-1}$).
pub fn vapor_pressure_hpa(
    pressure_hpa: f64,
    specific_humidity_kg_kg: f64,
) -> Result<f64, WeatherError> {
    if !pressure_hpa.is_finite() || pressure_hpa <= 0.0 {
        return Err(WeatherError::PhysicsError(format!(
            "pressure_hpa must be positive and finite, got {pressure_hpa}"
        )));
    }
    if !specific_humidity_kg_kg.is_finite() || !(0.0..=1.0).contains(&specific_humidity_kg_kg) {
        return Err(WeatherError::PhysicsError(format!(
            "specific_humidity must lie in [0, 1], got {specific_humidity_kg_kg}"
        )));
    }
    let denom = EPSILON_MOLAR_RATIO + (1.0 - EPSILON_MOLAR_RATIO) * specific_humidity_kg_kg;
    Ok((specific_humidity_kg_kg * pressure_hpa) / denom)
}

/// Hydrostatic refractivity $N_{\text{hyd}} = k_1 \frac{p}{T}$ (dimensionless N-units).
pub fn hydrostatic_refractivity(pressure_hpa: f64, temperature_k: f64) -> Result<f64, WeatherError> {
    if !pressure_hpa.is_finite() || pressure_hpa <= 0.0 {
        return Err(WeatherError::PhysicsError(format!(
            "pressure_hpa must be positive and finite, got {pressure_hpa}"
        )));
    }
    if !temperature_k.is_finite() || temperature_k <= 50.0 {
        return Err(WeatherError::PhysicsError(format!(
            "temperature_k must be > 50 K and finite, got {temperature_k}"
        )));
    }
    Ok(K1_K_PER_HPA * (pressure_hpa / temperature_k))
}

/// Wet refractivity $N_{\text{wet}} = k_2' \frac{e}{T} + k_3 \frac{e}{T^2}$ (dimensionless N-units).
pub fn wet_refractivity(
    pressure_hpa: f64,
    temperature_k: f64,
    specific_humidity_kg_kg: f64,
) -> Result<f64, WeatherError> {
    if !temperature_k.is_finite() || temperature_k <= 50.0 {
        return Err(WeatherError::PhysicsError(format!(
            "temperature_k must be > 50 K and finite, got {temperature_k}"
        )));
    }
    let e = vapor_pressure_hpa(pressure_hpa, specific_humidity_kg_kg)?;
    Ok(K2_PRIME_K_PER_HPA * (e / temperature_k)
        + K3_K2_PER_HPA * (e / (temperature_k * temperature_k)))
}

/// Integrates a non-negative quantity `n(z)` over `[z0, z1]` assuming exponential
/// decay/growth within the layer (logarithmic mean), falling back to trapezoidal
/// quadrature when endpoints are nearly equal or zero.
fn integrate_layer_exp(n0: f64, n1: f64, dz: f64) -> f64 {
    if dz <= 0.0 {
        return 0.0;
    }
    if n0 > 0.0 && n1 > 0.0 {
        let ratio = n1 / n0;
        if (ratio - 1.0).abs() > 1e-6 {
            return ((n1 - n0) / ratio.ln()) * dz;
        }
    }
    0.5 * (n0 + n1) * dz
}

fn interpolate_layer_exp(n0: f64, n1: f64, frac: f64) -> f64 {
    if n0 > 0.0 && n1 > 0.0 {
        n0 * (n1 / n0).powf(frac)
    } else {
        n0 + frac * (n1 - n0)
    }
}

/// Integrates hydrostatic and wet refractivity vertically from `surface_elevation_m` to the
/// highest pressure level using exponential (log-linear) layer quadrature (matching the
/// exponential vertical decay of atmospheric pressure and water vapor, with trapezoidal
/// fallback for constant or dry-zero layers).
///
/// Levels may be supplied in any order; they are sorted by ascending geopotential height.
/// If `surface_elevation_m` falls between two pressure levels, refractivity is log-linearly
/// interpolated to `surface_elevation_m`. If `surface_elevation_m` lies below the lowest
/// pressure level, integration begins at the lowest available level.
pub fn integrate_vertical_refractivity(
    levels: &[PressureLevelSample],
    surface_elevation_m: f64,
) -> Result<VerticalDelayProfile, WeatherError> {
    if levels.len() < 2 {
        return Err(WeatherError::PhysicsError(
            "vertical refractivity integration requires at least 2 pressure levels".to_owned(),
        ));
    }
    if !surface_elevation_m.is_finite() {
        return Err(WeatherError::PhysicsError(
            "surface_elevation_m must be finite".to_owned(),
        ));
    }

    let mut points: Vec<(f64, f64, f64)> = Vec::with_capacity(levels.len());
    for level in levels {
        let z = level.height_m();
        if !z.is_finite() {
            return Err(WeatherError::PhysicsError(
                "geopotential must be finite".to_owned(),
            ));
        }
        let n_hyd = hydrostatic_refractivity(level.pressure_hpa, level.temperature_k)?;
        let n_wet = wet_refractivity(
            level.pressure_hpa,
            level.temperature_k,
            level.specific_humidity_kg_kg,
        )?;
        points.push((z, n_hyd, n_wet));
    }

    points.sort_by(|a, b| a.0.total_cmp(&b.0));

    let Some(&(z_min, _, _)) = points.first() else {
        return Err(WeatherError::PhysicsError(
            "empty pressure level profile".to_owned(),
        ));
    };
    let Some(&(z_top, _, _)) = points.last() else {
        return Err(WeatherError::PhysicsError(
            "empty pressure level profile".to_owned(),
        ));
    };
    if surface_elevation_m >= z_top {
        return Err(WeatherError::PhysicsError(format!(
            "surface_elevation_m ({surface_elevation_m}) must be below profile top ({z_top})"
        )));
    }

    let start_z = surface_elevation_m.max(z_min);
    let mut zhd_n_m = 0.0_f64;
    let mut zwd_n_m = 0.0_f64;

    for pair in points.windows(2) {
        let (z0, nh0, nw0) = pair[0];
        let (z1, nh1, nw1) = pair[1];
        if z1 <= z0 || z1 <= start_z {
            continue;
        }
        let (seg_z0, seg_nh0, seg_nw0) = if z0 < start_z {
            let frac = (start_z - z0) / (z1 - z0);
            (
                start_z,
                interpolate_layer_exp(nh0, nh1, frac),
                interpolate_layer_exp(nw0, nw1, frac),
            )
        } else {
            (z0, nh0, nw0)
        };
        let dz = z1 - seg_z0;
        zhd_n_m += integrate_layer_exp(seg_nh0, nh1, dz);
        zwd_n_m += integrate_layer_exp(seg_nw0, nw1, dz);
    }

    // 10^-6 (N-units to m/m) * 1000 (m to mm) = 10^-3
    let zhd_mm = zhd_n_m * 1e-3;
    let zwd_mm = zwd_n_m * 1e-3;
    Ok(VerticalDelayProfile {
        zhd_mm,
        zwd_mm,
        ztd_mm: zhd_mm + zwd_mm,
        surface_elevation_m: start_z,
        top_elevation_m: z_top,
        level_count: points.len(),
    })
}

/// Projects differential zenith tropospheric delay onto radar line-of-sight (LOS):
///
/// $$\Delta L_{\text{LOS}}(t_i) = \frac{\text{ZTD}(t_i) - \text{ZTD}(t_{\text{ref}})}{\cos\theta_{\text{inc}}}$$
pub fn project_ztd_diff_to_los_mm(
    ztd_epoch_mm: f64,
    ztd_ref_mm: f64,
    incidence_angle_deg: f64,
) -> Result<f64, WeatherError> {
    if !(ztd_epoch_mm.is_finite() && ztd_ref_mm.is_finite() && incidence_angle_deg.is_finite()) {
        return Err(WeatherError::PhysicsError(
            "LOS projection inputs must be finite".to_owned(),
        ));
    }
    if !(0.0..85.0).contains(&incidence_angle_deg) {
        return Err(WeatherError::PhysicsError(format!(
            "incidence_angle_deg must lie in [0, 85), got {incidence_angle_deg}"
        )));
    }
    let cos_theta = incidence_angle_deg.to_radians().cos();
    Ok((ztd_epoch_mm - ztd_ref_mm) / cos_theta)
}

/// Computes vertical ZTD gradient $d\text{ZTD}/dz$ ($\text{mm/km}$) and flags
/// `STRATIFIED_TROPO_HIGH` when $|d\text{ZTD}/dz| \cdot \Delta H_{\text{AOI}} > 15\text{ mm}$.
pub fn assess_stratified_delay(
    ztd_low_mm: f64,
    elev_low_m: f64,
    ztd_high_mm: f64,
    elev_high_m: f64,
    aoi_relief_m: f64,
) -> Result<StratifiedDelayAssessment, WeatherError> {
    if !(ztd_low_mm.is_finite()
        && elev_low_m.is_finite()
        && ztd_high_mm.is_finite()
        && elev_high_m.is_finite()
        && aoi_relief_m.is_finite())
    {
        return Err(WeatherError::PhysicsError(
            "stratified delay inputs must be finite".to_owned(),
        ));
    }
    if aoi_relief_m < 0.0 {
        return Err(WeatherError::PhysicsError(format!(
            "aoi_relief_m must be non-negative, got {aoi_relief_m}"
        )));
    }
    let dz_km = (elev_high_m - elev_low_m) / 1000.0;
    if dz_km.abs() < 1e-6 {
        return Err(WeatherError::PhysicsError(
            "elevation difference between low and high reference points must be non-zero"
                .to_owned(),
        ));
    }
    let gradient_mm_per_km = (ztd_high_mm - ztd_low_mm) / dz_km;
    let differential_delay_mm = gradient_mm_per_km.abs() * (aoi_relief_m / 1000.0);
    let risk_flag = if differential_delay_mm > STRATIFIED_TROPO_HIGH_THRESHOLD_MM {
        Some(STRATIFIED_TROPO_HIGH_FLAG.to_owned())
    } else {
        None
    };
    Ok(StratifiedDelayAssessment {
        gradient_mm_per_km,
        relief_m: aoi_relief_m,
        differential_delay_mm,
        risk_flag,
    })
}

/// Cross-checks GACOS ZTD against ARCO-ERA5 ZTD across matching SAR epochs.
/// Computes Pearson $r$, RMSE (mm), mean bias (GACOS - ERA5), max absolute difference,
/// and flags outlier epoch indices with $|\text{ZTD}_{\text{GACOS}} - \text{ZTD}_{\text{ERA5}}| > 25\text{ mm}$.
pub fn crosscheck_gacos_vs_era5(
    gacos_ztd_mm: &[f64],
    era5_ztd_mm: &[f64],
) -> Result<GacosEra5CrossCheck, WeatherError> {
    if gacos_ztd_mm.is_empty() || gacos_ztd_mm.len() != era5_ztd_mm.len() {
        return Err(WeatherError::PhysicsError(format!(
            "GACOS ({}) and ERA5 ({}) series must be non-empty and equal length",
            gacos_ztd_mm.len(),
            era5_ztd_mm.len()
        )));
    }
    if gacos_ztd_mm.iter().any(|v| !v.is_finite()) || era5_ztd_mm.iter().any(|v| !v.is_finite()) {
        return Err(WeatherError::PhysicsError(
            "GACOS and ERA5 ZTD series must contain only finite values".to_owned(),
        ));
    }

    let n = gacos_ztd_mm.len();
    let n_f = n as f64;
    let mean_g: f64 = gacos_ztd_mm.iter().sum::<f64>() / n_f;
    let mean_e: f64 = era5_ztd_mm.iter().sum::<f64>() / n_f;

    let mut sum_sq_err = 0.0_f64;
    let mut sum_bias = 0.0_f64;
    let mut max_abs_diff = 0.0_f64;
    let mut cov = 0.0_f64;
    let mut var_g = 0.0_f64;
    let mut var_e = 0.0_f64;
    let mut outlier_epoch_indices = Vec::new();

    for (idx, (&g, &e)) in gacos_ztd_mm.iter().zip(era5_ztd_mm.iter()).enumerate() {
        let diff = g - e;
        let abs_diff = diff.abs();
        sum_bias += diff;
        sum_sq_err += diff * diff;
        if abs_diff > max_abs_diff {
            max_abs_diff = abs_diff;
        }
        if abs_diff > GACOS_ERA5_OUTLIER_THRESHOLD_MM {
            outlier_epoch_indices.push(idx);
        }
        let dg = g - mean_g;
        let de = e - mean_e;
        cov += dg * de;
        var_g += dg * dg;
        var_e += de * de;
    }

    let rmse_mm = (sum_sq_err / n_f).sqrt();
    let mean_bias_mm = sum_bias / n_f;
    let pearson_r = if n >= 2 && var_g > 1e-18 && var_e > 1e-18 {
        Some((cov / (var_g.sqrt() * var_e.sqrt())).clamp(-1.0, 1.0))
    } else {
        None
    };

    Ok(GacosEra5CrossCheck {
        sample_count: n,
        pearson_r,
        rmse_mm,
        mean_bias_mm,
        max_abs_diff_mm: max_abs_diff,
        outlier_epoch_indices,
        outlier_threshold_mm: GACOS_ERA5_OUTLIER_THRESHOLD_MM,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::weather::ERA5_PRESSURE_LEVELS_HPA;

    #[test]
    fn saastamoinen_zhd_matches_standard_atmosphere_reference() {
        // Standard sea-level atmosphere: Ps = 1013.25 hPa, lat = 45 deg, H = 0 m
        // cos(90 deg) = 0 => denom = 1.0 => ZHD = 0.0022768 * 1013.25 * 1000 = 2306.9676 mm
        let zhd_45 = saastamoinen_zhd_mm(1013.25, 45.0, 0.0).unwrap();
        assert!((zhd_45 - 2306.9676).abs() < 0.01, "got {zhd_45}");

        // Equator (lat = 0, cos(0) = 1 => smaller gravity => slightly larger ZHD)
        let zhd_eq = saastamoinen_zhd_mm(1013.25, 0.0, 0.0).unwrap();
        assert!((zhd_eq - 2313.120).abs() < 0.05, "got {zhd_eq}");
        assert!(zhd_eq > zhd_45);

        // High altitude (H = 2000 m, Ps = 795.0 hPa, lat = 35 deg)
        let zhd_high = saastamoinen_zhd_mm(795.0, 35.0, 2000.0).unwrap();
        assert!((zhd_high - 1812.69).abs() < 0.2, "got {zhd_high}");
    }

    #[test]
    fn fast_zwd_from_tcwv_produces_realistic_wet_delay_factor() {
        // At 288.15 K (15 C), conversion factor is ~6.34 mm ZWD per kg/m^2 TCWV
        let zwd = fast_zwd_from_tcwv_mm(25.0, 288.15).unwrap();
        let factor = zwd / 25.0;
        assert!(
            (6.2..=6.5).contains(&factor),
            "expected 6.2..=6.5 mm/(kg/m^2), got {factor}"
        );
        assert!((zwd - 158.515).abs() < 0.2, "got {zwd}");
    }

    #[test]
    fn vertical_37_level_integration_matches_analytic_exponential_sounding_within_half_mm() {
        // Construct a synthetic isothermal-hydrostatic + exponential-moisture 37-level ERA5 sounding:
        // T(z) = T0 = 270.0 K (constant), H_p = R_d * T0 / g0 = 287.058 * 270 / 9.80665 = 7903.376 m
        // p(z) = p0 * exp(-z / H_p), with p0 = 1000.0 hPa => z(p) = -H_p * ln(p / p0)
        // Analytic ZHD from z=0 (1000 hPa) to z_top (1 hPa):
        //   ZHD_exact = 1e-3 * k1 * (p0 / T0) * H_p * (1 - p_top / p0)
        // Vapor pressure e(z) = e0 * exp(-z / H_w), e0 = 15.0 hPa, H_w = 2200.0 m
        // Analytic ZWD from z=0 to z_top:
        //   ZWD_exact = 1e-3 * (k2'/T0 + k3/T0^2) * e0 * H_w * (1 - exp(-z_top / H_w))
        let t0 = 270.0_f64;
        let p0 = 1000.0_f64;
        let rd = 287.058_f64;
        let h_p = rd * t0 / G0_M_S2;
        let e0 = 15.0_f64;
        let h_w = 2200.0_f64;

        let mut levels = Vec::with_capacity(ERA5_PRESSURE_LEVELS_HPA.len());
        for &p_u16 in ERA5_PRESSURE_LEVELS_HPA {
            let p = f64::from(p_u16);
            let z = -h_p * (p / p0).ln();
            let e = (e0 * (-z / h_w).exp()).min(0.5 * p);
            // Invert e = q * p / (eps + (1 - eps) * q) => q = eps * e / (p - (1 - eps) * e)
            let q = (EPSILON_MOLAR_RATIO * e) / (p - (1.0 - EPSILON_MOLAR_RATIO) * e);
            levels.push(PressureLevelSample {
                pressure_hpa: p,
                geopotential_m2_s2: z * G0_M_S2,
                temperature_k: t0,
                specific_humidity_kg_kg: q,
            });
        }

        let z_top = -h_p * (1.0_f64 / p0).ln();
        let zhd_exact_mm = 1e-3 * K1_K_PER_HPA * (p0 / t0) * h_p * (1.0 - 1.0 / p0);
        let zwd_exact_mm = 1e-3
            * (K2_PRIME_K_PER_HPA / t0 + K3_K2_PER_HPA / (t0 * t0))
            * e0
            * h_w
            * (1.0 - (-z_top / h_w).exp());

        // Also pass reversed order to verify sorting robustness
        let mut reversed = levels.clone();
        reversed.reverse();
        let profile = integrate_vertical_refractivity(&reversed, 0.0).unwrap();
        assert_eq!(profile.level_count, 37);

        let zhd_err = (profile.zhd_mm - zhd_exact_mm).abs();
        let zwd_err = (profile.zwd_mm - zwd_exact_mm).abs();
        assert!(
            zhd_err < 0.5,
            "37-level ZHD error {zhd_err:.4} mm exceeded 0.5 mm (got {}, exact {})",
            profile.zhd_mm,
            zhd_exact_mm
        );
        assert!(
            zwd_err < 0.5,
            "37-level ZWD error {zwd_err:.4} mm exceeded 0.5 mm (got {}, exact {})",
            profile.zwd_mm,
            zwd_exact_mm
        );

        // Verify mid-level surface elevation interpolation (e.g., 500 m) reduces ZTD monotonically
        let elevated = integrate_vertical_refractivity(&levels, 500.0).unwrap();
        assert!(elevated.zhd_mm < profile.zhd_mm);
        assert!(elevated.zwd_mm < profile.zwd_mm);
    }

    #[test]
    fn los_projection_stratified_risk_and_gacos_crosscheck_work() {
        // 30 mm ZTD difference at 37 deg incidence angle => 30 / cos(37 deg) = 37.564 mm
        let los = project_ztd_diff_to_los_mm(2430.0, 2400.0, 37.0).unwrap();
        assert!((los - (30.0 / 37.0_f64.to_radians().cos())).abs() < 1e-6);

        // Stratified gradient: -250 mm over 1 km across 0.2 km relief => 50 mm > 15 mm => flagged
        let high = assess_stratified_delay(2400.0, 100.0, 2150.0, 1100.0, 200.0).unwrap();
        assert!((high.gradient_mm_per_km - (-250.0)).abs() < 1e-6);
        assert_eq!(high.risk_flag.as_deref(), Some(STRATIFIED_TROPO_HIGH_FLAG));

        // Flat terrain (20 m relief) => 5 mm <= 15 mm => no flag
        let low = assess_stratified_delay(2400.0, 100.0, 2150.0, 1100.0, 20.0).unwrap();
        assert!(low.risk_flag.is_none());

        // GACOS vs ERA5 cross-check with one 35 mm outlier at index 2
        let gacos = [2350.0, 2380.0, 2450.0, 2360.0];
        let era5 = [2348.0, 2383.0, 2415.0, 2358.0];
        let check = crosscheck_gacos_vs_era5(&gacos, &era5).unwrap();
        assert_eq!(check.sample_count, 4);
        assert_eq!(check.outlier_epoch_indices, vec![2]);
        assert!((check.max_abs_diff_mm - 35.0).abs() < 1e-6);
        assert!(check.pearson_r.unwrap() > 0.90);
    }
}
