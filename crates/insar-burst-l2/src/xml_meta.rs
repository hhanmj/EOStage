use std::path::Path;

use insar_s1_safe::types::{
    ParsedBurstId, PassDirection, Platform, Polarization, Subswath, UtcTimestamp,
};
use insar_s1_safe::xml_reconstruct::{parse_xml_file, parse_xml_str, XmlElement};
use serde::{Deserialize, Serialize};

use crate::error::BurstL2Error;
use crate::orbit::{OrbitInterpolator, OrbitStateVector};
use crate::types::BurstSelector;

/// Azimuth FM rate polynomial record from `<generalAnnotation><azimuthFmRateList>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AzimuthFmRate {
    pub azimuth_time: UtcTimestamp,
    pub t0: f64,
    pub coeffs: Vec<f64>,
}

/// Doppler centroid estimate record from `<dopplerCentroid><dcEstimateList>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DcEstimate {
    pub azimuth_time: UtcTimestamp,
    pub t0: f64,
    pub data_poly: Vec<f64>,
    pub geometry_poly: Vec<f64>,
}

/// Geolocation grid control point mapped into burst-relative line coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeoGridPoint {
    pub product_line: f64,
    pub local_line: f64,
    pub pixel: f64,
    pub azimuth_time: UtcTimestamp,
    pub slant_range_time: f64,
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub height_m: f64,
    pub incidence_angle_deg: f64,
}

/// Regularized geolocation grid for fast bilinear interpolation in burst-local `(line, sample)`.
#[derive(Debug, Clone)]
pub struct GeoGridTable {
    lines: Vec<f64>,
    pixels: Vec<f64>,
    /// Row-major `lines.len() * pixels.len()`.
    points: Vec<GeoGridPoint>,
}

impl GeoGridTable {
    pub fn from_points(mut pts: Vec<GeoGridPoint>) -> Result<Self, BurstL2Error> {
        if pts.len() < 4 {
            return Err(BurstL2Error::XmlParse(
                "geolocationGridPointList has fewer than 4 points".to_string(),
            ));
        }
        let mut lines: Vec<f64> = pts.iter().map(|p| p.local_line).collect();
        lines.sort_by(|a, b| a.total_cmp(b));
        lines.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

        let mut pixels: Vec<f64> = pts.iter().map(|p| p.pixel).collect();
        pixels.sort_by(|a, b| a.total_cmp(b));
        pixels.dedup_by(|a, b| (*a - *b).abs() < 1e-6);

        let n_l = lines.len();
        let n_p = pixels.len();
        if n_l < 2 || n_p < 2 || n_l * n_p != pts.len() {
            return Err(BurstL2Error::XmlParse(format!(
                "geolocation grid is not rectangular ({n_l} x {n_p} != {})",
                pts.len()
            )));
        }

        pts.sort_by(|a, b| {
            a.local_line
                .total_cmp(&b.local_line)
                .then_with(|| a.pixel.total_cmp(&b.pixel))
        });
        Ok(Self {
            lines,
            pixels,
            points: pts,
        })
    }

    pub fn points(&self) -> &[GeoGridPoint] {
        &self.points
    }

    /// Bilinearly interpolates `(lat_deg, lon_deg, height_m, incidence_deg)` at burst-local `(line, pixel)`.
    pub fn interpolate(&self, line: f64, pixel: f64) -> (f64, f64, f64, f64) {
        let (i0, i1, tl) = bracket(&self.lines, line);
        let (j0, j1, tp) = bracket(&self.pixels, pixel);
        let n_p = self.pixels.len();
        let p00 = &self.points[i0 * n_p + j0];
        let p01 = &self.points[i0 * n_p + j1];
        let p10 = &self.points[i1 * n_p + j0];
        let p11 = &self.points[i1 * n_p + j1];

        let w00 = (1.0 - tl) * (1.0 - tp);
        let w01 = (1.0 - tl) * tp;
        let w10 = tl * (1.0 - tp);
        let w11 = tl * tp;

        let lat = w00 * p00.lat_deg + w01 * p01.lat_deg + w10 * p10.lat_deg + w11 * p11.lat_deg;
        // Handle antimeridian cleanly by referencing p00.lon_deg.
        let lon0 = p00.lon_deg;
        let d01 = wrap_dlon(p01.lon_deg - lon0);
        let d10 = wrap_dlon(p10.lon_deg - lon0);
        let d11 = wrap_dlon(p11.lon_deg - lon0);
        let lon = lon0 + w01 * d01 + w10 * d10 + w11 * d11;
        let h = w00 * p00.height_m + w01 * p01.height_m + w10 * p10.height_m + w11 * p11.height_m;
        let inc = w00 * p00.incidence_angle_deg
            + w01 * p01.incidence_angle_deg
            + w10 * p10.incidence_angle_deg
            + w11 * p11.incidence_angle_deg;
        (lat, lon, h, inc)
    }

