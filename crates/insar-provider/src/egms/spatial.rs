//! AOI spatial validation, EGMS 3-degree bbox subdivision, and local exact
//! polygon intersection enforcing EOStage's spatial Iron Law.

use serde_json::Value;

use crate::declarative_catalog::spatial::{
    compute_remote_bboxes, compute_remote_bboxes_from_bbox, local_polygon_intersects_item,
    AoiPolygon, Bbox, IntersectionResult,
};

use super::EgmsError;

/// Maximum span (degrees) accepted by a single EGMS archive spatial query.
pub const EGMS_MAX_SINGLE_QUERY_DEGREES: f64 = 3.0;

/// Target maximum tile span (degrees) when subdividing an oversized bbox.
pub const EGMS_SUBDIVISION_TILE_DEGREES: f64 = 2.5;

/// Default fail-closed limit on subdivided remote bbox queries per search.
pub const DEFAULT_MAX_QUERY_TILES: usize = 16;

const MIN_BBOX_SPAN_DEGREES: f64 = 1e-9;
const MIN_POLYGON_AREA_SQ_DEGREES: f64 = 1e-12;
const VERTEX_EPSILON: f64 = 1e-12;

/// Validates a single WGS84 bbox `[west, south, east, north]`.
pub fn validate_bbox(bbox: Bbox) -> Result<Bbox, EgmsError> {
    let split = compute_remote_bboxes_from_bbox(bbox).map_err(EgmsError::from_catalog_security)?;
    if split.len() != 1 {
        return Err(EgmsError::InvalidQuery(
            "bbox crosses the antimeridian and must be split before querying EGMS".into(),
        ));
    }
    Ok(split[0])
}

fn validate_non_degenerate_aoi(aoi: &AoiPolygon) -> Result<(), EgmsError> {
    aoi.validate().map_err(EgmsError::from_catalog_security)?;
    let ring = &aoi.exterior;
    if ring.len() < 3 {
        return Err(EgmsError::InvalidQuery(
            "AOI exterior ring must contain at least 3 distinct vertices".into(),
        ));
    }

    // Unwrap longitudes sequentially so antimeridian-crossing polygons retain true area.
    let mut unwrapped = Vec::with_capacity(ring.len());
    let mut prev_lon = ring[0][0];
    unwrapped.push(ring[0]);
    for &[lon, lat] in &ring[1..] {
        let mut adjusted = lon;
        while adjusted - prev_lon > 180.0 {
            adjusted -= 360.0;
        }
        while adjusted - prev_lon < -180.0 {
            adjusted += 360.0;
        }
        unwrapped.push([adjusted, lat]);
        prev_lon = adjusted;
    }

    let effective_len = if unwrapped.len() >= 2
        && (unwrapped[0][0] - unwrapped[unwrapped.len() - 1][0]).abs() <= VERTEX_EPSILON
        && (unwrapped[0][1] - unwrapped[unwrapped.len() - 1][1]).abs() <= VERTEX_EPSILON
    {
        unwrapped.len() - 1
    } else {
        unwrapped.len()
    };

    let mut distinct: Vec<[f64; 2]> = Vec::with_capacity(effective_len);
    for &pt in &unwrapped[..effective_len] {
        let seen = distinct.iter().any(|&other| {
            (pt[0] - other[0]).abs() <= VERTEX_EPSILON && (pt[1] - other[1]).abs() <= VERTEX_EPSILON
        });
        if !seen {
            distinct.push(pt);
        }
    }
    if distinct.len() < 3 {
        return Err(EgmsError::InvalidQuery(
            "AOI exterior ring is degenerate (fewer than 3 unique vertices)".into(),
        ));
    }

    let mut double_area = 0.0f64;
    let n = unwrapped.len();
    for i in 0..n {
        let a = unwrapped[i];
        let b = unwrapped[(i + 1) % n];
        double_area += a[0] * b[1] - b[0] * a[1];
    }
    let area = 0.5 * double_area.abs();
    if !area.is_finite() || area <= MIN_POLYGON_AREA_SQ_DEGREES {
        return Err(EgmsError::InvalidQuery(
            "AOI exterior ring has zero or degenerate planar area".into(),
        ));
    }
    Ok(())
}

