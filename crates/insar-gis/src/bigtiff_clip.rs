//! Exact `EPSG:3857` MultiPolygon + inner-hole AOI scanline rasterizer for 256x256 BigTIFF tiles.
//!
//! Geometry rings (both exterior polygons and interior holes) are projected to Web Mercator
//! (`EPSG:3857`) meters once up front and tested against each tile block:
//! - Fast path 1 (`Outside`): tile bbox disjoint from AOI or wholly inside a hole -> sparse skip.
//! - Fast path 2 (`InsideOpaque`): tile bbox wholly inside an exterior ring and disjoint from all
//!   edges/holes -> skip per-pixel rasterization.
//! - Boundary tiles: scanline even-odd parity rasterizer over all exterior + interior ring edges.

use crate::bigtiff_codec::{BigTiffError, BIGTIFF_TILE_PIXELS, BIGTIFF_TILE_SIZE};
use serde_json::Value;

/// Half-world extent of Web Mercator (`EPSG:3857`) in meters.
pub const EPSG3857_ORIGIN_SHIFT: f64 = 20_037_508.342_789_244;
/// Full-world span of Web Mercator (`EPSG:3857`) in meters.
pub const EPSG3857_WORLD_SPAN: f64 = 40_075_016.685_578_49;
/// Maximum Web Mercator latitude in degrees.
pub const EPSG3857_MAX_LAT: f64 = 85.051_128_779_806_59;

/// Project WGS84 `(lon, lat)` degrees to Web Mercator (`EPSG:3857`) meters `[x, y]`.
#[inline]
pub fn lonlat_to_epsg3857(lon: f64, lat: f64) -> [f64; 2] {
    let clamped_lat = lat.clamp(-EPSG3857_MAX_LAT, EPSG3857_MAX_LAT);
    let x = lon.clamp(-180.0, 180.0) * (EPSG3857_ORIGIN_SHIFT / 180.0);
    let rad = clamped_lat.to_radians();
    let y = (std::f64::consts::FRAC_PI_4 + 0.5 * rad).tan().ln()
        * (EPSG3857_ORIGIN_SHIFT / std::f64::consts::PI);
    [x, y]
}

/// Pixel resolution (meters/pixel) for Web Mercator XYZ zoom level `z`.
#[inline]
pub fn epsg3857_resolution(zoom: u32) -> f64 {
    EPSG3857_WORLD_SPAN / ((BIGTIFF_TILE_SIZE as f64) * 2.0_f64.powi(zoom as i32))
}

/// Bounding box `[min_x, min_y, max_x, max_y]` in `EPSG:3857` meters for XYZ tile `(z, tx, ty)`.
#[inline]
pub fn epsg3857_tile_bounds(zoom: u32, tx: u32, ty: u32) -> [f64; 4] {
    let res = epsg3857_resolution(zoom);
    let tile_span = (BIGTIFF_TILE_SIZE as f64) * res;
    let min_x = -EPSG3857_ORIGIN_SHIFT + f64::from(tx) * tile_span;
    let max_x = min_x + tile_span;
    let max_y = EPSG3857_ORIGIN_SHIFT - f64::from(ty) * tile_span;
    let min_y = max_y - tile_span;
    [min_x, min_y, max_x, max_y]
}

/// One WGS84 lon/lat polygon `(exterior_ring, interior_hole_rings)`.
pub type LonLatPolygonRings = (Vec<[f64; 2]>, Vec<Vec<[f64; 2]>>);

/// One polygon in `EPSG:3857` meters with one exterior ring and zero or more interior hole rings.
#[derive(Clone, Debug)]
pub struct ProjectedPolygon {
    pub exterior: Vec<[f64; 2]>,
    pub interiors: Vec<Vec<[f64; 2]>>,
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    x_min: f64,
    x_max: f64,
    y_min: f64,
    y_max: f64,
}

/// Result of fast-path classification for one `256x256` tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileClipClassification {
    /// Completely outside the AOI (or completely inside an inner hole): omit as sparse tile.
    Outside,
    /// Completely inside the AOI and disjoint from all hole rings: write all-opaque without clipping.
    InsideOpaque,
    /// Intersects at least one exterior or hole ring edge: rasterize per-pixel mask.
    Boundary,
}