    /// Computes `[min_lon, min_lat, max_lon, max_lat]` and `[min_h, max_h]` over the burst extent.
    pub fn burst_bounds(&self, lines: usize, samples: usize) -> ([f64; 4], [f64; 2]) {
        let mut min_lon = f64::INFINITY;
        let mut max_lon = f64::NEG_INFINITY;
        let mut min_lat = f64::INFINITY;
        let mut max_lat = f64::NEG_INFINITY;
        let mut min_h = f64::INFINITY;
        let mut max_h = f64::NEG_INFINITY;
        let max_l = (lines.saturating_sub(1)) as f64;
        let max_s = (samples.saturating_sub(1)) as f64;
        for il in 0..=16 {
            let l = max_l * (il as f64 / 16.0);
            for is in 0..=16 {
                let s = max_s * (is as f64 / 16.0);
                let (lat, lon, h, _) = self.interpolate(l, s);
                min_lon = min_lon.min(lon);
                max_lon = max_lon.max(lon);
                min_lat = min_lat.min(lat);
                max_lat = max_lat.max(lat);
                min_h = min_h.min(h);
                max_h = max_h.max(h);
            }
        }
        ([min_lon, min_lat, max_lon, max_lat], [min_h, max_h])
    }
}

fn wrap_dlon(d: f64) -> f64 {
    if d > 180.0 {
        d - 360.0
    } else if d < -180.0 {
        d + 360.0
    } else {
        d
    }
}

fn bracket(grid: &[f64], x: f64) -> (usize, usize, f64) {
    let n = grid.len();
    if x <= grid[0] {
        let t = if grid[1] > grid[0] {
            (x - grid[0]) / (grid[1] - grid[0])
        } else {
            0.0
        };
        return (0, 1, t);
    }
    if x >= grid[n - 1] {
        let t = if grid[n - 1] > grid[n - 2] {
            (x - grid[n - 2]) / (grid[n - 1] - grid[n - 2])
        } else {
            1.0
        };
        return (n - 2, n - 1, t);
    }
    let hi = grid.partition_point(|&v| v < x);
    let lo = hi - 1;
    let span = grid[hi] - grid[lo];
    let t = if span > 0.0 {
        (x - grid[lo]) / span
    } else {
        0.0
    };
    (lo, hi, t)
}

/// Complete physical metadata for a single Sentinel-1 TOPS IW SLC burst.
#[derive(Debug, Clone)]
pub struct BurstPhysicsMeta {
    pub burst_id: String,
    pub relative_burst_id: Option<u32>,
    pub burst_index: usize,
    pub platform: Platform,
    pub subswath: Subswath,
    pub polarization: Polarization,
    pub pass_direction: PassDirection,
    pub absolute_orbit: u32,
    pub lines_per_burst: usize,
    pub samples_per_burst: usize,
    pub burst_start_time: UtcTimestamp,
    pub azimuth_time_interval: f64,
    pub slant_range_time: f64,
    pub range_sampling_rate: f64,
    pub radar_frequency: f64,
    pub azimuth_steering_rate_deg_s: f64,
    pub first_valid_sample: Vec<i32>,
    pub last_valid_sample: Vec<i32>,
    pub orbit_vectors: Vec<OrbitStateVector>,
    pub orbit_source: String,
    pub fm_rates: Vec<AzimuthFmRate>,
    pub dc_estimates: Vec<DcEstimate>,
    pub geogrid: GeoGridTable,
}

impl BurstPhysicsMeta {
    pub fn wavelength_m(&self) -> f64 {
        299_792_458.0 / self.radar_frequency
    }

    pub fn burst_mid_time_offset_s(&self) -> f64 {
        0.5 * (self.lines_per_burst.saturating_sub(1) as f64) * self.azimuth_time_interval
    }

