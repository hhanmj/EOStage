//! Dependency-free inverse projection for the common ESRI/OGC WKT CRSs accepted
//! by local vector AOI imports. Native PROJ remains the fallback for uncommon
//! projections, but standard UTM/Gauss-Kruger, Web Mercator, Albers and
//! geographic CRSs work in the plain desktop binary without `runtime/gis`.

use serde_json::Value;
use std::f64::consts::PI;

const WGS84_A: f64 = 6_378_137.0;
const WGS84_RF: f64 = 298.257_223_563;

#[derive(Clone, Copy)]
struct Ellipsoid {
    a: f64,
    f: f64,
}

impl Ellipsoid {
    fn sphere() -> Self {
        Self { a: WGS84_A, f: 0.0 }
    }

    fn e2(self) -> f64 {
        self.f * (2.0 - self.f)
    }
}

struct Crs {
    ellipsoid: Ellipsoid,
    datum_name: Option<String>,
    projection: Option<String>,
    central_meridian: f64,
    latitude_origin: f64,
    scale_factor: f64,
    false_easting: f64,
    false_northing: f64,
    standard_parallel_1: f64,
    standard_parallel_2: f64,
    angular_unit_to_degrees: f64,
    linear_unit_to_meters: f64,
    prime_meridian_degrees: f64,
    towgs84: Option<[f64; 7]>,
}

impl Default for Crs {
    fn default() -> Self {
        Self {
            ellipsoid: Ellipsoid {
                a: WGS84_A,
                f: 1.0 / WGS84_RF,
            },
            datum_name: None,
            projection: None,
            central_meridian: 0.0,
            latitude_origin: 0.0,
            scale_factor: 1.0,
            false_easting: 0.0,
            false_northing: 0.0,
            standard_parallel_1: 0.0,
            standard_parallel_2: 0.0,
            angular_unit_to_degrees: 1.0,
            linear_unit_to_meters: 1.0,
            prime_meridian_degrees: 0.0,
            towgs84: None,
        }
    }
}

/// Tri-state result for comparing two CRS specifications without conflating
/// unsupported EPSG shorthands (e.g. `EPSG:5070`) with semantic contradictions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrsCompatibility {
    Compatible,
    Incompatible(String),
    Unsupported(String),
}

/// `Ok(false)` means the WKT is valid but its projection is not one of the
/// built-in formulas, so the caller can try native PROJ.
pub(crate) fn try_transform_geojson_with_wkt(value: &mut Value, wkt: &str) -> Result<bool, String> {
    let mut crs = Crs::parse(wkt)?;
    let kind = if crs.projection.is_some() {
        let Some(kind) = resolve_projection_kind(&crs)? else {
            return Ok(false);
        };
        kind
    } else {
        if !is_geographic_wkt(wkt) {
            return Ok(false);
        }
        transform_positions(value, &|x, y| {
            let longitude = x * crs.angular_unit_to_degrees + crs.prime_meridian_degrees;
            let latitude = y * crs.angular_unit_to_degrees;
            apply_datum_shift(&crs, longitude, latitude)
        })?;
        return Ok(true);
    };
    apply_spherical_mercator_override(&mut crs);

    transform_positions(value, &|x, y| {
        let easting = x * crs.linear_unit_to_meters;
        let northing = y * crs.linear_unit_to_meters;
        let (longitude, latitude) = match kind {
            ProjectionKind::TransverseMercator => {
                inverse_transverse_mercator(&crs, easting, northing)?
            }
            ProjectionKind::Mercator => inverse_mercator(&crs, easting, northing)?,
            ProjectionKind::Albers => inverse_albers(&crs, easting, northing)?,
        };
        apply_datum_shift(&crs, longitude + crs.prime_meridian_degrees, latitude)
    })?;
    Ok(true)
}

/// Pre-parsed pure-Rust CRS projector so tight pixel loops never re-parse WKT strings.
pub struct ParsedCrs {
    crs: Crs,
    kind: Option<ProjectionKind>,
}

impl ParsedCrs {
    /// Parses a WKT1/WKT2 or EPSG spec once. Returns `Ok(None)` for valid specs
    /// outside the built-in pure-Rust projection formulas.
    pub fn parse(wkt_or_epsg: &str) -> Result<Option<Self>, String> {
        let mut crs = Crs::parse(wkt_or_epsg)?;
        let kind = if crs.projection.is_some() {
            let Some(kind) = resolve_projection_kind(&crs)? else {
                return Ok(None);
            };
            apply_spherical_mercator_override(&mut crs);
            Some(kind)
        } else if is_geographic_wkt(wkt_or_epsg) {
            None
        } else {
            return Ok(None);
        };
        Ok(Some(Self { crs, kind }))
    }

    pub fn to_wgs84(&self, x: f64, y: f64) -> Result<(f64, f64), String> {
        if !x.is_finite() || !y.is_finite() {
            return Err("source coordinate must be finite".to_owned());
        }
        let Some(kind) = self.kind else {
            let longitude = x * self.crs.angular_unit_to_degrees + self.crs.prime_meridian_degrees;
            let latitude = y * self.crs.angular_unit_to_degrees;
            let [lon, lat] = apply_datum_shift(&self.crs, longitude, latitude)?;
            return Ok((lon, lat));
        };
        let easting = x * self.crs.linear_unit_to_meters;
        let northing = y * self.crs.linear_unit_to_meters;
        let (longitude, latitude) = match kind {
            ProjectionKind::TransverseMercator => {
                inverse_transverse_mercator(&self.crs, easting, northing)?
            }
            ProjectionKind::Mercator => inverse_mercator(&self.crs, easting, northing)?,
            ProjectionKind::Albers => inverse_albers(&self.crs, easting, northing)?,
        };
        let [lon, lat] = apply_datum_shift(
            &self.crs,
            longitude + self.crs.prime_meridian_degrees,
            latitude,
        )?;
        if !lon.is_finite() || !lat.is_finite() {
            return Err("projected WGS84 coordinate is non-finite".to_owned());
        }
        Ok((lon, lat))
    }

    pub fn from_wgs84(&self, lon_deg: f64, lat_deg: f64) -> Result<Option<(f64, f64)>, String> {
        if !lon_deg.is_finite() || !lat_deg.is_finite() {
            return Err("WGS84 coordinate must be finite".to_owned());
        }
        if !(-180.0..=180.0).contains(&lon_deg) || !(-90.0..=90.0).contains(&lat_deg) {
            return Err("WGS84 coordinate out of range".to_owned());
        }
        if self.crs.towgs84.is_some() {
            return Ok(None);
        }
        let Some(kind) = self.kind else {
            let x = (lon_deg - self.crs.prime_meridian_degrees) / self.crs.angular_unit_to_degrees;
            let y = lat_deg / self.crs.angular_unit_to_degrees;
            return Ok(Some((x, y)));
        };
        let lon_rad = (lon_deg - self.crs.prime_meridian_degrees).to_radians();
        let lat_rad = lat_deg.to_radians();
        let (easting_m, northing_m) = match kind {
            ProjectionKind::TransverseMercator => {
                forward_transverse_mercator(&self.crs, lon_rad, lat_rad)?
            }
            ProjectionKind::Mercator => forward_mercator(&self.crs, lon_rad, lat_rad)?,
            ProjectionKind::Albers => forward_albers(&self.crs, lon_rad, lat_rad)?,
        };
        let x = easting_m / self.crs.linear_unit_to_meters;
        let y = northing_m / self.crs.linear_unit_to_meters;
        if !x.is_finite() || !y.is_finite() {
            return Err("forward-projected coordinate is non-finite".to_owned());
        }
        Ok(Some((x, y)))
    }
}

pub(crate) fn try_project_point_to_wgs84(
    x: f64,
    y: f64,
    wkt_or_epsg: &str,
) -> Result<Option<(f64, f64)>, String> {
    if !x.is_finite() || !y.is_finite() {
        return Err("source coordinate must be finite".to_owned());
    }
    let Some(parsed) = ParsedCrs::parse(wkt_or_epsg)? else {
        return Ok(None);
    };
    parsed.to_wgs84(x, y).map(Some)
}

/// Projects a single WGS84 point `(lon_deg, lat_deg)` into native `wkt_or_epsg`
/// coordinates `(x, y)` using built-in pure-Rust formulas.
/// Returns `Ok(None)` when the CRS uses an unsupported projection or requires an
/// inverse Helmert `TOWGS84` datum shift (caller may fall back to native PROJ).
pub(crate) fn try_project_wgs84_to_crs(
    lon_deg: f64,
    lat_deg: f64,
    wkt_or_epsg: &str,
) -> Result<Option<(f64, f64)>, String> {
    if !lon_deg.is_finite() || !lat_deg.is_finite() {
        return Err("WGS84 coordinate must be finite".to_owned());
    }
    if !(-180.0..=180.0).contains(&lon_deg) || !(-90.0..=90.0).contains(&lat_deg) {
        return Err("WGS84 coordinate out of range".to_owned());
    }
    let Some(parsed) = ParsedCrs::parse(wkt_or_epsg)? else {
        return Ok(None);
    };
    parsed.from_wgs84(lon_deg, lat_deg)
}

