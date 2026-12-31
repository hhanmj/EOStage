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

/// Converts an `AoiPolygon` into bounded WGS84 query bboxes suitable for EGMS.
///
/// Raw multi-vertex user polygons are never returned or transmitted remotely.
/// Any bbox wider than `3.0` degrees longitude or taller than `3.0` degrees
/// latitude is deterministically subdivided into tiles of at most `2.5` x `2.5`
/// degrees, failing closed if the total tile count exceeds `max_tiles`.
pub fn plan_egms_query_bboxes(aoi: &AoiPolygon, max_tiles: usize) -> Result<Vec<Bbox>, EgmsError> {
    if max_tiles == 0 {
        return Err(EgmsError::InvalidQuery(
            "max_query_tiles must be at least 1".into(),
        ));
    }

    let base_bboxes = compute_remote_bboxes(aoi).map_err(EgmsError::from_catalog_security)?;
    let mut planned = Vec::new();
    let mut required_total: usize = 0;

    for bbox in base_bboxes {
        let [west, south, east, north] = validate_bbox(bbox)?;
        let width = (east - west).max(0.0);
        let height = (north - south).max(0.0);

        let needs_subdivision =
            width > EGMS_MAX_SINGLE_QUERY_DEGREES || height > EGMS_MAX_SINGLE_QUERY_DEGREES;

        if !needs_subdivision {
            required_total = required_total.saturating_add(1);
            if required_total > max_tiles {
                return Err(EgmsError::TileBudgetExceeded {
                    required_tiles: required_total,
                    max_tiles,
                });
            }
            planned.push([west, south, east, north]);
            continue;
        }

        let nx = ceil_tile_count(width, EGMS_SUBDIVISION_TILE_DEGREES);
        let ny = ceil_tile_count(height, EGMS_SUBDIVISION_TILE_DEGREES);
        let tile_count = nx.saturating_mul(ny);
        required_total = required_total.saturating_add(tile_count);
        if required_total > max_tiles {
            return Err(EgmsError::TileBudgetExceeded {
                required_tiles: required_total,
                max_tiles,
            });
        }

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

/// Parses a JSON array `[west, south, east, north]` into a validated `Bbox`.
pub fn parse_bbox_array(val: &Value) -> Option<Bbox> {
    let arr = val.as_array()?;
    if arr.len() < 4 {
        return None;
    }
    let west = arr[0].as_f64()?;
    let south = arr[1].as_f64()?;
    let east = arr[2].as_f64()?;
    let north = arr[3].as_f64()?;
    validate_bbox([west, south, east, north]).ok()
}
