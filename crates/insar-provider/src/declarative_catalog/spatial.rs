use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::DeclarativeCatalogError;

/// WGS84 bounding box `[west, south, east, north]`.
pub type Bbox = [f64; 4];

const EPSILON: f64 = 1e-12;
const OVERLAP_GRID_STEPS: usize = 16;
const LON_SHIFTS: [f64; 3] = [-360.0, 0.0, 360.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AoiPolygon {
    pub exterior: Vec<[f64; 2]>,
    #[serde(default)]
    pub holes: Vec<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IntersectionResult {
    pub intersects: bool,
    pub overlap_ratio: f64,
}

impl AoiPolygon {
    pub fn new(
        exterior: Vec<[f64; 2]>,
        holes: Vec<Vec<[f64; 2]>>,
    ) -> Result<Self, DeclarativeCatalogError> {
        let poly = Self { exterior, holes };
        poly.validate()?;
        Ok(poly)
    }

    pub fn from_exterior(exterior: Vec<[f64; 2]>) -> Result<Self, DeclarativeCatalogError> {
        Self::new(exterior, Vec::new())
    }

    pub fn validate(&self) -> Result<(), DeclarativeCatalogError> {
        validate_ring(&self.exterior, "exterior")?;
        for (idx, hole) in self.holes.iter().enumerate() {
            validate_ring(hole, &format!("hole[{idx}]"))?;
        }
        Ok(())
    }

    pub fn contains_point(&self, point: [f64; 2]) -> bool {
        let unwrapped = self.to_unwrapped_polygon();
        LON_SHIFTS
            .iter()
            .any(|&shift| unwrapped.contains_point([point[0] + shift, point[1]]))
    }

    fn to_unwrapped_polygon(&self) -> SimplePolygon {
        unwrap_polygon(&self.exterior, &self.holes)
    }
}

fn validate_ring(ring: &[[f64; 2]], label: &str) -> Result<(), DeclarativeCatalogError> {
    if ring.len() < 3 {
        return Err(DeclarativeCatalogError::InvalidQuery(format!(
            "AOI {label} ring must contain at least 3 vertices"
        )));
    }
    for (idx, &[lon, lat]) in ring.iter().enumerate() {
        if !lon.is_finite() || !lat.is_finite() {
            return Err(DeclarativeCatalogError::InvalidQuery(format!(
                "AOI {label} vertex {idx} contains non-finite coordinates"
            )));
        }
        if !(-180.0..=180.0).contains(&lon) || !(-90.0..=90.0).contains(&lat) {
            return Err(DeclarativeCatalogError::InvalidQuery(format!(
                "AOI {label} vertex {idx} ({lon}, {lat}) is outside WGS84 bounds"
            )));
        }
    }
    let effective_len = if ring.len() >= 2 && coords_equal(ring[0], ring[ring.len() - 1]) {
        ring.len() - 1
    } else {
        ring.len()
    };
    if effective_len < 3 {
        return Err(DeclarativeCatalogError::InvalidQuery(format!(
            "AOI {label} ring must contain at least 3 distinct vertices"
        )));
    }
    Ok(())
}

/// Unwraps ring or polyline longitudes sequentially so consecutive vertices always
/// satisfy `(lon[i] - lon[i - 1]).abs() <= 180.0`.
fn unwrap_ring(ring: &[[f64; 2]]) -> Vec<[f64; 2]> {
    if ring.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(ring.len());
    let mut prev_lon = ring[0][0];
    out.push(ring[0]);
    for &[lon, lat] in &ring[1..] {
        let mut adjusted = lon;
        while adjusted - prev_lon > 180.0 {
            adjusted -= 360.0;
        }
        while adjusted - prev_lon < -180.0 {
            adjusted += 360.0;
        }
        out.push([adjusted, lat]);
        prev_lon = adjusted;
    }
    out
}

/// Unwraps a ring anchored near `anchor_lon` so holes align with their exterior ring
/// in the unwrapped longitude domain.
fn unwrap_ring_near(ring: &[[f64; 2]], anchor_lon: f64) -> Vec<[f64; 2]> {
    if ring.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(ring.len());
    let mut first_lon = ring[0][0];
    while first_lon - anchor_lon > 180.0 {
        first_lon -= 360.0;
    }
    while first_lon - anchor_lon < -180.0 {
        first_lon += 360.0;
    }
    out.push([first_lon, ring[0][1]]);
    let mut prev_lon = first_lon;
    for &[lon, lat] in &ring[1..] {
        let mut adjusted = lon;
        while adjusted - prev_lon > 180.0 {
            adjusted -= 360.0;
        }
        while adjusted - prev_lon < -180.0 {
            adjusted += 360.0;
        }
        out.push([adjusted, lat]);
        prev_lon = adjusted;
    }
    out
}

fn unwrap_polygon(exterior: &[[f64; 2]], holes: &[Vec<[f64; 2]>]) -> SimplePolygon {
    let unwrapped_ext = unwrap_ring(exterior);
    let anchor_lon = if unwrapped_ext.is_empty() {
        0.0
    } else {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        for &[lon, _] in &unwrapped_ext {
            min_x = min_x.min(lon);
            max_x = max_x.max(lon);
        }
        0.5 * (min_x + max_x)
    };
    let unwrapped_holes = holes
        .iter()
        .map(|h| unwrap_ring_near(h, anchor_lon))
        .collect();
    SimplePolygon {
        exterior: unwrapped_ext,
        holes: unwrapped_holes,
    }
}

fn shift_ring(ring: &[[f64; 2]], shift: f64) -> Vec<[f64; 2]> {
    ring.iter().map(|&[lon, lat]| [lon + shift, lat]).collect()
}

fn shift_polygon(poly: &SimplePolygon, shift: f64) -> SimplePolygon {
    SimplePolygon {
        exterior: shift_ring(&poly.exterior, shift),
        holes: poly
            .holes
            .iter()
            .map(|h| shift_ring(h, shift))
            .collect(),
    }
}

/// Computes remote query bbox(es) for an AOI polygon.
///
/// Returns 1 bbox `[west, south, east, north]` normally, or 2 split bboxes when the
/// polygon crosses the antimeridian (`west > east`). Raw multi-vertex polygons are
/// never transmitted to remote catalog endpoints.
pub fn compute_remote_bboxes(aoi: &AoiPolygon) -> Result<Vec<Bbox>, DeclarativeCatalogError> {
    aoi.validate()?;

    let mut min_lon = f64::INFINITY;
    let mut max_lon = f64::NEG_INFINITY;
    let mut min_lat = f64::INFINITY;
    let mut max_lat = f64::NEG_INFINITY;

    let mut has_antimeridian_jump = false;
    let n = aoi.exterior.len();
    for (i, &[lon, lat]) in aoi.exterior.iter().enumerate() {
        min_lon = min_lon.min(lon);
        max_lon = max_lon.max(lon);
        min_lat = min_lat.min(lat);
        max_lat = max_lat.max(lat);

        let next = aoi.exterior[(i + 1) % n];
        if (next[0] - lon).abs() > 180.0 {
            has_antimeridian_jump = true;
        }
    }

    if !min_lon.is_finite() || !max_lon.is_finite() || !min_lat.is_finite() || !max_lat.is_finite()
    {
        return Err(DeclarativeCatalogError::InvalidQuery(
            "failed to compute finite AOI bounding box".to_owned(),
        ));
    }

    if has_antimeridian_jump {
        let mut east_hemi_min = f64::INFINITY;
        let mut west_hemi_max = f64::NEG_INFINITY;
        for &[lon, _] in &aoi.exterior {
            if lon >= 0.0 {
                east_hemi_min = east_hemi_min.min(lon);
            } else {
                west_hemi_max = west_hemi_max.max(lon);
            }
        }
        if east_hemi_min.is_finite() && west_hemi_max.is_finite() {
            return Ok(vec![
                [east_hemi_min, min_lat, 180.0, max_lat],
                [-180.0, min_lat, west_hemi_max, max_lat],
            ]);
        }
    }

    Ok(vec![[min_lon, min_lat, max_lon, max_lat]])
}

/// Splits a `[west, south, east, north]` bbox into 2 bboxes if `west > east` (antimeridian crossing).
pub fn compute_remote_bboxes_from_bbox(bbox: Bbox) -> Result<Vec<Bbox>, DeclarativeCatalogError> {
    if !bbox.iter().all(|v| v.is_finite()) {
        return Err(DeclarativeCatalogError::InvalidQuery(
            "bbox coordinates must be finite".to_owned(),
        ));
    }
    let [west, south, east, north] = bbox;
    if !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
    {
        return Err(DeclarativeCatalogError::InvalidQuery(
            "bbox coordinates are outside WGS84 bounds".to_owned(),
        ));
    }
    if south > north {
        return Err(DeclarativeCatalogError::InvalidQuery(
            "bbox south latitude must not exceed north latitude".to_owned(),
        ));
    }
    if west > east {
        Ok(vec![
            [west, south, 180.0, north],
            [-180.0, south, east, north],
        ])
    } else {
        Ok(vec![[west, south, east, north]])
    }
}

/// Evaluates exact local intersection between an `AoiPolygon` and a catalog item's
/// geometry (or bbox fallback), plus an approximate overlap ratio in `[0.0, 1.0]`.
pub fn local_polygon_intersects_item(
    aoi: &AoiPolygon,
    item_bbox: Option<Bbox>,
    item_geometry: Option<&Value>,
) -> IntersectionResult {
    if aoi.validate().is_err() {
        return IntersectionResult {
            intersects: false,
            overlap_ratio: 0.0,
        };
    }

    // Fail closed when an explicit item geometry is malformed rather than falling back to bbox.
    let effective_geom = match item_geometry {
        Some(geom_val) => match parse_geojson_geometry(geom_val) {
            Some(geom) => geom,
            None => {
                return IntersectionResult {
                    intersects: false,
                    overlap_ratio: 0.0,
                };
            }
        },
        None => match item_bbox.and_then(bbox_to_polygons) {
            Some(polys) => ItemGeometry::Polygons(polys),
            None => {
                return IntersectionResult {
                    intersects: false,
                    overlap_ratio: 0.0,
                };
            }
        },
    };

    // Fast bbox pre-check (skip when AOI or item crosses antimeridian so we never false-reject).
    if let (Ok(aoi_bboxes), Some(ib)) = (compute_remote_bboxes(aoi), item_bbox) {
        if aoi_bboxes.len() == 1
            && ib[0] <= ib[2]
            && ib[1] <= ib[3]
            && !bboxes_overlap(aoi_bboxes[0], ib)
        {
            return IntersectionResult {
                intersects: false,
                overlap_ratio: 0.0,
            };
        }
    }

    let unwrapped_aoi = aoi.to_unwrapped_polygon();

    match &effective_geom {
        ItemGeometry::Points(points) => {
            let hit = points.iter().any(|&p| {
                LON_SHIFTS
                    .iter()
                    .any(|&shift| unwrapped_aoi.contains_point([p[0] + shift, p[1]]))
            });
            IntersectionResult {
                intersects: hit,
                overlap_ratio: if hit { 0.01 } else { 0.0 },
            }
        }
        ItemGeometry::Lines(lines) => {
            let hit = lines.iter().any(|line| {
                let unwrapped_line = unwrap_ring(line);
                LON_SHIFTS.iter().any(|&shift| {
                    let shifted = shift_ring(&unwrapped_line, shift);
                    line_intersects_polygon(&shifted, &unwrapped_aoi)
                })
            });
            IntersectionResult {
                intersects: hit,
                overlap_ratio: if hit { 0.01 } else { 0.0 },
            }
        }
        ItemGeometry::Polygons(polys) => {
            let unwrapped_polys: Vec<SimplePolygon> = polys
                .iter()
                .map(|p| unwrap_polygon(&p.exterior, &p.holes))
                .collect();
            let intersects = unwrapped_polys.iter().any(|poly| {
                LON_SHIFTS.iter().any(|&shift| {
                    let shifted = shift_polygon(poly, shift);
                    polygons_intersect(&unwrapped_aoi, &shifted)
                })
            });
            if !intersects {
                return IntersectionResult {
                    intersects: false,
                    overlap_ratio: 0.0,
                };
            }
            let ratio = estimate_overlap_ratio(&unwrapped_aoi, &unwrapped_polys);
            IntersectionResult {
                intersects: true,
                overlap_ratio: ratio,
            }
        }
    }
}

#[derive(Debug, Clone)]
struct SimplePolygon {
    exterior: Vec<[f64; 2]>,
    holes: Vec<Vec<[f64; 2]>>,
}

impl SimplePolygon {
    fn contains_point(&self, point: [f64; 2]) -> bool {
        if !point_in_ring(point, &self.exterior) {
            return false;
        }
        for hole in &self.holes {
            if point_strictly_inside_ring(point, hole) {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone)]
enum ItemGeometry {
    Points(Vec<[f64; 2]>),
    Lines(Vec<Vec<[f64; 2]>>),
    Polygons(Vec<SimplePolygon>),
}

fn rect_polygon(west: f64, south: f64, east: f64, north: f64) -> SimplePolygon {
    SimplePolygon {
        exterior: vec![
            [west, south],
            [east, south],
            [east, north],
            [west, north],
            [west, south],
        ],
        holes: Vec::new(),
    }
}

fn bbox_to_polygons(bbox: Bbox) -> Option<Vec<SimplePolygon>> {
    if !bbox.iter().all(|v| v.is_finite()) {
        return None;
    }
    let [west, south, east, north] = bbox;
    if !(-180.0..=180.0).contains(&west)
        || !(-180.0..=180.0).contains(&east)
        || !(-90.0..=90.0).contains(&south)
        || !(-90.0..=90.0).contains(&north)
        || south > north
    {
        return None;
    }
    if west > east {
        Some(vec![
            rect_polygon(west, south, 180.0, north),
            rect_polygon(-180.0, south, east, north),
        ])
    } else {
        Some(vec![rect_polygon(west, south, east, north)])
    }
}

fn parse_coord(val: &Value) -> Option<[f64; 2]> {
    let arr = val.as_array()?;
    if arr.len() < 2 {
        return None;
    }
    let lon = arr[0].as_f64()?;
    let lat = arr[1].as_f64()?;
    if !lon.is_finite()
        || !lat.is_finite()
        || !(-180.0..=180.0).contains(&lon)
        || !(-90.0..=90.0).contains(&lat)
    {
        return None;
    }
    // Fail closed if optional altitude/extra coordinate elements are non-numeric or non-finite.
    for extra in &arr[2..] {
        let z = extra.as_f64()?;
        if !z.is_finite() {
            return None;
        }
    }
    Some([lon, lat])
}

fn parse_ring(val: &Value) -> Option<Vec<[f64; 2]>> {
    let arr = val.as_array()?;
    let coords: Vec<[f64; 2]> = arr.iter().map(parse_coord).collect::<Option<Vec<_>>>()?;
    let effective_len = if coords.len() >= 2 && coords_equal(coords[0], coords[coords.len() - 1]) {
        coords.len() - 1
    } else {
        coords.len()
    };
    if effective_len >= 3 {
        Some(coords)
    } else {
        None
    }
}

fn parse_polygon_coords(val: &Value) -> Option<SimplePolygon> {
    let rings = val.as_array()?;
    let exterior = parse_ring(rings.first()?)?;
    let holes = rings
        .iter()
        .skip(1)
        .map(parse_ring)
        .collect::<Option<Vec<_>>>()?;
    Some(SimplePolygon { exterior, holes })
}

fn parse_geojson_geometry(val: &Value) -> Option<ItemGeometry> {
    let geom_type = val.get("type")?.as_str()?;
    let coords = val.get("coordinates")?;
    match geom_type {
        "Point" => Some(ItemGeometry::Points(vec![parse_coord(coords)?])),
        "MultiPoint" => {
            let pts = coords
                .as_array()?
                .iter()
                .map(parse_coord)
                .collect::<Option<Vec<_>>>()?;
            if pts.is_empty() {
                None
            } else {
                Some(ItemGeometry::Points(pts))
            }
        }
        "LineString" => {
            let line = coords
                .as_array()?
                .iter()
                .map(parse_coord)
                .collect::<Option<Vec<_>>>()?;
            if line.len() >= 2 {
                Some(ItemGeometry::Lines(vec![line]))
            } else {
                None
            }
        }
        "MultiLineString" => {
            let lines = coords
                .as_array()?
                .iter()
                .map(|line_val| {
                    let pts = line_val
                        .as_array()?
                        .iter()
                        .map(parse_coord)
                        .collect::<Option<Vec<_>>>()?;
                    (pts.len() >= 2).then_some(pts)
                })
                .collect::<Option<Vec<_>>>()?;
            if lines.is_empty() {
                None
            } else {
                Some(ItemGeometry::Lines(lines))
            }
        }
        "Polygon" => Some(ItemGeometry::Polygons(vec![parse_polygon_coords(coords)?])),
        "MultiPolygon" => {
            let polys = coords
                .as_array()?
                .iter()
                .map(parse_polygon_coords)
                .collect::<Option<Vec<_>>>()?;
            if polys.is_empty() {
                None
            } else {
                Some(ItemGeometry::Polygons(polys))
            }
        }
        _ => None,
    }
}

fn bboxes_overlap(a: Bbox, b: Bbox) -> bool {
    a[0] <= b[2] + EPSILON
        && a[2] + EPSILON >= b[0]
        && a[1] <= b[3] + EPSILON
        && a[3] + EPSILON >= b[1]
}

fn coords_equal(a: [f64; 2], b: [f64; 2]) -> bool {
    (a[0] - b[0]).abs() <= EPSILON && (a[1] - b[1]).abs() <= EPSILON
}

fn ring_edges(ring: &[[f64; 2]]) -> impl Iterator<Item = ([f64; 2], [f64; 2])> + '_ {
    let n = ring.len();
    (0..n).map(move |i| (ring[i], ring[(i + 1) % n]))
}

fn point_on_segment(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    let cross = (p[1] - a[1]) * (b[0] - a[0]) - (p[0] - a[0]) * (b[1] - a[1]);
    if cross.abs() > EPSILON {
        return false;
    }
    let min_x = a[0].min(b[0]) - EPSILON;
    let max_x = a[0].max(b[0]) + EPSILON;
    let min_y = a[1].min(b[1]) - EPSILON;
    let max_y = a[1].max(b[1]) + EPSILON;
    p[0] >= min_x && p[0] <= max_x && p[1] >= min_y && p[1] <= max_y
}

fn point_in_ring(point: [f64; 2], ring: &[[f64; 2]]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    for (a, b) in ring_edges(ring) {
        if point_on_segment(point, a, b) {
            return true;
        }
    }
    point_strictly_inside_ring(point, ring)
}

fn point_strictly_inside_ring(point: [f64; 2], ring: &[[f64; 2]]) -> bool {
    if ring.len() < 3 {
        return false;
    }
    for (a, b) in ring_edges(ring) {
        if point_on_segment(point, a, b) {
            return false;
        }
    }
    let mut inside = false;
    for (a, b) in ring_edges(ring) {
        let cond = (a[1] > point[1]) != (b[1] > point[1]);
        if cond {
            let intersect_x = a[0] + (point[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if point[0] < intersect_x {
                inside = !inside;
            }
        }
    }
    inside
}

fn orientation(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> i8 {
    let val = (b[1] - a[1]) * (c[0] - b[0]) - (b[0] - a[0]) * (c[1] - b[1]);
    if val.abs() <= EPSILON {
        0
    } else if val > 0.0 {
        1
    } else {
        -1
    }
}

fn segments_intersect(a1: [f64; 2], a2: [f64; 2], b1: [f64; 2], b2: [f64; 2]) -> bool {
    let o1 = orientation(a1, a2, b1);
    let o2 = orientation(a1, a2, b2);
    let o3 = orientation(b1, b2, a1);
    let o4 = orientation(b1, b2, a2);

    if o1 != o2 && o3 != o4 {
        return true;
    }
    if o1 == 0 && point_on_segment(b1, a1, a2) {
        return true;
    }
    if o2 == 0 && point_on_segment(b2, a1, a2) {
        return true;
    }
    if o3 == 0 && point_on_segment(a1, b1, b2) {
        return true;
    }
    if o4 == 0 && point_on_segment(a2, b1, b2) {
        return true;
    }
    false
}

fn line_intersects_polygon(line: &[[f64; 2]], aoi: &SimplePolygon) -> bool {
    if line.iter().any(|&p| aoi.contains_point(p)) {
        return true;
    }
    for window in line.windows(2) {
        let a1 = window[0];
        let a2 = window[1];
        for (b1, b2) in ring_edges(&aoi.exterior) {
            if segments_intersect(a1, a2, b1, b2) {
                return true;
            }
        }
        for hole in &aoi.holes {
            for (b1, b2) in ring_edges(hole) {
                if segments_intersect(a1, a2, b1, b2) {
                    return true;
                }
            }
        }
    }
    false
}

fn polygons_intersect(aoi: &SimplePolygon, item: &SimplePolygon) -> bool {
    // 1. Any item vertex inside AOI (respecting AOI holes).
    if item.exterior.iter().any(|&p| aoi.contains_point(p)) {
        return true;
    }
    // 2. Any AOI vertex inside item (respecting item holes).
    if aoi.exterior.iter().any(|&p| item.contains_point(p)) {
        return true;
    }
    // 3. Any edge intersection between AOI rings and item rings.
    for (a1, a2) in ring_edges(&aoi.exterior) {
        for (b1, b2) in ring_edges(&item.exterior) {
            if segments_intersect(a1, a2, b1, b2) {
                return true;
            }
        }
    }
    for hole in &aoi.holes {
        for (a1, a2) in ring_edges(hole) {
            for (b1, b2) in ring_edges(&item.exterior) {
                if segments_intersect(a1, a2, b1, b2) {
                    return true;
                }
            }
        }
    }
    for hole in &item.holes {
        for (b1, b2) in ring_edges(hole) {
            for (a1, a2) in ring_edges(&aoi.exterior) {
                if segments_intersect(a1, a2, b1, b2) {
                    return true;
                }
            }
        }
    }
    false
}

fn estimate_overlap_ratio(aoi: &SimplePolygon, items: &[SimplePolygon]) -> f64 {
    let mut min_lon = f64::INFINITY;
    let mut max_lon = f64::NEG_INFINITY;
    let mut min_lat = f64::INFINITY;
    let mut max_lat = f64::NEG_INFINITY;
    for &[lon, lat] in &aoi.exterior {
        min_lon = min_lon.min(lon);
        max_lon = max_lon.max(lon);
        min_lat = min_lat.min(lat);
        max_lat = max_lat.max(lat);
    }
    let width = max_lon - min_lon;
    let height = max_lat - min_lat;
    if width <= EPSILON || height <= EPSILON {
        return 0.01;
    }

    let mut aoi_samples = 0usize;
    let mut overlap_samples = 0usize;
    for iy in 0..OVERLAP_GRID_STEPS {
        let y = min_lat + ((iy as f64) + 0.5) * height / (OVERLAP_GRID_STEPS as f64);
        for ix in 0..OVERLAP_GRID_STEPS {
            let x = min_lon + ((ix as f64) + 0.5) * width / (OVERLAP_GRID_STEPS as f64);
            let pt = [x, y];
            if aoi.contains_point(pt) {
                aoi_samples += 1;
                if items.iter().any(|poly| {
                    LON_SHIFTS
                        .iter()
                        .any(|&shift| poly.contains_point([x + shift, y]))
                }) {
                    overlap_samples += 1;
                }
            }
        }
    }

    if aoi_samples == 0 || overlap_samples == 0 {
        // Intersection was confirmed analytically (e.g. narrow sliver or edge touch).
        0.01
    } else {
        (overlap_samples as f64 / aoi_samples as f64).clamp(0.0, 1.0)
    }
}
