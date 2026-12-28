use std::f32::consts::PI as PI_F32;
use std::f64::consts::{FRAC_PI_4, PI};
use std::path::Path;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::atomic_io::write_synced_file;
use crate::dem::{DemSubgrid, GeoTiffDem};
use crate::error::BurstL2Error;
use crate::geometry::{ecef_to_llh, ground_ecef_to_radar, llh_to_ecef};
use crate::orbit::OrbitInterpolator;
use crate::preview::{encode_rgba_png, oslo_rgb, twilight_shifted_rgb};
use crate::tiff_out::{write_wgs84_float32_geotiff, write_wgs84_u8_geotiff};
use crate::xml_meta::BurstPhysicsMeta;

/// Default 1 arc-second WGS84 grid spacing (~30.8 m at equator, aligned with SRTM/Copernicus DEM).
pub const DEFAULT_GEOCODE_RESOLUTION_DEG: f64 = 0.000_277_777_777_777_777_8;

/// Default multi-subswath (`IW1+IW2+IW3`) WGS84 grid spacing (~40 m at equator,
/// matching HyP3 `INT40` so a 250x180 km full frame stays ~28M px within `MAX_GEOCODE_PIXELS`).
pub const DEFAULT_MULTI_SUBSWATH_GEOCODE_RESOLUTION_DEG: f64 = 0.000_36;

/// Hard memory safety limit on WGS84 output grid cell count.
pub const MAX_GEOCODE_PIXELS: usize = 64_000_000;

/// Maximum edge length in pixels for transparent EPSG:3857 MapLibre PNG overlays.
const MAX_MAP_OVERLAY_EDGE: usize = 2048;

/// Unified North-up EPSG:4326 grid shared across all pairs in an SBAS stack
/// so MintPy's `analyze_pair_stack_geometry` reports `needs_clip_align == False`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TargetGrid {
    pub west_deg: f64,
    pub north_deg: f64,
    pub width: usize,
    pub height: usize,
    pub resolution_deg: f64,
}

impl TargetGrid {
    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if !self.west_deg.is_finite()
            || !self.north_deg.is_finite()
            || !self.resolution_deg.is_finite()
            || self.resolution_deg < 5e-5
            || self.resolution_deg > 0.05
        {
            return Err(BurstL2Error::InvalidRequest(format!(
                "TargetGrid origin/resolution must be finite and resolution in [5e-5, 0.05], got res={}",
                self.resolution_deg
            )));
        }
        if self.width == 0 || self.height == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "TargetGrid dimensions must be non-zero".to_string(),
            ));
        }
        let east = self.east_deg();
        let south = self.south_deg();
        if east > 180.5 || self.west_deg < -180.5 || south < -85.5 || self.north_deg > 85.5 {
            return Err(BurstL2Error::InvalidRequest(format!(
                "TargetGrid bounds [{}, {}, {}, {}] exceed valid WGS84 range",
                self.west_deg, south, east, self.north_deg
            )));
        }
        let total = self.width.checked_mul(self.height).ok_or_else(|| {
            BurstL2Error::ArithmeticOverflow("TargetGrid pixel count".to_string())
        })?;
        if total > MAX_GEOCODE_PIXELS {
            return Err(BurstL2Error::InvalidRequest(format!(
                "TargetGrid {}x{} ({total} px) exceeds safety limit {MAX_GEOCODE_PIXELS}",
                self.width, self.height
            )));
        }
        Ok(())
    }

    pub fn east_deg(&self) -> f64 {
        self.west_deg + (self.width as f64) * self.resolution_deg
    }

    pub fn south_deg(&self) -> f64 {
        self.north_deg - (self.height as f64) * self.resolution_deg
    }

    /// Computes the snapped intersection `TargetGrid` from a non-empty list of
    /// `[west, south, east, north]` WGS84 bboxes.
    pub fn from_intersection_bboxes(
        bboxes_wsen: &[[f64; 4]],
        resolution_deg: f64,
    ) -> Result<Self, BurstL2Error> {
        if bboxes_wsen.is_empty() {
            return Err(BurstL2Error::InvalidRequest(
                "cannot compute TargetGrid intersection from empty bbox list".to_string(),
            ));
        }
        if !resolution_deg.is_finite() || !(5e-5..=0.05).contains(&resolution_deg) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "resolution_deg must be finite in [5e-5, 0.05], got {resolution_deg}"
            )));
        }
        let mut west = f64::NEG_INFINITY;
        let mut south = f64::NEG_INFINITY;
        let mut east = f64::INFINITY;
        let mut north = f64::INFINITY;
        for b in bboxes_wsen {
            if !b.iter().all(|v| v.is_finite()) {
                return Err(BurstL2Error::InvalidRequest(
                    "non-finite WGS84 bbox encountered while building TargetGrid".to_string(),
                ));
            }
            west = west.max(b[0]);
            south = south.max(b[1]);
            east = east.min(b[2]);
            north = north.min(b[3]);
        }
        south = south.max(-85.0);
        north = north.min(85.0);
        if !(west < east && south < north) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "epochs have no common WGS84 overlap (intersection: [{west:.5}, {south:.5}, {east:.5}, {north:.5}])"
            )));
        }
        let width = ((east - west) / resolution_deg + 1e-9).floor() as usize;
        let height = ((north - south) / resolution_deg + 1e-9).floor() as usize;
        if width == 0 || height == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "intersection WGS84 area is smaller than one pixel".to_string(),
            ));
        }
        let grid = Self {
            west_deg: west,
            north_deg: north,
            width,
            height,
            resolution_deg,
        };
        grid.validate()?;
        Ok(grid)
    }

    /// Computes the union `TargetGrid` from a non-empty list of `[west, south, east, north]`
    /// WGS84 bboxes (e.g. across `IW1`, `IW2`, `IW3` subswaths), padded by 2 pixels per edge
    /// and fail-closed validated against `MAX_GEOCODE_PIXELS`.
    pub fn from_union_bboxes(
        bboxes_wsen: &[[f64; 4]],
        resolution_deg: f64,
    ) -> Result<Self, BurstL2Error> {
        if bboxes_wsen.is_empty() {
            return Err(BurstL2Error::InvalidRequest(
                "cannot compute TargetGrid union from empty bbox list".to_string(),
            ));
        }
        if !resolution_deg.is_finite() || !(5e-5..=0.05).contains(&resolution_deg) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "resolution_deg must be finite in [5e-5, 0.05], got {resolution_deg}"
            )));
        }
        let mut west = f64::INFINITY;
        let mut south = f64::INFINITY;
        let mut east = f64::NEG_INFINITY;
        let mut north = f64::NEG_INFINITY;
        for b in bboxes_wsen {
            if !b.iter().all(|v| v.is_finite()) {
                return Err(BurstL2Error::InvalidRequest(
                    "non-finite WGS84 bbox encountered while building union TargetGrid".to_string(),
                ));
            }
            if !(b[0] < b[2] && b[1] < b[3]) {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "degenerate WGS84 bbox [{}, {}, {}, {}] in union TargetGrid",
                    b[0], b[1], b[2], b[3]
                )));
            }
            west = west.min(b[0]);
            south = south.min(b[1]);
            east = east.max(b[2]);
            north = north.max(b[3]);
        }
        let pad = 2.0 * resolution_deg;
        west = (west - pad).max(-180.0);
        east = (east + pad).min(180.0);
        south = (south - pad).max(-85.0);
        north = (north + pad).min(85.0);
        if !(west.is_finite()
            && south.is_finite()
            && east.is_finite()
            && north.is_finite()
            && west < east
            && south < north)
        {
            return Err(BurstL2Error::InvalidRequest(
                "invalid union WGS84 bounds for TargetGrid".to_string(),
            ));
        }
        let width_f = ((east - west) / resolution_deg).ceil();
        let height_f = ((north - south) / resolution_deg).ceil();
        if !width_f.is_finite()
            || !height_f.is_finite()
            || width_f <= 0.0
            || height_f <= 0.0
            || width_f > (usize::MAX as f64)
            || height_f > (usize::MAX as f64)
        {
            return Err(BurstL2Error::ArithmeticOverflow(
                "union TargetGrid dimensions".to_string(),
            ));
        }
        let width = width_f as usize;
        let height = height_f as usize;
        let grid = Self {
            west_deg: west,
            north_deg: north,
            width,
            height,
            resolution_deg,
        };
        grid.validate()?;
        Ok(grid)
    }
}