    pub fn burst_stop_time(&self) -> Result<UtcTimestamp, BurstL2Error> {
        let dur = (self.lines_per_burst.saturating_sub(1) as f64) * self.azimuth_time_interval;
        Ok(self.burst_start_time.add_seconds(dur)?)
    }

    pub fn azimuth_time_at_line(&self, line: f64) -> f64 {
        line * self.azimuth_time_interval
    }

    pub fn slant_range_time_at_sample(&self, sample: f64) -> f64 {
        self.slant_range_time + sample / self.range_sampling_rate
    }

    pub fn slant_range_m_at_sample(&self, sample: f64) -> f64 {
        0.5 * 299_792_458.0 * self.slant_range_time_at_sample(sample)
    }

    pub fn is_valid_pixel(&self, line: usize, sample: usize) -> bool {
        if line >= self.lines_per_burst || sample >= self.samples_per_burst {
            return false;
        }
        let fv = self.first_valid_sample[line];
        let lv = self.last_valid_sample[line];
        if fv < 0 || lv < fv {
            return false;
        }
        let s = sample as i32;
        s >= fv && s <= lv
    }

    pub fn build_orbit_interpolator(&self) -> Result<OrbitInterpolator, BurstL2Error> {
        OrbitInterpolator::new(self.orbit_vectors.clone(), self.orbit_source.clone())
    }

    pub fn with_orbit_vectors(
        mut self,
        vectors: Vec<OrbitStateVector>,
        source: impl Into<String>,
    ) -> Self {
        self.orbit_vectors = vectors;
        self.orbit_source = source.into();
        self
    }

    pub fn acquisition_date_compact(&self) -> String {
        let compact = self.burst_start_time.format_compact_utc();
        compact[..8].to_string()
    }
}

/// Parses an ASF burst XML file (or standalone ESA `<product>` annotation XML) from disk.
pub fn parse_burst_xml_file(
    xml_path: &Path,
    tiff_path: Option<&Path>,
    selector: Option<&BurstSelector>,
) -> Result<BurstPhysicsMeta, BurstL2Error> {
    let root = parse_xml_file(xml_path)?;
    let inferred = infer_burst_id_from_paths(xml_path, tiff_path);
    let numeric_stem_idx = if inferred.is_none()
        && selector.is_none_or(|s| {
            s.relative_burst_id.is_none() && s.burst_index.is_none() && s.azimuth_time.is_none()
        }) {
        infer_numeric_burst_index(xml_path, tiff_path)?
    } else {
        None
    };
    parse_burst_xml_element_inner(&root, selector, inferred.as_ref(), numeric_stem_idx)
}

/// Parses an ASF burst XML document (or standalone ESA `<product>`) from a string.
pub fn parse_burst_xml_str(
    xml: &str,
    selector: Option<&BurstSelector>,
    inferred_id: Option<&ParsedBurstId>,
) -> Result<BurstPhysicsMeta, BurstL2Error> {
    let root = parse_xml_str(xml, "burst_xml")?;
    parse_burst_xml_element_inner(&root, selector, inferred_id, None)
}

fn parse_numeric_stem(path: &Path) -> Option<usize> {
    let stem = path.file_stem()?.to_str()?.trim();
    if !stem.is_empty() && stem.bytes().all(|b| b.is_ascii_digit()) {
        stem.parse::<usize>().ok()
    } else {
        None
    }
}

fn infer_numeric_burst_index(
    xml_path: &Path,
    tiff_path: Option<&Path>,
) -> Result<Option<usize>, BurstL2Error> {
    let xml_num = parse_numeric_stem(xml_path);
    let tiff_num = tiff_path.and_then(parse_numeric_stem);
    if let (Some(ti), Some(xi)) = (tiff_num, xml_num) {
        if ti != xi {
            return Err(BurstL2Error::InvalidRequest(format!(
                "numeric burst stem mismatch between TIFF ({ti}) and XML ({xi})"
            )));
        }
    }
    Ok(tiff_num.or(xml_num))
}

fn infer_burst_id_from_paths(xml_path: &Path, tiff_path: Option<&Path>) -> Option<ParsedBurstId> {
    let mut candidates = Vec::new();
    for p in [Some(xml_path), tiff_path].into_iter().flatten() {
        if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
            candidates.push(stem.to_string());
        }
        if let Some(dir_name) = p
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|s| s.to_str())
        {
            candidates.push(dir_name.to_string());
        }
    }
    for cand in candidates {
        if let Ok(parsed) = ParsedBurstId::parse(&cand) {
            return Some(parsed);
        }
    }
    None
}