/// Per-polygon indexed edge set (one exterior ring plus all of its interior hole rings).
#[derive(Clone, Debug)]
struct IndexedPolygon {
    bbox: [f64; 4], // [min_x, min_y, max_x, max_y]
    edges: Vec<Edge>,
}

impl IndexedPolygon {
    fn contains_point(&self, x: f64, y: f64) -> bool {
        if x < self.bbox[0] || x > self.bbox[2] || y < self.bbox[1] || y > self.bbox[3] {
            return false;
        }
        let mut inside = false;
        for e in &self.edges {
            if y < e.y_min || y > e.y_max {
                continue;
            }
            if (e.y0 > y) != (e.y1 > y) {
                let x_cross = e.x0 + (e.x1 - e.x0) * (y - e.y0) / (e.y1 - e.y0);
                if x < x_cross {
                    inside = !inside;
                }
            }
        }
        inside
    }

    fn classify_tile_bbox(&self, tile_bbox: [f64; 4]) -> TileClipClassification {
        let [tx0, ty0, tx1, ty1] = tile_bbox;
        if tx1 <= self.bbox[0] || tx0 >= self.bbox[2] || ty1 <= self.bbox[1] || ty0 >= self.bbox[3]
        {
            return TileClipClassification::Outside;
        }
        for e in &self.edges {
            if segment_intersects_aabb(e, tx0, ty0, tx1, ty1) {
                return TileClipClassification::Boundary;
            }
        }
        let cx = 0.5 * (tx0 + tx1);
        let cy = 0.5 * (ty0 + ty1);
        if self.contains_point(cx, cy) {
            TileClipClassification::InsideOpaque
        } else {
            TileClipClassification::Outside
        }
    }
}

/// Pre-indexed `EPSG:3857` MultiPolygon + inner-hole AOI clip mask.
///
/// Evaluates exact even-odd parity within each polygon (exterior ring + its interior hole rings)
/// and union (`OR`) semantics across polygons so overlapping polygons in a GeoJSON
/// `FeatureCollection` never XOR-punch unintended transparent holes while nested islands inside
/// holes remain exact.
#[derive(Clone, Debug)]
pub struct AoiClipMask {
    polygons: Vec<IndexedPolygon>,
    bbox: [f64; 4], // [min_x, min_y, max_x, max_y]
}

impl AoiClipMask {
    /// Build an AOI clip mask from already-projected `EPSG:3857` polygons (exterior + hole rings).
    pub fn from_epsg3857_polygons(polygons: &[ProjectedPolygon]) -> Result<Self, BigTiffError> {
        let mut indexed = Vec::with_capacity(polygons.len());
        let mut global_min_x = f64::INFINITY;
        let mut global_min_y = f64::INFINITY;
        let mut global_max_x = f64::NEG_INFINITY;
        let mut global_max_y = f64::NEG_INFINITY;

        for poly in polygons {
            let mut edges = Vec::new();
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;

            let mut push_ring = |ring: &[[f64; 2]]| -> Result<(), BigTiffError> {
                if ring.len() < 3 {
                    return Ok(());
                }
                for pt in ring {
                    if !pt[0].is_finite() || !pt[1].is_finite() {
                        return Err(BigTiffError::Geometry(
                            "AOI ring contains non-finite coordinate".to_owned(),
                        ));
                    }
                    min_x = min_x.min(pt[0]);
                    min_y = min_y.min(pt[1]);
                    max_x = max_x.max(pt[0]);
                    max_y = max_y.max(pt[1]);
                }
                let n = ring.len();
                for i in 0..n {
                    let p0 = ring[i];
                    let p1 = ring[(i + 1) % n];
                    if (p0[0] - p1[0]).abs() == 0.0 && (p0[1] - p1[1]).abs() == 0.0 {
                        continue;
                    }
                    edges.push(Edge {
                        x0: p0[0],
                        y0: p0[1],
                        x1: p1[0],
                        y1: p1[1],
                        x_min: p0[0].min(p1[0]),
                        x_max: p0[0].max(p1[0]),
                        y_min: p0[1].min(p1[1]),
                        y_max: p0[1].max(p1[1]),
                    });
                }
                Ok(())
            };

            push_ring(&poly.exterior)?;
            for hole in &poly.interiors {
                push_ring(hole)?;
            }

            if !edges.is_empty() && min_x.is_finite() && max_x.is_finite() {
                global_min_x = global_min_x.min(min_x);
                global_min_y = global_min_y.min(min_y);
                global_max_x = global_max_x.max(max_x);
                global_max_y = global_max_y.max(max_y);
                indexed.push(IndexedPolygon {
                    bbox: [min_x, min_y, max_x, max_y],
                    edges,
                });
            }
        }

        if indexed.is_empty() || !global_min_x.is_finite() || !global_max_x.is_finite() {
            return Err(BigTiffError::Geometry(
                "AOI geometry contains no valid polygon rings".to_owned(),
            ));
        }

        Ok(Self {
            polygons: indexed,
            bbox: [global_min_x, global_min_y, global_max_x, global_max_y],
        })
    }