/// Configuration for pure-Rust backward WGS84 geocoding.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeocodeConfig {
    pub enabled: bool,
    pub resolution_deg: f64,
    #[serde(default)]
    pub export_mintpy_geometry: bool,
    #[serde(default)]
    pub target_grid: Option<TargetGrid>,
}

impl Default for GeocodeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            resolution_deg: DEFAULT_GEOCODE_RESOLUTION_DEG,
            export_mintpy_geometry: false,
            target_grid: None,
        }
    }
}

impl GeocodeConfig {
    pub fn validate(&self) -> Result<(), BurstL2Error> {
        if !self.enabled {
            return Ok(());
        }
        if !self.resolution_deg.is_finite()
            || self.resolution_deg < 5e-5
            || self.resolution_deg > 0.05
        {
            return Err(BurstL2Error::InvalidRequest(format!(
                "geocode resolution_deg must be finite in [5e-5, 0.05], got {}",
                self.resolution_deg
            )));
        }
        if let Some(ref grid) = self.target_grid {
            grid.validate()?;
        }
        Ok(())
    }

    /// Computes padded WGS84 bounds and validates grid dimensions against `MAX_GEOCODE_PIXELS`.
    pub(crate) fn validate_grid_bounds(
        &self,
        bbox_wsen: [f64; 4],
    ) -> Result<([f64; 4], usize, usize), BurstL2Error> {
        self.validate()?;
        let dx = self.resolution_deg;
        let dy = self.resolution_deg;
        let pad_lon = 2.0 * dx;
        let pad_lat = 2.0 * dy;
        let west = bbox_wsen[0] - pad_lon;
        let south = (bbox_wsen[1] - pad_lat).max(-85.0);
        let east = bbox_wsen[2] + pad_lon;
        let north = (bbox_wsen[3] + pad_lat).min(85.0);

        if !(west.is_finite()
            && south.is_finite()
            && east.is_finite()
            && north.is_finite()
            && west < east
            && south < north)
        {
            return Err(BurstL2Error::InvalidRequest(
                "invalid WGS84 burst bounds for geocoding".to_string(),
            ));
        }

        let geo_w = ((east - west) / dx).ceil() as usize;
        let geo_h = ((north - south) / dy).ceil() as usize;
        if geo_w == 0 || geo_h == 0 {
            return Err(BurstL2Error::InvalidRequest(
                "geocoded grid dimensions must be non-zero".to_string(),
            ));
        }
        let total_geo = geo_w
            .checked_mul(geo_h)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("geocoded grid size".to_string()))?;
        if total_geo > MAX_GEOCODE_PIXELS {
            return Err(BurstL2Error::InvalidRequest(format!(
                "geocoded grid {geo_w}x{geo_h} ({total_geo} px) exceeds safety limit {MAX_GEOCODE_PIXELS}"
            )));
        }
        Ok(([west, south, east, north], geo_w, geo_h))
    }
}

/// Quantitative report produced by the backward WGS84 geocoding stage.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeocodeQcReport {
    pub crs_epsg: u32,
    pub width: usize,
    pub height: usize,
    pub resolution_deg: f64,
    /// `[west, south, east, north]` in WGS84 degrees.
    pub wgs84_bbox: [f64; 4],
    pub valid_pixel_ratio: f64,
    pub dem_fallback_ratio: f64,
}

/// Geocoded North-up EPSG:4326 raster layers aligned to a shared WGS84 grid.
pub struct GeocodedProduct {
    pub width: usize,
    pub height: usize,
    pub west_deg: f64,
    pub south_deg: f64,
    pub east_deg: f64,
    pub north_deg: f64,
    pub resolution_deg: f64,
    pub los_displacement_mm: Vec<f32>,
    pub unwrapped_phase: Vec<f32>,
    pub wrapped_phase: Vec<f32>,
    pub coherence: Vec<f32>,
    /// Populated when `GeocodeConfig::export_mintpy_geometry` is enabled.
    /// `0` = invalid, `1` = primary component, `2..=255` = secondary components.
    pub conn_comp: Option<Vec<u8>>,
    /// WGS84 ellipsoidal height (m) at each valid geocoded pixel.
    pub dem_hae_m: Option<Vec<f32>>,
    /// Ground-to-satellite elevation angle from local horizontal (radians, `pi/2 - inc`).
    pub lv_theta_rad: Option<Vec<f32>>,
    /// Ground-to-satellite azimuth angle CCW from local East (radians).
    pub lv_phi_rad: Option<Vec<f32>>,
    pub valid_pixel_ratio: f64,
    pub dem_fallback_ratio: f64,
}

/// Compact subswath geocoded output cropped strictly to its local bounding-box window
/// `(row_offset, col_offset, local_height, local_width)` on a shared full-frame `TargetGrid`.
pub struct CroppedGeocodedProduct {
    pub grid: TargetGrid,
    pub row_offset: usize,
    pub col_offset: usize,
    pub local_height: usize,
    pub local_width: usize,
    pub unwrapped_phase: Vec<f32>,
    pub wrapped_phase: Vec<f32>,
    pub coherence: Vec<f32>,
    pub conn_comp: Option<Vec<u8>>,
    pub dem_hae_m: Option<Vec<f32>>,
    pub lv_theta_rad: Option<Vec<f32>>,
    pub lv_phi_rad: Option<Vec<f32>>,
    pub valid_pixel_count: usize,
    pub inside_pixel_count: u64,
    pub dem_fallback_count: u64,
}

impl GeocodedProduct {
    pub fn qc_report(&self) -> GeocodeQcReport {
        GeocodeQcReport {
            crs_epsg: 4326,
            width: self.width,
            height: self.height,
            resolution_deg: self.resolution_deg,
            wgs84_bbox: [self.west_deg, self.south_deg, self.east_deg, self.north_deg],
            valid_pixel_ratio: self.valid_pixel_ratio,
            dem_fallback_ratio: self.dem_fallback_ratio,
        }
    }
}

/// Input multilook radar-grid arrays for backward WGS84 geocoding.
pub struct RadarLayers<'a> {
    pub width: usize,
    pub height: usize,
    pub multilook_range: usize,
    pub multilook_azimuth: usize,
    pub los_displacement_mm: &'a [f32],
    pub unwrapped_phase: &'a [f32],
    pub wrapped_phase: &'a [f32],
    pub coherence: &'a [f32],
}

/// Computes ground-to-satellite look vector angles in the local ENU frame:
/// - `lv_theta_rad`: elevation angle measured from local horizontal (`pi/2 - incidence`, radians).
/// - `lv_phi_rad`: azimuth angle measured CCW from local East (`atan2(u_N, u_E)`, radians).
///
/// Matches the exact HyP3/GAMMA convention consumed by MintPy's `stackDict.py` (`UNIT=radian`).
pub fn compute_los_enu_angles(
    ground_ecef: [f64; 3],
    sat_ecef: [f64; 3],
    lat_deg: f64,
    lon_deg: f64,
) -> (f32, f32) {
    let dx = sat_ecef[0] - ground_ecef[0];
    let dy = sat_ecef[1] - ground_ecef[1];
    let dz = sat_ecef[2] - ground_ecef[2];
    let norm = (dx * dx + dy * dy + dz * dz).sqrt();
    if !norm.is_finite() || norm <= 1e-6 {
        return (f32::NAN, f32::NAN);
    }
    let ux = dx / norm;
    let uy = dy / norm;
    let uz = dz / norm;

    let (sin_lat, cos_lat) = lat_deg.to_radians().sin_cos();
    let (sin_lon, cos_lon) = lon_deg.to_radians().sin_cos();

    let u_e = -sin_lon * ux + cos_lon * uy;
    let u_n = -sin_lat * cos_lon * ux - sin_lat * sin_lon * uy + cos_lat * uz;
    let u_u = cos_lat * cos_lon * ux + cos_lat * sin_lon * uy + sin_lat * uz;

    let lv_theta = u_u.clamp(-1.0, 1.0).asin() as f32;
    let lv_phi = u_n.atan2(u_e) as f32;
    (lv_theta, lv_phi)
}