fn parse_burst_xml_element_inner(
    root: &XmlElement,
    selector: Option<&BurstSelector>,
    inferred_id: Option<&ParsedBurstId>,
    numeric_stem_idx: Option<usize>,
) -> Result<BurstPhysicsMeta, BurstL2Error> {
    let target_subswath = selector
        .and_then(|s| s.subswath)
        .or_else(|| inferred_id.map(|p| p.subswath));
    let target_pol = selector
        .and_then(|s| s.polarization)
        .or_else(|| inferred_id.map(|p| p.polarization));
    let explicit_rel_id = selector.and_then(|s| s.relative_burst_id);
    let explicit_idx = selector.and_then(|s| s.burst_index);
    let explicit_time = selector.and_then(|s| s.azimuth_time);
    let target_rel_id = explicit_rel_id.or_else(|| inferred_id.map(|p| p.relative_burst_id));
    let target_idx = explicit_idx;
    let target_time = explicit_time.or_else(|| inferred_id.map(|p| p.acquisition_timestamp));
    let has_explicit_selector =
        explicit_rel_id.is_some() || explicit_idx.is_some() || explicit_time.is_some();

    let product = select_product_element(root, target_subswath, target_pol)?;

    let ads = req_child(product, "adsHeader")?;
    let platform = Platform::parse(&req_text(ads, "missionId")?)?;
    let subswath = Subswath::parse(&req_text(ads, "swath")?)?;
    let polarization = Polarization::parse(&req_text(ads, "polarisation")?)?;
    let absolute_orbit: u32 = req_text(ads, "absoluteOrbitNumber")?
        .parse()
        .map_err(|_| BurstL2Error::XmlParse("invalid absoluteOrbitNumber".to_string()))?;

    let gen = req_child(product, "generalAnnotation")?;
    let pi = req_child(gen, "productInformation")?;
    let pass_direction = PassDirection::parse(&req_text(pi, "pass")?)?;
    let range_sampling_rate = req_f64(pi, "rangeSamplingRate")?;
    let radar_frequency = req_f64(pi, "radarFrequency")?;
    let azimuth_steering_rate_deg_s = req_f64(pi, "azimuthSteeringRate")?;

    let img_ann = req_child(product, "imageAnnotation")?;
    let ii = req_child(img_ann, "imageInformation")?;
    let slant_range_time = req_f64(ii, "slantRangeTime")?;
    let azimuth_time_interval = req_f64(ii, "azimuthTimeInterval")?;

    if !range_sampling_rate.is_finite() || range_sampling_rate <= 0.0 {
        return Err(BurstL2Error::XmlParse(
            "rangeSamplingRate must be positive finite".to_string(),
        ));
    }
    if !radar_frequency.is_finite() || radar_frequency <= 0.0 {
        return Err(BurstL2Error::XmlParse(
            "radarFrequency must be positive finite".to_string(),
        ));
    }
    if !azimuth_time_interval.is_finite() || azimuth_time_interval <= 0.0 {
        return Err(BurstL2Error::XmlParse(
            "azimuthTimeInterval must be positive finite".to_string(),
        ));
    }

    let swath_timing = req_child(product, "swathTiming")?;
    let lines_per_burst: usize = req_text(swath_timing, "linesPerBurst")?
        .parse()
        .map_err(|_| BurstL2Error::XmlParse("invalid linesPerBurst".to_string()))?;
    let samples_per_burst: usize = req_text(swath_timing, "samplesPerBurst")?
        .parse()
        .map_err(|_| BurstL2Error::XmlParse("invalid samplesPerBurst".to_string()))?;
    if lines_per_burst == 0 || samples_per_burst == 0 {
        return Err(BurstL2Error::XmlParse(format!(
            "linesPerBurst and samplesPerBurst must be positive (got {lines_per_burst}x{samples_per_burst})"
        )));
    }

    let burst_list = req_child(swath_timing, "burstList")?;
    let bursts: Vec<&XmlElement> = burst_list.children_named("burst").collect();
    if bursts.is_empty() {
        return Err(BurstL2Error::XmlParse(
            "swathTiming/burstList is empty".to_string(),
        ));
    }

    let (burst_index, burst_el) = select_burst(
        &bursts,
        target_rel_id,
        target_idx,
        target_time,
        has_explicit_selector,
        numeric_stem_idx,
    )?;
    let burst_start_time = UtcTimestamp::parse(&req_text(burst_el, "azimuthTime")?)?;
    let rel_burst_id = opt_text(burst_el, "burstId").and_then(|s| s.parse::<u32>().ok());
    let first_valid_sample = parse_i32_list(&req_text(burst_el, "firstValidSample")?)?;
    let last_valid_sample = parse_i32_list(&req_text(burst_el, "lastValidSample")?)?;
    if first_valid_sample.len() != lines_per_burst || last_valid_sample.len() != lines_per_burst {
        return Err(BurstL2Error::XmlParse(format!(
            "valid sample arrays ({}, {}) do not match linesPerBurst ({lines_per_burst})",
            first_valid_sample.len(),
            last_valid_sample.len()
        )));
    }

    // Orbit list
    let orbit_list = req_child(gen, "orbitList")?;
    let mut orbit_vectors = Vec::new();
    for orb in orbit_list.children_named("orbit") {
        let time = UtcTimestamp::parse(&req_text(orb, "time")?)?;
        let pos_el = req_child(orb, "position")?;
        let vel_el = req_child(orb, "velocity")?;
        let pos = [
            req_f64(pos_el, "x")?,
            req_f64(pos_el, "y")?,
            req_f64(pos_el, "z")?,
        ];
        let vel = [
            req_f64(vel_el, "x")?,
            req_f64(vel_el, "y")?,
            req_f64(vel_el, "z")?,
        ];
        orbit_vectors.push(OrbitStateVector { time, pos, vel });
    }
    orbit_vectors.sort_by_key(|v| v.time);

    // Azimuth FM rate list (supports both modern <azimuthFmRatePolynomial> and legacy <c0><c1><c2>)
    let fm_list = req_child(gen, "azimuthFmRateList")?;
    let mut fm_rates = Vec::new();
    for fm in fm_list.children_named("azimuthFmRate") {
        let azimuth_time = UtcTimestamp::parse(&req_text(fm, "azimuthTime")?)?;
        let t0 = req_f64(fm, "t0")?;
        let coeffs = if let Some(poly_txt) = opt_text(fm, "azimuthFmRatePolynomial") {
            parse_f64_list(&poly_txt)?
        } else {
            let mut cs = Vec::new();
            for name in ["c0", "c1", "c2", "c3"] {
                if let Some(txt) = opt_text(fm, name) {
                    cs.push(parse_f64(&txt, name)?);
                }
            }
            cs
        };
        if !coeffs.is_empty() {
            fm_rates.push(AzimuthFmRate {
                azimuth_time,
                t0,
                coeffs,
            });
        }
    }
    if fm_rates.is_empty() {
        return Err(BurstL2Error::XmlParse(
            "azimuthFmRateList contains no valid polynomial records".to_string(),
        ));
    }

    // Doppler centroid estimate list
    let dc_root = req_child(product, "dopplerCentroid")?;
    let dc_list = req_child(dc_root, "dcEstimateList")?;
    let mut dc_estimates = Vec::new();
    for dc in dc_list.children_named("dcEstimate") {
        let azimuth_time = UtcTimestamp::parse(&req_text(dc, "azimuthTime")?)?;
        let t0 = req_f64(dc, "t0")?;
        let data_poly = opt_text(dc, "dataDcPolynomial")
            .map(|s| parse_f64_list(&s))
            .transpose()?
            .unwrap_or_default();
        let geometry_poly = opt_text(dc, "geometryDcPolynomial")
            .map(|s| parse_f64_list(&s))
            .transpose()?
            .unwrap_or_default();
        if !data_poly.is_empty() || !geometry_poly.is_empty() {
            dc_estimates.push(DcEstimate {
                azimuth_time,
                t0,
                data_poly,
                geometry_poly,
            });
        }
    }
    if dc_estimates.is_empty() {
        return Err(BurstL2Error::XmlParse(
            "dcEstimateList contains no valid polynomial records".to_string(),
        ));
    }

    // Geolocation grid mapped to burst-local line numbers.
    // For single-burst cropped XMLs that retain product-level line numbers, normalize to 0-based.
    let gg_root = req_child(product, "geolocationGrid")?;
    let gg_list = req_child(gg_root, "geolocationGridPointList")?;
    let mut gg_pts = Vec::new();
    for pt in gg_list.children_named("geolocationGridPoint") {
        let product_line = req_f64(pt, "line")?;
        let pixel = req_f64(pt, "pixel")?;
        let azimuth_time = UtcTimestamp::parse(&req_text(pt, "azimuthTime")?)?;
        let slant_range_time = req_f64(pt, "slantRangeTime")?;
        let lat_deg = req_f64(pt, "latitude")?;
        let lon_deg = req_f64(pt, "longitude")?;
        let height_m = req_f64(pt, "height")?;
        let incidence_angle_deg = opt_text(pt, "incidenceAngle")
            .map(|s| parse_f64(&s, "incidenceAngle"))
            .transpose()?
            .unwrap_or(34.0);
        gg_pts.push(GeoGridPoint {
            product_line,
            local_line: product_line,
            pixel,
            azimuth_time,
            slant_range_time,
            lat_deg,
            lon_deg,
            height_m,
            incidence_angle_deg,
        });
    }
    let burst_line_offset = if bursts.len() == 1 && burst_index == 0 {
        let min_l = gg_pts
            .iter()
            .map(|p| p.product_line)
            .fold(f64::INFINITY, f64::min);
        let max_l = gg_pts
            .iter()
            .map(|p| p.product_line)
            .fold(f64::NEG_INFINITY, f64::max);
        if min_l.is_finite()
            && min_l >= lines_per_burst as f64
            && max_l - min_l <= (lines_per_burst as f64) * 1.5
        {
            min_l
        } else {
            0.0
        }
    } else {
        (burst_index * lines_per_burst) as f64
    };
    for p in &mut gg_pts {
        p.local_line = p.product_line - burst_line_offset;
    }
    let geogrid = GeoGridTable::from_points(gg_pts)?;

    let burst_id = if let Some(parsed) = inferred_id {
        parsed.canonical_id.clone()
    } else if let Some(rid) = rel_burst_id {
        format!(
            "{}_{rid:06}_{}_{}_{}",
            platform.as_str(),
            subswath.as_str(),
            burst_start_time.format_compact_utc(),
            polarization.as_str()
        )
    } else {
        format!(
            "{}_B{:02}_{}_{}_{}",
            platform.as_str(),
            burst_index,
            subswath.as_str(),
            burst_start_time.format_compact_utc(),
            polarization.as_str()
        )
    };

    Ok(BurstPhysicsMeta {
        burst_id,
        relative_burst_id: rel_burst_id,
        burst_index,
        platform,
        subswath,
        polarization,
        pass_direction,
        absolute_orbit,
        lines_per_burst,
        samples_per_burst,
        burst_start_time,
        azimuth_time_interval,
        slant_range_time,
        range_sampling_rate,
        radar_frequency,
        azimuth_steering_rate_deg_s,
        first_valid_sample,
        last_valid_sample,
        orbit_vectors,
        orbit_source: "xml_annotation".to_string(),
        fm_rates,
        dc_estimates,
        geogrid,
    })
}