fn is_geographic_wkt(wkt: &str) -> bool {
    find_call(wkt, "GEOGCS").is_some()
        || find_call(wkt, "GEOGCRS").is_some()
        || find_call(wkt, "GEODCRS").is_some()
        || wkt.trim().eq_ignore_ascii_case("EPSG:4326")
}

fn resolve_projection_kind(crs: &Crs) -> Result<Option<ProjectionKind>, String> {
    let Some(projection) = crs.projection.as_deref() else {
        return Ok(None);
    };
    let normalized = normalize_name(projection);
    let kind = match normalized.as_str() {
        "transversemercator" | "gausskruger" | "tmerc" | "utm" => {
            ProjectionKind::TransverseMercator
        }
        "albers" | "albersconicequalarea" | "albersequalarea" => ProjectionKind::Albers,
        "mercator"
        | "mercator1sp"
        | "mercator2sp"
        | "mercatorauxiliarysphere"
        | "popularvisualisationpseudomercator"
        | "pseudomercator" => ProjectionKind::Mercator,
        _ => return Ok(None),
    };
    Ok(Some(kind))
}

fn apply_spherical_mercator_override(crs: &mut Crs) {
    if let Some(projection) = crs.projection.as_deref() {
        let normalized = normalize_name(projection);
        if matches!(
            normalized.as_str(),
            "mercatorauxiliarysphere" | "popularvisualisationpseudomercator" | "pseudomercator"
        ) {
            crs.ellipsoid = Ellipsoid::sphere();
        }
    }
}

fn canonical_datum_key(raw: &str) -> String {
    let norm = normalize_name(raw);
    match norm.as_str() {
        "wgs84"
        | "wgs1984"
        | "dwgs1984"
        | "worldgeodeticsystem1984"
        | "worldgeodeticsystem1984ensemble" => "wgs84".to_owned(),
        "nad83" | "northamericandatum1983" | "dnorthamerican1983" => "nad83".to_owned(),
        "cgcs2000" | "china2000" | "chinageodeticcoordinatesystem2000" => "cgcs2000".to_owned(),
        "etrs89" | "europeanterrestrialreferencesystem1989" => "etrs89".to_owned(),
        _ => norm,
    }
}

/// Returns `Ok(true)` if `spec` parses as ANY geographic CRS (WKT or `EPSG:4326`),
/// regardless of datum/ellipsoid/prime meridian.
pub(crate) fn is_geographic_crs_spec(spec: &str) -> Result<bool, String> {
    let crs = Crs::parse(spec)?;
    Ok(crs.projection.is_none() && is_geographic_wkt(spec))
}

/// Returns the axis linear unit scale factor (meters per native axis unit) for a
/// parsed projected CRS, or `None` for geographic CRSs / unsupported shorthands.
pub(crate) fn crs_linear_unit_to_meters(spec: &str) -> Result<Option<f64>, String> {
    let crs = Crs::parse(spec)?;
    if crs.projection.is_none() {
        return Ok(None);
    }
    Ok(Some(crs.linear_unit_to_meters))
}

/// Returns `Ok(true)` if `spec` resolves to a built-in supported geographic or
/// projected CRS, `Ok(false)` for valid unsupported EPSG shorthands or methods,
/// and `Err(...)` for malformed WKT or mixed horizontal axis units.
pub(crate) fn is_supported_crs_spec(spec: &str) -> Result<bool, String> {
    let crs = Crs::parse(spec)?;
    if crs.projection.is_some() {
        Ok(resolve_projection_kind(&crs)?.is_some())
    } else {
        Ok(is_geographic_wkt(spec))
    }
}

/// Returns `true` if `spec` parses as a WGS84 geographic CRS (EPSG:4326 identity:
/// explicit WGS84 datum/EPSG:4326, WGS84 ellipsoid, Greenwich prime meridian,
/// degree angular units, zero/absent Helmert shift, and no map projection).
pub(crate) fn is_wgs84_geographic_identity(spec: &str) -> Result<bool, String> {
    let crs = Crs::parse(spec)?;
    if crs.projection.is_some() || !is_geographic_wkt(spec) {
        return Ok(false);
    }
    let datum_ok = if spec.trim().eq_ignore_ascii_case("EPSG:4326") {
        true
    } else {
        crs.datum_name
            .as_deref()
            .is_some_and(|d| canonical_datum_key(d) == "wgs84")
    };
    let ellipsoid_ok = (crs.ellipsoid.a - WGS84_A).abs() <= 1e-3
        && (crs.ellipsoid.f - (1.0 / WGS84_RF)).abs() <= 1e-9;
    let pm_ok = crs.prime_meridian_degrees.abs() <= 1e-9;
    let ang_ok = (crs.angular_unit_to_degrees - 1.0).abs() <= 1e-9;
    let towgs84_ok = match crs.towgs84 {
        None => true,
        Some(vals) => vals.iter().all(|v| v.abs() <= 1e-9),
    };
    Ok(datum_ok && ellipsoid_ok && pm_ok && ang_ok && towgs84_ok)
}

/// Compares two CRS specs (EPSG code or WKT1/WKT2), returning `Unsupported` for
/// valid specs outside built-in formulas (such as `EPSG:5070`) rather than
/// misclassifying them as semantic conflicts.
pub(crate) fn compare_crs_compatibility(spec_a: &str, spec_b: &str) -> CrsCompatibility {
    let mut a = match Crs::parse(spec_a) {
        Ok(c) => c,
        Err(e) => return CrsCompatibility::Incompatible(e),
    };
    let mut b = match Crs::parse(spec_b) {
        Ok(c) => c,
        Err(e) => return CrsCompatibility::Incompatible(e),
    };
    let kind_a = if a.projection.is_some() {
        match resolve_projection_kind(&a) {
            Ok(Some(k)) => Some(k),
            Ok(None) => {
                return CrsCompatibility::Unsupported(
                    "first CRS uses unsupported projection method".to_owned(),
                );
            }
            Err(e) => return CrsCompatibility::Incompatible(e),
        }
    } else if is_geographic_wkt(spec_a) {
        None
    } else {
        return CrsCompatibility::Unsupported(
            "first CRS shorthand is not supported by built-in formulas".to_owned(),
        );
    };
    let kind_b = if b.projection.is_some() {
        match resolve_projection_kind(&b) {
            Ok(Some(k)) => Some(k),
            Ok(None) => {
                return CrsCompatibility::Unsupported(
                    "second CRS uses unsupported projection method".to_owned(),
                );
            }
            Err(e) => return CrsCompatibility::Incompatible(e),
        }
    } else if is_geographic_wkt(spec_b) {
        None
    } else {
        return CrsCompatibility::Unsupported(
            "second CRS shorthand is not supported by built-in formulas".to_owned(),
        );
    };
    if kind_a != kind_b {
        return CrsCompatibility::Incompatible("CRS projection kinds disagree".to_owned());
    }
    apply_spherical_mercator_override(&mut a);
    apply_spherical_mercator_override(&mut b);
    let approx = |x: f64, y: f64, tol: f64| (x - y).abs() <= tol;
    if !approx(a.ellipsoid.a, b.ellipsoid.a, 1e-3) || !approx(a.ellipsoid.f, b.ellipsoid.f, 1e-9) {
        return CrsCompatibility::Incompatible("CRS ellipsoids disagree".to_owned());
    }
    if let (Some(da), Some(db)) = (a.datum_name.as_deref(), b.datum_name.as_deref()) {
        if canonical_datum_key(da) != canonical_datum_key(db) {
            return CrsCompatibility::Incompatible(format!(
                "CRS datums disagree ('{da}' vs '{db}')"
            ));
        }
    }
    let ta = a.towgs84.unwrap_or([0.0; 7]);
    let tb = b.towgs84.unwrap_or([0.0; 7]);
    if !ta.iter().zip(tb.iter()).all(|(&x, &y)| approx(x, y, 1e-9)) {
        return CrsCompatibility::Incompatible("CRS TOWGS84 datum shifts disagree".to_owned());
    }
    if !approx(a.prime_meridian_degrees, b.prime_meridian_degrees, 1e-9)
        || !approx(a.angular_unit_to_degrees, b.angular_unit_to_degrees, 1e-9)
        || !approx(a.linear_unit_to_meters, b.linear_unit_to_meters, 1e-9)
    {
        return CrsCompatibility::Incompatible(
            "CRS prime meridian or axis units disagree".to_owned(),
        );
    }
    if kind_a.is_some() {
        let fe_a = a.false_easting * a.linear_unit_to_meters;
        let fe_b = b.false_easting * b.linear_unit_to_meters;
        let fn_a = a.false_northing * a.linear_unit_to_meters;
        let fn_b = b.false_northing * b.linear_unit_to_meters;
        if !approx(a.central_meridian, b.central_meridian, 1e-9)
            || !approx(a.latitude_origin, b.latitude_origin, 1e-9)
            || !approx(a.scale_factor, b.scale_factor, 1e-9)
            || !approx(fe_a, fe_b, 1e-3)
            || !approx(fn_a, fn_b, 1e-3)
            || !approx(a.standard_parallel_1, b.standard_parallel_1, 1e-9)
            || !approx(a.standard_parallel_2, b.standard_parallel_2, 1e-9)
        {
            return CrsCompatibility::Incompatible("CRS projection parameters disagree".to_owned());
        }
    }
    CrsCompatibility::Compatible
}