/// Computes spacecraft ground-track heading in degrees clockwise from North (`[-180, 180]`).
pub fn compute_spacecraft_heading_deg(sat_ecef: [f64; 3], sat_vel_ecef: [f64; 3]) -> f64 {
    let (lat_deg, lon_deg, _) = ecef_to_llh(sat_ecef);
    let (sin_lat, cos_lat) = lat_deg.to_radians().sin_cos();
    let (sin_lon, cos_lon) = lon_deg.to_radians().sin_cos();
    let v_e = -sin_lon * sat_vel_ecef[0] + cos_lon * sat_vel_ecef[1];
    let v_n = -sin_lat * cos_lon * sat_vel_ecef[0] - sin_lat * sin_lon * sat_vel_ecef[1]
        + cos_lat * sat_vel_ecef[2];
    v_e.atan2(v_n).to_degrees()
}

/// Performs row-parallel warm-started pure-Rust backward WGS84 geocoding (`PixelIsArea`).
pub fn geocode_to_wgs84(
    meta: &BurstPhysicsMeta,
    orbit: &OrbitInterpolator,
    dem: Option<&GeoTiffDem>,
    layers: &RadarLayers<'_>,
    cfg: &GeocodeConfig,
) -> Result<GeocodedProduct, BurstL2Error> {
    geocode_to_wgs84_with_geometry(meta, orbit, dem, None, layers, None, cfg)
}

/// Backward WGS84 geocoding with optional pre-loaded `DemSubgrid` reuse across an SBAS
/// stack and optional MintPy `prep_hyp3` geometry layer generation (`dem`, `lv_theta`,
/// `lv_phi`, and nearest-neighbor UInt8 `conn_comp`).
pub fn geocode_to_wgs84_with_geometry(
    meta: &BurstPhysicsMeta,
    orbit: &OrbitInterpolator,
    dem: Option<&GeoTiffDem>,
    shared_subgrid: Option<&DemSubgrid>,
    layers: &RadarLayers<'_>,
    conn_comp_radar: Option<&[u32]>,
    cfg: &GeocodeConfig,
) -> Result<GeocodedProduct, BurstL2Error> {
    cfg.validate()?;
    let expected = layers
        .width
        .checked_mul(layers.height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("radar layer size".to_string()))?;
    if layers.los_displacement_mm.len() != expected
        || layers.unwrapped_phase.len() != expected
        || layers.wrapped_phase.len() != expected
        || layers.coherence.len() != expected
    {
        return Err(BurstL2Error::InvalidRequest(
            "radar layers must all match width * height".to_string(),
        ));
    }
    if let Some(cc) = conn_comp_radar {
        if cc.len() != expected {
            return Err(BurstL2Error::InvalidRequest(
                "conn_comp_radar must match width * height".to_string(),
            ));
        }
    }

    let (bbox_wsen, h_range) = meta
        .geogrid
        .burst_bounds(meta.lines_per_burst, meta.samples_per_burst);
    let (west, north, geo_w, geo_h, dx, dy) = if let Some(ref tg) = cfg.target_grid {
        tg.validate()?;
        (
            tg.west_deg,
            tg.north_deg,
            tg.width,
            tg.height,
            tg.resolution_deg,
            tg.resolution_deg,
        )
    } else {
        let ([w, _s, _e, n], gw, gh) = cfg.validate_grid_bounds(bbox_wsen)?;
        (w, n, gw, gh, cfg.resolution_deg, cfg.resolution_deg)
    };
    let total_geo = geo_w
        .checked_mul(geo_h)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("geocoded grid size".to_string()))?;

    let owned_subgrid = if shared_subgrid.is_some() {
        None
    } else {
        match dem {
            Some(d) => d.extract_subgrid(bbox_wsen, 0.05)?,
            None => None,
        }
    };
    let active_subgrid = shared_subgrid.or(owned_subgrid.as_ref());

    let exact_east = west + (geo_w as f64) * dx;
    let exact_south = north - (geo_h as f64) * dy;
    let mean_height_m = 0.5 * (h_range[0] + h_range[1]);
    let eta_mid = meta.burst_mid_time_offset_s();
    let max_line = meta.lines_per_burst.saturating_sub(1) as f64;
    let max_sample = meta.samples_per_burst.saturating_sub(1) as f64;
    let ml_az = layers.multilook_azimuth as f64;
    let ml_rg = layers.multilook_range as f64;
    let export_geom = cfg.export_mintpy_geometry;

    // When projecting a single subswath onto a wider shared union TargetGrid, skip
    // rows/cols guaranteed to lie outside the subswath footprint + topographic margin.
    let (row_min, row_max, col_min, col_max) = if cfg.target_grid.is_some() {
        let margin_deg = if dem.is_some() {
            0.08_f64.max(8.0 * dx)
        } else {
            0.03_f64.max(8.0 * dx)
        };
        let sub_w = bbox_wsen[0] - margin_deg;
        let sub_s = bbox_wsen[1] - margin_deg;
        let sub_e = bbox_wsen[2] + margin_deg;
        let sub_n = bbox_wsen[3] + margin_deg;
        let r0 = ((north - sub_n) / dy).floor().max(0.0) as usize;
        let r1 = (((north - sub_s) / dy).ceil().max(0.0) as usize).min(geo_h);
        let c0 = ((sub_w - west) / dx).floor().max(0.0) as usize;
        let c1 = (((sub_e - west) / dx).ceil().max(0.0) as usize).min(geo_w);
        (
            r0.min(geo_h),
            r1.max(r0.min(geo_h)),
            c0.min(geo_w),
            c1.max(c0.min(geo_w)),
        )
    } else {
        (0, geo_h, 0, geo_w)
    };

    struct GeoRowOut {
        los: Vec<f32>,
        unw: Vec<f32>,
        wrap: Vec<f32>,
        coh: Vec<f32>,
        cc: Vec<u8>,
        dem_h: Vec<f32>,
        lv_theta: Vec<f32>,
        lv_phi: Vec<f32>,
        valid: u64,
        fallback: u64,
        inside: u64,
    }

    let rows: Vec<GeoRowOut> = (0..geo_h)
        .into_par_iter()
        .map(|row| {
            let lat = north - ((row as f64) + 0.5) * dy;
            let mut los = vec![f32::NAN; geo_w];
            let mut unw = vec![f32::NAN; geo_w];
            let mut wrap = vec![f32::NAN; geo_w];
            let mut coh = vec![f32::NAN; geo_w];
            let mut cc = if export_geom {
                vec![0u8; geo_w]
            } else {
                Vec::new()
            };
            let mut dem_h = if export_geom {
                vec![f32::NAN; geo_w]
            } else {
                Vec::new()
            };
            let mut lv_theta = if export_geom {
                vec![f32::NAN; geo_w]
            } else {
                Vec::new()
            };
            let mut lv_phi = if export_geom {
                vec![f32::NAN; geo_w]
            } else {
                Vec::new()
            };
            let mut valid = 0u64;
            let mut fallback = 0u64;
            let mut inside = 0u64;
            let mut eta_hint = eta_mid;

            if row < row_min || row >= row_max || col_min >= col_max {
                return GeoRowOut {
                    los,
                    unw,
                    wrap,
                    coh,
                    cc,
                    dem_h,
                    lv_theta,
                    lv_phi,
                    valid,
                    fallback,
                    inside,
                };
            }

            for col in col_min..col_max {
                let lon = west + ((col as f64) + 0.5) * dx;
                let (h_m, used_fallback) = if let Some(sg) = active_subgrid {
                    match sg.sample_bilinear(lat, lon) {
                        Some(h) if h.is_finite() => (h, false),
                        _ => (mean_height_m, true),
                    }
                } else if let Some(d) = dem {
                    match d.sample_bilinear(lat, lon) {
                        Ok(Some(h)) if h.is_finite() => (h, false),
                        _ => (mean_height_m, true),
                    }
                } else {
                    (mean_height_m, true)
                };
                let x_ecef = llh_to_ecef(lat, lon, h_m);
                let Ok((line_full, sample_full, _r_m)) =
                    ground_ecef_to_radar(meta, orbit, x_ecef, eta_hint)
                else {
                    continue;
                };
                // Update warm-start hint along row.
                let eta_sol = meta.azimuth_time_at_line(line_full);
                eta_hint = eta_sol;

                if line_full < 0.0
                    || line_full > max_line
                    || sample_full < 0.0
                    || sample_full > max_sample
                {
                    continue;
                }
                let li = line_full.round() as usize;
                let fv = meta.first_valid_sample[li];
                let lv = meta.last_valid_sample[li];
                if fv < 0 || lv < fv || sample_full < (fv as f64) || sample_full > (lv as f64) {
                    continue;
                }

                inside += 1;
                if used_fallback {
                    fallback += 1;
                }

                // Match multilook block centers `(ol + 0.5) * ml - 0.5`.
                let l_ml = (line_full + 0.5) / ml_az - 0.5;
                let s_ml = (sample_full + 0.5) / ml_rg - 0.5;

                let w_val = sample_phase_unit_bilinear(
                    layers.wrapped_phase,
                    layers.width,
                    layers.height,
                    l_ml,
                    s_ml,
                );
                let c_val = sample_scalar_bilinear(
                    layers.coherence,
                    layers.width,
                    layers.height,
                    l_ml,
                    s_ml,
                );
                let u_val = sample_scalar_bilinear(
                    layers.unwrapped_phase,
                    layers.width,
                    layers.height,
                    l_ml,
                    s_ml,
                );
                let l_val = sample_scalar_bilinear(
                    layers.los_displacement_mm,
                    layers.width,
                    layers.height,
                    l_ml,
                    s_ml,
                );

                wrap[col] = w_val;
                coh[col] = c_val;
                unw[col] = u_val;
                los[col] = l_val;
                if export_geom {
                    dem_h[col] = h_m as f32;
                    if let Ok(sat) = orbit.evaluate_offset(meta.burst_start_time, eta_sol) {
                        let (th, ph) = compute_los_enu_angles(x_ecef, sat.pos, lat, lon);
                        lv_theta[col] = th;
                        lv_phi[col] = ph;
                    }
                    if let Some(cc_grid) = conn_comp_radar {
                        cc[col] =
                            sample_label_nearest(cc_grid, layers.width, layers.height, l_ml, s_ml);
                    }
                }
                if w_val.is_finite() || c_val.is_finite() || l_val.is_finite() {
                    valid += 1;
                }
            }

            GeoRowOut {
                los,
                unw,
                wrap,
                coh,
                cc,
                dem_h,
                lv_theta,
                lv_phi,
                valid,
                fallback,
                inside,
            }
        })
        .collect();

    let mut los_displacement_mm = Vec::with_capacity(total_geo);
    let mut unwrapped_phase = Vec::with_capacity(total_geo);
    let mut wrapped_phase = Vec::with_capacity(total_geo);
    let mut coherence = Vec::with_capacity(total_geo);
    let mut conn_comp = export_geom.then(|| Vec::with_capacity(total_geo));
    let mut dem_hae_m = export_geom.then(|| Vec::with_capacity(total_geo));
    let mut lv_theta_rad = export_geom.then(|| Vec::with_capacity(total_geo));
    let mut lv_phi_rad = export_geom.then(|| Vec::with_capacity(total_geo));
    let mut valid_total = 0u64;
    let mut fallback_total = 0u64;
    let mut inside_total = 0u64;

    for r in rows {
        los_displacement_mm.extend(r.los);
        unwrapped_phase.extend(r.unw);
        wrapped_phase.extend(r.wrap);
        coherence.extend(r.coh);
        if let Some(ref mut v) = conn_comp {
            v.extend(r.cc);
        }
        if let Some(ref mut v) = dem_hae_m {
            v.extend(r.dem_h);
        }
        if let Some(ref mut v) = lv_theta_rad {
            v.extend(r.lv_theta);
        }
        if let Some(ref mut v) = lv_phi_rad {
            v.extend(r.lv_phi);
        }
        valid_total += r.valid;
        fallback_total += r.fallback;
        inside_total += r.inside;
    }

    let valid_pixel_ratio = if inside_total > 0 {
        valid_total as f64 / (inside_total as f64)
    } else {
        0.0
    };
    let dem_fallback_ratio = if inside_total > 0 {
        fallback_total as f64 / (inside_total as f64)
    } else {
        0.0
    };

    if let Some(ref mut dh) = dem_hae_m {
        let fill_grid = TargetGrid {
            west_deg: west,
            north_deg: north,
            width: geo_w,
            height: geo_h,
            resolution_deg: dx,
        };
        let _ = fill_dem_hae_holes_from_dem(
            dh,
            &unwrapped_phase,
            &coherence,
            fill_grid,
            dem,
            active_subgrid,
        );
    }

    Ok(GeocodedProduct {
        width: geo_w,
        height: geo_h,
        west_deg: west,
        south_deg: exact_south,
        east_deg: exact_east,
        north_deg: north,
        resolution_deg: dx,
        los_displacement_mm,
        unwrapped_phase,
        wrapped_phase,
        coherence,
        conn_comp,
        dem_hae_m,
        lv_theta_rad,
        lv_phi_rad,
        valid_pixel_ratio,
        dem_fallback_ratio,
    })
}