    /// Build an AOI clip mask from WGS84 lon/lat polygons (`exterior` + `interiors` holes).
    pub fn from_lonlat_polygons(polygons: &[LonLatPolygonRings]) -> Result<Self, BigTiffError> {
        let mut projected = Vec::with_capacity(polygons.len());
        for (ext, holes) in polygons {
            let proj_ext = project_lonlat_ring(ext)?;
            let mut proj_holes = Vec::with_capacity(holes.len());
            for hole in holes {
                proj_holes.push(project_lonlat_ring(hole)?);
            }
            projected.push(ProjectedPolygon {
                exterior: proj_ext,
                interiors: proj_holes,
            });
        }
        Self::from_epsg3857_polygons(&projected)
    }

    /// Parse a GeoJSON `Polygon`, `MultiPolygon`, `Feature`, or `FeatureCollection` (WGS84 lon/lat)
    /// into an `EPSG:3857` `AoiClipMask`, preserving all exterior rings and interior hole rings.
    pub fn from_geojson(value: &Value) -> Result<Self, BigTiffError> {
        let mut polygons: Vec<ProjectedPolygon> = Vec::new();
        collect_geojson_polygons(value, &mut polygons)?;
        Self::from_epsg3857_polygons(&polygons)
    }

    /// Overall `EPSG:3857` bounding box `[min_x, min_y, max_x, max_y]` of the AOI.
    pub const fn bbox_epsg3857(&self) -> [f64; 4] {
        self.bbox
    }

    /// Union point-in-polygon test in `EPSG:3857` meters (per-polygon even-odd for holes,
    /// logical OR across polygons).
    pub fn contains_point(&self, x: f64, y: f64) -> bool {
        if x < self.bbox[0] || x > self.bbox[2] || y < self.bbox[1] || y > self.bbox[3] {
            return false;
        }
        self.polygons.iter().any(|poly| poly.contains_point(x, y))
    }

    /// Classify a tile bounding box `[min_x, min_y, max_x, max_y]` in `EPSG:3857` meters.
    ///
    /// Evaluates union semantics across polygons: if any polygon completely covers the tile
    /// (`InsideOpaque`), the union is `InsideOpaque`; otherwise `Boundary` if any polygon edge
    /// intersects the tile, or `Outside` if all polygons exclude it.
    pub fn classify_tile_bbox(&self, tile_bbox: [f64; 4]) -> TileClipClassification {
        let [tx0, ty0, tx1, ty1] = tile_bbox;
        if tx1 <= self.bbox[0] || tx0 >= self.bbox[2] || ty1 <= self.bbox[1] || ty0 >= self.bbox[3]
        {
            return TileClipClassification::Outside;
        }
        let mut any_boundary = false;
        for poly in &self.polygons {
            match poly.classify_tile_bbox(tile_bbox) {
                TileClipClassification::InsideOpaque => {
                    return TileClipClassification::InsideOpaque;
                }
                TileClipClassification::Boundary => {
                    any_boundary = true;
                }
                TileClipClassification::Outside => {}
            }
        }
        if any_boundary {
            TileClipClassification::Boundary
        } else {
            TileClipClassification::Outside
        }
    }