/// Returns `true` if two CRS specs (EPSG code or WKT1/WKT2) resolve to
/// semantically equivalent datum, ellipsoid, units, prime meridian, Helmert
/// shift, projection method, and projection parameters.
pub(crate) fn are_crs_semantically_compatible(spec_a: &str, spec_b: &str) -> Result<bool, String> {
    match compare_crs_compatibility(spec_a, spec_b) {
        CrsCompatibility::Compatible => Ok(true),
        CrsCompatibility::Incompatible(_) | CrsCompatibility::Unsupported(_) => Ok(false),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProjectionKind {
    TransverseMercator,
    Mercator,
    Albers,
}

impl Crs {
    fn parse(wkt: &str) -> Result<Self, String> {
        let mut crs = Self::default();
        let code = wkt.trim().to_ascii_uppercase();
        if let Some(zone) = code
            .strip_prefix("EPSG:326")
            .or_else(|| code.strip_prefix("EPSG:327"))
        {
            if zone.len() == 2 && zone.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(zone_num) = zone.parse::<u32>() {
                    if (1..=60).contains(&zone_num) {
                        crs.datum_name = Some("WGS 84".to_owned());
                        crs.projection = Some("Transverse_Mercator".to_owned());
                        crs.central_meridian = zone_num as f64 * 6.0 - 183.0;
                        crs.scale_factor = 0.9996;
                        crs.false_easting = 500_000.0;
                        crs.false_northing = if code.starts_with("EPSG:327") {
                            10_000_000.0
                        } else {
                            0.0
                        };
                    }
                }
            }
        } else if code == "EPSG:3857" || code == "EPSG:900913" {
            crs.datum_name = Some("WGS 84".to_owned());
            crs.projection = Some("Mercator_Auxiliary_Sphere".to_owned());
            crs.ellipsoid = Ellipsoid::sphere();
        } else if code == "EPSG:4326" {
            crs.datum_name = Some("WGS 84".to_owned());
        }
        if let Some(datum) = find_call(wkt, "DATUM").or_else(|| find_call(wkt, "ENSEMBLE")) {
            if !datum.name.trim().is_empty() {
                crs.datum_name = Some(datum.name);
            }
        }
        if let Some(spheroid) = find_call(wkt, "SPHEROID").or_else(|| find_call(wkt, "ELLIPSOID")) {
            let args = split_top_level(spheroid.content)?;
            if args.len() >= 3 {
                let a = parse_number(&args[1])?;
                let inverse_flattening = parse_number(&args[2])?;
                if !a.is_finite()
                    || a <= 0.0
                    || !inverse_flattening.is_finite()
                    || inverse_flattening < 0.0
                {
                    return Err("Shapefile .prj SPHEROID 参数无效".to_owned());
                }
                crs.ellipsoid = Ellipsoid {
                    a,
                    f: if inverse_flattening == 0.0 {
                        0.0
                    } else {
                        1.0 / inverse_flattening
                    },
                };
            }
        }

        let geogcs = find_call(wkt, "GEOGCS")
            .or_else(|| find_call(wkt, "GEOGCRS"))
            .or_else(|| find_call(wkt, "BASEGEOGCRS"))
            .or_else(|| find_call(wkt, "GEODCRS"));
        if let Some(geogcs) = &geogcs {
            if let Some(unit) =
                find_call(geogcs.content, "ANGLEUNIT").or_else(|| find_call(geogcs.content, "UNIT"))
            {
                let args = split_top_level(unit.content)?;
                if args.len() >= 2 {
                    let radians = parse_number(&args[1])?;
                    if radians.is_finite() && radians > 0.0 {
                        crs.angular_unit_to_degrees = radians * 180.0 / PI;
                    }
                }
            }
        }
        if let Some(prime) = find_call(wkt, "PRIMEM") {
            let args = split_top_level(prime.content)?;
            if args.len() >= 2 {
                crs.prime_meridian_degrees = parse_number(&args[1])? * crs.angular_unit_to_degrees;
            }
        }

        if let Some(projection) = find_call(wkt, "PROJECTION").or_else(|| find_call(wkt, "METHOD"))
        {
            crs.projection = Some(projection.name);
        }
        // Parse top-level projected linear unit first so WKT2 parameter-level
        // LENGTHUNIT overrides can normalize into CRS linear units cleanly.
        let root_proj_call = find_call(wkt, "PROJCRS").or_else(|| find_call(wkt, "PROJCS"));
        if let Some(root_call) = &root_proj_call {
            let root_args = split_top_level(root_call.content)?;
            let mut found_root_unit = false;
            for arg in root_args.iter().rev() {
                if let Some(u) = find_call(arg, "LENGTHUNIT").or_else(|| find_call(arg, "UNIT")) {
                    // Ensure `arg` itself starts with LENGTHUNIT/UNIT rather than a nested node.
                    let trimmed = arg.trim_start();
                    let upper = trimmed.to_ascii_uppercase();
                    if upper.starts_with("LENGTHUNIT") || upper.starts_with("UNIT") {
                        let uargs = split_top_level(u.content)?;
                        if uargs.len() >= 2 {
                            let factor = parse_number(&uargs[1])?;
                            if factor.is_finite() && factor > 0.0 {
                                crs.linear_unit_to_meters = factor;
                                found_root_unit = true;
                                break;
                            }
                        }
                    }
                }
            }
            if !found_root_unit {
                if let Some(cs_call) = find_call(root_call.content, "CS") {
                    let _ = cs_call;
                }
                for u in find_calls(root_call.content, "UNIT") {
                    let uargs = split_top_level(u.content)?;
                    if uargs.len() >= 2 {
                        let factor = parse_number(&uargs[1])?;
                        if factor.is_finite() && factor > 0.0 {
                            crs.linear_unit_to_meters = factor;
                        }
                    }
                }
            }
        }

        // Parse WKT2 AXIS[...] units independently (reject mixed horizontal axis units).
        let axis_scope = if let Some(root_call) = &root_proj_call {
            root_call.content
        } else if let Some(geogcs) = &geogcs {
            geogcs.content
        } else {
            wkt
        };
        let mut axis_linear_units: Vec<f64> = Vec::new();
        let mut axis_angular_units: Vec<f64> = Vec::new();
        for axis_call in find_calls(axis_scope, "AXIS") {
            let aargs = split_top_level(axis_call.content)?;
            for arg in aargs.iter().skip(2) {
                if let Some(u) = find_call(arg, "LENGTHUNIT") {
                    let uargs = split_top_level(u.content)?;
                    if uargs.len() >= 2 {
                        let f = parse_number(&uargs[1])?;
                        if f.is_finite() && f > 0.0 {
                            axis_linear_units.push(f);
                        }
                    }
                }
                if let Some(u) = find_call(arg, "ANGLEUNIT") {
                    let uargs = split_top_level(u.content)?;
                    if uargs.len() >= 2 {
                        let f = parse_number(&uargs[1])?;
                        if f.is_finite() && f > 0.0 {
                            axis_angular_units.push(f);
                        }
                    }
                }
            }
        }
        if root_proj_call.is_some() {
            if let Some(&first) = axis_linear_units.first() {
                if axis_linear_units.iter().any(|&v| (v - first).abs() > 1e-12) {
                    return Err(
                        "mixed horizontal projected AXIS length units are not supported".to_owned(),
                    );
                }
                crs.linear_unit_to_meters = first;
            }
        } else if let Some(&first) = axis_angular_units.first() {
            if axis_angular_units
                .iter()
                .any(|&v| (v - first).abs() > 1e-12)
            {
                return Err(
                    "mixed horizontal geographic AXIS angle units are not supported".to_owned(),
                );
            }
            crs.angular_unit_to_degrees = first * 180.0 / PI;
        }

        let parameter_with_unit =
            |name: &str, unit_keywords: &[&str]| -> Result<Option<(f64, Option<f64>)>, String> {
                let Some(call) = find_parameter(wkt, name) else {
                    return Ok(None);
                };
                let args = split_top_level(call.content)?;
                if args.len() < 2 {
                    return Err(format!("Shapefile .prj PARAMETER[{name}] 缺少数值"));
                }
                let value = parse_number(&args[1])?;
                let mut factor = None;
                for extra in &args[2..] {
                    for kw in unit_keywords {
                        if let Some(ucall) = find_call(extra, kw) {
                            let uargs = split_top_level(ucall.content)?;
                            if uargs.len() >= 2 {
                                let f = parse_number(&uargs[1])?;
                                if f.is_finite() && f > 0.0 {
                                    factor = Some(f);
                                    break;
                                }
                            }
                        }
                    }
                    if factor.is_some() {
                        break;
                    }
                }
                Ok(Some((value, factor)))
            };

        let param_angle_deg = |names: &[&str]| -> Result<Option<f64>, String> {
            for &name in names {
                if let Some((value, factor_rad)) =
                    parameter_with_unit(name, &["ANGLEUNIT", "UNIT"])?
                {
                    let deg_scale = factor_rad
                        .map(|rad| rad * 180.0 / PI)
                        .unwrap_or(crs.angular_unit_to_degrees);
                    return Ok(Some(value * deg_scale));
                }
            }
            Ok(None)
        };
        let param_length_crs = |names: &[&str]| -> Result<Option<f64>, String> {
            for &name in names {
                if let Some((value, factor_m)) = parameter_with_unit(name, &["LENGTHUNIT", "UNIT"])?
                {
                    let normalized = match factor_m {
                        Some(m_per_unit) => (value * m_per_unit) / crs.linear_unit_to_meters,
                        None => value,
                    };
                    return Ok(Some(normalized));
                }
            }
            Ok(None)
        };
        let param_scale = |names: &[&str]| -> Result<Option<f64>, String> {
            for &name in names {
                if let Some((value, factor)) = parameter_with_unit(name, &["SCALEUNIT", "UNIT"])? {
                    return Ok(Some(value * factor.unwrap_or(1.0)));
                }
            }
            Ok(None)
        };

        if let Some(deg) = param_angle_deg(&[
            "central_meridian",
            "longitude_of_center",
            "longitude_of_natural_origin",
            "longitude_of_false_origin",
            "longitude_of_origin",
        ])? {
            crs.central_meridian = deg;
        }
        if let Some(deg) = param_angle_deg(&[
            "latitude_of_origin",
            "latitude_of_center",
            "latitude_of_natural_origin",
            "latitude_of_false_origin",
        ])? {
            crs.latitude_origin = deg;
        }
        if let Some(sf) = param_scale(&["scale_factor", "scale_factor_at_natural_origin"])? {
            crs.scale_factor = sf;
        }
        if let Some(fe) = param_length_crs(&["false_easting", "easting_at_false_origin"])? {
            crs.false_easting = fe;
        }
        if let Some(fn_val) = param_length_crs(&["false_northing", "northing_at_false_origin"])? {
            crs.false_northing = fn_val;
        }
        if let Some(sp1) =
            param_angle_deg(&["standard_parallel_1", "latitude_of_1st_standard_parallel"])?
        {
            crs.standard_parallel_1 = sp1;
        }
        if let Some(sp2) =
            param_angle_deg(&["standard_parallel_2", "latitude_of_2nd_standard_parallel"])?
        {
            crs.standard_parallel_2 = sp2;
        }
        if let Some(extension) = find_call(wkt, "EXTENSION") {
            let lower = extension.content.to_ascii_lowercase();
            if lower.contains("+proj=merc")
                && lower.contains("+a=6378137")
                && lower.contains("+b=6378137")
            {
                crs.ellipsoid = Ellipsoid::sphere();
            }
        }
        if let Some(towgs84) = find_call(wkt, "TOWGS84") {
            let args = split_top_level(towgs84.content)?;
            if !(3..=7).contains(&args.len()) {
                return Err("Shapefile .prj TOWGS84 参数数量无效".to_owned());
            }
            let mut values = [0.0; 7];
            for (index, arg) in args.iter().enumerate() {
                values[index] = parse_number(arg)?;
            }
            crs.towgs84 = Some(values);
        }
        if !crs.scale_factor.is_finite() || crs.scale_factor <= 0.0 {
            return Err("Shapefile .prj scale_factor 无效".to_owned());
        }
        Ok(crs)
    }
}

#[derive(Debug)]
struct Call<'a> {
    name: String,
    content: &'a str,
}