/// Backward WGS84 geocoding cropped strictly to the burst/subswath footprint window inside
/// a shared full-frame `TargetGrid` (avoids allocating full-width NaN padding across subswaths
/// and omits `los_displacement_mm`, which is recomputed after final merged re-referencing).
#[allow(clippy::too_many_arguments)]
pub fn geocode_to_wgs84_cropped(
    meta: &BurstPhysicsMeta,
    orbit: &OrbitInterpolator,
    dem: Option<&GeoTiffDem>,
    shared_subgrid: Option<&DemSubgrid>,
    layers: &RadarLayers<'_>,
    conn_comp_radar: Option<&[u32]>,
    target_grid: &TargetGrid,
    export_mintpy_geometry: bool,
) -> Result<CroppedGeocodedProduct, BurstL2Error> {
    geocode_to_wgs84_cropped_congruent(
        meta,
        orbit,
        dem,
        shared_subgrid,
        layers,
        conn_comp_radar,
        target_grid,
        export_mintpy_geometry,
        None,
    )
}

/// Cropped backward WGS84 geocoding that preserves exact `mod 2*pi` congruence between
/// `unwrapped_phase` and `wrapped_phase` whenever `reference_wrapped_phase_rad` is supplied
/// and all 4 bilinear neighbors belong to the finite primary connected component (`conn_comp == 1`).
#[allow(clippy::too_many_arguments)]
pub fn geocode_to_wgs84_cropped_congruent(
    meta: &BurstPhysicsMeta,
    orbit: &OrbitInterpolator,
    dem: Option<&GeoTiffDem>,
    shared_subgrid: Option<&DemSubgrid>,
    layers: &RadarLayers<'_>,
    conn_comp_radar: Option<&[u32]>,
    target_grid: &TargetGrid,
    export_mintpy_geometry: bool,
    reference_wrapped_phase_rad: Option<f64>,
) -> Result<CroppedGeocodedProduct, BurstL2Error> {
    target_grid.validate()?;
    let expected = layers
        .width
        .checked_mul(layers.height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("radar layer size".to_string()))?;
    if layers.unwrapped_phase.len() != expected
        || layers.wrapped_phase.len() != expected
        || layers.coherence.len() != expected
    {
        return Err(BurstL2Error::InvalidRequest(
            "radar layers must all match width * height".to_string(),
        ));
    }
    if let Some(cc) = conn_comp_radar {
        if cc.len() != expected {
            return Err(BurstL2Error::InvalidRequest(
                "conn_comp_radar must match width * height".to_string(),
            ));
        }
    }

    let (bbox_wsen, h_range) = meta
        .geogrid
        .burst_bounds(meta.lines_per_burst, meta.samples_per_burst);
    let west = target_grid.west_deg;
    let north = target_grid.north_deg;
    let geo_w = target_grid.width;
    let geo_h = target_grid.height;
    let dx = target_grid.resolution_deg;
    let dy = target_grid.resolution_deg;

    let margin_deg = if dem.is_some() {
        0.08_f64.max(8.0 * dx)
    } else {
        0.03_f64.max(8.0 * dx)
    };
    let sub_w = bbox_wsen[0] - margin_deg;
    let sub_s = bbox_wsen[1] - margin_deg;
    let sub_e = bbox_wsen[2] + margin_deg;
    let sub_n = bbox_wsen[3] + margin_deg;
    let row_offset = (((north - sub_n) / dy).floor().max(0.0) as usize).min(geo_h);
    let row_end = (((north - sub_s) / dy).ceil().max(0.0) as usize)
        .min(geo_h)
        .max(row_offset);
    let col_offset = (((sub_w - west) / dx).floor().max(0.0) as usize).min(geo_w);
    let col_end = (((sub_e - west) / dx).ceil().max(0.0) as usize)
        .min(geo_w)
        .max(col_offset);
    let local_height = row_end - row_offset;
    let local_width = col_end - col_offset;
    let total_local = local_width
        .checked_mul(local_height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("cropped geocode size".to_string()))?;

    if total_local == 0 {
        return Ok(CroppedGeocodedProduct {
            grid: *target_grid,
            row_offset,
            col_offset,
            local_height: 0,
            local_width: 0,
            unwrapped_phase: Vec::new(),
            wrapped_phase: Vec::new(),
            coherence: Vec::new(),
            conn_comp: export_mintpy_geometry.then(Vec::new),
            dem_hae_m: export_mintpy_geometry.then(Vec::new),
            lv_theta_rad: export_mintpy_geometry.then(Vec::new),
            lv_phi_rad: export_mintpy_geometry.then(Vec::new),
            valid_pixel_count: 0,
            inside_pixel_count: 0,
            dem_fallback_count: 0,
        });
    }

    let owned_subgrid = if shared_subgrid.is_some() {
        None
    } else {
        match dem {
            Some(d) => d.extract_subgrid(bbox_wsen, 0.05)?,
            None => None,
        }
    };
    let active_subgrid = shared_subgrid.or(owned_subgrid.as_ref());

    let mean_height_m = 0.5 * (h_range[0] + h_range[1]);
    let eta_mid = meta.burst_mid_time_offset_s();
    let max_line = meta.lines_per_burst.saturating_sub(1) as f64;
    let max_sample = meta.samples_per_burst.saturating_sub(1) as f64;
    let ml_az = layers.multilook_azimuth as f64;
    let ml_rg = layers.multilook_range as f64;

    struct CropRowOut {
        unw: Vec<f32>,
        wrap: Vec<f32>,
        coh: Vec<f32>,
        cc: Vec<u8>,
        dem_h: Vec<f32>,
        lv_theta: Vec<f32>,
        lv_phi: Vec<f32>,
        valid: usize,
        fallback: u64,
        inside: u64,
    }

    let rows: Vec<CropRowOut> = (row_offset..row_end)
        .into_par_iter()
        .map(|row| {
            let lat = north - ((row as f64) + 0.5) * dy;
            let mut unw = vec![f32::NAN; local_width];
            let mut wrap = vec![f32::NAN; local_width];
            let mut coh = vec![f32::NAN; local_width];
            let mut cc = if export_mintpy_geometry {
                vec![0u8; local_width]
            } else {
                Vec::new()
            };
            let mut dem_h = if export_mintpy_geometry {
                vec![f32::NAN; local_width]
            } else {
                Vec::new()
            };
            let mut lv_theta = if export_mintpy_geometry {
                vec![f32::NAN; local_width]
            } else {
                Vec::new()
            };
            let mut lv_phi = if export_mintpy_geometry {
                vec![f32::NAN; local_width]
            } else {
                Vec::new()
            };
            let mut valid = 0usize;
            let mut fallback = 0u64;
            let mut inside = 0u64;
            let mut eta_hint = eta_mid;

            for lc in 0..local_width {
                let col = col_offset + lc;
                let lon = west + ((col as f64) + 0.5) * dx;
                let (h_m, used_fallback) = if let Some(sg) = active_subgrid {
                    match sg.sample_bilinear(lat, lon) {
                        Some(h) if h.is_finite() => (h, false),
                        _ => (mean_height_m, true),
                    }
                } else if let Some(d) = dem {
                    match d.sample_bilinear(lat, lon) {
                        Ok(Some(h)) if h.is_finite() => (h, false),
                        _ => (mean_height_m, true),
                    }
                } else {
                    (mean_height_m, true)
                };
                let x_ecef = llh_to_ecef(lat, lon, h_m);
                let Ok((line_full, sample_full, _r_m)) =
                    ground_ecef_to_radar(meta, orbit, x_ecef, eta_hint)
                else {
                    continue;
                };
                let eta_sol = meta.azimuth_time_at_line(line_full);
                eta_hint = eta_sol;
                if line_full < 0.0
                    || line_full > max_line
                    || sample_full < 0.0
                    || sample_full > max_sample
                {
                    continue;
                }
                let li = line_full.round() as usize;
                let fv = meta.first_valid_sample[li];
                let lv = meta.last_valid_sample[li];
                if fv < 0 || lv < fv || sample_full < (fv as f64) || sample_full > (lv as f64) {
                    continue;
                }
                inside += 1;
                if used_fallback {
                    fallback += 1;
                }
                let l_ml = (line_full + 0.5) / ml_az - 0.5;
                let s_ml = (sample_full + 0.5) / ml_rg - 0.5;
                let u_val = sample_scalar_bilinear(
                    layers.unwrapped_phase,
                    layers.width,
                    layers.height,
                    l_ml,
                    s_ml,
                );
                let w_val = match reference_wrapped_phase_rad {
                    Some(ref_w) if ref_w.is_finite() => sample_phase_congruent_bilinear(
                        layers.wrapped_phase,
                        layers.unwrapped_phase,
                        conn_comp_radar,
                        layers.width,
                        layers.height,
                        l_ml,
                        s_ml,
                        ref_w,
                    ),
                    _ => sample_phase_unit_bilinear(
                        layers.wrapped_phase,
                        layers.width,
                        layers.height,
                        l_ml,
                        s_ml,
                    ),
                };
                let c_val = sample_scalar_bilinear(
                    layers.coherence,
                    layers.width,
                    layers.height,
                    l_ml,
                    s_ml,
                );
                wrap[lc] = w_val;
                coh[lc] = c_val;
                unw[lc] = u_val;
                if export_mintpy_geometry {
                    dem_h[lc] = h_m as f32;
                    if let Ok(sat) = orbit.evaluate_offset(meta.burst_start_time, eta_sol) {
                        let (th, ph) = compute_los_enu_angles(x_ecef, sat.pos, lat, lon);
                        lv_theta[lc] = th;
                        lv_phi[lc] = ph;
                    }
                    if let Some(cc_grid) = conn_comp_radar {
                        cc[lc] =
                            sample_label_nearest(cc_grid, layers.width, layers.height, l_ml, s_ml);
                    }
                }
                if w_val.is_finite() || c_val.is_finite() || u_val.is_finite() {
                    valid += 1;
                }
            }

            CropRowOut {
                unw,
                wrap,
                coh,
                cc,
                dem_h,
                lv_theta,
                lv_phi,
                valid,
                fallback,
                inside,
            }
        })
        .collect();

    let mut unwrapped_phase = Vec::with_capacity(total_local);
    let mut wrapped_phase = Vec::with_capacity(total_local);
    let mut coherence = Vec::with_capacity(total_local);
    let mut conn_comp = export_mintpy_geometry.then(|| Vec::with_capacity(total_local));
    let mut dem_hae_m = export_mintpy_geometry.then(|| Vec::with_capacity(total_local));
    let mut lv_theta_rad = export_mintpy_geometry.then(|| Vec::with_capacity(total_local));
    let mut lv_phi_rad = export_mintpy_geometry.then(|| Vec::with_capacity(total_local));
    let mut valid_pixel_count = 0usize;
    let mut inside_pixel_count = 0u64;
    let mut dem_fallback_count = 0u64;
    for r in rows {
        unwrapped_phase.extend(r.unw);
        wrapped_phase.extend(r.wrap);
        coherence.extend(r.coh);
        if let Some(ref mut v) = conn_comp {
            v.extend(r.cc);
        }
        if let Some(ref mut v) = dem_hae_m {
            v.extend(r.dem_h);
        }
        if let Some(ref mut v) = lv_theta_rad {
            v.extend(r.lv_theta);
        }
        if let Some(ref mut v) = lv_phi_rad {
            v.extend(r.lv_phi);
        }
        valid_pixel_count += r.valid;
        inside_pixel_count += r.inside;
        dem_fallback_count += r.fallback;
    }

    Ok(CroppedGeocodedProduct {
        grid: *target_grid,
        row_offset,
        col_offset,
        local_height,
        local_width,
        unwrapped_phase,
        wrapped_phase,
        coherence,
        conn_comp,
        dem_hae_m,
        lv_theta_rad,
        lv_phi_rad,
        valid_pixel_count,
        inside_pixel_count,
        dem_fallback_count,
    })
}