/// Parsed ESA POD `.EOF` orbit file including optional mission platform header.
#[derive(Debug, Clone)]
pub struct ParsedPodEof {
    pub mission: Option<Platform>,
    pub vectors: Vec<OrbitStateVector>,
}

/// Parses an ESA POD `.EOF` orbit file (`<Earth_Explorer_File><Data_Block><List_of_OSVs><OSV>`).
pub fn parse_esa_pod_eof_file(path: &Path) -> Result<Vec<OrbitStateVector>, BurstL2Error> {
    Ok(parse_esa_pod_eof_full_file(path)?.vectors)
}

/// Parses an ESA POD `.EOF` orbit file including `<Earth_Explorer_Header><Fixed_Header><Mission>`.
pub fn parse_esa_pod_eof_full_file(path: &Path) -> Result<ParsedPodEof, BurstL2Error> {
    let root = parse_xml_file(path)?;
    parse_esa_pod_eof_element(&root)
}

/// Parses an ESA POD `.EOF` XML document from a string.
pub fn parse_esa_pod_eof_str(xml: &str) -> Result<Vec<OrbitStateVector>, BurstL2Error> {
    Ok(parse_esa_pod_eof_full_str(xml)?.vectors)
}

/// Parses an ESA POD `.EOF` XML string including `<Earth_Explorer_Header><Fixed_Header><Mission>`.
pub fn parse_esa_pod_eof_full_str(xml: &str) -> Result<ParsedPodEof, BurstL2Error> {
    let root = parse_xml_str(xml, "esa_pod_eof")?;
    parse_esa_pod_eof_element(&root)
}