    /// Rasterize the exact union-of-polygons clip mask for a north-up tile whose top-left corner is
    /// `(tile_left_x, tile_top_y)` with positive pixel resolution `pixel_res` meters/pixel.
    ///
    /// Writes `255` for inside pixels and `0` for outside/hole pixels into `mask_out`
    /// (`width * height` bytes), and returns the number of inside pixels.
    pub fn rasterize_tile_mask(
        &self,
        tile_left_x: f64,
        tile_top_y: f64,
        pixel_res: f64,
        width: usize,
        height: usize,
        mask_out: &mut [u8],
    ) -> usize {
        let total = width * height;
        debug_assert_eq!(mask_out.len(), total);
        mask_out.fill(0);
        if width == 0 || height == 0 || pixel_res <= 0.0 || !pixel_res.is_finite() {
            return 0;
        }

        let tile_right_x = tile_left_x + (width as f64) * pixel_res;
        let tile_bot_y = tile_top_y - (height as f64) * pixel_res;
        let tile_bbox = [tile_left_x, tile_bot_y, tile_right_x, tile_top_y];
        match self.classify_tile_bbox(tile_bbox) {
            TileClipClassification::Outside => return 0,
            TileClipClassification::InsideOpaque => {
                mask_out.fill(255);
                return total;
            }
            TileClipClassification::Boundary => {}
        }

        let row_y_top = tile_top_y - 0.5 * pixel_res;
        let row_y_bot = tile_top_y - ((height as f64) - 0.5) * pixel_res;
        let y_min = row_y_top.min(row_y_bot);
        let y_max = row_y_top.max(row_y_bot);

        let mut band_edges: Vec<Edge> = Vec::new();
        let mut crossings: Vec<f64> = Vec::with_capacity(32);
        let mut inside_count = 0usize;

        for poly in &self.polygons {
            if poly.classify_tile_bbox(tile_bbox) == TileClipClassification::Outside {
                continue;
            }
            band_edges.clear();
            band_edges.extend(
                poly.edges
                    .iter()
                    .copied()
                    .filter(|e| e.y_max >= y_min && e.y_min <= y_max && e.y0 != e.y1),
            );
            if band_edges.is_empty() {
                continue;
            }

            for row in 0..height {
                let y_center = tile_top_y - ((row as f64) + 0.5) * pixel_res;
                crossings.clear();
                for e in &band_edges {
                    if y_center < e.y_min || y_center > e.y_max {
                        continue;
                    }
                    if (e.y0 > y_center) != (e.y1 > y_center) {
                        let x_cross = e.x0 + (e.x1 - e.x0) * (y_center - e.y0) / (e.y1 - e.y0);
                        if x_cross.is_finite() {
                            crossings.push(x_cross);
                        }
                    }
                }
                if crossings.len() < 2 {
                    continue;
                }
                crossings.sort_unstable_by(|a, b| a.total_cmp(b));
                let row_slice = &mut mask_out[row * width..(row + 1) * width];

                for pair in crossings.as_chunks::<2>().0 {
                    let x_even = pair[0];
                    let x_odd = pair[1];
                    if x_odd <= x_even || x_odd <= tile_left_x || x_even >= tile_right_x {
                        continue;
                    }
                    let mut start_col = (((x_even - tile_left_x) / pixel_res - 0.5).ceil().max(0.0)
                        as usize)
                        .min(width);
                    while start_col > 0
                        && (tile_left_x + ((start_col as f64) - 0.5) * pixel_res) >= x_even
                    {
                        start_col -= 1;
                    }
                    while start_col < width
                        && (tile_left_x + ((start_col as f64) + 0.5) * pixel_res) < x_even
                    {
                        start_col += 1;
                    }

                    let mut end_col = (((x_odd - tile_left_x) / pixel_res - 0.5).floor() as isize
                        + 1)
                    .clamp(0, width as isize) as usize;
                    while end_col < width
                        && (tile_left_x + ((end_col as f64) + 0.5) * pixel_res) < x_odd
                    {
                        end_col += 1;
                    }
                    while end_col > 0
                        && (tile_left_x + ((end_col as f64) - 0.5) * pixel_res) >= x_odd
                    {
                        end_col -= 1;
                    }

                    if start_col < end_col {
                        for slot in &mut row_slice[start_col..end_col] {
                            if *slot == 0 {
                                *slot = 255;
                                inside_count += 1;
                            }
                        }
                    }
                }
            }
        }
        inside_count
    }

    /// Convenience helper for standard `256x256` tiles.
    pub fn rasterize_tile_256(
        &self,
        tile_left_x: f64,
        tile_top_y: f64,
        pixel_res: f64,
        mask_out: &mut [u8],
    ) -> usize {
        debug_assert_eq!(mask_out.len(), BIGTIFF_TILE_PIXELS);
        self.rasterize_tile_mask(
            tile_left_x,
            tile_top_y,
            pixel_res,
            BIGTIFF_TILE_SIZE,
            BIGTIFF_TILE_SIZE,
            mask_out,
        )
    }
}