/// Converts an `AoiPolygon` into bounded WGS84 query bboxes suitable for EGMS.
///
/// Raw multi-vertex user polygons are never returned or transmitted remotely.
/// Any bbox wider than `3.0` degrees longitude or taller than `3.0` degrees
/// latitude is deterministically subdivided into tiles of at most `2.5` x `2.5`
/// degrees, failing closed if the total tile count across all split bboxes
/// exceeds `max_tiles`.
pub fn plan_egms_query_bboxes(aoi: &AoiPolygon, max_tiles: usize) -> Result<Vec<Bbox>, EgmsError> {
    if max_tiles == 0 {
        return Err(EgmsError::InvalidQuery(
            "max_query_tiles must be at least 1".into(),
        ));
    }
    validate_non_degenerate_aoi(aoi)?;

    let base_bboxes = compute_remote_bboxes(aoi).map_err(EgmsError::from_catalog_security)?;
    let mut plans: Vec<(Bbox, usize, usize)> = Vec::with_capacity(base_bboxes.len());
    let mut required_total: usize = 0;

    // Pre-sum required tiles across ALL base bboxes (including antimeridian halves)
    // before enforcing the budget so TileBudgetExceeded reports the exact total.
    for bbox in base_bboxes {
        let [west, south, east, north] = validate_bbox(bbox)?;
        let width = east - west;
        let height = north - south;
        if width <= MIN_BBOX_SPAN_DEGREES || height <= MIN_BBOX_SPAN_DEGREES {
            return Err(EgmsError::InvalidQuery(
                "AOI bounding box has zero or degenerate span".into(),
            ));
        }

        let needs_subdivision =
            width > EGMS_MAX_SINGLE_QUERY_DEGREES || height > EGMS_MAX_SINGLE_QUERY_DEGREES;
        let (nx, ny) = if needs_subdivision {
            (
                ceil_tile_count(width, EGMS_SUBDIVISION_TILE_DEGREES),
                ceil_tile_count(height, EGMS_SUBDIVISION_TILE_DEGREES),
            )
        } else {
            (1, 1)
        };
        let tile_count = nx.saturating_mul(ny);
        required_total = required_total.saturating_add(tile_count);
        plans.push(([west, south, east, north], nx, ny));
    }

    if required_total > max_tiles {
        return Err(EgmsError::TileBudgetExceeded {
            required_tiles: required_total,
            max_tiles,
        });
    }

    let mut planned = Vec::with_capacity(required_total);
    for ([west, south, east, north], nx, ny) in plans {
        if nx == 1 && ny == 1 {
            planned.push([west, south, east, north]);
            continue;
        }
        let width = east - west;
        let height = north - south;
        for iy in 0..ny {
            let t_south = south + height * (iy as f64) / (ny as f64);
            let t_north = if iy + 1 == ny {
                north
            } else {
                south + height * ((iy + 1) as f64) / (ny as f64)
            };
            for ix in 0..nx {
                let t_west = west + width * (ix as f64) / (nx as f64);
                let t_east = if ix + 1 == nx {
                    east
                } else {
                    west + width * ((ix + 1) as f64) / (nx as f64)
                };
                if (t_east - t_west) <= MIN_BBOX_SPAN_DEGREES
                    || (t_north - t_south) <= MIN_BBOX_SPAN_DEGREES
                {
                    return Err(EgmsError::InvalidQuery(
                        "subdivided EGMS query tile has degenerate span".into(),
                    ));
                }
                planned.push([t_west, t_south, t_east, t_north]);
            }
        }
    }

    Ok(planned)
}

fn ceil_tile_count(span: f64, max_tile_span: f64) -> usize {
    if span <= 0.0 || max_tile_span <= 0.0 {
        return 1;
    }
    let count = (span / max_tile_span).ceil();
    if !count.is_finite() || count < 1.0 {
        1
    } else if count >= (usize::MAX as f64) {
        usize::MAX
    } else {
        count as usize
    }
}

/// Evaluates exact local intersection between an `AoiPolygon` and an EGMS burst
/// or 100 km tile footprint, returning intersection status and overlap ratio.
pub fn filter_hit_by_aoi(
    aoi: &AoiPolygon,
    item_bbox: Option<Bbox>,
    item_geometry: Option<&Value>,
) -> IntersectionResult {
    local_polygon_intersects_item(aoi, item_bbox, item_geometry)
}

/// Parses either a flat `[west, south, east, north]` array or a 2-pair
/// `[[west, south], [east, north]]` coordinate array into a validated `Bbox`.
pub fn parse_bbox_array(val: &Value) -> Option<Bbox> {
    let arr = val.as_array()?;
    if arr.len() == 2 {
        let sw = arr[0].as_array()?;
        let ne = arr[1].as_array()?;
        if sw.len() < 2 || ne.len() < 2 {
            return None;
        }
        let west = sw[0].as_f64()?;
        let south = sw[1].as_f64()?;
        let east = ne[0].as_f64()?;
        let north = ne[1].as_f64()?;
        return validate_bbox([west, south, east, north]).ok();
    }
    if arr.len() < 4 {
        return None;
    }
    let west = arr[0].as_f64()?;
    let south = arr[1].as_f64()?;
    let east = arr[2].as_f64()?;
    let north = arr[3].as_f64()?;
    validate_bbox([west, south, east, north]).ok()
}