/// Fills non-finite `dem_hae_m` edge holes on valid InSAR pixels (where
/// `unwrapped_phase` or `coherence` is finite) directly from the WGS84 DEM,
/// preventing `height = NaN` holes in MintPy `geometryGeo.h5`.
pub fn fill_dem_hae_holes_from_dem(
    dem_hae_m: &mut [f32],
    unwrapped_phase: &[f32],
    coherence: &[f32],
    grid: TargetGrid,
    dem: Option<&GeoTiffDem>,
    subgrid: Option<&DemSubgrid>,
) -> usize {
    if dem.is_none() && subgrid.is_none() {
        return 0;
    }
    let total = match grid.width.checked_mul(grid.height) {
        Some(n) => n,
        None => return 0,
    };
    if dem_hae_m.len() != total || unwrapped_phase.len() != total || coherence.len() != total {
        return 0;
    }
    let mut filled = 0usize;
    for row in 0..grid.height {
        let lat = grid.north_deg - ((row as f64) + 0.5) * grid.resolution_deg;
        let row_off = row * grid.width;
        for col in 0..grid.width {
            let idx = row_off + col;
            if dem_hae_m[idx].is_finite() {
                continue;
            }
            if !unwrapped_phase[idx].is_finite() && !coherence[idx].is_finite() {
                continue;
            }
            let lon = grid.west_deg + ((col as f64) + 0.5) * grid.resolution_deg;
            let sample = subgrid
                .and_then(|sg| sg.sample_bilinear(lat, lon))
                .or_else(|| dem.and_then(|d| d.sample_bilinear(lat, lon).ok().flatten()));
            if let Some(h) = sample {
                if h.is_finite() {
                    dem_hae_m[idx] = h as f32;
                    filled += 1;
                }
            }
        }
    }
    filled
}

