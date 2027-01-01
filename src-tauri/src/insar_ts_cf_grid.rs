//! Native pure-Rust `TimeSeriesBackend` for self-contained `insarcube-cf18-1.0`
//! (CF-1.8 NetCDF-4) data cubes.
//!
//! All HDF5 security scanning, dynamic plugin isolation verification,
//! link/VDS/filter allowlisting, unit conversion, and integer/float decoding
//! live in `insar_download::cf_grid_reader`. This module adapts those decoded
//! SI-meter payloads into the shared `TimeSeriesQueryEngine` contracts and uses
//! `insar_gis` pure-Rust projection helpers for projected CRS cubes (e.g. UTM).

use std::collections::HashMap;

use insar_download::cf_grid_reader::{
    open_cf_grid_from_workspace_bound, CfGridAxisMeta, CfGridCube, CfGridError, CfGridMetadata,
    CfGridPixelSample2d, CfGridRootAttrs, Deadline, QueryBudget,
};
use insar_gis::{
    compare_crs_compatibility, crs_linear_unit_to_meters, is_geographic_crs_spec,
    is_supported_crs_spec, is_wgs84_geographic_identity, project_point_to_wgs84_standalone,
    project_wgs84_to_crs_standalone, CrsCompatibility, ParsedCrs,
};

use crate::insar_ts_engine::{
    scrub_host_paths, wgs84_geodesic_distance_km, AuthorizedTsSource, CoherenceStats,
    CompanionGridEntry, FilesPresent, GridMetadata, QueryStatus, RawPointPayload,
    RawProfilePayload, RawProfileSample, RawWorkspaceSummary, ReferencePixelSummary,
    SensorMetadata, TemporalMetadata, TimeSeriesBackend, TsEngineError, ValidatedPointQuery,
    ValidatedProfileQuery, VelocityStatsMmYr, INV_SIGN_001, LOS_SIGN_POSITIVE_TOWARD_SATELLITE,
};

/// Native offline backend serving `AuthorizedTsSource::CfGridAsset` `.nc` cubes.
#[derive(Debug, Default, Clone, Copy)]
pub struct CfGridBackend;

impl CfGridBackend {
    pub const fn new() -> Self {
        Self
    }
}

pub(crate) fn map_cf_err(err: CfGridError) -> TsEngineError {
    TsEngineError::new(err.code, scrub_host_paths(&err.message))
}

fn crs_label_for_projection(axes: &CfGridAxisMeta) -> Result<String, TsEngineError> {
    if let Some(wkt) = axes.crs.crs_wkt.as_deref().filter(|s| !s.trim().is_empty()) {
        return Ok(wkt.to_owned());
    }
    if let Some(wkt) = axes
        .crs
        .spatial_ref
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        return Ok(wkt.to_owned());
    }
    if let Some(epsg) = axes.crs.epsg_code {
        return Ok(format!("EPSG:{epsg}"));
    }
    Err(TsEngineError::new(
        "CF_GRID_UNSUPPORTED_CRS",
        "projected CF-1.8 cube is missing crs_wkt, spatial_ref, and epsg_code",
    ))
}

pub(crate) fn native_to_wgs84(
    axes: &CfGridAxisMeta,
    x: f64,
    y: f64,
) -> Result<(f64, f64), TsEngineError> {
    if axes.crs.is_geographic {
        return Ok((y, x)); // (lat, lon)
    }
    // Prefer EPSG string when available if WKT2 is complex, then WKT1_GDAL/WKT2.
    let candidates = build_crs_candidates(axes)?;
    for spec in &candidates {
        if let Ok(Some((lon, lat))) = project_point_to_wgs84_standalone(x, y, spec) {
            return Ok((lat, lon));
        }
    }
    Err(TsEngineError::new(
        "CF_GRID_UNSUPPORTED_CRS",
        "projected cube CRS is outside built-in pure-Rust projection formulas",
    ))
}

pub(crate) fn wgs84_to_native(
    axes: &CfGridAxisMeta,
    lat: f64,
    lon: f64,
) -> Result<Option<(f64, f64)>, TsEngineError> {
    if axes.crs.is_geographic {
        return Ok(Some((lon, lat))); // (x=lon, y=lat)
    }
    let candidates = build_crs_candidates(axes)?;
    let mut saw_domain_reject = false;
    for spec in &candidates {
        match project_wgs84_to_crs_standalone(lon, lat, spec) {
            Ok(Some((x, y))) => {
                // Round-trip inverse sanity check to catch any series fold-back.
                if let Ok(Some((lon_rt, lat_rt))) = project_point_to_wgs84_standalone(x, y, spec) {
                    let dlon = (lon_rt - lon + 180.0).rem_euclid(360.0) - 180.0;
                    if dlon.abs() < 1e-4 && (lat_rt - lat).abs() < 1e-4 {
                        return Ok(Some((x, y)));
                    }
                    saw_domain_reject = true;
                } else {
                    saw_domain_reject = true;
                }
            }
            Ok(None) => continue,
            Err(_) => {
                saw_domain_reject = true;
            }
        }
    }
    if saw_domain_reject {
        // Valid built-in projection, but query point lies outside its convergence domain -> OutOfBounds!
        Ok(None)
    } else {
        Err(TsEngineError::new(
            "CF_GRID_UNSUPPORTED_CRS",
            "projected cube CRS is outside built-in pure-Rust projection formulas",
        ))
    }
}

pub(crate) fn ensure_compatible_los_sign(los_sign: &str) -> Result<(), TsEngineError> {
    if los_sign.trim() != LOS_SIGN_POSITIVE_TOWARD_SATELLITE {
        return Err(TsEngineError::new(
            INV_SIGN_001,
            format!(
                "CF-1.8 cube declares incompatible LOS sign convention '{los_sign}' (expected '{LOS_SIGN_POSITIVE_TOWARD_SATELLITE}'); refusing to return signed displacement or velocity values"
            ),
        ));
    }
    Ok(())
}

pub(crate) fn normalize_orbit_direction(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "ASCENDING" => "ASCENDING".to_owned(),
        "DESCENDING" => "DESCENDING".to_owned(),
        _ => "UNKNOWN".to_owned(),
    }
}

pub(crate) fn normalize_look_direction(raw: &str) -> String {
    match raw.trim().to_ascii_uppercase().as_str() {
        "RIGHT" => "RIGHT".to_owned(),
        "LEFT" => "LEFT".to_owned(),
        _ => "UNKNOWN".to_owned(),
    }
}

pub(crate) fn normalize_los_sign(raw: &str) -> String {
    match raw.trim() {
        LOS_SIGN_POSITIVE_TOWARD_SATELLITE => LOS_SIGN_POSITIVE_TOWARD_SATELLITE.to_owned(),
        "positive_away_from_satellite" => "positive_away_from_satellite".to_owned(),
        _ => "unknown".to_owned(),
    }
}

fn build_crs_candidates(axes: &CfGridAxisMeta) -> Result<Vec<String>, TsEngineError> {
    let mut out = Vec::new();
    if let Some(epsg) = axes.crs.epsg_code {
        out.push(format!("EPSG:{epsg}"));
    }
    if let Some(sref) = axes
        .crs
        .spatial_ref
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        out.push(sref.to_owned());
    }
    if let Some(wkt) = axes.crs.crs_wkt.as_deref().filter(|s| !s.trim().is_empty()) {
        out.push(wkt.to_owned());
    }
    if out.is_empty() {
        let _ = crs_label_for_projection(axes)?;
    }
    Ok(out)
}

fn utm_zone_from_epsg(epsg: Option<i64>) -> Option<String> {
    let code = epsg?;
    if (32601..=32660).contains(&code) {
        Some(format!("{}N", code - 32600))
    } else if (32701..=32760).contains(&code) {
        Some(format!("{}S", code - 32700))
    } else {
        None
    }
}

/// Resolved CRS candidate list built once per cube so per-pixel overlay warps
/// never rebuild or re-scan `epsg_code` / `spatial_ref` / `crs_wkt`.
pub(crate) struct CachedCfCrsProjector {
    is_geographic: bool,
    primary_idx: Option<usize>,
    parsed: Vec<ParsedCrs>,
}

impl CachedCfCrsProjector {
    pub(crate) fn from_axes(axes: &CfGridAxisMeta) -> Result<Self, TsEngineError> {
        if axes.crs.is_geographic {
            return Ok(Self {
                is_geographic: true,
                primary_idx: None,
                parsed: Vec::new(),
            });
        }
        let candidates = build_crs_candidates(axes)?;
        let mut parsed = Vec::with_capacity(candidates.len());
        for spec in &candidates {
            if let Ok(Some(crs)) = ParsedCrs::parse(spec) {
                parsed.push(crs);
            }
        }
        let (xmin, ymin, xmax, ymax) = axes.outer_bounds();
        let mid_x = 0.5 * (xmin + xmax);
        let mid_y = 0.5 * (ymin + ymax);
        let mut primary_idx = None;
        if let Ok((lat, lon)) = native_to_wgs84(axes, mid_x, mid_y) {
            for (idx, crs) in parsed.iter().enumerate() {
                if let Ok(Some((x, y))) = crs.from_wgs84(lon, lat) {
                    if let Ok((lon_rt, lat_rt)) = crs.to_wgs84(x, y) {
                        let dlon = (lon_rt - lon + 180.0).rem_euclid(360.0) - 180.0;
                        if dlon.abs() < 1e-4 && (lat_rt - lat).abs() < 1e-4 {
                            primary_idx = Some(idx);
                            break;
                        }
                    }
                }
            }
        }
        Ok(Self {
            is_geographic: false,
            primary_idx,
            parsed,
        })
    }

    pub(crate) fn wgs84_to_native(
        &self,
        lat: f64,
        lon: f64,
    ) -> Result<Option<(f64, f64)>, TsEngineError> {
        if self.is_geographic {
            return Ok(Some((lon, lat)));
        }
        let mut saw_domain_reject = false;
        let primary = self.primary_idx.into_iter();
        let rest = (0..self.parsed.len()).filter(|i| self.primary_idx != Some(*i));
        for idx in primary.chain(rest) {
            let crs = &self.parsed[idx];
            match crs.from_wgs84(lon, lat) {
                Ok(Some((x, y))) => {
                    if let Ok((lon_rt, lat_rt)) = crs.to_wgs84(x, y) {
                        let dlon = (lon_rt - lon + 180.0).rem_euclid(360.0) - 180.0;
                        if dlon.abs() < 1e-4 && (lat_rt - lat).abs() < 1e-4 {
                            return Ok(Some((x, y)));
                        }
                        saw_domain_reject = true;
                    } else {
                        saw_domain_reject = true;
                    }
                }
                Ok(None) => continue,
                Err(_) => {
                    saw_domain_reject = true;
                }
            }
        }
        if saw_domain_reject {
            Ok(None)
        } else {
            Err(TsEngineError::new(
                "CF_GRID_UNSUPPORTED_CRS",
                "projected cube CRS is outside built-in pure-Rust projection formulas",
            ))
        }
    }
}