fn parse_esa_pod_eof_element(root: &XmlElement) -> Result<ParsedPodEof, BurstL2Error> {
    let mission = root
        .child("Earth_Explorer_Header")
        .and_then(|h| h.child("Fixed_Header"))
        .and_then(|fh| opt_text(fh, "Mission"))
        .map(|raw| {
            Platform::parse(&raw).map_err(|_| {
                BurstL2Error::XmlParse(format!("unsupported ESA POD EOF <Mission> '{raw}'"))
            })
        })
        .transpose()?;

    let db = req_child(root, "Data_Block")?;
    let list = req_child(db, "List_of_OSVs")?;
    let mut vectors = Vec::new();
    for osv in list.children_named("OSV") {
        let utc_raw = req_text(osv, "UTC")?;
        let trimmed = utc_raw.strip_prefix("UTC=").unwrap_or(&utc_raw);
        let time = UtcTimestamp::parse(trimmed)?;
        let pos = [req_f64(osv, "X")?, req_f64(osv, "Y")?, req_f64(osv, "Z")?];
        let vel = [
            req_f64(osv, "VX")?,
            req_f64(osv, "VY")?,
            req_f64(osv, "VZ")?,
        ];
        vectors.push(OrbitStateVector { time, pos, vel });
    }
    if vectors.is_empty() {
        return Err(BurstL2Error::OrbitCoverageInsufficient {
            reason: "ESA POD EOF contains zero OSV records".to_string(),
        });
    }
    vectors.sort_by_key(|v| v.time);
    Ok(ParsedPodEof { mission, vectors })
}