/// Apply a per-pixel clip mask (`0` = transparent, nonzero = keep) to an RGBA8 buffer.
/// Masked-out pixels are zeroed (`[0, 0, 0, 0]`) for optimal Deflate/LZW compression.
pub fn apply_mask_to_rgba(rgba: &mut [u8], mask: &[u8]) {
    for (px, &m) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(mask.iter()) {
        if m == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
        }
    }
}

fn project_lonlat_ring(ring: &[[f64; 2]]) -> Result<Vec<[f64; 2]>, BigTiffError> {
    if ring.len() < 3 {
        return Err(BigTiffError::Geometry(
            "polygon ring must have at least 3 vertices".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(ring.len());
    for pt in ring {
        if !pt[0].is_finite() || !pt[1].is_finite() {
            return Err(BigTiffError::Geometry(
                "lon/lat coordinate is non-finite".to_owned(),
            ));
        }
        out.push(lonlat_to_epsg3857(pt[0], pt[1]));
    }
    Ok(out)
}

fn parse_geojson_ring(ring_val: &Value) -> Result<Vec<[f64; 2]>, BigTiffError> {
    let arr = ring_val
        .as_array()
        .ok_or_else(|| BigTiffError::Geometry("GeoJSON ring must be an array".to_owned()))?;
    let mut pts = Vec::with_capacity(arr.len());
    for coord in arr {
        let c = coord.as_array().ok_or_else(|| {
            BigTiffError::Geometry("GeoJSON coordinate must be an array".to_owned())
        })?;
        if c.len() < 2 {
            return Err(BigTiffError::Geometry(
                "GeoJSON coordinate requires at least [lon, lat]".to_owned(),
            ));
        }
        let lon = c[0]
            .as_f64()
            .ok_or_else(|| BigTiffError::Geometry("GeoJSON lon must be numeric".to_owned()))?;
        let lat = c[1]
            .as_f64()
            .ok_or_else(|| BigTiffError::Geometry("GeoJSON lat must be numeric".to_owned()))?;
        if !lon.is_finite() || !lat.is_finite() {
            return Err(BigTiffError::Geometry(
                "GeoJSON coordinate is non-finite".to_owned(),
            ));
        }
        pts.push(lonlat_to_epsg3857(lon, lat));
    }
    if pts.len() < 3 {
        return Err(BigTiffError::Geometry(
            "GeoJSON ring must contain at least 3 positions".to_owned(),
        ));
    }
    Ok(pts)
}

fn parse_geojson_polygon_coords(coords: &Value) -> Result<ProjectedPolygon, BigTiffError> {
    let rings = coords.as_array().ok_or_else(|| {
        BigTiffError::Geometry("GeoJSON Polygon coordinates must be an array".to_owned())
    })?;
    if rings.is_empty() {
        return Err(BigTiffError::Geometry(
            "GeoJSON Polygon must have an exterior ring".to_owned(),
        ));
    }
    let exterior = parse_geojson_ring(&rings[0])?;
    let mut interiors = Vec::with_capacity(rings.len().saturating_sub(1));
    for hole in &rings[1..] {
        interiors.push(parse_geojson_ring(hole)?);
    }
    Ok(ProjectedPolygon {
        exterior,
        interiors,
    })
}

fn collect_geojson_polygons(
    value: &Value,
    out: &mut Vec<ProjectedPolygon>,
) -> Result<(), BigTiffError> {
    let obj = value
        .as_object()
        .ok_or_else(|| BigTiffError::Geometry("GeoJSON root must be an object".to_owned()))?;
    let typ = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| BigTiffError::Geometry("GeoJSON missing string 'type'".to_owned()))?;
    match typ {
        "Polygon" => {
            let coords = obj.get("coordinates").ok_or_else(|| {
                BigTiffError::Geometry("GeoJSON Polygon missing 'coordinates'".to_owned())
            })?;
            out.push(parse_geojson_polygon_coords(coords)?);
            Ok(())
        }
        "MultiPolygon" => {
            let coords = obj
                .get("coordinates")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    BigTiffError::Geometry("GeoJSON MultiPolygon missing 'coordinates'".to_owned())
                })?;
            for poly_coords in coords {
                out.push(parse_geojson_polygon_coords(poly_coords)?);
            }
            Ok(())
        }
        "GeometryCollection" => {
            let geoms = obj
                .get("geometries")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    BigTiffError::Geometry(
                        "GeoJSON GeometryCollection missing 'geometries'".to_owned(),
                    )
                })?;
            for g in geoms {
                collect_geojson_polygons(g, out)?;
            }
            Ok(())
        }
        "Feature" => {
            let geom = obj.get("geometry").ok_or_else(|| {
                BigTiffError::Geometry("GeoJSON Feature missing 'geometry'".to_owned())
            })?;
            collect_geojson_polygons(geom, out)
        }
        "FeatureCollection" => {
            let features = obj
                .get("features")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    BigTiffError::Geometry(
                        "GeoJSON FeatureCollection missing 'features'".to_owned(),
                    )
                })?;
            for f in features {
                collect_geojson_polygons(f, out)?;
            }
            Ok(())
        }
        other => Err(BigTiffError::Geometry(format!(
            "unsupported GeoJSON geometry type for AOI clip: {other}"
        ))),
    }
}