pub(crate) fn compute_bounds_wgs84_checked(
    axes: &CfGridAxisMeta,
) -> Result<[f64; 4], TsEngineError> {
    let (xmin, ymin, xmax, ymax) = axes.outer_bounds();
    if !([xmin, ymin, xmax, ymax].iter().all(|v| v.is_finite()) && xmin < xmax && ymin < ymax) {
        return Err(TsEngineError::new(
            "CF_GRID_INVALID_BOUNDS",
            "cube native outer bounds are invalid or degenerate",
        ));
    }
    if axes.crs.is_geographic {
        let [west, south, east, north] = [xmin, ymin, xmax, ymax];
        if !(west < east
            && south < north
            && (-180.0..=180.0).contains(&west)
            && (-180.0..=180.0).contains(&east)
            && (-90.0..=90.0).contains(&south)
            && (-90.0..=90.0).contains(&north))
        {
            return Err(TsEngineError::new(
                "CF_GRID_INVALID_BOUNDS",
                "geographic CF-1.8 cube bounds are outside valid WGS84 range",
            ));
        }
        return Ok([west, south, east, north]);
    }

    // Sample all 4 outer edges uniformly (16 intervals per edge = 64 perimeter points)
    // so curved conic/Albers latitude apexes outside the 4 corners are captured accurately.
    const SEGMENTS_PER_EDGE: usize = 16;
    let mut ring: Vec<(f64, f64)> = Vec::with_capacity(SEGMENTS_PER_EDGE * 4);
    for i in 0..SEGMENTS_PER_EDGE {
        let t = i as f64 / SEGMENTS_PER_EDGE as f64;
        ring.push((xmin + t * (xmax - xmin), ymin));
    }
    for i in 0..SEGMENTS_PER_EDGE {
        let t = i as f64 / SEGMENTS_PER_EDGE as f64;
        ring.push((xmax, ymin + t * (ymax - ymin)));
    }
    for i in 0..SEGMENTS_PER_EDGE {
        let t = i as f64 / SEGMENTS_PER_EDGE as f64;
        ring.push((xmax - t * (xmax - xmin), ymax));
    }
    for i in 0..SEGMENTS_PER_EDGE {
        let t = i as f64 / SEGMENTS_PER_EDGE as f64;
        ring.push((xmin, ymax - t * (ymax - ymin)));
    }

    let mut west = f64::INFINITY;
    let mut south = f64::INFINITY;
    let mut east = f64::NEG_INFINITY;
    let mut north = f64::NEG_INFINITY;
    let mut prev_pt: Option<(f64, f64)> = None;
    let mut first_pt: Option<(f64, f64)> = None;
    let mut max_step_lon = 0.0_f64;
    let mut max_step_lat = 0.0_f64;

    for (cx, cy) in ring {
        let (lat, lon) = native_to_wgs84(axes, cx, cy)?;
        if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) {
            return Err(TsEngineError::new(
                "CF_GRID_INVALID_BOUNDS",
                "projected cube perimeter transformed to non-finite WGS84 coordinates",
            ));
        }
        if let Some((plon, plat)) = prev_pt {
            let dlon = (lon - plon).abs();
            if dlon > 180.0 {
                return Err(TsEngineError::new(
                    "CF_GRID_ANTIMERIDIAN_UNSUPPORTED",
                    "projected CF-1.8 cube crosses the antimeridian and cannot be rendered as a single planar overlay",
                ));
            }
            max_step_lon = max_step_lon.max(dlon);
            max_step_lat = max_step_lat.max((lat - plat).abs());
        } else {
            first_pt = Some((lon, lat));
        }
        prev_pt = Some((lon, lat));
        west = west.min(lon);
        east = east.max(lon);
        south = south.min(lat);
        north = north.max(lat);
    }
    if let (Some((flon, flat)), Some((plon, plat))) = (first_pt, prev_pt) {
        let dlon = (flon - plon).abs();
        if dlon > 180.0 {
            return Err(TsEngineError::new(
                "CF_GRID_ANTIMERIDIAN_UNSUPPORTED",
                "projected CF-1.8 cube crosses the antimeridian and cannot be rendered as a single planar overlay",
            ));
        }
        max_step_lon = max_step_lon.max(dlon);
        max_step_lat = max_step_lat.max((flat - plat).abs());
    }
    // Expand slightly by half the max adjacent perimeter step (capped at 1 deg)
    // so curved conic/TM extrema between discrete edge samples are enclosed.
    let pad_lon = (0.5 * max_step_lon).min(1.0);
    let pad_lat = (0.5 * max_step_lat).min(1.0);
    west = (west - pad_lon).max(-180.0);
    east = (east + pad_lon).min(180.0);
    south = (south - pad_lat).max(-90.0);
    north = (north + pad_lat).min(90.0);
    if !(west.is_finite()
        && south.is_finite()
        && east.is_finite()
        && north.is_finite()
        && west < east
        && south < north)
    {
        return Err(TsEngineError::new(
            "CF_GRID_INVALID_BOUNDS",
            "projected cube WGS84 perimeter bounds are degenerate",
        ));
    }
    if (east - west) > 180.0 {
        return Err(TsEngineError::new(
            "CF_GRID_ANTIMERIDIAN_UNSUPPORTED",
            "projected CF-1.8 cube spans more than 180 degrees longitude",
        ));
    }
    Ok([west, south, east, north])
}

pub(crate) fn compute_bounds_wgs84(axes: &CfGridAxisMeta) -> Option<[f64; 4]> {
    compute_bounds_wgs84_checked(axes).ok()
}

fn files_present_from_meta(meta: &CfGridMetadata) -> FilesPresent {
    FilesPresent {
        velocity_h5: meta.layers.velocity,
        timeseries_h5: true,
        timeseries_base_h5: false,
        temporal_coherence_h5: meta.layers.temp_coh,
        mask_h5: meta.layers.valid_mask,
        geometry_h5: meta.layers.dem_height,
    }
}

fn parse_numeric_epsg_shorthand(spec: &str) -> Option<i64> {
    let trimmed = spec.trim();
    let upper = trimmed.to_ascii_uppercase();
    let digits = upper.strip_prefix("EPSG:")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<i64>().ok()
}

fn extract_top_level_epsg_from_wkt(wkt: &str) -> Option<i64> {
    let trimmed = wkt.trim();
    let open = trimmed.find('[')?;
    let bytes = trimmed.as_bytes();
    let mut depth = 0usize;
    let mut quote = None;
    let mut close = None;
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'[' {
            depth += 1;
        } else if b == b']' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                close = Some(i);
                break;
            }
        }
    }
    let inner = &trimmed[open + 1..close?];
    let inner_bytes = inner.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    depth = 0;
    quote = None;
    for (i, &b) in inner_bytes.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'[' || b == b'(' {
            depth += 1;
        } else if b == b']' || b == b')' {
            depth = depth.saturating_sub(1);
        } else if b == b',' && depth == 0 {
            parts.push(inner[start..i].trim());
            start = i + 1;
        }
    }
    parts.push(inner[start..].trim());
    for part in parts.iter().rev() {
        let upper = part.to_ascii_uppercase();
        let after_kw = if let Some(rest) = upper.strip_prefix("AUTHORITY") {
            Some(&part[part.len() - rest.len()..])
        } else {
            upper
                .strip_prefix("ID")
                .map(|rest| &part[part.len() - rest.len()..])
        };
        let Some(rest) = after_kw else { continue };
        let rest_t = rest.trim_start();
        if !rest_t.starts_with('[') || !rest_t.ends_with(']') {
            continue;
        }
        let body = &rest_t[1..rest_t.len() - 1];
        let mut fields = body.split(',');
        let auth = fields
            .next()
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').trim())?;
        let code_raw = fields
            .next()
            .map(|s| s.trim().trim_matches('"').trim_matches('\'').trim())?;
        if auth.eq_ignore_ascii_case("EPSG") {
            return code_raw.parse::<i64>().ok();
        }
    }
    None
}