fn unwrap_product_content(el: &XmlElement) -> &XmlElement {
    let inner = el.child("content").unwrap_or(el);
    if inner.child("adsHeader").is_some() {
        return inner;
    }
    if let Some(nested) = inner.child("product") {
        return nested.child("content").unwrap_or(nested);
    }
    inner
}

fn product_swath_pol(el: &XmlElement) -> (Option<Subswath>, Option<Polarization>) {
    let content = unwrap_product_content(el);
    let ads = content.child("adsHeader");
    let sw = opt_text(el, "swath")
        .or_else(|| ads.and_then(|a| opt_text(a, "swath")))
        .and_then(|s| Subswath::parse(&s).ok());
    let pol = opt_text(el, "polarisation")
        .or_else(|| ads.and_then(|a| opt_text(a, "polarisation")))
        .and_then(|s| Polarization::parse(&s).ok());
    (sw, pol)
}

fn select_product_element(
    root: &XmlElement,
    target_swath: Option<Subswath>,
    target_pol: Option<Polarization>,
) -> Result<&XmlElement, BurstL2Error> {
    if root.local_name() == "product" {
        let content = unwrap_product_content(root);
        let (sw, pol) = product_swath_pol(root);
        if let Some(want) = target_swath {
            if sw.is_some_and(|got| got != want) {
                return Err(BurstL2Error::XmlParse(format!(
                    "product swath {sw:?} does not match requested {want:?}"
                )));
            }
        }
        if let Some(want) = target_pol {
            if pol.is_some_and(|got| got != want) {
                return Err(BurstL2Error::XmlParse(format!(
                    "product polarisation {pol:?} does not match requested {want:?}"
                )));
            }
        }
        return Ok(content);
    }

    let metadata = root.child("metadata").unwrap_or(root);
    let products: Vec<&XmlElement> = metadata.children_named("product").collect();
    if products.is_empty() {
        return Err(BurstL2Error::XmlParse(
            "XML contains no <product> element".to_string(),
        ));
    }

    let matching: Vec<&XmlElement> = products
        .iter()
        .copied()
        .filter(|p| {
            let (sw, pol) = product_swath_pol(p);
            let sw_ok = target_swath.is_none_or(|want| sw == Some(want));
            let pol_ok = target_pol.is_none_or(|want| pol == Some(want));
            sw_ok && pol_ok
        })
        .collect();

    let chosen = if let Some(&first) = matching.first() {
        first
    } else if target_swath.is_none() && target_pol.is_none() {
        products[0]
    } else {
        return Err(BurstL2Error::XmlParse(format!(
            "no <product> matches swath={target_swath:?} polarisation={target_pol:?}"
        )));
    };
    Ok(unwrap_product_content(chosen))
}