/// Metadata required to write a MintPy `prep_hyp3.py`-compatible `.txt` sidecar.
#[derive(Debug, Clone)]
pub struct MintpyPairMetadata<'a> {
    pub master_meta: &'a BurstPhysicsMeta,
    pub master_orbit: &'a OrbitInterpolator,
    pub secondary_meta: &'a BurstPhysicsMeta,
    pub perp_baseline_m: f64,
    pub multilook_range: usize,
    pub multilook_azimuth: usize,
    pub unwrap_method_label: &'a str,
}

/// Validates that a Sentinel-1 polarization is accepted by MintPy 1.6.4 `prep_hyp3.py`.
/// HyP3-compatible SBAS export supports co-pol `VV` and `HH` only (`VVP`/`HHP`).
pub fn validate_hyp3_compat_polarization(pol: &str) -> Result<&'static str, BurstL2Error> {
    match pol {
        "VV" => Ok("VV"),
        "HH" => Ok("HH"),
        other => Err(BurstL2Error::InvalidRequest(format!(
            "MintPy HyP3-compatible SBAS export supports co-pol VV/HH only; cross-pol {other} is not supported by MintPy prep_hyp3"
        ))),
    }
}

/// Formats a deterministic stem accepted by MintPy 1.6.4 `prep_hyp3._get_product_name_and_type`
/// (`S1[ABCD]{2}_YYYYMMDDTHHMMSS_YYYYMMDDTHHMMSS_(VV|HH)P\d{3}_INT40_G_ueF_[0-9A-F]{4}`).
pub fn format_hyp3_compat_stem(
    master_meta: &BurstPhysicsMeta,
    secondary_meta: &BurstPhysicsMeta,
    temporal_baseline_days: f64,
    hash_seed: &str,
) -> Result<String, BurstL2Error> {
    let pol = validate_hyp3_compat_polarization(master_meta.polarization.as_str())?;
    let sec_pol = validate_hyp3_compat_polarization(secondary_meta.polarization.as_str())?;
    if pol != sec_pol {
        return Err(BurstL2Error::IncompatiblePair {
            field: "polarization".to_string(),
            master: pol.to_string(),
            secondary: sec_pol.to_string(),
        });
    }
    let p1 = master_meta.platform.as_str(); // "S1A" / "S1B" / "S1C" / "S1D"
    let p2 = secondary_meta.platform.as_str();
    let sat1 = p1.as_bytes().get(2).copied().unwrap_or(b'A') as char;
    let sat2 = p2.as_bytes().get(2).copied().unwrap_or(b'A') as char;
    let t1 = master_meta.burst_start_time.format_compact_utc();
    let t2 = secondary_meta.burst_start_time.format_compact_utc();
    let dt_days = temporal_baseline_days.abs().round().clamp(0.0, 999.0) as u32;
    let hash4 = fnv1a_hash4(hash_seed);
    Ok(format!(
        "S1{sat1}{sat2}_{t1}_{t2}_{pol}P{dt_days:03}_INT40_G_ueF_{hash4}"
    ))
}

fn fnv1a_hash4(seed: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in seed.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{:04X}", h & 0xFFFF)
}