pub(crate) fn validate_crs_semantic_consistency(
    axes: &CfGridAxisMeta,
) -> Result<(), TsEngineError> {
    let candidates = build_crs_candidates(axes)?;
    if axes.crs.is_geographic {
        for spec in &candidates {
            match is_wgs84_geographic_identity(spec) {
                Ok(true) => {}
                Ok(false) | Err(_) => {
                    return Err(TsEngineError::new(
                        "CF_GRID_CRS_CONFLICT",
                        "geographic CF-1.8 cube CRS specs must all match WGS84 (EPSG:4326) identity",
                    ));
                }
            }
        }
        return Ok(());
    }
    let mut supported_specs = Vec::new();
    let mut skipped_epsg_codes: Vec<i64> = Vec::new();
    let mut has_verified_projected_wkt = false;
    for spec in &candidates {
        if let Ok(true) = is_geographic_crs_spec(spec) {
            return Err(TsEngineError::new(
                "CF_GRID_CRS_CONFLICT",
                "projected (y, x) CF-1.8 cube cannot declare a geographic CRS spec",
            ));
        }
        match is_supported_crs_spec(spec) {
            Ok(true) => {
                // CF-1.8 reader enforces projected y/x units in meters; reject any
                // projected CRS whose axis linear unit is not meters (e.g. km/feet).
                match crs_linear_unit_to_meters(spec) {
                    Ok(Some(m_per_unit)) if (m_per_unit - 1.0).abs() > 1e-9 => {
                        return Err(TsEngineError::new(
                            "CF_GRID_CRS_CONFLICT",
                            format!(
                                "projected cube CRS linear axis unit ({m_per_unit} m/unit) disagrees with CF y/x units in meters"
                            ),
                        ));
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => {
                        return Err(TsEngineError::new(
                            "CF_GRID_CRS_CONFLICT",
                            "projected cube CRS is missing valid linear axis unit metadata",
                        ));
                    }
                }
                if parse_numeric_epsg_shorthand(spec).is_none() {
                    has_verified_projected_wkt = true;
                }
                supported_specs.push(spec.as_str());
            }
            Ok(false) => {
                if let Some(code) = parse_numeric_epsg_shorthand(spec) {
                    // Valid numeric EPSG shorthand outside built-in formulas (e.g. EPSG:5070):
                    // allow skipping ONLY when a verified matching projected WKT is present.
                    skipped_epsg_codes.push(code);
                } else {
                    return Err(TsEngineError::new(
                        "CF_GRID_UNSUPPORTED_CRS",
                        "projected CF-1.8 cube WKT cannot be verified by built-in pure-Rust projection formulas",
                    ));
                }
            }
            Err(e) => {
                return Err(TsEngineError::new(
                    "CF_GRID_CRS_CONFLICT",
                    format!("malformed CRS metadata spec: {e}"),
                ));
            }
        }
    }
    if supported_specs.is_empty() {
        return Err(TsEngineError::new(
            "CF_GRID_UNSUPPORTED_CRS",
            "projected CF-1.8 cube has no CRS spec supported by built-in pure-Rust projection formulas",
        ));
    }
    if let Some(&first_epsg) = skipped_epsg_codes.first() {
        if !has_verified_projected_wkt {
            return Err(TsEngineError::new(
                "CF_GRID_UNSUPPORTED_CRS",
                "projected CF-1.8 cube declares an unsupported numeric EPSG shorthand without a verified projected WKT",
            ));
        }
        if skipped_epsg_codes.iter().any(|&c| c != first_epsg) {
            return Err(TsEngineError::new(
                "CF_GRID_CRS_CONFLICT",
                "projected cube declares conflicting numeric EPSG shorthand codes",
            ));
        }
        if let Some(declared_epsg) = axes.crs.epsg_code {
            if declared_epsg != first_epsg {
                return Err(TsEngineError::new(
                    "CF_GRID_CRS_CONFLICT",
                    format!(
                        "projected cube epsg_code ({declared_epsg}) disagrees with EPSG shorthand ({first_epsg})"
                    ),
                ));
            }
        }
        for &spec in &supported_specs {
            if parse_numeric_epsg_shorthand(spec).is_none() {
                if let Some(wkt_epsg) = extract_top_level_epsg_from_wkt(spec) {
                    if wkt_epsg != first_epsg {
                        return Err(TsEngineError::new(
                            "CF_GRID_CRS_CONFLICT",
                            format!(
                                "projected cube EPSG shorthand ({first_epsg}) disagrees with verified WKT top-level EPSG ({wkt_epsg})"
                            ),
                        ));
                    }
                }
            }
        }
    }
    if supported_specs.len() >= 2 {
        let base = supported_specs[0];
        for &other in &supported_specs[1..] {
            match compare_crs_compatibility(base, other) {
                CrsCompatibility::Compatible | CrsCompatibility::Unsupported(_) => {}
                CrsCompatibility::Incompatible(reason) => {
                    return Err(TsEngineError::new(
                        "CF_GRID_CRS_CONFLICT",
                        format!("CRS metadata specs disagree semantically: {reason}"),
                    ));
                }
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_cross_system_reference_coords(
    root: &CfGridRootAttrs,
    axes: &CfGridAxisMeta,
) -> Result<(), TsEngineError> {
    if let (Some(lat), Some(lon), Some(ry_m), Some(rx_m)) = (
        root.reference_lat,
        root.reference_lon,
        root.reference_y_m,
        root.reference_x_m,
    ) {
        let (expected_rc, actual_rc) = if axes.crs.is_geographic {
            (
                axes.native_xy_to_row_col(lon, lat),
                axes.native_xy_to_row_col(rx_m, ry_m),
            )
        } else {
            let projected = wgs84_to_native(axes, lat, lon)?;
            let exp_rc = projected.and_then(|(x, y)| axes.native_xy_to_row_col(x, y));
            (exp_rc, axes.native_xy_to_row_col(rx_m, ry_m))
        };
        match (expected_rc, actual_rc) {
            (Some(exp), Some(act)) if exp == act => {}
            (None, None) => {
                return Err(TsEngineError::new(
                    "CF_GRID_INVALID_METADATA",
                    "reference_lat/lon and reference_y/x are both outside cube bounds and cannot be verified",
                ));
            }
            _ => {
                return Err(TsEngineError::new(
                    "CF_GRID_INVALID_METADATA",
                    "reference_lat/lon disagrees with reference_y/x after CRS projection",
                ));
            }
        }
    }
    if let (Some(rr), Some(rc)) = (root.reference_row, root.reference_col) {
        if !axes.crs.is_geographic && root.reference_y_m.is_none() {
            if let (Some(lat), Some(lon)) = (root.reference_lat, root.reference_lon) {
                let Some((x, y)) = wgs84_to_native(axes, lat, lon)? else {
                    return Err(TsEngineError::new(
                        "CF_GRID_INVALID_METADATA",
                        "reference_lat/lon is outside projected cube domain",
                    ));
                };
                let Some((cr, cc)) = axes.native_xy_to_row_col(x, y) else {
                    return Err(TsEngineError::new(
                        "CF_GRID_INVALID_METADATA",
                        "reference_lat/lon falls outside cube bounds",
                    ));
                };
                if (cr as i64) != rr || (cc as i64) != rc {
                    return Err(TsEngineError::new(
                        "CF_GRID_INVALID_METADATA",
                        format!(
                            "reference_row/col ({rr}, {rc}) contradicts reference_lat/lon ({cr}, {cc})"
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn open_source(source: &AuthorizedTsSource) -> Result<CfGridCube, TsEngineError> {
    let AuthorizedTsSource::CfGridAsset {
        workspace_root,
        rel_path,
        #[cfg(unix)]
        root_dev_ino,
        ..
    } = source
    else {
        return Err(TsEngineError::new(
            "INVALID_SOURCE_SELECTOR",
            "CfGridBackend received a non-CF-grid time-series source",
        ));
    };
    #[cfg(unix)]
    let expected_root = *root_dev_ino;
    #[cfg(not(unix))]
    let expected_root = None;
    let cube = open_cf_grid_from_workspace_bound(workspace_root, rel_path, expected_root)
        .map_err(map_cf_err)?;
    validate_crs_semantic_consistency(&cube.metadata().axes)?;
    validate_cross_system_reference_coords(&cube.metadata().root, &cube.metadata().axes)?;
    Ok(cube)
}

type ResolvedTarget = (
    Option<(usize, usize)>,
    Option<i64>,
    Option<i64>,
    Option<f64>,
    Option<f64>,
);

fn resolve_target_row_col(
    axes: &CfGridAxisMeta,
    req: &ValidatedPointQuery,
) -> Result<ResolvedTarget, TsEngineError> {
    if let (Some(r), Some(c)) = (req.row, req.col) {
        if r < 0 || c < 0 || (r as usize) >= axes.n_rows || (c as usize) >= axes.n_cols {
            return Ok((None, Some(r), Some(c), None, None));
        }
        let (ru, cu) = (r as usize, c as usize);
        let (lat, lon) = native_to_wgs84(axes, axes.x_centers[cu], axes.y_centers[ru])?;
        return Ok((Some((ru, cu)), Some(r), Some(c), Some(lat), Some(lon)));
    }
    if let (Some(lat), Some(lon)) = (req.lat, req.lon) {
        let Some((x, y)) = wgs84_to_native(axes, lat, lon)? else {
            return Ok((None, None, None, Some(lat), Some(lon)));
        };
        match axes.native_xy_to_row_col(x, y) {
            Some((ru, cu)) => {
                let (clat, clon) = native_to_wgs84(axes, axes.x_centers[cu], axes.y_centers[ru])?;
                Ok((
                    Some((ru, cu)),
                    Some(ru as i64),
                    Some(cu as i64),
                    Some(clat),
                    Some(clon),
                ))
            }
            None => Ok((None, None, None, Some(lat), Some(lon))),
        }
    } else {
        Err(TsEngineError::new(
            "INVALID_COORDS",
            "provide either (lat, lon) or (row, col)",
        ))
    }
}

const MAX_BRESENHAM_STEPS: usize = 4_096;

fn bresenham_line_bounded(r0: i64, c0: i64, r1: i64, c1: i64) -> Option<Vec<(i64, i64)>> {
    let dr_abs = (r1 - r0).abs();
    let dc_abs = (c1 - c0).abs();
    let exact_span = dr_abs.max(dc_abs).checked_add(1)?;
    if (exact_span as usize) > MAX_BRESENHAM_STEPS {
        return None;
    }
    let mut out = Vec::with_capacity(exact_span as usize);
    let mut r = r0;
    let mut c = c0;
    let dc = -dc_abs;
    let sr = if r0 < r1 { 1 } else { -1 };
    let sc = if c0 < c1 { 1 } else { -1 };
    let mut err = dr_abs + dc;
    let max_steps = exact_span.saturating_mul(2).saturating_add(4) as usize;
    for _ in 0..max_steps {
        out.push((r, c));
        if r == r1 && c == c1 {
            return Some(out);
        }
        let e2 = 2 * err;
        if e2 >= dc {
            err += dc;
            r += sr;
        }
        if e2 <= dr_abs {
            err += dr_abs;
            c += sc;
        }
    }
    None
}

fn recompute_ols_linear_velocity_m_yr(
    time_days: &[f64],
    values_m: &[f64],
) -> (Option<f64>, Option<f64>) {
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(time_days.len().min(values_m.len()));
    for (&td, &vm) in time_days.iter().zip(values_m.iter()) {
        let ty = td / 365.25;
        if ty.is_finite() && vm.is_finite() {
            pts.push((ty, vm));
        }
    }
    let n = pts.len();
    if n < 2 {
        return (None, None);
    }
    let t_mean = pts.iter().map(|p| p.0).sum::<f64>() / (n as f64);
    let y_mean = pts.iter().map(|p| p.1).sum::<f64>() / (n as f64);
    let mut t_denom = 0.0;
    let mut num = 0.0;
    for &(t, y) in &pts {
        let dt = t - t_mean;
        t_denom += dt * dt;
        num += dt * (y - y_mean);
    }
    if !t_denom.is_finite() || t_denom <= 0.0 {
        return (None, None);
    }
    let slope = num / t_denom;
    let vel = slope
        .is_finite()
        .then_some(if slope == 0.0 { 0.0 } else { slope });
    let vstd = if n >= 3 {
        let rss: f64 = pts
            .iter()
            .map(|&(t, y)| {
                let r = y - (y_mean + (t - t_mean) * slope);
                r * r
            })
            .sum();
        let dof = (n - 2) as f64;
        let se = (rss / (dof * t_denom)).max(0.0).sqrt();
        se.is_finite().then_some(if se == 0.0 { 0.0 } else { se })
    } else {
        None
    };
    (vel, vstd)
}

fn estimate_pixel_size_m(axes: &CfGridAxisMeta) -> f64 {
    if !axes.crs.is_geographic {
        return ((axes.dx.abs() + axes.dy.abs()) * 0.5).max(1.0);
    }
    let mid_lat = axes.y_centers.get(axes.n_rows / 2).copied().unwrap_or(0.0);
    let mid_lon = axes.x_centers.get(axes.n_cols / 2).copied().unwrap_or(0.0);
    let dx_m =
        wgs84_geodesic_distance_km(mid_lat, mid_lon, mid_lat, mid_lon + axes.dx.abs()) * 1000.0;
    let dy_m =
        wgs84_geodesic_distance_km(mid_lat, mid_lon, mid_lat + axes.dy.abs(), mid_lon) * 1000.0;
    ((dx_m + dy_m) * 0.5).max(1.0)
}

impl TimeSeriesBackend for CfGridBackend {
    fn fetch_point(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedPointQuery,
    ) -> Result<RawPointPayload, TsEngineError> {
        let deadline = Deadline::new_query().map_err(map_cf_err)?;
        let mut budget = QueryBudget::new();
        let cube = open_source(source)?;
        let meta = cube.metadata();
        let axes = &meta.axes;
        let root = &meta.root;
        ensure_compatible_los_sign(&root.los_sign)?;

        let (resolved_rc, row_opt, col_opt, lat_opt, lon_opt) = resolve_target_row_col(axes, req)?;
        let ref_rc = cube.resolve_ref_row_col();
        let (ref_lat, ref_lon) = match ref_rc {
            Some((ry, rx))
                if ry >= 0
                    && rx >= 0
                    && (ry as usize) < axes.n_rows
                    && (rx as usize) < axes.n_cols =>
            {
                let (la, lo) = native_to_wgs84(
                    axes,
                    axes.x_centers[rx as usize],
                    axes.y_centers[ry as usize],
                )?;
                (Some(la), Some(lo))
            }
            _ => (root.reference_lat, root.reference_lon),
        };

        let Some((row, col)) = resolved_rc else {
            return Ok(RawPointPayload {
                status: QueryStatus::OutOfBounds,
                row: row_opt,
                col: col_opt,
                lat: lat_opt,
                lon: lon_opt,
                los_sign: Some(normalize_los_sign(&root.los_sign)),
                los_sign_explicit: true,
                wavelength_m: Some(root.wavelength_m),
                orbit_direction: Some(normalize_orbit_direction(&root.orbit_direction)),
                reference_date: Some(root.reference_date_yyyymmdd.clone()),
                reference_y: ref_rc.map(|(r, _)| r),
                reference_x: ref_rc.map(|(_, c)| c),
                reference_lat: ref_lat,
                reference_lon: ref_lon,
                ref_ts_value_m: None,
                ref_temporal_coherence: None,
                ref_dem_height_m: None,
                ref_date_found: axes
                    .dates_yyyymmdd
                    .iter()
                    .any(|d| d == &root.reference_date_yyyymmdd),
                ref_ts_nonfinite: false,
                ref_tcoh_nonfinite: false,
                ref_dem_nonfinite: false,
                ref_masked: None,
                ref_missing_or_oob: None,
                has_mask: meta.layers.valid_mask,
                compare_reference_applied: false,
                velocity_m_yr: None,
                velocity_std_m_yr: None,
                temporal_coherence: None,
                dem_height_m: None,
                dates: Vec::new(),
                raw_m: Vec::new(),
                corrected_m: Vec::new(),
                n_rows: Some(axes.n_rows as i64),
                n_cols: Some(axes.n_cols as i64),
            });
        };

        let series = cube
            .read_point_series_with_budget(row, col, &deadline, &mut budget)
            .map_err(map_cf_err)?;
        let mut compare_applied = false;
        let mut corrected_m = series.values_m.clone();
        let mut eff_ref_y = series.ref_row;
        let mut eff_ref_x = series.ref_col;
        let mut eff_ref_lat = ref_lat;
        let mut eff_ref_lon = ref_lon;
        let mut eff_ref_ts_value_m = series.ref_ts_value_m;
        let mut eff_ref_temporal_coherence = series.ref_temporal_coherence;
        let mut eff_ref_dem_height_m = series.ref_dem_height_m;
        let mut eff_ref_ts_nonfinite = series.ref_ts_nonfinite;
        let mut eff_ref_tcoh_nonfinite = series.ref_tcoh_nonfinite;
        let mut eff_ref_dem_nonfinite = series.ref_dem_nonfinite;
        let mut eff_ref_masked = series.ref_masked;
        let mut eff_ref_missing_or_oob = series.ref_missing_or_oob;
        let mut eff_velocity_m_yr = series.velocity_m_yr;
        let mut eff_velocity_std_m_yr = series.velocity_std_m_yr;

        if let (Some(clat), Some(clon)) = (req.compare_ref_lat, req.compare_ref_lon) {
            let Some((cx, cy)) = wgs84_to_native(axes, clat, clon)? else {
                return Err(TsEngineError::new(
                    "INV-BOUNDS-007",
                    "compare_ref coordinates are outside CF-1.8 cube projection domain",
                ));
            };
            let Some((cr, cc)) = axes.native_xy_to_row_col(cx, cy) else {
                return Err(TsEngineError::new(
                    "INV-BOUNDS-007",
                    "compare_ref coordinates are outside CF-1.8 cube bounds",
                ));
            };
            let ref_series = cube
                .read_point_series_with_budget(cr, cc, &deadline, &mut budget)
                .map_err(map_cf_err)?;
            if !ref_series.valid {
                return Err(TsEngineError::new(
                    "INVALID_COMPARE_REFERENCE",
                    "compare_ref pixel is masked or contains non-finite values",
                ));
            }
            for (v, r) in corrected_m.iter_mut().zip(ref_series.values_m.iter()) {
                *v -= *r;
            }
            let (recomp_vel, recomp_std) =
                recompute_ols_linear_velocity_m_yr(&axes.time_days, &corrected_m);
            eff_velocity_m_yr = recomp_vel;
            eff_velocity_std_m_yr = recomp_std;
            compare_applied = true;
            eff_ref_y = Some(cr as i64);
            eff_ref_x = Some(cc as i64);
            let (rla, rlo) = native_to_wgs84(axes, axes.x_centers[cc], axes.y_centers[cr])?;
            eff_ref_lat = Some(rla);
            eff_ref_lon = Some(rlo);
            eff_ref_ts_value_m = series.ref_date_found.then_some(0.0);
            eff_ref_ts_nonfinite = false;
            eff_ref_temporal_coherence = ref_series.temporal_coherence;
            eff_ref_tcoh_nonfinite =
                meta.layers.temp_coh && ref_series.temporal_coherence.is_none();
            eff_ref_dem_height_m = ref_series.dem_height_m;
            eff_ref_dem_nonfinite = meta.layers.dem_height && ref_series.dem_height_m.is_none();
            eff_ref_masked = ref_series.masked;
            eff_ref_missing_or_oob = false;
        }

        let status = if series.valid {
            QueryStatus::Ok
        } else {
            QueryStatus::MaskedNodata
        };

        Ok(RawPointPayload {
            status,
            row: row_opt,
            col: col_opt,
            lat: lat_opt,
            lon: lon_opt,
            los_sign: Some(normalize_los_sign(&root.los_sign)),
            los_sign_explicit: true,
            wavelength_m: Some(root.wavelength_m),
            orbit_direction: Some(normalize_orbit_direction(&root.orbit_direction)),
            reference_date: Some(root.reference_date_yyyymmdd.clone()),
            reference_y: eff_ref_y,
            reference_x: eff_ref_x,
            reference_lat: eff_ref_lat,
            reference_lon: eff_ref_lon,
            ref_ts_value_m: eff_ref_ts_value_m,
            ref_temporal_coherence: eff_ref_temporal_coherence,
            ref_dem_height_m: eff_ref_dem_height_m,
            ref_date_found: series.ref_date_found,
            ref_ts_nonfinite: eff_ref_ts_nonfinite,
            ref_tcoh_nonfinite: eff_ref_tcoh_nonfinite,
            ref_dem_nonfinite: eff_ref_dem_nonfinite,
            ref_masked: Some(eff_ref_masked),
            ref_missing_or_oob: Some(eff_ref_missing_or_oob),
            has_mask: meta.layers.valid_mask,
            compare_reference_applied: compare_applied,
            velocity_m_yr: eff_velocity_m_yr,
            velocity_std_m_yr: eff_velocity_std_m_yr,
            temporal_coherence: series.temporal_coherence,
            dem_height_m: series.dem_height_m,
            dates: series.dates_yyyymmdd,
            raw_m: series.values_m,
            corrected_m,
            n_rows: Some(axes.n_rows as i64),
            n_cols: Some(axes.n_cols as i64),
        })
    }

    fn fetch_profile(
        &self,
        source: &AuthorizedTsSource,
        req: &ValidatedProfileQuery,
    ) -> Result<RawProfilePayload, TsEngineError> {
        let deadline = Deadline::new_query().map_err(map_cf_err)?;
        let mut budget = QueryBudget::new();
        let cube = open_source(source)?;
        let meta = cube.metadata();
        let axes = &meta.axes;
        let root = &meta.root;
        ensure_compatible_los_sign(&root.los_sign)?;

        let epoch_idx = match req.epoch_date.as_deref() {
            Some(ed) => axes
                .dates_yyyymmdd
                .iter()
                .position(|d| d == ed)
                .ok_or_else(|| {
                    TsEngineError::new(
                        "INVALID_EPOCH_DATE",
                        format!("epoch_date '{ed}' is not present in CF-1.8 cube time axis"),
                    )
                })?,
            None => axes.n_time - 1,
        };
        let epoch_date = axes.dates_yyyymmdd[epoch_idx].clone();

        let n = req.n_samples;
        let px_m = estimate_pixel_size_m(axes);
        let half_swath_px = if req.swath_width_m > 0.0 {
            ((req.swath_width_m * 0.5) / px_m).round() as i64
        } else {
            0
        };
        let effective_swath_width_m = if half_swath_px > 0 {
            (half_swath_px * 2 + 1) as f64 * px_m
        } else {
            0.0
        };

        let mut any_oob = false;
        let mut sample_coords: Vec<(usize, f64, f64, i64, i64)> = Vec::with_capacity(n);
        for i in 0..n {
            deadline.check().map_err(map_cf_err)?;
            let t = if n > 1 {
                (i as f64) / ((n - 1) as f64)
            } else {
                0.0
            };
            let lat = req.start_lat + (req.end_lat - req.start_lat) * t;
            let lon = req.start_lon + (req.end_lon - req.start_lon) * t;
            match wgs84_to_native(axes, lat, lon)? {
                Some((x, y)) => match axes.native_xy_to_row_col(x, y) {
                    Some((r, c)) => sample_coords.push((i, lat, lon, r as i64, c as i64)),
                    None => {
                        any_oob = true;
                        sample_coords.push((i, lat, lon, -1, -1));
                    }
                },
                None => {
                    any_oob = true;
                    sample_coords.push((i, lat, lon, -1, -1));
                }
            }
        }

        // Compute perpendicular pixel offset direction for swath averaging.
        let (dr_perp, dc_perp) = if let (Some(first), Some(last)) = (
            sample_coords.iter().find(|s| s.3 >= 0),
            sample_coords.iter().rev().find(|s| s.3 >= 0),
        ) {
            let dr = (last.3 - first.3) as f64;
            let dc = (last.4 - first.4) as f64;
            let len = dr.hypot(dc);
            if len > 0.0 {
                (-dc / len, dr / len)
            } else {
                (0.0, 1.0)
            }
        } else {
            (0.0, 1.0)
        };

        // Collect ALL unique in-bounds coordinates across samples, swath windows,
        // and the 1-px Bresenham transect so HDF5 is called ONCE under a single
        // shared Deadline and cumulative chunk-decompression QueryBudget.
        let mut coord_to_idx: HashMap<(usize, usize), usize> = HashMap::new();
        let mut unique_coords: Vec<(usize, usize)> = Vec::new();
        let mut intern = |rc: (usize, usize)| -> usize {
            if let Some(&idx) = coord_to_idx.get(&rc) {
                idx
            } else {
                let idx = unique_coords.len();
                unique_coords.push(rc);
                coord_to_idx.insert(rc, idx);
                idx
            }
        };

        let mut sample_slots: Vec<Vec<usize>> = Vec::with_capacity(n);
        for &(_, _, _, row, col) in &sample_coords {
            if row < 0 || col < 0 {
                sample_slots.push(Vec::new());
                continue;
            }
            if half_swath_px <= 0 {
                sample_slots.push(vec![intern((row as usize, col as usize))]);
            } else {
                let mut win = Vec::new();
                for k in -half_swath_px..=half_swath_px {
                    let rr = (row as f64 + dr_perp * k as f64).round() as i64;
                    let cc = (col as f64 + dc_perp * k as f64).round() as i64;
                    if rr >= 0
                        && cc >= 0
                        && (rr as usize) < axes.n_rows
                        && (cc as usize) < axes.n_cols
                    {
                        win.push(intern((rr as usize, cc as usize)));
                    }
                }
                sample_slots.push(win);
            }
        }

        let bresenham_slots: Vec<(usize, usize, usize)> = if let (Some(first), Some(last)) = (
            sample_coords.first().filter(|s| s.3 >= 0),
            sample_coords.last().filter(|s| s.3 >= 0),
        ) {
            bresenham_line_bounded(first.3, first.4, last.3, last.4)
                .map(|line| {
                    line.into_iter()
                        .filter(|&(r, c)| {
                            r >= 0
                                && c >= 0
                                && (r as usize) < axes.n_rows
                                && (c as usize) < axes.n_cols
                        })
                        .map(|(r, c)| {
                            let ru = r as usize;
                            let cu = c as usize;
                            (ru, cu, intern((ru, cu)))
                        })
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let unique_vals = cube
            .read_profile_pixels_with_budget(epoch_idx, &unique_coords, &deadline, &mut budget)
            .map_err(map_cf_err)?;

        let mut samples = Vec::with_capacity(n);
        for (&(idx, lat, lon, row, col), slots) in sample_coords.iter().zip(sample_slots.iter()) {
            if row < 0 || col < 0 || slots.is_empty() {
                samples.push(RawProfileSample {
                    index: idx,
                    lat,
                    lon,
                    row,
                    col,
                    valid: false,
                    velocity_m_yr: None,
                    velocity_std_m_yr: None,
                    cumulative_disp_m: None,
                    temporal_coherence: None,
                    dem_height_m: None,
                });
                continue;
            }
            if half_swath_px <= 0 {
                let v = unique_vals[slots[0]];
                samples.push(RawProfileSample {
                    index: idx,
                    lat,
                    lon,
                    row,
                    col,
                    valid: v.valid,
                    velocity_m_yr: v.velocity_m_yr,
                    velocity_std_m_yr: v.velocity_std_m_yr,
                    cumulative_disp_m: v.cumulative_disp_m,
                    temporal_coherence: v.temporal_coherence,
                    dem_height_m: v.dem_height_m,
                });
            } else {
                let mean_opt = |f: fn(&CfGridPixelSample2d) -> Option<f64>| {
                    let mut sum = 0.0;
                    let mut cnt = 0usize;
                    for &slot in slots {
                        let item = &unique_vals[slot];
                        if item.valid {
                            if let Some(v) = f(item).filter(|x| x.is_finite()) {
                                sum += v;
                                cnt += 1;
                            }
                        }
                    }
                    (cnt > 0).then_some(sum / (cnt as f64))
                };
                let cum = mean_opt(|s| s.cumulative_disp_m);
                let vel = mean_opt(|s| s.velocity_m_yr);
                let vstd = mean_opt(|s| s.velocity_std_m_yr);
                let tcoh = mean_opt(|s| s.temporal_coherence);
                let dem = mean_opt(|s| s.dem_height_m);
                let valid = cum.is_some();
                samples.push(RawProfileSample {
                    index: idx,
                    lat,
                    lon,
                    row,
                    col,
                    valid,
                    velocity_m_yr: vel,
                    velocity_std_m_yr: vstd,
                    cumulative_disp_m: cum,
                    temporal_coherence: tcoh,
                    dem_height_m: dem,
                });
            }
        }

        // Compute true 1-px Bresenham segment gradient across in-bounds transect segments.
        let mut max_seg_grad_mm_per_px: Option<f64> = None;
        let mut prev: Option<(usize, usize, f64)> = None;
        for &(r, c, slot) in &bresenham_slots {
            let v = &unique_vals[slot];
            if let (true, Some(d_m)) = (v.valid, v.cumulative_disp_m) {
                let d_mm = d_m * 1000.0;
                if let Some((pr, pc, pd_mm)) = prev {
                    let d_px = (((r as f64 - pr as f64).powi(2))
                        + ((c as f64 - pc as f64).powi(2)))
                    .sqrt();
                    if d_px > 0.0 {
                        let grad = (d_mm - pd_mm).abs() / d_px;
                        max_seg_grad_mm_per_px =
                            Some(max_seg_grad_mm_per_px.map_or(grad, |m| m.max(grad)));
                    }
                }
                prev = Some((r, c, d_mm));
            } else {
                prev = None;
            }
        }

        let status = if any_oob {
            QueryStatus::OutOfBounds
        } else {
            QueryStatus::Ok
        };

        Ok(RawProfilePayload {
            status,
            los_sign: Some(normalize_los_sign(&root.los_sign)),
            los_sign_explicit: true,
            epoch_date: Some(epoch_date),
            effective_swath_width_m: Some(effective_swath_width_m),
            max_segment_gradient_mm_per_px: max_seg_grad_mm_per_px,
            wavelength_m: Some(root.wavelength_m),
            orbit_direction: Some(normalize_orbit_direction(&root.orbit_direction)),
            samples,
            dates: axes.dates_yyyymmdd.clone(),
        })
    }

    fn fetch_summary(
        &self,
        source: &AuthorizedTsSource,
    ) -> Result<RawWorkspaceSummary, TsEngineError> {
        let deadline = Deadline::new_query().map_err(map_cf_err)?;
        let mut budget = QueryBudget::new();
        let cube = open_source(source)?;
        let summ = cube
            .read_summary_with_budget(&deadline, &mut budget)
            .map_err(map_cf_err)?;
        let meta = &summ.metadata;
        let axes = &meta.axes;
        let root = &meta.root;

        let (gt0, gt3, dx, dy) = (
            axes.crs.geotransform[0],
            axes.crs.geotransform[3],
            axes.dx,
            axes.dy,
        );
        let bounds_wgs84 = compute_bounds_wgs84(axes);
        let crs_utm_zone = utm_zone_from_epsg(axes.crs.epsg_code);

        let companion_grids = meta
            .companions
            .iter()
            .map(|c| {
                let matches_grid_mapping = c.grid_mapping.as_deref() == Some("crs");
                CompanionGridEntry {
                    name: c.name.clone(),
                    n_rows: c.n_rows,
                    n_cols: c.n_cols,
                    crs_epsg: if matches_grid_mapping {
                        axes.crs.epsg_code
                    } else {
                        None
                    },
                    crs_utm_zone: if matches_grid_mapping {
                        crs_utm_zone.clone()
                    } else {
                        None
                    },
                    x_first: matches_grid_mapping.then_some(gt0),
                    y_first: matches_grid_mapping.then_some(gt3),
                    x_step: matches_grid_mapping.then_some(dx),
                    y_step: matches_grid_mapping.then_some(dy),
                }
            })
            .collect();

        let (bperp_min_m, bperp_max_m) = match &meta.bperp_m {
            Some(vals) => {
                let mut mn = f64::INFINITY;
                let mut mx = f64::NEG_INFINITY;
                for &v in vals {
                    if v.is_finite() {
                        mn = mn.min(v);
                        mx = mx.max(v);
                    }
                }
                if mn.is_finite() && mx.is_finite() {
                    (Some(mn), Some(mx))
                } else {
                    (None, None)
                }
            }
            None => (None, None),
        };

        let span_years = if axes.time_days.len() >= 2 {
            Some(((axes.time_days[axes.time_days.len() - 1] - axes.time_days[0]) / 365.25).max(0.0))
        } else {
            Some(0.0)
        };

        let (ref_lat, ref_lon) = match (summ.ref_x_center, summ.ref_y_center) {
            (Some(rx), Some(ry)) => {
                if let Ok((la, lo)) = native_to_wgs84(axes, rx, ry) {
                    (Some(la), Some(lo))
                } else {
                    (root.reference_lat, root.reference_lon)
                }
            }
            _ => (root.reference_lat, root.reference_lon),
        };

        Ok(RawWorkspaceSummary {
            files_present: files_present_from_meta(meta),
            grid: GridMetadata {
                n_rows: axes.n_rows as i64,
                n_cols: axes.n_cols as i64,
                crs_epsg: axes.crs.epsg_code,
                crs_utm_zone,
                x_first: Some(gt0),
                y_first: Some(gt3),
                x_step: Some(dx),
                y_step: Some(dy),
                bounds_wgs84,
            },
            companion_grids,
            sensor: SensorMetadata {
                platform: root.platform.clone().or_else(|| root.sensor.clone()),
                wavelength_m: Some(root.wavelength_m),
                orbit_direction: Some(normalize_orbit_direction(&root.orbit_direction)),
                track_number: root.track_number.clone(),
                look_direction: Some(normalize_look_direction(&root.look_direction)),
                los_sign: normalize_los_sign(&root.los_sign),
                los_sign_explicit: true,
            },
            temporal: TemporalMetadata {
                epoch_count: axes.dates_yyyymmdd.len(),
                start_date: axes.dates_yyyymmdd.first().cloned(),
                end_date: axes.dates_yyyymmdd.last().cloned(),
                span_years,
                reference_date: Some(root.reference_date_yyyymmdd.clone()),
                bperp_min_m,
                bperp_max_m,
            },
            dates: axes.dates_yyyymmdd.clone(),
            reference_pixel: ReferencePixelSummary {
                row: summ.ref_row,
                col: summ.ref_col,
                lat: ref_lat,
                lon: ref_lon,
                temporal_coherence: summ.ref_temporal_coherence,
                dem_height_m: summ.ref_dem_height_m,
                ref_ts_value_m: summ.ref_ts_value_m,
                ref_date_found: summ.ref_date_found,
                valid: summ.ref_valid,
            },
            velocity_stats_mm_yr: VelocityStatsMmYr {
                valid_pixels: summ.velocity_stats_mm_yr.valid_pixels,
                total_pixels: summ.velocity_stats_mm_yr.total_pixels,
                valid_ratio: summ.velocity_stats_mm_yr.valid_ratio,
                min: summ.velocity_stats_mm_yr.min,
                p2: summ.velocity_stats_mm_yr.p2,
                p50: summ.velocity_stats_mm_yr.p50,
                p98: summ.velocity_stats_mm_yr.p98,
                max: summ.velocity_stats_mm_yr.max,
                std: summ.velocity_stats_mm_yr.std,
                percentile_method: Some(summ.velocity_stats_mm_yr.percentile_method),
                reservoir_sample_size: Some(summ.velocity_stats_mm_yr.reservoir_sample_size),
            },
            temporal_coherence_stats: CoherenceStats {
                p10: summ.temporal_coherence_stats.p10,
                p50: summ.temporal_coherence_stats.p50,
                p90: summ.temporal_coherence_stats.p90,
                percentile_method: Some(summ.temporal_coherence_stats.percentile_method),
                reservoir_sample_size: Some(summ.temporal_coherence_stats.reservoir_sample_size),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insar_ts_engine::{
        AuditInvariantsRequest, AuditStatus, CompositeTimeSeriesBackend, FitModel,
        InvariantSeverity, QueryPointRequest, QueryProfileRequest, TimeSeriesQueryEngine,
        WorkspaceSummaryRequest, INV_ALIAS_002, INV_BOUNDS_007, INV_CRS_003, INV_ORBIT_006,
        INV_REF_004, INV_SIGN_001,
    };
    use std::fs;
    use std::ops::Deref;
    use std::path::{Path, PathBuf};

    struct TestWs(PathBuf);

    impl TestWs {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "eostage_cf_grid_ts_{label}_{}_{nanos}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Deref for TestWs {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestWs {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn copy_golden_to_ws(ws: &Path, name: &str) {
        let src = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("crates")
            .join("insar-download")
            .join("tests")
            .join("fixtures")
            .join("insarcube")
            .join(name);
        fs::copy(src, ws.join(name)).expect("copy golden fixture");
    }

    fn make_temp_ws(label: &str) -> TestWs {
        TestWs::new(label)
    }

    #[test]
    fn golden_wgs84_and_utm_end_to_end_point_profile_summary_and_dual_track_audit() {
        let _guard = insar_download::HDF5_TEST_LOCK.lock().unwrap();
        insar_download::establish_hdf5_plugin_isolation().unwrap();

        let ws = make_temp_ws("golden_e2e");
        copy_golden_to_ws(&ws, "golden_wgs84_i16.nc");
        copy_golden_to_ws(&ws, "golden_utm_i32.nc");

        let engine = TimeSeriesQueryEngine::new(CfGridBackend::new());

        // 1. WGS84 point query by (lat, lon) at reference pixel (row=2, col=3 -> lon=109.003, lat=30.998)
        let ref_pt = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_wgs84_i16.nc".to_owned()),
                    lat: Some(30.998),
                    lon: Some(109.003),
                    row: None,
                    col: None,
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(ref_pt.status, QueryStatus::Ok);
        assert_eq!((ref_pt.row, ref_pt.col), (Some(2), Some(3)));
        assert_eq!(ref_pt.reference_y, Some(2));
        assert_eq!(ref_pt.reference_x, Some(3));
        assert!(ref_pt.corrected_mm.iter().all(|&v| v == 0.0));
        assert_eq!(ref_pt.orbit_direction.as_deref(), Some("ASCENDING"));

        // 2. WGS84 masked pixel (0, 0) -> MaskedNodata
        let masked_pt = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_wgs84_i16.nc".to_owned()),
                    lat: None,
                    lon: None,
                    row: Some(0),
                    col: Some(0),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(masked_pt.status, QueryStatus::MaskedNodata);

        // 3. WGS84 out-of-bounds -> OutOfBounds (no clamp)
        let oob_pt = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_wgs84_i16.nc".to_owned()),
                    lat: Some(32.5),
                    lon: Some(109.003),
                    row: None,
                    col: None,
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(oob_pt.status, QueryStatus::OutOfBounds);
        assert!(oob_pt
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_BOUNDS_007 && f.severity == InvariantSeverity::Fail));

        // 4. UTM i32 extreme subsidence point (-12,000 mm) + summary honest Info flags
        let utm_sub = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_utm_i32.nc".to_owned()),
                    lat: None,
                    lon: None,
                    row: Some(2),
                    col: Some(3),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(utm_sub.status, QueryStatus::Ok);
        assert!((*utm_sub.corrected_mm.last().unwrap() - (-12_000.0)).abs() < 0.2);
        assert_eq!(utm_sub.reference_y, Some(1));
        assert_eq!(utm_sub.reference_x, Some(1));

        // UTM summary
        let utm_summ = engine
            .workspace_summary(
                &ws,
                &WorkspaceSummaryRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_utm_i32.nc".to_owned()),
                },
            )
            .unwrap();
        assert_eq!(utm_summ.grid.crs_epsg, Some(32648));
        assert_eq!(utm_summ.grid.crs_utm_zone.as_deref(), Some("48N"));
        assert!(!utm_summ.files_present.temporal_coherence_h5);
        assert!(!utm_summ.files_present.mask_h5);
        assert!(utm_summ.files_present.velocity_h5);
        assert!(utm_summ
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_REF_004 && f.severity == InvariantSeverity::Info));

        // 5. WGS84 profile transect with geodesic distance
        let prof = engine
            .query_profile(
                &ws,
                &QueryProfileRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_wgs84_i16.nc".to_owned()),
                    start_lat: 30.998,
                    start_lon: 109.001,
                    end_lat: 30.998,
                    end_lon: 109.008,
                    n_samples: Some(8),
                    swath_width_m: Some(150.0),
                    epoch_date: Some("20240301".to_owned()),
                },
            )
            .unwrap();
        assert_eq!(prof.status, QueryStatus::Ok);
        assert!(prof.total_distance_km > 0.5 && prof.total_distance_km < 0.8);
        assert!(prof.effective_swath_width_m.unwrap() > 0.0);

        // 6. Dual-track audit: WGS84 C-band ASC vs UTM L-band DESC -> INV-ORBIT-006 Fail
        let dual = engine
            .audit_invariants(
                &ws,
                &AuditInvariantsRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_wgs84_i16.nc".to_owned()),
                    compare_mintpy_rel_dir: None,
                    compare_cf_grid_rel_path: Some("golden_utm_i32.nc".to_owned()),
                    max_adjacent_gradient_mm_per_px: Some(5.0),
                },
            )
            .unwrap();
        assert_eq!(dual.overall_status, AuditStatus::Fail);
        assert!(dual
            .checks
            .iter()
            .any(|c| c.code == INV_SIGN_001 && c.status == AuditStatus::Pass));
        assert!(dual
            .checks
            .iter()
            .any(|c| c.code == INV_ALIAS_002 && c.status == AuditStatus::Pass));
        assert!(dual
            .checks
            .iter()
            .any(|c| c.code == INV_CRS_003 && c.status == AuditStatus::Pass));
        assert!(dual
            .checks
            .iter()
            .any(|c| c.code == INV_ORBIT_006 && c.status == AuditStatus::Fail));
    }

    #[test]
    fn rejects_symlink_nc_traversal_and_non_nc_extension_with_zero_hdf5_access() {
        let ws = make_temp_ws("sec_paths");
        let outside = make_temp_ws("sec_outside");
        let outside_nc = outside.join("secret.nc");
        fs::write(&outside_nc, b"not hdf5").unwrap();
        fs::write(ws.join("wrong.h5"), b"not nc").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside_nc, ws.join("sym.nc")).unwrap();

        let engine = TimeSeriesQueryEngine::new(CfGridBackend::new());
        for bad in ["../sec_outside/secret.nc", "wrong.h5"] {
            let err = engine
                .workspace_summary(
                    &ws,
                    &WorkspaceSummaryRequest {
                        mintpy_rel_dir: None,
                        cf_grid_rel_path: Some(bad.to_owned()),
                    },
                )
                .unwrap_err();
            assert!(
                err.code == INV_BOUNDS_007 || err.code == "INVALID_CF_GRID_EXT",
                "unexpected code {} for {bad}",
                err.code
            );
        }
        #[cfg(unix)]
        {
            let err = engine
                .workspace_summary(
                    &ws,
                    &WorkspaceSummaryRequest {
                        mintpy_rel_dir: None,
                        cf_grid_rel_path: Some("sym.nc".to_owned()),
                    },
                )
                .unwrap_err();
            assert_eq!(err.code, INV_BOUNDS_007);
        }
    }

    #[test]
    fn arctic_query_on_utm_cube_returns_strict_out_of_bounds() {
        let _guard = insar_download::HDF5_TEST_LOCK.lock().unwrap();
        insar_download::establish_hdf5_plugin_isolation().unwrap();

        let ws = make_temp_ws("arctic_oob");
        copy_golden_to_ws(&ws, "golden_utm_i32.nc");
        let engine = TimeSeriesQueryEngine::new(CfGridBackend::new());
        let resp = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_utm_i32.nc".to_owned()),
                    lat: Some(82.24886834),
                    lon: Some(-158.12483585),
                    row: None,
                    col: None,
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(resp.status, QueryStatus::OutOfBounds);
        assert!(resp
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_BOUNDS_007 && f.severity == InvariantSeverity::Fail));
    }

    #[test]
    fn los_sign_guard_rejects_away_convention() {
        assert!(ensure_compatible_los_sign("positive_toward_satellite").is_ok());
        let err = ensure_compatible_los_sign("positive_away_from_satellite").unwrap_err();
        assert_eq!(err.code, INV_SIGN_001);
    }

    #[test]
    fn query_point_emits_inv_ref_004_fail_for_masked_or_oob_reference_pixel() {
        struct StubRefBackend {
            ref_masked: bool,
            ref_missing_or_oob: bool,
        }
        impl TimeSeriesBackend for StubRefBackend {
            fn fetch_point(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedPointQuery,
            ) -> Result<RawPointPayload, TsEngineError> {
                Ok(RawPointPayload {
                    status: QueryStatus::Ok,
                    row: Some(1),
                    col: Some(1),
                    lat: Some(30.999),
                    lon: Some(109.001),
                    los_sign: Some("positive_toward_satellite".to_owned()),
                    los_sign_explicit: true,
                    wavelength_m: Some(0.055_465_76),
                    orbit_direction: Some("ASCENDING".to_owned()),
                    reference_date: Some("20240101".to_owned()),
                    reference_y: Some(0),
                    reference_x: Some(0),
                    reference_lat: Some(31.0),
                    reference_lon: Some(109.0),
                    ref_ts_value_m: Some(0.0),
                    ref_temporal_coherence: Some(0.95),
                    ref_dem_height_m: Some(100.0),
                    ref_date_found: true,
                    ref_ts_nonfinite: false,
                    ref_tcoh_nonfinite: false,
                    ref_dem_nonfinite: false,
                    ref_masked: Some(self.ref_masked),
                    ref_missing_or_oob: Some(self.ref_missing_or_oob),
                    has_mask: true,
                    compare_reference_applied: false,
                    velocity_m_yr: Some(0.0),
                    velocity_std_m_yr: Some(0.001),
                    temporal_coherence: Some(0.95),
                    dem_height_m: Some(100.0),
                    dates: vec!["20240101".to_owned(), "20240113".to_owned()],
                    raw_m: vec![0.0, 0.002],
                    corrected_m: vec![0.0, 0.002],
                    n_rows: Some(2),
                    n_cols: Some(2),
                })
            }
            fn fetch_profile(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedProfileQuery,
            ) -> Result<RawProfilePayload, TsEngineError> {
                unreachable!("not used in point test")
            }
            fn fetch_summary(
                &self,
                _source: &AuthorizedTsSource,
            ) -> Result<RawWorkspaceSummary, TsEngineError> {
                unreachable!("not used in point test")
            }
        }

        let ws = make_temp_ws("ref_inv");
        fs::write(ws.join("dummy.nc"), b"stub").unwrap();
        let req = QueryPointRequest {
            mintpy_rel_dir: None,
            cf_grid_rel_path: Some("dummy.nc".to_owned()),
            lat: None,
            lon: None,
            row: Some(1),
            col: Some(1),
            fit_model: Some(FitModel::Linear),
            step_date: None,
            compare_ref_lat: None,
            compare_ref_lon: None,
        };

        let masked_resp = TimeSeriesQueryEngine::new(StubRefBackend {
            ref_masked: true,
            ref_missing_or_oob: false,
        })
        .query_point(&ws, &req)
        .unwrap();
        assert!(masked_resp.invariant_flags.iter().any(|f| {
            f.code == INV_REF_004
                && f.severity == InvariantSeverity::Fail
                && f.message.contains("masked")
        }));

        let oob_resp = TimeSeriesQueryEngine::new(StubRefBackend {
            ref_masked: false,
            ref_missing_or_oob: true,
        })
        .query_point(&ws, &req)
        .unwrap();
        assert!(oob_resp.invariant_flags.iter().any(|f| {
            f.code == INV_REF_004
                && f.severity == InvariantSeverity::Fail
                && f.message.contains("missing or out of grid bounds")
        }));
    }

    #[test]
    fn composite_backend_audits_mintpy_vs_real_cf_grid_utm_orbit_conflict() {
        struct FakeMintPyBackend;
        impl TimeSeriesBackend for FakeMintPyBackend {
            fn fetch_point(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedPointQuery,
            ) -> Result<RawPointPayload, TsEngineError> {
                unreachable!("not used in audit test")
            }
            fn fetch_profile(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedProfileQuery,
            ) -> Result<RawProfilePayload, TsEngineError> {
                unreachable!("not used in audit test")
            }
            fn fetch_summary(
                &self,
                _source: &AuthorizedTsSource,
            ) -> Result<RawWorkspaceSummary, TsEngineError> {
                Ok(RawWorkspaceSummary {
                    files_present: FilesPresent {
                        velocity_h5: true,
                        timeseries_h5: true,
                        timeseries_base_h5: true,
                        temporal_coherence_h5: true,
                        mask_h5: true,
                        geometry_h5: true,
                    },
                    grid: GridMetadata {
                        n_rows: 10,
                        n_cols: 10,
                        crs_epsg: Some(32648),
                        crs_utm_zone: Some("48N".to_owned()),
                        x_first: Some(500_000.0),
                        y_first: Some(3_400_000.0),
                        x_step: Some(100.0),
                        y_step: Some(-100.0),
                        bounds_wgs84: None,
                    },
                    companion_grids: Vec::new(),
                    sensor: SensorMetadata {
                        platform: Some("S1A".to_owned()),
                        wavelength_m: Some(0.055_465_76),
                        orbit_direction: Some("ASCENDING".to_owned()),
                        track_number: Some("12".to_owned()),
                        look_direction: Some("RIGHT".to_owned()),
                        los_sign: "positive_toward_satellite".to_owned(),
                        los_sign_explicit: true,
                    },
                    temporal: TemporalMetadata {
                        epoch_count: 2,
                        start_date: Some("20240101".to_owned()),
                        end_date: Some("20240201".to_owned()),
                        span_years: Some(0.085),
                        reference_date: Some("20240101".to_owned()),
                        bperp_min_m: Some(-10.0),
                        bperp_max_m: Some(10.0),
                    },
                    dates: vec!["20240101".to_owned(), "20240201".to_owned()],
                    reference_pixel: ReferencePixelSummary {
                        row: Some(1),
                        col: Some(1),
                        lat: Some(30.7),
                        lon: Some(105.0),
                        temporal_coherence: Some(0.95),
                        dem_height_m: Some(500.0),
                        ref_ts_value_m: Some(0.0),
                        ref_date_found: true,
                        valid: true,
                    },
                    velocity_stats_mm_yr: VelocityStatsMmYr {
                        valid_pixels: 100,
                        total_pixels: 100,
                        valid_ratio: 1.0,
                        min: Some(-5.0),
                        p2: Some(-4.0),
                        p50: Some(0.0),
                        p98: Some(4.0),
                        max: Some(5.0),
                        std: Some(2.0),
                        percentile_method: Some("exact".to_owned()),
                        reservoir_sample_size: Some(100),
                    },
                    temporal_coherence_stats: CoherenceStats {
                        p10: Some(0.7),
                        p50: Some(0.9),
                        p90: Some(0.98),
                        percentile_method: Some("exact".to_owned()),
                        reservoir_sample_size: Some(100),
                    },
                })
            }
        }

        let _guard = insar_download::HDF5_TEST_LOCK.lock().unwrap();
        insar_download::establish_hdf5_plugin_isolation().unwrap();

        let ws = make_temp_ws("cross_backend");
        fs::create_dir_all(ws.join("mintpy")).unwrap();
        copy_golden_to_ws(&ws, "golden_utm_i32.nc");

        let engine = TimeSeriesQueryEngine::new(CompositeTimeSeriesBackend::new(
            FakeMintPyBackend,
            CfGridBackend::new(),
        ));
        let audit = engine
            .audit_invariants(
                &ws,
                &AuditInvariantsRequest {
                    mintpy_rel_dir: Some("mintpy".to_owned()),
                    cf_grid_rel_path: None,
                    compare_mintpy_rel_dir: None,
                    compare_cf_grid_rel_path: Some("golden_utm_i32.nc".to_owned()),
                    max_adjacent_gradient_mm_per_px: Some(5.0),
                },
            )
            .unwrap();
        assert_eq!(audit.overall_status, AuditStatus::Fail);
        assert!(audit
            .checks
            .iter()
            .any(|c| c.code == INV_ORBIT_006 && c.status == AuditStatus::Fail));
    }

    #[test]
    fn masked_target_pixel_still_emits_inv_ref_004_fail_when_reference_invalid() {
        struct MaskedTargetBadRefBackend {
            ref_masked: bool,
            ref_missing_or_oob: bool,
        }
        impl TimeSeriesBackend for MaskedTargetBadRefBackend {
            fn fetch_point(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedPointQuery,
            ) -> Result<RawPointPayload, TsEngineError> {
                Ok(RawPointPayload {
                    status: QueryStatus::MaskedNodata,
                    row: Some(0),
                    col: Some(0),
                    lat: Some(31.0),
                    lon: Some(109.0),
                    los_sign: Some("positive_toward_satellite".to_owned()),
                    los_sign_explicit: true,
                    wavelength_m: Some(0.055_465_76),
                    orbit_direction: Some("ASCENDING".to_owned()),
                    reference_date: Some("20240101".to_owned()),
                    reference_y: Some(1),
                    reference_x: Some(1),
                    reference_lat: Some(30.999),
                    reference_lon: Some(109.001),
                    ref_ts_value_m: None,
                    ref_temporal_coherence: None,
                    ref_dem_height_m: None,
                    ref_date_found: true,
                    ref_ts_nonfinite: false,
                    ref_tcoh_nonfinite: false,
                    ref_dem_nonfinite: false,
                    ref_masked: Some(self.ref_masked),
                    ref_missing_or_oob: Some(self.ref_missing_or_oob),
                    has_mask: true,
                    compare_reference_applied: false,
                    velocity_m_yr: None,
                    velocity_std_m_yr: None,
                    temporal_coherence: None,
                    dem_height_m: None,
                    dates: vec!["20240101".to_owned(), "20240113".to_owned()],
                    raw_m: vec![],
                    corrected_m: vec![],
                    n_rows: Some(2),
                    n_cols: Some(2),
                })
            }
            fn fetch_profile(
                &self,
                _source: &AuthorizedTsSource,
                _req: &ValidatedProfileQuery,
            ) -> Result<RawProfilePayload, TsEngineError> {
                unreachable!("not used")
            }
            fn fetch_summary(
                &self,
                _source: &AuthorizedTsSource,
            ) -> Result<RawWorkspaceSummary, TsEngineError> {
                unreachable!("not used")
            }
        }
        let ws = make_temp_ws("masked_target_bad_ref");
        fs::write(ws.join("dummy.nc"), b"stub").unwrap();
        let req = QueryPointRequest {
            mintpy_rel_dir: None,
            cf_grid_rel_path: Some("dummy.nc".to_owned()),
            lat: None,
            lon: None,
            row: Some(0),
            col: Some(0),
            fit_model: Some(FitModel::Linear),
            step_date: None,
            compare_ref_lat: None,
            compare_ref_lon: None,
        };
        let r1 = TimeSeriesQueryEngine::new(MaskedTargetBadRefBackend {
            ref_masked: true,
            ref_missing_or_oob: false,
        })
        .query_point(&ws, &req)
        .unwrap();
        assert_eq!(r1.status, QueryStatus::MaskedNodata);
        assert!(r1
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_REF_004 && f.severity == InvariantSeverity::Fail));
        let r2 = TimeSeriesQueryEngine::new(MaskedTargetBadRefBackend {
            ref_masked: false,
            ref_missing_or_oob: true,
        })
        .query_point(&ws, &req)
        .unwrap();
        assert_eq!(r2.status, QueryStatus::MaskedNodata);
        assert!(r2
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_REF_004 && f.severity == InvariantSeverity::Fail));
    }

    #[test]
    fn crs_semantic_consistency_rejects_non_wgs84_and_conflicting_wkt_parameters() {
        use insar_download::cf_grid_reader::CfGridCrs;
        let base_axes = |crs: CfGridCrs| CfGridAxisMeta {
            n_time: 1,
            n_rows: 1,
            n_cols: 1,
            x_centers: vec![0.0],
            y_centers: vec![0.0],
            dx: 1.0,
            dy: -1.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs,
        };
        // Non-WGS84 geographic CRS (Paris prime meridian) rejected even without EPSG code.
        let paris = r#"GEOGCS["NTF (Paris)",DATUM["Nouvelle_Triangulation_Francaise_Paris",SPHEROID["Clarke 1880 (IGN)",6378249.2,293.4660212936269]],PRIMEM["Paris",2.337229166666667],UNIT["degree",0.0174532925199433]]"#;
        assert_eq!(
            validate_crs_semantic_consistency(&base_axes(CfGridCrs {
                is_geographic: true,
                epsg_code: None,
                crs_wkt: Some(paris.to_owned()),
                spatial_ref: Some(paris.to_owned()),
                geotransform: [-0.5, 1.0, 0.0, 0.5, 0.0, -1.0],
            }))
            .unwrap_err()
            .code,
            "CF_GRID_CRS_CONFLICT"
        );
        // Conflicting projected WKT parameters without EPSG code rejected.
        let utm48 = r#"PROJCS["WGS 84 / UTM zone 48N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",105],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let utm49 = r#"PROJCS["WGS 84 / UTM zone 49N",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",111],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        assert_eq!(
            validate_crs_semantic_consistency(&base_axes(CfGridCrs {
                is_geographic: false,
                epsg_code: None,
                crs_wkt: Some(utm48.to_owned()),
                spatial_ref: Some(utm49.to_owned()),
                geotransform: [499950.0, 100.0, 0.0, 3400050.0, 0.0, -100.0],
            }))
            .unwrap_err()
            .code,
            "CF_GRID_CRS_CONFLICT"
        );
        // EPSG:5070 Albers cube with valid WKT1 MUST NOT fail as CF_GRID_CRS_CONFLICT.
        let epsg5070 = r#"PROJCS["NAD83 / Conus Albers",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        assert!(validate_crs_semantic_consistency(&base_axes(CfGridCrs {
            is_geographic: false,
            epsg_code: Some(5070),
            crs_wkt: Some(epsg5070.to_owned()),
            spatial_ref: Some(epsg5070.to_owned()),
            geotransform: [-0.5, 1.0, 0.0, 0.5, 0.0, -1.0],
        }))
        .is_ok());
        // Cross-system reference coords both unmappable MUST fail closed.
        let bad_ref = CfGridRootAttrs {
            conventions: "CF-1.8".to_owned(),
            schema_version: "insarcube-cf18-1.0".to_owned(),
            los_sign: "positive_toward_satellite".to_owned(),
            wavelength_m: 0.055_465_76,
            orbit_direction: "ASCENDING".to_owned(),
            look_direction: "RIGHT".to_owned(),
            reference_date_yyyymmdd: "20240101".to_owned(),
            reference_method: "single_pixel".to_owned(),
            reference_lat: Some(80.0),
            reference_lon: Some(170.0),
            reference_y_m: Some(9_999_999.0),
            reference_x_m: Some(9_999_999.0),
            reference_row: None,
            reference_col: None,
            platform: None,
            sensor: None,
            track_number: None,
        };
        assert_eq!(
            validate_cross_system_reference_coords(
                &bad_ref,
                &base_axes(CfGridCrs {
                    is_geographic: true,
                    epsg_code: Some(4326),
                    crs_wkt: None,
                    spatial_ref: None,
                    geotransform: [-0.5, 1.0, 0.0, 0.5, 0.0, -1.0],
                }),
            )
            .unwrap_err()
            .code,
            "CF_GRID_INVALID_METADATA"
        );
    }

    #[test]
    fn full_chain_pure_rust_tests_for_away_los_epsg5070_and_km_axis_mismatch() {
        let _guard = insar_download::HDF5_TEST_LOCK.lock().unwrap();
        insar_download::establish_hdf5_plugin_isolation().unwrap();

        let ws = make_temp_ws("r4_pure_rust_e2e");
        insar_download::cf_grid_reader::test_support::write_away_los_wgs84_cube(
            &ws.join("away.nc"),
        );
        insar_download::cf_grid_reader::test_support::write_albers_epsg5070_cube(
            &ws.join("albers_5070.nc"),
        );
        insar_download::cf_grid_reader::test_support::write_albers_km_axis_cube(
            &ws.join("albers_km.nc"),
        );

        let engine = TimeSeriesQueryEngine::new(CfGridBackend::new());

        // 1. positive_away_from_satellite fails closed on query_point/query_profile,
        //    while workspace_summary/audit_invariants surface INV-SIGN-001 Fail honestly.
        let pt_err = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("away.nc".to_owned()),
                    lat: None,
                    lon: None,
                    row: Some(0),
                    col: Some(0),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap_err();
        assert_eq!(pt_err.code, INV_SIGN_001);

        let prof_err = engine
            .query_profile(
                &ws,
                &QueryProfileRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("away.nc".to_owned()),
                    start_lat: 31.0,
                    start_lon: 109.0,
                    end_lat: 30.999,
                    end_lon: 109.001,
                    n_samples: Some(2),
                    swath_width_m: None,
                    epoch_date: None,
                },
            )
            .unwrap_err();
        assert_eq!(prof_err.code, INV_SIGN_001);

        let summ = engine
            .workspace_summary(
                &ws,
                &WorkspaceSummaryRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("away.nc".to_owned()),
                },
            )
            .unwrap();
        assert!(summ
            .invariant_flags
            .iter()
            .any(|f| f.code == INV_SIGN_001 && f.severity == InvariantSeverity::Fail));

        let audit = engine
            .audit_invariants(
                &ws,
                &AuditInvariantsRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("away.nc".to_owned()),
                    compare_mintpy_rel_dir: None,
                    compare_cf_grid_rel_path: None,
                    max_adjacent_gradient_mm_per_px: Some(5.0),
                },
            )
            .unwrap();
        assert_eq!(audit.overall_status, AuditStatus::Fail);
        assert!(audit
            .checks
            .iter()
            .any(|c| c.code == INV_SIGN_001 && c.status == AuditStatus::Fail));

        // 2. Real on-disk EPSG:5070 Albers cube opens, summarizes, and queries cleanly.
        let albers_summ = engine
            .workspace_summary(
                &ws,
                &WorkspaceSummaryRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("albers_5070.nc".to_owned()),
                },
            )
            .unwrap();
        assert_eq!(albers_summ.grid.crs_epsg, Some(5070));
        let albers_pt = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("albers_5070.nc".to_owned()),
                    lat: None,
                    lon: None,
                    row: Some(0),
                    col: Some(0),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: None,
                    compare_ref_lon: None,
                },
            )
            .unwrap();
        assert_eq!(albers_pt.status, QueryStatus::Ok);

        // 3. Projected cube with CF y/x units="m" vs WKT2 AXIS LENGTHUNIT["kilometre", 1000]
        //    MUST fail closed with CF_GRID_CRS_CONFLICT.
        let km_err = engine
            .workspace_summary(
                &ws,
                &WorkspaceSummaryRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("albers_km.nc".to_owned()),
                },
            )
            .unwrap_err();
        assert_eq!(km_err.code, "CF_GRID_CRS_CONFLICT");

        // 4. Projected cube cannot accept ANY non-WGS84 geographic CRS spec.
        let cgcs2000 = r#"GEOGCS["China Geodetic Coordinate System 2000",DATUM["China_2000",SPHEROID["CGCS2000",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        let bad_axes = CfGridAxisMeta {
            n_time: 1,
            n_rows: 1,
            n_cols: 1,
            x_centers: vec![0.0],
            y_centers: vec![0.0],
            dx: 1.0,
            dy: -1.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: insar_download::cf_grid_reader::CfGridCrs {
                is_geographic: false,
                epsg_code: None,
                crs_wkt: Some(cgcs2000.to_owned()),
                spatial_ref: Some(cgcs2000.to_owned()),
                geotransform: [-0.5, 1.0, 0.0, 0.5, 0.0, -1.0],
            },
        };
        assert_eq!(
            validate_crs_semantic_consistency(&bad_axes)
                .unwrap_err()
                .code,
            "CF_GRID_CRS_CONFLICT"
        );
    }

    #[test]
    fn unknown_epsg_shorthand_requires_verified_matching_projected_wkt() {
        let mk = |epsg: i64, wkt: Option<&str>| CfGridAxisMeta {
            n_time: 1,
            n_rows: 1,
            n_cols: 1,
            x_centers: vec![0.0],
            y_centers: vec![0.0],
            dx: 1.0,
            dy: -1.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: insar_download::cf_grid_reader::CfGridCrs {
                is_geographic: false,
                epsg_code: Some(epsg),
                crs_wkt: wkt.map(str::to_owned),
                spatial_ref: wkt.map(str::to_owned),
                geotransform: [-0.5, 1.0, 0.0, 0.5, 0.0, -1.0],
            },
        };
        // 1. Unknown numeric EPSG with NO projected WKT -> CF_GRID_UNSUPPORTED_CRS.
        assert_eq!(
            validate_crs_semantic_consistency(&mk(5070, None))
                .unwrap_err()
                .code,
            "CF_GRID_UNSUPPORTED_CRS"
        );
        // 2. Unknown numeric EPSG with verified Albers WKT declaring conflicting top-level EPSG -> CF_GRID_CRS_CONFLICT.
        let conflict_wkt = r#"PROJCS["NAD83 / Conus Albers",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","32648"]]"#;
        assert_eq!(
            validate_crs_semantic_consistency(&mk(5070, Some(conflict_wkt)))
                .unwrap_err()
                .code,
            "CF_GRID_CRS_CONFLICT"
        );
        // 3. Unknown numeric EPSG paired with verified matching Albers WKT -> Ok.
        let ok_wkt = r#"PROJCS["NAD83 / Conus Albers",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["EPSG","5070"]]"#;
        assert!(validate_crs_semantic_consistency(&mk(5070, Some(ok_wkt))).is_ok());

        // 4. Shorthand EPSG:5071 in spatial_ref (with epsg_code = None) vs verified WKT ID["EPSG", 5070] -> CF_GRID_CRS_CONFLICT.
        let ok_wkt_id = r#"PROJCS["NAD83 / Conus Albers",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1],ID["EPSG", 5070]]"#;
        let shorthand_conflict = CfGridAxisMeta {
            n_time: 1,
            n_rows: 1,
            n_cols: 1,
            x_centers: vec![0.0],
            y_centers: vec![0.0],
            dx: 1.0,
            dy: -1.0,
            time_days: vec![19723.0],
            dates_yyyymmdd: vec!["20240101".to_owned()],
            crs: insar_download::cf_grid_reader::CfGridCrs {
                is_geographic: false,
                epsg_code: None,
                crs_wkt: Some(ok_wkt_id.to_owned()),
                spatial_ref: Some("EPSG:5071".to_owned()),
                geotransform: [-0.5, 1.0, 0.0, 0.5, 0.0, -1.0],
            },
        };
        assert_eq!(
            validate_crs_semantic_consistency(&shorthand_conflict)
                .unwrap_err()
                .code,
            "CF_GRID_CRS_CONFLICT"
        );
    }

    #[test]
    fn compare_ref_recomputes_velocity_and_std_and_self_ref_is_zero() {
        let _guard = insar_download::HDF5_TEST_LOCK.lock().unwrap();
        insar_download::establish_hdf5_plugin_isolation().unwrap();

        let ws = make_temp_ws("compare_ref_self_zero");
        copy_golden_to_ws(&ws, "golden_wgs84_i16.nc");
        let engine = TimeSeriesQueryEngine::new(CfGridBackend::new());

        // Target pixel (2, 4) -> lat=30.998, lon=109.004; select itself as compare_ref.
        let pt = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("golden_wgs84_i16.nc".to_owned()),
                    lat: Some(30.998),
                    lon: Some(109.004),
                    row: None,
                    col: None,
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: Some(30.998),
                    compare_ref_lon: Some(109.004),
                },
            )
            .unwrap();
        assert_eq!(pt.status, QueryStatus::Ok);
        assert!(pt.compare_reference_applied);
        assert!(pt.corrected_mm.iter().all(|&v| v == 0.0));
        assert!(pt.velocity_mm_yr.is_some_and(|v| v.abs() < 1e-9));
        assert!(pt.velocity_std_mm_yr.is_none_or(|v| v.abs() < 1e-9));
    }

    #[test]
    fn compare_ref_audits_effective_reference_instead_of_original() {
        let _guard = insar_download::HDF5_TEST_LOCK.lock().unwrap();
        insar_download::establish_hdf5_plugin_isolation().unwrap();

        let ws = make_temp_ws("compare_ref_effective_audit");
        insar_download::cf_grid_reader::test_support::write_compare_ref_audit_cube(
            &ws.join("cmp_audit.nc"),
        );
        let engine = TimeSeriesQueryEngine::new(CfGridBackend::new());

        // Original reference (0, 0) has temp_coh=0.30 (< 0.70) and residual 5mm.
        // Selecting healthy compare_ref (0, 1) (lat=31.0, lon=109.001, temp_coh=0.95)
        // MUST clear the stale INV-REF-004 warnings/failures from (0, 0).
        let healthy = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("cmp_audit.nc".to_owned()),
                    lat: None,
                    lon: None,
                    row: Some(1),
                    col: Some(1),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: Some(31.0),
                    compare_ref_lon: Some(109.001),
                },
            )
            .unwrap();
        assert_eq!(healthy.status, QueryStatus::Ok);
        assert!(healthy.compare_reference_applied);
        assert_eq!(
            (healthy.reference_y, healthy.reference_x),
            (Some(0), Some(1))
        );
        assert!(
            !healthy
                .invariant_flags
                .iter()
                .any(|f| f.code == INV_REF_004 && f.severity != InvariantSeverity::Info),
            "unexpected INV-REF-004 flag: {:?}",
            healthy.invariant_flags
        );

        // Selecting low-coherence compare_ref (1, 0) (lat=30.999, lon=109.0, temp_coh=0.40)
        // MUST emit INV-REF-004 Warn referencing the effective pixel's coherence.
        let low_coh = engine
            .query_point(
                &ws,
                &QueryPointRequest {
                    mintpy_rel_dir: None,
                    cf_grid_rel_path: Some("cmp_audit.nc".to_owned()),
                    lat: None,
                    lon: None,
                    row: Some(1),
                    col: Some(1),
                    fit_model: Some(FitModel::Linear),
                    step_date: None,
                    compare_ref_lat: Some(30.999),
                    compare_ref_lon: Some(109.0),
                },
            )
            .unwrap();
        assert_eq!(low_coh.status, QueryStatus::Ok);
        assert_eq!(
            (low_coh.reference_y, low_coh.reference_x),
            (Some(1), Some(0))
        );
        assert!(low_coh.invariant_flags.iter().any(|f| {
            f.code == INV_REF_004
                && f.severity == InvariantSeverity::Warn
                && f.message.contains("0.400")
        }));
    }

    #[test]
    fn bresenham_line_bounded_returns_none_instead_of_truncating_long_transects() {
        assert!(bresenham_line_bounded(0, 0, 0, MAX_BRESENHAM_STEPS as i64 - 1).is_some());
        assert_eq!(
            bresenham_line_bounded(0, 0, 0, MAX_BRESENHAM_STEPS as i64 - 1)
                .unwrap()
                .len(),
            MAX_BRESENHAM_STEPS
        );
        assert!(bresenham_line_bounded(0, 0, 0, MAX_BRESENHAM_STEPS as i64).is_none());
        assert!(bresenham_line_bounded(0, 0, 5_000, 3_000).is_none());
    }
}