fn find_call<'a>(input: &'a str, keyword: &str) -> Option<Call<'a>> {
    find_calls(input, keyword).into_iter().next()
}

fn find_calls<'a>(input: &'a str, keyword: &str) -> Vec<Call<'a>> {
    let bytes = input.as_bytes();
    let lower = input.to_ascii_lowercase();
    let needle = keyword.to_ascii_lowercase();
    let mut calls = Vec::new();
    let mut offset = 0;
    while let Some(relative) = lower[offset..].find(&needle) {
        let start = offset + relative;
        let before_ok =
            start == 0 || !bytes[start - 1].is_ascii_alphanumeric() && bytes[start - 1] != b'_';
        let mut cursor = start + needle.len();
        while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
            cursor += 1;
        }
        if before_ok && bytes.get(cursor) == Some(&b'[') {
            if let Some(end) = matching_bracket(bytes, cursor) {
                let name = quoted_name(&input[cursor + 1..end]).unwrap_or_default();
                calls.push(Call {
                    name,
                    content: &input[cursor + 1..end],
                });
                offset = end + 1;
                continue;
            }
        }
        offset = start + needle.len();
    }
    calls
}

fn normalize_param_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn find_parameter<'a>(input: &'a str, name: &str) -> Option<Call<'a>> {
    let target = normalize_param_name(name);
    find_calls(input, "PARAMETER").into_iter().find(|call| {
        split_top_level(call.content)
            .ok()
            .and_then(|args| args.first().and_then(|arg| quoted_name(arg)))
            .is_some_and(|value| normalize_param_name(&value) == target)
    })
}

fn matching_bracket(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quote = None;
    let mut index = open;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if byte == active {
                if bytes.get(index + 1) == Some(&active) {
                    index += 2;
                    continue;
                }
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'[' {
            depth += 1;
        } else if byte == b']' {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(index);
            }
        }
        index += 1;
    }
    None
}

fn split_top_level(input: &str) -> Result<Vec<String>, String> {
    let bytes = input.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut quote = None;
    let mut start = 0usize;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if byte == active {
                if bytes.get(index + 1) == Some(&active) {
                    index += 2;
                    continue;
                }
                quote = None;
            }
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'[' || byte == b'(' {
            depth += 1;
        } else if byte == b']' || byte == b')' {
            depth = depth.checked_sub(1).ok_or("Shapefile .prj 括号不平衡")?;
        } else if byte == b',' && depth == 0 {
            parts.push(input[start..index].trim().to_owned());
            start = index + 1;
        }
        index += 1;
    }
    if quote.is_some() || depth != 0 {
        return Err("Shapefile .prj 引号或括号不平衡".to_owned());
    }
    parts.push(input[start..].trim().to_owned());
    Ok(parts)
}

fn quoted_name(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let bytes = trimmed.as_bytes();
    let quote = *bytes.first()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let mut index = 1usize;
    while index < bytes.len() {
        if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
                continue;
            }
            let value = trimmed[1..index].replace(&quote.to_string().repeat(2), &quote.to_string());
            return Some(value);
        }
        index += 1;
    }
    None
}

fn parse_number(input: &str) -> Result<f64, String> {
    input
        .trim()
        .parse::<f64>()
        .map_err(|_| format!("Shapefile .prj 数值无效: {input}"))
}