fn select_burst<'a>(
    bursts: &[&'a XmlElement],
    target_rel_id: Option<u32>,
    target_idx: Option<usize>,
    target_time: Option<UtcTimestamp>,
    has_explicit_selector: bool,
    numeric_stem_idx: Option<usize>,
) -> Result<(usize, &'a XmlElement), BurstL2Error> {
    if let Some(want_rid) = target_rel_id {
        if let Some((i, b)) = bursts.iter().enumerate().find(|(_, el)| {
            opt_text(el, "burstId")
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|rid| rid == want_rid)
        }) {
            return Ok((i, *b));
        }
        if has_explicit_selector {
            return Err(BurstL2Error::XmlParse(format!(
                "explicit burst selector relative_burst_id={want_rid} not found in XML"
            )));
        }
    }
    if let Some(idx) = target_idx {
        if let Some(b) = bursts.get(idx) {
            return Ok((idx, *b));
        }
        return Err(BurstL2Error::XmlParse(format!(
            "burst_index {idx} out of range (count={})",
            bursts.len()
        )));
    }
    if let Some(want_t) = target_time {
        let mut best: Option<(usize, f64)> = None;
        for (i, b) in bursts.iter().enumerate() {
            if let Some(t_str) = opt_text(b, "azimuthTime") {
                if let Ok(t) = UtcTimestamp::parse(&t_str) {
                    let dt = t.seconds_since(want_t).abs();
                    if best.is_none_or(|(_, bd)| dt < bd) {
                        best = Some((i, dt));
                    }
                }
            }
        }
        // IW burst spacing is ~2.76 s; require match within 1.5 s (half burst interval).
        if let Some((i, dt)) = best {
            if dt <= 1.5 {
                return Ok((i, bursts[i]));
            }
        }
        if has_explicit_selector {
            return Err(BurstL2Error::XmlParse(format!(
                "explicit burst selector azimuth_time={want_t} did not match any burst within 1.5 s"
            )));
        }
    }
    if !has_explicit_selector && bursts.len() == 1 {
        return Ok((0, bursts[0]));
    }
    if !has_explicit_selector && bursts.len() > 1 {
        if let Some(stem_idx) = numeric_stem_idx {
            if let Some(b) = bursts.get(stem_idx) {
                return Ok((stem_idx, *b));
            }
            return Err(BurstL2Error::XmlParse(format!(
                "inferred numeric burst stem index {stem_idx} out of range (count={})",
                bursts.len()
            )));
        }
    }
    Err(BurstL2Error::XmlParse(format!(
        "XML contains {} bursts and no selector matched (rel_id={target_rel_id:?}, idx={target_idx:?}, time={target_time:?})",
        bursts.len()
    )))
}

fn req_child<'a>(el: &'a XmlElement, name: &str) -> Result<&'a XmlElement, BurstL2Error> {
    el.child(name)
        .ok_or_else(|| BurstL2Error::XmlParse(format!("missing child <{name}> in <{}>", el.name)))
}

fn req_text(el: &XmlElement, name: &str) -> Result<String, BurstL2Error> {
    let text = req_child(el, name)?.text_content();
    if text.is_empty() {
        return Err(BurstL2Error::XmlParse(format!(
            "empty text in <{name}> under <{}>",
            el.name
        )));
    }
    Ok(text)
}

fn opt_text(el: &XmlElement, name: &str) -> Option<String> {
    let text = el.child(name)?.text_content();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn parse_f64(raw: &str, field: &str) -> Result<f64, BurstL2Error> {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .ok_or_else(|| BurstL2Error::XmlParse(format!("invalid float for {field}: '{raw}'")))
}

fn req_f64(el: &XmlElement, name: &str) -> Result<f64, BurstL2Error> {
    let raw = req_text(el, name)?;
    parse_f64(&raw, name)
}

fn parse_f64_list(raw: &str) -> Result<Vec<f64>, BurstL2Error> {
    raw.split_whitespace()
        .map(|tok| parse_f64(tok, "polynomial"))
        .collect()
}

fn parse_i32_list(raw: &str) -> Result<Vec<i32>, BurstL2Error> {
    raw.split_whitespace()
        .map(|tok| {
            tok.parse::<i32>()
                .map_err(|_| BurstL2Error::XmlParse(format!("invalid int token: '{tok}'")))
        })
        .collect()
}