/// Exact Liang-Barsky segment vs. axis-aligned bounding box intersection test.
#[inline]
fn segment_intersects_aabb(e: &Edge, min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> bool {
    if e.x_max < min_x || e.x_min > max_x || e.y_max < min_y || e.y_min > max_y {
        return false;
    }
    let dx = e.x1 - e.x0;
    let dy = e.y1 - e.y0;
    let mut t0 = 0.0f64;
    let mut t1 = 1.0f64;

    let clip = |p: f64, q: f64, t0: &mut f64, t1: &mut f64| -> bool {
        if p == 0.0 {
            return q >= 0.0;
        }
        let r = q / p;
        if p < 0.0 {
            if r > *t1 {
                return false;
            }
            if r > *t0 {
                *t0 = r;
            }
        } else {
            if r < *t0 {
                return false;
            }
            if r < *t1 {
                *t1 = r;
            }
        }
        true
    };

    clip(-dx, e.x0 - min_x, &mut t0, &mut t1)
        && clip(dx, max_x - e.x0, &mut t0, &mut t1)
        && clip(-dy, e.y0 - min_y, &mut t0, &mut t1)
        && clip(dy, max_y - e.y0, &mut t0, &mut t1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipolygon_with_hole_classifies_and_rasterizes_exactly() {
        // Outer square [0, 1000] x [0, 1000] with inner hole [300, 700] x [300, 700]
        // plus second disjoint island [1200, 1500] x [100, 400].
        let poly1 = ProjectedPolygon {
            exterior: vec![
                [0.0, 0.0],
                [1000.0, 0.0],
                [1000.0, 1000.0],
                [0.0, 1000.0],
                [0.0, 0.0],
            ],
            interiors: vec![vec![
                [300.0, 300.0],
                [700.0, 300.0],
                [700.0, 700.0],
                [300.0, 700.0],
                [300.0, 300.0],
            ]],
        };
        let poly2 = ProjectedPolygon {
            exterior: vec![
                [1200.0, 100.0],
                [1500.0, 100.0],
                [1500.0, 400.0],
                [1200.0, 400.0],
                [1200.0, 100.0],
            ],
            interiors: vec![],
        };
        let mask = AoiClipMask::from_epsg3857_polygons(&[poly1, poly2]).unwrap();

        // Completely inside outer ring, disjoint from hole -> InsideOpaque.
        assert_eq!(
            mask.classify_tile_bbox([50.0, 50.0, 250.0, 250.0]),
            TileClipClassification::InsideOpaque
        );
        // Completely inside inner hole -> Outside!
        assert_eq!(
            mask.classify_tile_bbox([350.0, 350.0, 650.0, 650.0]),
            TileClipClassification::Outside
        );
        // Completely inside second polygon island -> InsideOpaque!
        assert_eq!(
            mask.classify_tile_bbox([1250.0, 150.0, 1450.0, 350.0]),
            TileClipClassification::InsideOpaque
        );
        // Completely outside -> Outside.
        assert_eq!(
            mask.classify_tile_bbox([1600.0, 500.0, 1800.0, 700.0]),
            TileClipClassification::Outside
        );
        // Straddling hole boundary -> Boundary.
        assert_eq!(
            mask.classify_tile_bbox([200.0, 200.0, 456.0, 456.0]),
            TileClipClassification::Boundary
        );

        let mut tile_mask = vec![0u8; BIGTIFF_TILE_PIXELS];
        let count = mask.rasterize_tile_256(200.0, 456.0, 1.0, &mut tile_mask);
        assert!(count > 0 && count < BIGTIFF_TILE_PIXELS);
        // Pixel (50, 200) -> x=250.5, y=255.5 -> inside outer ring, outside hole
        assert_eq!(tile_mask[200 * BIGTIFF_TILE_SIZE + 50], 255);
        // Pixel (200, 50) -> x=400.5, y=405.5 -> inside inner hole -> 0!
        assert_eq!(tile_mask[50 * BIGTIFF_TILE_SIZE + 200], 0);
    }

    #[test]
    fn overlapping_polygons_union_preserves_overlap_and_respects_holes() {
        // Polygon A: [0..600] x [0..600] with an inner hole [50..250] x [50..250].
        let poly_a = ProjectedPolygon {
            exterior: vec![
                [0.0, 0.0],
                [600.0, 0.0],
                [600.0, 600.0],
                [0.0, 600.0],
                [0.0, 0.0],
            ],
            interiors: vec![vec![
                [50.0, 50.0],
                [250.0, 50.0],
                [250.0, 250.0],
                [50.0, 250.0],
                [50.0, 50.0],
            ]],
        };
        // Polygon B: [400..1000] x [0..600], overlapping Polygon A on [400..600] x [0..600].
        let poly_b = ProjectedPolygon {
            exterior: vec![
                [400.0, 0.0],
                [1000.0, 0.0],
                [1000.0, 600.0],
                [400.0, 600.0],
                [400.0, 0.0],
            ],
            interiors: vec![],
        };
        // Polygon C: nested island [100..200] x [100..200] inside Polygon A's inner hole.
        let poly_c = ProjectedPolygon {
            exterior: vec![
                [100.0, 100.0],
                [200.0, 100.0],
                [200.0, 200.0],
                [100.0, 200.0],
                [100.0, 100.0],
            ],
            interiors: vec![],
        };

        let mask = AoiClipMask::from_epsg3857_polygons(&[poly_a, poly_b, poly_c]).unwrap();

        // Overlap region [400..600] x [0..600] must be INSIDE (union), never XOR-punched.
        assert!(mask.contains_point(500.0, 300.0));
        assert_eq!(
            mask.classify_tile_bbox([420.0, 100.0, 580.0, 260.0]),
            TileClipClassification::InsideOpaque
        );
        // Inner hole outside nested island is OUTSIDE.
        assert!(!mask.contains_point(75.0, 75.0));
        // Nested island inside inner hole is INSIDE.
        assert!(mask.contains_point(150.0, 150.0));

        // Rasterize a boundary tile straddling the overlap edge x=400..656, y=200..456:
        // every pixel in [400..600] must be 255 (union of A and B).
        let mut tile_mask = vec![0u8; BIGTIFF_TILE_PIXELS];
        let count = mask.rasterize_tile_256(350.0, 456.0, 1.0, &mut tile_mask);
        assert_eq!(count, BIGTIFF_TILE_PIXELS);
        assert_eq!(tile_mask[100 * BIGTIFF_TILE_SIZE + 150], 255); // x=500.5 inside overlap!

        // Rasterize tile covering hole + nested island [0..256] x [0..256].
        let mut hole_tile = vec![0u8; BIGTIFF_TILE_PIXELS];
        let hole_count = mask.rasterize_tile_256(0.0, 256.0, 1.0, &mut hole_tile);
        assert!(hole_count > 0 && hole_count < BIGTIFF_TILE_PIXELS);
        // y_center = 256 - (row + 0.5) -> row=180 => y=75.5, col=75 => x=75.5 (inside hole -> 0)
        assert_eq!(hole_tile[180 * BIGTIFF_TILE_SIZE + 75], 0);
        // row=105 => y=150.5, col=150 => x=150.5 (inside nested island -> 255)
        assert_eq!(hole_tile[105 * BIGTIFF_TILE_SIZE + 150], 255);
    }
}