fn normalize_name(input: &str) -> String {
    input
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn transform_positions(
    value: &mut Value,
    transform: &dyn Fn(f64, f64) -> Result<[f64; 2], String>,
) -> Result<(), String> {
    match value {
        Value::Array(items) if items.len() >= 2 && items[0].is_number() && items[1].is_number() => {
            let x = items[0].as_f64().ok_or("Shapefile X 坐标无效")?;
            let y = items[1].as_f64().ok_or("Shapefile Y 坐标无效")?;
            let output = transform(x, y)?;
            if !output[0].is_finite() || !output[1].is_finite() {
                return Err("Shapefile 坐标转换返回非有限数值".to_owned());
            }
            items[0] = Value::from(output[0]);
            items[1] = Value::from(output[1]);
        }
        Value::Array(items) => {
            for item in items {
                transform_positions(item, transform)?;
            }
        }
        Value::Object(object) => {
            if let Some(features) = object.get_mut("features").and_then(Value::as_array_mut) {
                for feature in features {
                    transform_positions(feature, transform)?;
                }
            } else if let Some(geometry) = object.get_mut("geometry") {
                transform_positions(geometry, transform)?;
            } else if let Some(geometries) =
                object.get_mut("geometries").and_then(Value::as_array_mut)
            {
                for geometry in geometries {
                    transform_positions(geometry, transform)?;
                }
            } else if let Some(coordinates) = object.get_mut("coordinates") {
                transform_positions(coordinates, transform)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn inverse_transverse_mercator(crs: &Crs, x: f64, northing: f64) -> Result<(f64, f64), String> {
    let ellipsoid = crs.ellipsoid;
    let e2 = ellipsoid.e2();
    let ep2 = e2 / (1.0 - e2);
    let m0 = meridional_arc(ellipsoid, crs.latitude_origin.to_radians());
    let m = (northing - crs.false_northing * crs.linear_unit_to_meters) / crs.scale_factor + m0;
    let a0 = 1.0 - e2 / 4.0 - 3.0 * e2.powi(2) / 64.0 - 5.0 * e2.powi(3) / 256.0;
    let mu = m / (ellipsoid.a * a0);
    let e1 = (1.0 - (1.0 - e2).sqrt()) / (1.0 + (1.0 - e2).sqrt());
    let phi1 = mu
        + (3.0 * e1 / 2.0 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
        + (21.0 * e1.powi(2) / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
        + 151.0 * e1.powi(3) / 96.0 * (6.0 * mu).sin()
        + 1097.0 * e1.powi(4) / 512.0 * (8.0 * mu).sin();
    let sin_phi = phi1.sin();
    let cos_phi = phi1.cos();
    let tan_phi = phi1.tan();
    let n1 = ellipsoid.a / (1.0 - e2 * sin_phi.powi(2)).sqrt();
    let r1 = ellipsoid.a * (1.0 - e2) / (1.0 - e2 * sin_phi.powi(2)).powf(1.5);
    let t1 = tan_phi.powi(2);
    let c1 = ep2 * cos_phi.powi(2);
    let d = (x - crs.false_easting * crs.linear_unit_to_meters) / (n1 * crs.scale_factor);
    let d2 = d * d;
    let d3 = d2 * d;
    let d4 = d2 * d2;
    let d5 = d4 * d;
    let d6 = d3 * d3;
    let latitude = phi1
        - n1 * tan_phi / r1
            * (d2 / 2.0 - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1.powi(2) - 9.0 * ep2) * d4 / 24.0
                + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1.powi(2)
                    - 252.0 * ep2
                    - 3.0 * c1.powi(2))
                    * d6
                    / 720.0);
    let mut longitude = crs.central_meridian.to_radians()
        + (d - (5.0 + 3.0 * t1 + 10.0 * c1 - 4.0 * c1.powi(2) - 9.0 * ep2) * d3 / 6.0
            + (61.0 + 90.0 * t1 + 298.0 * c1 + 45.0 * t1.powi(2) - 252.0 * ep2 - 3.0 * c1.powi(2))
                * d5
                / 120.0)
            / cos_phi;
    let mut latitude = latitude;
    // Refine the truncated Snyder inverse with the forward series so distant
    // Gauss-Kruger coordinates remain well below the 0.0001 degree contract.
    for _ in 0..6 {
        let (forward_x, forward_y) = forward_transverse_mercator(crs, longitude, latitude)?;
        let sin_lat = latitude.sin();
        let cos_lat = latitude.cos();
        let n = ellipsoid.a / (1.0 - e2 * sin_lat.powi(2)).sqrt();
        let r = ellipsoid.a * (1.0 - e2) / (1.0 - e2 * sin_lat.powi(2)).powf(1.5);
        longitude += (x - forward_x) / (n * crs.scale_factor * cos_lat);
        latitude += ((northing - forward_y) / (r * crs.scale_factor)).clamp(-0.01, 0.01);
    }
    Ok((longitude.to_degrees(), latitude.to_degrees()))
}

fn forward_transverse_mercator(
    crs: &Crs,
    longitude: f64,
    latitude: f64,
) -> Result<(f64, f64), String> {
    let lon0 = crs.central_meridian.to_radians();
    let dlon = (longitude - lon0 + PI).rem_euclid(2.0 * PI) - PI;
    if dlon.abs() > 15.0_f64.to_radians() || latitude.abs() > 85.0_f64.to_radians() {
        return Err("coordinate outside Transverse Mercator convergence domain".to_owned());
    }
    let ellipsoid = crs.ellipsoid;
    let e2 = ellipsoid.e2();
    let ep2 = e2 / (1.0 - e2);
    let sin_phi = latitude.sin();
    let cos_phi = latitude.cos();
    let tan_phi = latitude.tan();
    let n = ellipsoid.a / (1.0 - e2 * sin_phi.powi(2)).sqrt();
    let t = tan_phi.powi(2);
    let c = ep2 * cos_phi.powi(2);
    let a = dlon * cos_phi;
    let m = meridional_arc(ellipsoid, latitude)
        - meridional_arc(ellipsoid, crs.latitude_origin.to_radians());
    let x = crs.false_easting * crs.linear_unit_to_meters
        + crs.scale_factor
            * n
            * (a + (1.0 - t + c) * a.powi(3) / 6.0
                + (5.0 - 18.0 * t + t.powi(2) + 72.0 * c - 58.0 * ep2) * a.powi(5) / 120.0);
    let y = crs.false_northing * crs.linear_unit_to_meters
        + crs.scale_factor
            * (m + n
                * tan_phi
                * (a.powi(2) / 2.0
                    + (5.0 - t + 9.0 * c + 4.0 * c.powi(2)) * a.powi(4) / 24.0
                    + (61.0 - 58.0 * t + t.powi(2) + 600.0 * c - 330.0 * ep2) * a.powi(6) / 720.0));
    Ok((x, y))
}

fn inverse_mercator(crs: &Crs, x: f64, y: f64) -> Result<(f64, f64), String> {
    let ellipsoid = crs.ellipsoid;
    let e = ellipsoid.e2().sqrt();
    let standard_parallel = crs.standard_parallel_1.to_radians();
    let k0 = if standard_parallel.abs() > 1e-12 {
        standard_parallel.cos() / (1.0 - ellipsoid.e2() * standard_parallel.sin().powi(2)).sqrt()
    } else {
        crs.scale_factor
    };
    let scaled_y = (y - crs.false_northing * crs.linear_unit_to_meters) / (k0 * ellipsoid.a);
    let t = (-scaled_y).exp();
    let mut phi = PI / 2.0 - 2.0 * t.atan();
    if e > 0.0 {
        for _ in 0..12 {
            let sin_phi = phi.sin();
            let next = PI / 2.0
                - 2.0 * (t * ((1.0 - e * sin_phi) / (1.0 + e * sin_phi)).powf(e / 2.0)).atan();
            if (next - phi).abs() < 1e-13 {
                phi = next;
                break;
            }
            phi = next;
        }
    }
    let longitude = crs.central_meridian.to_radians()
        + (x - crs.false_easting * crs.linear_unit_to_meters) / (k0 * ellipsoid.a);
    Ok((longitude.to_degrees(), phi.to_degrees()))
}

fn forward_mercator(crs: &Crs, longitude: f64, latitude: f64) -> Result<(f64, f64), String> {
    if latitude.abs() >= (89.999_f64).to_radians() {
        return Err("Mercator latitude exceeds valid projection domain".to_owned());
    }
    let ellipsoid = crs.ellipsoid;
    let e = ellipsoid.e2().sqrt();
    let standard_parallel = crs.standard_parallel_1.to_radians();
    let k0 = if standard_parallel.abs() > 1e-12 {
        standard_parallel.cos() / (1.0 - ellipsoid.e2() * standard_parallel.sin().powi(2)).sqrt()
    } else {
        crs.scale_factor
    };
    let x = crs.false_easting * crs.linear_unit_to_meters
        + k0 * ellipsoid.a * (longitude - crs.central_meridian.to_radians());
    let sin_phi = latitude.sin();
    let term = if e > 0.0 {
        ((1.0 - e * sin_phi) / (1.0 + e * sin_phi)).powf(e / 2.0)
    } else {
        1.0
    };
    let y = crs.false_northing * crs.linear_unit_to_meters
        + k0 * ellipsoid.a * ((PI / 4.0 + latitude / 2.0).tan() * term).ln();
    Ok((x, y))
}

fn forward_albers(crs: &Crs, longitude: f64, latitude: f64) -> Result<(f64, f64), String> {
    let ellipsoid = crs.ellipsoid;
    let phi1 = crs.standard_parallel_1.to_radians();
    let phi2 = crs.standard_parallel_2.to_radians();
    let m1 = authalic_m(ellipsoid, phi1);
    let m2 = authalic_m(ellipsoid, phi2);
    let q1 = authalic_q(ellipsoid, phi1);
    let q2 = authalic_q(ellipsoid, phi2);
    let n = if (phi1 - phi2).abs() < 1e-12 {
        phi1.sin()
    } else if ellipsoid.e2().abs() < 1e-15 {
        (phi1.sin() + phi2.sin()) / 2.0
    } else {
        (m1 * m1 - m2 * m2) / (q2 - q1)
    };
    if !n.is_finite() || n.abs() < 1e-12 {
        return Err("Albers projection parameters are degenerate".to_owned());
    }
    let c = m1 * m1 + n * q1;
    let q0 = authalic_q(ellipsoid, crs.latitude_origin.to_radians());
    let q = authalic_q(ellipsoid, latitude);
    let rho0 = ellipsoid.a / n * (c - n * q0).max(0.0).sqrt();
    let rho = ellipsoid.a / n * (c - n * q).max(0.0).sqrt();
    let theta = n * (longitude - crs.central_meridian.to_radians());
    let x = crs.false_easting * crs.linear_unit_to_meters + crs.scale_factor * rho * theta.sin();
    let y = crs.false_northing * crs.linear_unit_to_meters
        + crs.scale_factor * (rho0 - rho * theta.cos());
    Ok((x, y))
}

fn inverse_albers(crs: &Crs, x: f64, y: f64) -> Result<(f64, f64), String> {
    let ellipsoid = crs.ellipsoid;
    let phi1 = crs.standard_parallel_1.to_radians();
    let phi2 = crs.standard_parallel_2.to_radians();
    let m1 = authalic_m(ellipsoid, phi1);
    let m2 = authalic_m(ellipsoid, phi2);
    let q1 = authalic_q(ellipsoid, phi1);
    let q2 = authalic_q(ellipsoid, phi2);
    let n = if (phi1 - phi2).abs() < 1e-12 {
        phi1.sin()
    } else if ellipsoid.e2().abs() < 1e-15 {
        (phi1.sin() + phi2.sin()) / 2.0
    } else {
        (m1 * m1 - m2 * m2) / (q2 - q1)
    };
    if !n.is_finite() || n.abs() < 1e-12 {
        return Err("Shapefile .prj Albers 投影参数退化".to_owned());
    }
    let c = m1 * m1 + n * q1;
    let q0 = authalic_q(ellipsoid, crs.latitude_origin.to_radians());
    let rho0 = ellipsoid.a / n * (c - n * q0).max(0.0).sqrt();
    let dx = (x - crs.false_easting * crs.linear_unit_to_meters) / crs.scale_factor;
    let dy = rho0 - (y - crs.false_northing * crs.linear_unit_to_meters) / crs.scale_factor;
    let mut rho = dx.hypot(dy);
    let mut theta_x = dx;
    let mut theta_y = dy;
    if n < 0.0 {
        rho = -rho;
        theta_x = -theta_x;
        theta_y = -theta_y;
    }
    if rho == 0.0 {
        return Ok((crs.central_meridian, if n > 0.0 { 90.0 } else { -90.0 }));
    }
    let normalized_rho = rho * n / ellipsoid.a;
    let q = (c - normalized_rho * normalized_rho) / n;
    let mut low = -PI / 2.0;
    let mut high = PI / 2.0;
    for _ in 0..80 {
        let mid = (low + high) / 2.0;
        if authalic_q(ellipsoid, mid) < q {
            low = mid;
        } else {
            high = mid;
        }
    }
    let latitude = (low + high) / 2.0;
    let longitude = crs.central_meridian.to_radians() + theta_x.atan2(theta_y) / n;
    Ok((longitude.to_degrees(), latitude.to_degrees()))
}

fn meridional_arc(ellipsoid: Ellipsoid, phi: f64) -> f64 {
    let e2 = ellipsoid.e2();
    ellipsoid.a
        * ((1.0 - e2 / 4.0 - 3.0 * e2.powi(2) / 64.0 - 5.0 * e2.powi(3) / 256.0) * phi
            - (3.0 * e2 / 8.0 + 3.0 * e2.powi(2) / 32.0 + 45.0 * e2.powi(3) / 1024.0)
                * (2.0 * phi).sin()
            + (15.0 * e2.powi(2) / 256.0 + 45.0 * e2.powi(3) / 1024.0) * (4.0 * phi).sin()
            - 35.0 * e2.powi(3) / 3072.0 * (6.0 * phi).sin())
}

fn authalic_m(ellipsoid: Ellipsoid, phi: f64) -> f64 {
    phi.cos() / (1.0 - ellipsoid.e2() * phi.sin().powi(2)).sqrt()
}

fn authalic_q(ellipsoid: Ellipsoid, phi: f64) -> f64 {
    let e2 = ellipsoid.e2();
    if e2.abs() < 1e-15 {
        return 2.0 * phi.sin();
    }
    let e = e2.sqrt();
    let sin_phi = phi.sin();
    (1.0 - e2)
        * (sin_phi / (1.0 - e2 * sin_phi.powi(2))
            - ((1.0 - e * sin_phi) / (1.0 + e * sin_phi)).ln() / (2.0 * e))
}

fn apply_datum_shift(crs: &Crs, longitude: f64, latitude: f64) -> Result<[f64; 2], String> {
    let Some(parameters) = crs.towgs84 else {
        return Ok([longitude, latitude]);
    };
    let phi = latitude.to_radians();
    let lambda = longitude.to_radians();
    let e2 = crs.ellipsoid.e2();
    let n = crs.ellipsoid.a / (1.0 - e2 * phi.sin().powi(2)).sqrt();
    let xyz = [
        (n + 0.0) * phi.cos() * lambda.cos(),
        (n + 0.0) * phi.cos() * lambda.sin(),
        n * (1.0 - e2) * phi.sin(),
    ];
    let target_f = 1.0 / WGS84_RF;
    let target_e2 = target_f * (2.0 - target_f);
    let arcsec = PI / (180.0 * 3600.0);
    let [dx, dy, dz, rx, ry, rz, scale] = parameters;
    let mut rx = rx;
    let mut ry = ry;
    let mut rz = rz;
    rx *= arcsec;
    ry *= arcsec;
    rz *= arcsec;
    let s = 1.0 + scale * 1e-6;
    let shifted = [
        dx + s * xyz[0] - rz * xyz[1] + ry * xyz[2],
        dy + rz * xyz[0] + s * xyz[1] - rx * xyz[2],
        dz - ry * xyz[0] + rx * xyz[1] + s * xyz[2],
    ];
    let target_lon = shifted[1].atan2(shifted[0]);
    let p = shifted[0].hypot(shifted[1]);
    let mut target_lat = (shifted[2] / (p * (1.0 - target_e2))).atan();
    for _ in 0..8 {
        let sin_lat = target_lat.sin();
        let target_n = WGS84_A / (1.0 - target_e2 * sin_lat.powi(2)).sqrt();
        let next = (shifted[2] + target_e2 * target_n * sin_lat).atan2(p);
        if (next - target_lat).abs() < 1e-14 {
            return Ok([target_lon.to_degrees(), next.to_degrees()]);
        }
        target_lat = next;
    }
    Ok([target_lon.to_degrees(), target_lat.to_degrees()])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NANJING_UTM50N: &str = r#"PROJCS["WGS_1984_UTM_Zone_50N",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",117.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
    const CGCS2000_GAUSS_KRUGER: &str = r#"PROJCS["CGCS2000_3_Degree_GK_CM_114E",GEOGCS["GCS_CGCS2000",DATUM["D_CGCS2000",SPHEROID["CGCS2000",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Gauss_Kruger"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",114.0],PARAMETER["Scale_Factor",1.0],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
    const WEB_MERCATOR: &str = r#"PROJCS["WGS_1984_Web_Mercator_Auxiliary_Sphere",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Mercator_Auxiliary_Sphere"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",0.0],PARAMETER["Standard_Parallel_1",0.0],UNIT["Meter",1.0],EXTENSION["PROJ4","+proj=merc +a=6378137 +b=6378137 +lat_ts=0 +lon_0=0 +x_0=0 +y_0=0 +k=1 +units=m +nadgrids=@null +wktext +no_defs"]]"#;

    fn transform_one(wkt: &str, x: f64, y: f64) -> [f64; 2] {
        let mut value = json!({"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[x,y],[x,y],[x,y],[x,y],[x,y]]]},"properties":{}}]});
        assert!(try_transform_geojson_with_wkt(&mut value, wkt).unwrap());
        let point = &value["features"][0]["geometry"]["coordinates"][0][0];
        [point[0].as_f64().unwrap(), point[1].as_f64().unwrap()]
    }

    #[test]
    fn nanjing_esri_utm50n_reprojects_without_native_proj() {
        let point = transform_one(NANJING_UTM50N, 660_584.494_923_552_6, 3_541_698.358_126_461);
        assert!((point[0] - 118.7).abs() < 0.0001, "longitude: {point:?}");
        assert!((point[1] - 32.0).abs() < 0.0001, "latitude: {point:?}");
    }

    #[test]
    fn epsg_utm_and_web_mercator_codes_use_the_same_builtin_formulas() {
        let utm = transform_one("EPSG:32650", 660_584.494_923_552_6, 3_541_698.358_126_461);
        assert!(
            (utm[0] - 118.7).abs() < 0.0001 && (utm[1] - 32.0).abs() < 0.0001,
            "{utm:?}"
        );
        let southern = transform_one("EPSG:32750", 500_000.0, 6_459_564.306_717_208);
        assert!(
            (southern[0] - 117.0).abs() < 0.0001 && (southern[1] + 32.0).abs() < 0.0001,
            "{southern:?}"
        );
        let mercator = transform_one("EPSG:3857", 13_191_359.659_002_919, 3_776_444.350_896_25);
        assert!((mercator[0] - 118.5).abs() < 0.0001 && (mercator[1] - 32.1).abs() < 0.0001);
    }

    #[test]
    fn cgcs2000_gauss_kruger_reprojects_without_native_proj() {
        let point = transform_one(CGCS2000_GAUSS_KRUGER, 500_000.0, 3_533_750.0);
        assert!((point[0] - 114.0).abs() < 0.0001, "longitude: {point:?}");
        assert!(
            (point[1] - 31.926_930_165_1).abs() < 0.0001,
            "latitude: {point:?}"
        );
    }

    #[test]
    fn web_mercator_auxiliary_sphere_reprojects_without_native_proj() {
        let point = transform_one(WEB_MERCATOR, 13_191_359.659_002_919, 3_776_444.350_896_25);
        assert!((point[0] - 118.5).abs() < 0.0001, "longitude: {point:?}");
        assert!((point[1] - 32.1).abs() < 0.0001, "latitude: {point:?}");
        let without_extension = format!("{}]", WEB_MERCATOR.split(",EXTENSION").next().unwrap());
        let point = transform_one(
            &without_extension,
            13_191_359.659_002_919,
            3_776_444.350_896_25,
        );
        assert!((point[0] - 118.5).abs() < 0.0001 && (point[1] - 32.1).abs() < 0.0001);
    }

    fn is_supported(wkt: &str) -> bool {
        let mut value =
            json!({"type":"Polygon","coordinates":[[[0.0,0.0],[1.0,0.0],[1.0,1.0],[0.0,0.0]]]});
        try_transform_geojson_with_wkt(&mut value, wkt).unwrap()
    }

    #[test]
    fn oblique_mercator_methods_are_unsupported() {
        for method in ["Hotine_Oblique_Mercator", "Oblique_Mercator"] {
            let wkt = format!(
                r#"PROJCS["oblique",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["{method}"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],UNIT["Meter",1.0]]"#
            );
            assert!(
                !is_supported(&wkt),
                "{method} must use native PROJ fallback"
            );
        }
    }

    #[test]
    fn mercator_2sp_honors_standard_parallel_scale() {
        let wkt = r#"PROJCS["Mercator_2SP",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Mercator_2SP"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",0.0],PARAMETER["Standard_Parallel_1",30.0],UNIT["Meter",1.0]]"#;
        let point = transform_one(wkt, 964_862.802_508_965_1, 0.0);
        assert!((point[0] - 10.0).abs() < 0.0001, "{point:?}");
        assert!(point[1].abs() < 0.0001, "{point:?}");
    }

    #[test]
    fn geographic_towgs84_shift_is_applied() {
        let wkt = r#"GEOGCS["GCS_shifted",DATUM["D_shifted",SPHEROID["WGS_1984",6378137.0,298.257223563],TOWGS84[0,100,0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
        let point = transform_one(wkt, 0.0, 0.0);
        assert!((point[0] - 0.000_898_315).abs() < 1e-9, "{point:?}");
        assert!(point[1].abs() < 1e-9, "{point:?}");
    }

    #[test]
    fn unknown_epsg_and_arbitrary_crs_are_unsupported() {
        assert!(!is_supported("EPSG:27700"));
        assert!(!is_supported("not a recognized CRS"));
        assert!(!is_supported(r#"PROJCS["unknown projected fixture"]"#));
    }

    #[test]
    fn projected_crs_applies_nonzero_prime_meridian() {
        let wkt = r#"PROJCS["Paris TM",GEOGCS["GCS_Paris",DATUM["D_Paris",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Paris",2.33722917],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",0.0],PARAMETER["Scale_Factor",1.0],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        let point = transform_one(wkt, 500_000.0, 0.0);
        assert!((point[0] - 2.337_229_17).abs() < 0.0001, "{point:?}");
        assert!(point[1].abs() < 0.0001, "{point:?}");
    }

    #[test]
    fn tangent_albers_with_equal_standard_parallels_reprojects() {
        let wkt = r#"PROJCS["Tangent Albers",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",105.0],PARAMETER["Standard_Parallel_1",35.0],PARAMETER["Standard_Parallel_2",35.0],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        let point = transform_one(wkt, 0.0, 3_690_834.924_816_056_6);
        assert!((point[0] - 105.0).abs() < 0.0001, "{point:?}");
        assert!((point[1] - 35.0).abs() < 0.0001, "{point:?}");
    }

    #[test]
    fn albers_and_geographic_wkt_are_recognized() {
        let albers = r#"PROJCS["Albers",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",105.0],PARAMETER["Standard_Parallel_1",25.0],PARAMETER["Standard_Parallel_2",47.0],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        assert!(Crs::parse(albers).is_ok());
        let albers_point = transform_one(albers, 0.0, 3_734_810.818_284_814);
        assert!((albers_point[0] - 105.0).abs() < 0.0001, "{albers_point:?}");
        assert!((albers_point[1] - 35.0).abs() < 0.0001, "{albers_point:?}");
        let point = transform_one(
            r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#,
            118.7,
            32.0,
        );
        assert!((point[0] - 118.7).abs() < 1e-12 && (point[1] - 32.0).abs() < 1e-12);
    }

    #[test]
    fn forward_and_inverse_point_round_trip_for_utm_mercator_and_albers() {
        let (lon, lat) = try_project_point_to_wgs84(500_120.0, 3_449_910.0, "EPSG:32648")
            .unwrap()
            .unwrap();
        let (x, y) = try_project_wgs84_to_crs(lon, lat, "EPSG:32648")
            .unwrap()
            .unwrap();
        assert!((x - 500_120.0).abs() < 1e-4, "x={x}");
        assert!((y - 3_449_910.0).abs() < 1e-4, "y={y}");

        let (mx, my) = try_project_wgs84_to_crs(118.5, 31.25, "EPSG:3857")
            .unwrap()
            .unwrap();
        let (mlon, mlat) = try_project_point_to_wgs84(mx, my, "EPSG:3857")
            .unwrap()
            .unwrap();
        assert!((mlon - 118.5).abs() < 1e-8);
        assert!((mlat - 31.25).abs() < 1e-8);

        let albers = r#"PROJCS["Albers",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",105.0],PARAMETER["Standard_Parallel_1",25.0],PARAMETER["Standard_Parallel_2",47.0],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
        let (ax, ay) = try_project_wgs84_to_crs(108.25, 34.75, albers)
            .unwrap()
            .unwrap();
        let (alon, alat) = try_project_point_to_wgs84(ax, ay, albers).unwrap().unwrap();
        assert!((alon - 108.25).abs() < 1e-6);
        assert!((alat - 34.75).abs() < 1e-6);

        assert_eq!(
            try_project_point_to_wgs84(0.0, 0.0, "EPSG:27700").unwrap(),
            None
        );
        assert_eq!(
            try_project_wgs84_to_crs(0.0, 0.0, "EPSG:27700").unwrap(),
            None
        );

        // Reject far-off TM coordinates instead of folding back onto UTM zone origin.
        assert!(try_project_wgs84_to_crs(-158.12483585, 82.24886834, "EPSG:32648").is_err());

        // 4-digit EPSG:3261 must NOT be misclassified as UTM Zone 1N.
        assert_eq!(
            try_project_point_to_wgs84(500_000.0, 0.0, "EPSG:3261").unwrap(),
            None
        );
        assert_eq!(
            try_project_wgs84_to_crs(-177.0, 0.0, "EPSG:3261").unwrap(),
            None
        );

        // South-orientated Transverse Mercator fails closed instead of inverting signs.
        let tms = r#"PROJCS["Lo19",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator_South_Orientated"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",19],PARAMETER["scale_factor",1],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        assert_eq!(try_project_point_to_wgs84(100.0, 200.0, tms).unwrap(), None);

        // WKT1_GDAL Albers EPSG:5070 uses longitude_of_center = -96.
        let epsg5070 = r#"PROJCS["NAD83 / Conus Albers",GEOGCS["NAD83",DATUM["North_American_Datum_1983",SPHEROID["GRS 1980",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let (ax5, ay5) = try_project_wgs84_to_crs(-96.0, 38.0, epsg5070)
            .unwrap()
            .unwrap();
        assert!(
            ax5.abs() < 1e-4,
            "expected x=0 at central meridian -96, got {ax5}"
        );
        let (lon5, lat5) = try_project_point_to_wgs84(ax5, ay5, epsg5070)
            .unwrap()
            .unwrap();
        assert!((lon5 - (-96.0)).abs() < 1e-6);
        assert!((lat5 - 38.0).abs() < 1e-6);

        // WKT2-only projected CRS (METHOD / ELLIPSOID / LENGTHUNIT / natural origin aliases).
        let wkt2_tm = r#"PROJCRS["WGS 84 / UTM zone 48N",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]]],CONVERSION["UTM zone 48N",METHOD["Transverse Mercator"],PARAMETER["Latitude of natural origin",0,ANGLEUNIT["degree",0.0174532925199433]],PARAMETER["Longitude of natural origin",105,ANGLEUNIT["degree",0.0174532925199433]],PARAMETER["Scale factor at natural origin",0.9996,SCALEUNIT["unity",1]],PARAMETER["False easting",500000,LENGTHUNIT["metre",1]],PARAMETER["False northing",0,LENGTHUNIT["metre",1]]],CS[Cartesian,2],LENGTHUNIT["metre",1]]"#;
        let (wx, wy) = try_project_wgs84_to_crs(105.0, 31.0, wkt2_tm)
            .unwrap()
            .unwrap();
        assert!((wx - 500_000.0).abs() < 1e-4);
        let (wlon, wlat) = try_project_point_to_wgs84(wx, wy, wkt2_tm)
            .unwrap()
            .unwrap();
        assert!((wlon - 105.0).abs() < 1e-6);
        assert!((wlat - 31.0).abs() < 1e-6);
        assert!(are_crs_semantically_compatible("EPSG:32648", wkt2_tm).unwrap());
        assert!(!is_wgs84_geographic_identity(wkt2_tm).unwrap());
        assert!(is_wgs84_geographic_identity("EPSG:4326").unwrap());

        // WKT2 "Albers Equal Area" with per-parameter radian ANGLEUNIT and kilometre LENGTHUNIT.
        let r = std::f64::consts::PI / 180.0;
        let wkt2_aea = format!(
            r#"PROJCRS["Custom Albers",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]]],CONVERSION["AEA",METHOD["Albers Equal Area"],PARAMETER["Latitude of false origin",{lat0},ANGLEUNIT["radian",1]],PARAMETER["Longitude of false origin",{lon0},ANGLEUNIT["radian",1]],PARAMETER["Latitude of 1st standard parallel",{sp1},ANGLEUNIT["radian",1]],PARAMETER["Latitude of 2nd standard parallel",{sp2},ANGLEUNIT["radian",1]],PARAMETER["Easting at false origin",100,LENGTHUNIT["kilometre",1000]],PARAMETER["Northing at false origin",250,LENGTHUNIT["kilometre",1000]]],CS[Cartesian,2],LENGTHUNIT["metre",1]]"#,
            lat0 = 23.0 * r,
            lon0 = -96.0 * r,
            sp1 = 29.5 * r,
            sp2 = 45.5 * r,
        );
        let wkt1_aea = r#"PROJCS["Custom Albers WKT1",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["standard_parallel_1",29.5],PARAMETER["standard_parallel_2",45.5],PARAMETER["latitude_of_center",23],PARAMETER["longitude_of_center",-96],PARAMETER["false_easting",100000],PARAMETER["false_northing",250000],UNIT["metre",1]]"#;
        assert!(are_crs_semantically_compatible(&wkt2_aea, wkt1_aea).unwrap());
        let (ax_w2, ay_w2) = try_project_wgs84_to_crs(-96.0, 23.0, &wkt2_aea)
            .unwrap()
            .unwrap();
        assert!((ax_w2 - 100_000.0).abs() < 1e-3);
        assert!((ay_w2 - 250_000.0).abs() < 1e-3);
        let (ax_w1, ay_w1) = try_project_wgs84_to_crs(-75.0, 35.0, wkt1_aea)
            .unwrap()
            .unwrap();
        let (bx_w2, by_w2) = try_project_wgs84_to_crs(-75.0, 35.0, &wkt2_aea)
            .unwrap()
            .unwrap();
        assert!((ax_w1 - bx_w2).abs() < 1e-3);
        assert!((ay_w1 - by_w2).abs() < 1e-3);
        let (rlon, rlat) = try_project_point_to_wgs84(bx_w2, by_w2, &wkt2_aea)
            .unwrap()
            .unwrap();
        assert!((rlon - (-75.0)).abs() < 1e-6);
        assert!((rlat - 35.0).abs() < 1e-6);

        // Non-WGS84 geographic CRS (e.g. non-Greenwich prime meridian) fails WGS84 identity.
        let paris_geog = r#"GEOGCS["NTF (Paris)",DATUM["Nouvelle_Triangulation_Francaise_Paris",SPHEROID["Clarke 1880 (IGN)",6378249.2,293.4660212936269]],PRIMEM["Paris",2.337229166666667],UNIT["degree",0.0174532925199433]]"#;
        assert!(!is_wgs84_geographic_identity(paris_geog).unwrap());
        assert!(!are_crs_semantically_compatible(wkt2_tm, wkt1_aea).unwrap());

        // CGCS2000 / NAD83 must NOT pass WGS84 identity despite near-identical ellipsoid.
        let cgcs2000 = r#"GEOGCS["China Geodetic Coordinate System 2000",DATUM["China_2000",SPHEROID["CGCS2000",6378137,298.257222101]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        assert!(!is_wgs84_geographic_identity(cgcs2000).unwrap());
        assert!(matches!(
            compare_crs_compatibility("EPSG:4326", cgcs2000),
            CrsCompatibility::Incompatible(_)
        ));
        let shifted = r#"GEOGCS["WGS 84 Shifted",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563],TOWGS84[12,34,56,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        assert!(!is_wgs84_geographic_identity(shifted).unwrap());
        assert!(matches!(
            compare_crs_compatibility("EPSG:4326", shifted),
            CrsCompatibility::Incompatible(_)
        ));
        // Unsupported shorthand EPSG:5070 reports Unsupported (not Incompatible).
        assert!(!is_supported_crs_spec("EPSG:5070").unwrap());
        assert!(matches!(
            compare_crs_compatibility("EPSG:5070", epsg5070),
            CrsCompatibility::Unsupported(_)
        ));
        // WKT2 AXIS units parsed independently; mixed horizontal AXIS units rejected.
        let wkt2_km_axis = format!(
            r#"PROJCRS["Albers km",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]]],CONVERSION["AEA",METHOD["Albers Equal Area"],PARAMETER["Latitude of false origin",{lat0},ANGLEUNIT["radian",1]],PARAMETER["Longitude of false origin",{lon0},ANGLEUNIT["radian",1]],PARAMETER["Latitude of 1st standard parallel",{sp1},ANGLEUNIT["radian",1]],PARAMETER["Latitude of 2nd standard parallel",{sp2},ANGLEUNIT["radian",1]],PARAMETER["Easting at false origin",100000,LENGTHUNIT["metre",1]],PARAMETER["Northing at false origin",250000,LENGTHUNIT["metre",1]]],CS[Cartesian,2],AXIS["easting (X)",east,ORDER[1],LENGTHUNIT["kilometre",1000]],AXIS["northing (Y)",north,ORDER[2],LENGTHUNIT["kilometre",1000]]]"#,
            lat0 = 23.0 * r,
            lon0 = -96.0 * r,
            sp1 = 29.5 * r,
            sp2 = 45.5 * r,
        );
        let (kx, ky) = try_project_wgs84_to_crs(-96.0, 23.0, &wkt2_km_axis)
            .unwrap()
            .unwrap();
        assert!((kx - 100.0).abs() < 1e-6);
        assert!((ky - 250.0).abs() < 1e-6);
        let wkt2_mixed_axis = r#"PROJCRS["Bad Axis",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0]],CONVERSION["UTM",METHOD["Transverse Mercator"],PARAMETER["Longitude of natural origin",105]],CS[Cartesian,2],AXIS["easting",east,ORDER[1],LENGTHUNIT["metre",1]],AXIS["northing",north,ORDER[2],LENGTHUNIT["kilometre",1000]]]"#;
        assert!(is_supported_crs_spec(wkt2_mixed_axis).is_err());
    }
}