/// Writes a complete MintPy `prep_hyp3`-compatible pair directory containing the 6
/// unified-grid `*_clip.tif` GeoTIFFs and `<stem>.txt` metadata sidecar.
pub fn write_mintpy_hyp3_compat_pair(
    pair_dir: &Path,
    stem: &str,
    geo: &GeocodedProduct,
    meta: &MintpyPairMetadata<'_>,
) -> Result<Vec<String>, BurstL2Error> {
    let m_pol = validate_hyp3_compat_polarization(meta.master_meta.polarization.as_str())?;
    let s_pol = validate_hyp3_compat_polarization(meta.secondary_meta.polarization.as_str())?;
    if m_pol != s_pol {
        return Err(BurstL2Error::IncompatiblePair {
            field: "polarization".to_string(),
            master: m_pol.to_string(),
            secondary: s_pol.to_string(),
        });
    }
    if stem.contains("_VHP") || stem.contains("_HVP") {
        return Err(BurstL2Error::InvalidRequest(
            "MintPy HyP3-compatible SBAS export supports co-pol VV/HH only; cross-pol VH/HV is not supported by MintPy prep_hyp3".to_string(),
        ));
    }
    let conn_comp = geo.conn_comp.as_deref().ok_or_else(|| {
        BurstL2Error::InvalidRequest(
            "write_mintpy_hyp3_compat_pair requires GeocodedProduct.conn_comp".to_string(),
        )
    })?;
    let dem_hae_m = geo.dem_hae_m.as_deref().ok_or_else(|| {
        BurstL2Error::InvalidRequest(
            "write_mintpy_hyp3_compat_pair requires GeocodedProduct.dem_hae_m".to_string(),
        )
    })?;
    let lv_theta = geo.lv_theta_rad.as_deref().ok_or_else(|| {
        BurstL2Error::InvalidRequest(
            "write_mintpy_hyp3_compat_pair requires GeocodedProduct.lv_theta_rad".to_string(),
        )
    })?;
    let lv_phi = geo.lv_phi_rad.as_deref().ok_or_else(|| {
        BurstL2Error::InvalidRequest(
            "write_mintpy_hyp3_compat_pair requires GeocodedProduct.lv_phi_rad".to_string(),
        )
    })?;

    let unw_name = format!("{stem}_unw_phase_clip.tif");
    let corr_name = format!("{stem}_corr_clip.tif");
    let cc_name = format!("{stem}_conncomp_clip.tif");
    let dem_name = format!("{stem}_dem_clip.tif");
    let theta_name = format!("{stem}_lv_theta_clip.tif");
    let phi_name = format!("{stem}_lv_phi_clip.tif");
    let txt_name = format!("{stem}.txt");

    write_wgs84_float32_geotiff(
        &pair_dir.join(&unw_name),
        geo.width,
        geo.height,
        &geo.unwrapped_phase,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &pair_dir.join(&corr_name),
        geo.width,
        geo.height,
        &geo.coherence,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_u8_geotiff(
        &pair_dir.join(&cc_name),
        geo.width,
        geo.height,
        conn_comp,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &pair_dir.join(&dem_name),
        geo.width,
        geo.height,
        dem_hae_m,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &pair_dir.join(&theta_name),
        geo.width,
        geo.height,
        lv_theta,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &pair_dir.join(&phi_name),
        geo.width,
        geo.height,
        lv_phi,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;

    let m = meta.master_meta;
    let s = meta.secondary_meta;
    let eta_mid = m.burst_mid_time_offset_s();
    let sat_mid = meta
        .master_orbit
        .evaluate_offset(m.burst_start_time, eta_mid)?;
    let (sub_lat, sub_lon, sub_h_m) = ecef_to_llh(sat_mid.pos);
    let nadir_ecef = llh_to_ecef(sub_lat, sub_lon, 0.0);
    let earth_radius_m = (nadir_ecef[0] * nadir_ecef[0]
        + nadir_ecef[1] * nadir_ecef[1]
        + nadir_ecef[2] * nadir_ecef[2])
        .sqrt();
    let heading_deg = compute_spacecraft_heading_deg(sat_mid.pos, sat_mid.vel);
    let slant_range_near_m = m.slant_range_m_at_sample(0.0);
    let utc_mid_s =
        (m.burst_start_time.epoch_micros().rem_euclid(86_400_000_000) as f64) * 1e-6 + eta_mid;
    let t0_compact = m.burst_start_time.format_compact_utc();
    let t1_compact = m.burst_stop_time()?.format_compact_utc();
    let hash4 = stem.rsplit('_').next().unwrap_or("0000");
    let pol_mode = match m.polarization.as_str() {
        "HH" | "HV" => "1SDH",
        _ => "1SDV",
    };
    let ref_granule = format!(
        "{}_IW_SLC__{pol_mode}_{t0_compact}_{t1_compact}_{:06}_000000_{hash4}",
        m.platform.as_str(),
        m.absolute_orbit
    );
    let s0_compact = s.burst_start_time.format_compact_utc();
    let s1_compact = s.burst_stop_time()?.format_compact_utc();
    let sec_pol_mode = match s.polarization.as_str() {
        "HH" | "HV" => "1SDH",
        _ => "1SDV",
    };
    let sec_granule = format!(
        "{}_IW_SLC__{sec_pol_mode}_{s0_compact}_{s1_compact}_{:06}_000000_{hash4}",
        s.platform.as_str(),
        s.absolute_orbit
    );

    let txt_content = format!(
        "Reference Granule: {ref_granule}\n\
Secondary Granule: {sec_granule}\n\
Reference Orbit Number: {}\n\
Secondary Orbit Number: {}\n\
Baseline: {:.3}\n\
UTC time: {:.6}\n\
Heading: {:.6}\n\
Spacecraft height: {:.3}\n\
Earth radius at nadir: {:.3}\n\
Slant range near: {:.3}\n\
Range looks: {}\n\
Azimuth looks: {}\n\
Unwrapping type: {}\n",
        m.absolute_orbit,
        s.absolute_orbit,
        meta.perp_baseline_m,
        utc_mid_s,
        heading_deg,
        sub_h_m,
        earth_radius_m,
        slant_range_near_m,
        meta.multilook_range,
        meta.multilook_azimuth,
        meta.unwrap_method_label,
    );
    write_synced_file(&pair_dir.join(&txt_name), txt_content.as_bytes())?;

    Ok(vec![
        unw_name, corr_name, cc_name, dem_name, theta_name, phi_name, txt_name,
    ])
}

/// Nearest-neighbor sampler for integer connected-component labels (`0` outside/invalid).
pub fn sample_label_nearest(labels: &[u32], width: usize, height: usize, row: f64, col: f64) -> u8 {
    if width == 0 || height == 0 || !row.is_finite() || !col.is_finite() {
        return 0;
    }
    let ri = row.round();
    let ci = col.round();
    if ri < 0.0 || ci < 0.0 || ri >= height as f64 || ci >= width as f64 {
        return 0;
    }
    let val = labels[(ri as usize) * width + (ci as usize)];
    val.min(u8::MAX as u32) as u8
}

/// Writes the 4 North-up EPSG:4326 Float32 GeoTIFF products inside `out_dir`.
pub fn write_geocoded_geotiffs(out_dir: &Path, geo: &GeocodedProduct) -> Result<(), BurstL2Error> {
    write_wgs84_float32_geotiff(
        &out_dir.join("los_displacement_wgs84.tif"),
        geo.width,
        geo.height,
        &geo.los_displacement_mm,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &out_dir.join("unwrapped_phase_wgs84.tif"),
        geo.width,
        geo.height,
        &geo.unwrapped_phase,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &out_dir.join("wrapped_phase_wgs84.tif"),
        geo.width,
        geo.height,
        &geo.wrapped_phase,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    write_wgs84_float32_geotiff(
        &out_dir.join("coherence_wgs84.tif"),
        geo.width,
        geo.height,
        &geo.coherence,
        geo.west_deg,
        geo.north_deg,
        geo.resolution_deg,
        geo.resolution_deg,
    )?;
    Ok(())
}

/// Writes pure-Rust Web Mercator (EPSG:3857) transparent RGBA PNG overlays
/// aligned to `geo.wgs84_bbox` for distortion-free MapLibre image sources.
pub fn write_mercator_overlay_pngs(
    out_dir: &Path,
    geo: &GeocodedProduct,
    los_clip_abs_mm: f64,
) -> Result<(), BurstL2Error> {
    let (pw, ph) = overlay_dims(geo.width, geo.height, MAX_MAP_OVERLAY_EDGE);
    let y_min = mercator_y(geo.south_deg);
    let y_max = mercator_y(geo.north_deg);
    let y_span = (y_max - y_min).max(1e-12);
    let lon_span = (geo.east_deg - geo.west_deg).max(1e-12);
    let lat_span = (geo.north_deg - geo.south_deg).max(1e-12);
    let bound = if los_clip_abs_mm.is_finite() && los_clip_abs_mm > 1e-6 {
        los_clip_abs_mm
    } else {
        2.0
    };
    let los_stretch = insar_colormap::ZeroAnchoredStretch::symmetric(bound);

    let mut rgba_los = vec![0u8; pw * ph * 4];
    let mut rgba_phase = vec![0u8; pw * ph * 4];
    let mut rgba_coh = vec![0u8; pw * ph * 4];

    for py in 0..ph {
        let ym = y_max - ((py as f64) + 0.5) / (ph as f64) * y_span;
        let lat = (2.0 * ym.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
        let gr = ((geo.north_deg - lat) / lat_span) * (geo.height as f64) - 0.5;
        for px in 0..pw {
            let lon = geo.west_deg + ((px as f64) + 0.5) / (pw as f64) * lon_span;
            let gc = ((lon - geo.west_deg) / lon_span) * (geo.width as f64) - 0.5;
            let idx = (py * pw + px) * 4;

            let v_los =
                sample_scalar_bilinear(&geo.los_displacement_mm, geo.width, geo.height, gr, gc);
            if v_los.is_finite() {
                let u = los_stretch.normalize(f64::from(v_los));
                let [r, g, b] = insar_colormap::sample_rgb("roma", u);
                rgba_los[idx] = r;
                rgba_los[idx + 1] = g;
                rgba_los[idx + 2] = b;
                rgba_los[idx + 3] = 255;
            }

            let v_phase =
                sample_phase_unit_bilinear(&geo.wrapped_phase, geo.width, geo.height, gr, gc);
            if v_phase.is_finite() {
                let t = ((v_phase + PI_F32) / (2.0 * PI_F32)).rem_euclid(1.0);
                let [r, g, b] = twilight_shifted_rgb(t);
                rgba_phase[idx] = r;
                rgba_phase[idx + 1] = g;
                rgba_phase[idx + 2] = b;
                rgba_phase[idx + 3] = 255;
            }

            let v_coh = sample_scalar_bilinear(&geo.coherence, geo.width, geo.height, gr, gc);
            if v_coh.is_finite() {
                let [r, g, b] = oslo_rgb(v_coh.clamp(0.0, 1.0));
                rgba_coh[idx] = r;
                rgba_coh[idx + 1] = g;
                rgba_coh[idx + 2] = b;
                rgba_coh[idx + 3] = 255;
            }
        }
    }

    encode_rgba_png(
        &out_dir.join("los_displacement_map_3857.png"),
        pw,
        ph,
        &rgba_los,
    )?;
    encode_rgba_png(
        &out_dir.join("wrapped_phase_map_3857.png"),
        pw,
        ph,
        &rgba_phase,
    )?;
    encode_rgba_png(&out_dir.join("coherence_map_3857.png"), pw, ph, &rgba_coh)?;
    Ok(())
}

/// Bilinear interpolation for scalar fields with NaN-skipping renormalization (`weight >= 0.5`).
pub fn sample_scalar_bilinear(
    grid: &[f32],
    width: usize,
    height: usize,
    row: f64,
    col: f64,
) -> f32 {
    if width == 0 || height == 0 || !row.is_finite() || !col.is_finite() {
        return f32::NAN;
    }
    if row < -0.5 || col < -0.5 || row > (height as f64) - 0.5 || col > (width as f64) - 0.5 {
        return f32::NAN;
    }
    let r_clamped = row.clamp(0.0, (height - 1) as f64);
    let c_clamped = col.clamp(0.0, (width - 1) as f64);
    let r0 = r_clamped.floor() as usize;
    let c0 = c_clamped.floor() as usize;
    let r1 = (r0 + 1).min(height - 1);
    let c1 = (c0 + 1).min(width - 1);
    let fr = r_clamped - (r0 as f64);
    let fc = c_clamped - (c0 as f64);

    let samples = [
        (grid[r0 * width + c0], (1.0 - fr) * (1.0 - fc)),
        (grid[r0 * width + c1], (1.0 - fr) * fc),
        (grid[r1 * width + c0], fr * (1.0 - fc)),
        (grid[r1 * width + c1], fr * fc),
    ];

    let mut w_sum = 0.0f64;
    let mut v_sum = 0.0f64;
    for (v, w) in samples {
        if v.is_finite() && w > 0.0 {
            v_sum += (v as f64) * w;
            w_sum += w;
        }
    }
    if w_sum >= 0.5 {
        (v_sum / w_sum) as f32
    } else {
        f32::NAN
    }
}

/// Wraps any finite angle in radians into `(-pi, pi]`.
#[inline]
fn wrap_to_pi(rad: f64) -> f64 {
    let w =
        (rad + std::f64::consts::PI).rem_euclid(2.0 * std::f64::consts::PI) - std::f64::consts::PI;
    if w <= -std::f64::consts::PI {
        std::f64::consts::PI
    } else {
        w
    }
}

/// Bilinearly interpolates wrapped phase with exact `mod 2*pi` congruence to
/// `unwrapped_phase` when all 4 contributing neighbors have finite unwrapped phase
/// and belong to the primary connected component (`conn_comp == 1`). Falls back to
/// complex unit-vector interpolation when unwrap is NaN or crosses a component boundary.
#[allow(clippy::too_many_arguments)]
pub fn sample_phase_congruent_bilinear(
    wrapped: &[f32],
    unwrapped: &[f32],
    conn_comp_radar: Option<&[u32]>,
    width: usize,
    height: usize,
    row: f64,
    col: f64,
    reference_wrapped_phase_rad: f64,
) -> f32 {
    if width == 0
        || height == 0
        || !row.is_finite()
        || !col.is_finite()
        || !reference_wrapped_phase_rad.is_finite()
        || row < -0.5
        || col < -0.5
        || row > (height as f64) - 0.5
        || col > (width as f64) - 0.5
    {
        return f32::NAN;
    }
    let r_clamped = row.clamp(0.0, (height - 1) as f64);
    let c_clamped = col.clamp(0.0, (width - 1) as f64);
    let r0 = r_clamped.floor() as usize;
    let c0 = c_clamped.floor() as usize;
    let r1 = (r0 + 1).min(height - 1);
    let c1 = (c0 + 1).min(width - 1);
    let fr = r_clamped - (r0 as f64);
    let fc = c_clamped - (c0 as f64);

    let idxs = [
        r0 * width + c0,
        r0 * width + c1,
        r1 * width + c0,
        r1 * width + c1,
    ];
    let weights = [
        (1.0 - fr) * (1.0 - fc),
        (1.0 - fr) * fc,
        fr * (1.0 - fc),
        fr * fc,
    ];
    let all_primary_unw = idxs
        .iter()
        .all(|&idx| unwrapped[idx].is_finite() && conn_comp_radar.is_none_or(|cc| cc[idx] == 1));
    if all_primary_unw {
        let mut interp_unw = 0.0f64;
        for (&idx, &w) in idxs.iter().zip(weights.iter()) {
            interp_unw += (unwrapped[idx] as f64) * w;
        }
        return wrap_to_pi(interp_unw + reference_wrapped_phase_rad) as f32;
    }
    sample_phase_unit_bilinear(wrapped, width, height, row, col)
}

/// Complex unit-vector bilinear interpolation for cyclic wrapped phase (`[-pi, +pi]`),
/// completely eliminating false 0-rad jumps across `+-pi` wrap boundaries.
pub fn sample_phase_unit_bilinear(
    phase: &[f32],
    width: usize,
    height: usize,
    row: f64,
    col: f64,
) -> f32 {
    if width == 0 || height == 0 || !row.is_finite() || !col.is_finite() {
        return f32::NAN;
    }
    if row < -0.5 || col < -0.5 || row > (height as f64) - 0.5 || col > (width as f64) - 0.5 {
        return f32::NAN;
    }
    let r_clamped = row.clamp(0.0, (height - 1) as f64);
    let c_clamped = col.clamp(0.0, (width - 1) as f64);
    let r0 = r_clamped.floor() as usize;
    let c0 = c_clamped.floor() as usize;
    let r1 = (r0 + 1).min(height - 1);
    let c1 = (c0 + 1).min(width - 1);
    let fr = r_clamped - (r0 as f64);
    let fc = c_clamped - (c0 as f64);

    let samples = [
        (phase[r0 * width + c0], (1.0 - fr) * (1.0 - fc)),
        (phase[r0 * width + c1], (1.0 - fr) * fc),
        (phase[r1 * width + c0], fr * (1.0 - fc)),
        (phase[r1 * width + c1], fr * fc),
    ];

    let mut w_sum = 0.0f64;
    let mut cx = 0.0f64;
    let mut sy = 0.0f64;
    for (v, w) in samples {
        if v.is_finite() && w > 0.0 {
            let (s, c) = (v as f64).sin_cos();
            sy += w * s;
            cx += w * c;
            w_sum += w;
        }
    }
    if w_sum >= 0.5 && (cx * cx + sy * sy).sqrt() >= 1e-6 {
        sy.atan2(cx) as f32
    } else {
        f32::NAN
    }
}

fn mercator_y(lat_deg: f64) -> f64 {
    let lat = lat_deg.clamp(-85.051_129, 85.051_129) * (PI / 180.0);
    (FRAC_PI_4 + 0.5 * lat).tan().ln()
}

fn overlay_dims(width: usize, height: usize, max_edge: usize) -> (usize, usize) {
    let m = width.max(height);
    if m <= max_edge {
        return (width.max(1), height.max(1));
    }
    let scale = (max_edge as f64) / (m as f64);
    (
        ((width as f64) * scale).round().max(1.0) as usize,
        ((height as f64) * scale).round().max(1.0) as usize,
    )
}
