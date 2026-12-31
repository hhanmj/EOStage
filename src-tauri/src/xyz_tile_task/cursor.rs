//! Bounded-memory streaming XYZ tile cursor with O(1) rectangular iteration
//! and O(depth) quadtree DFS polygon clipping — zero `Vec<(u32, u32, u32)>`
//! materialization even for 500,000+ tile AOIs.

use std::f64::consts::PI;

const WEB_MERCATOR_MAX_LAT: f64 = 85.051_128_779_806_6;
const MAX_CURSOR_ZOOM: u32 = 26;

#[inline]
pub fn lon_to_tile_x(lon: f64, z: u32) -> u32 {
    let z = z.min(MAX_CURSOR_ZOOM);
    let n = (1u64 << z) as f64;
    let clamped = lon.clamp(-180.0, 180.0);
    let raw = ((clamped + 180.0) / 360.0 * n).floor();
    let max_idx = (1u64 << z).saturating_sub(1) as f64;
    raw.clamp(0.0, max_idx) as u32
}

#[inline]
pub fn lat_to_tile_y(lat: f64, z: u32) -> u32 {
    let z = z.min(MAX_CURSOR_ZOOM);
    let n = (1u64 << z) as f64;
    let clamped = lat.clamp(-WEB_MERCATOR_MAX_LAT, WEB_MERCATOR_MAX_LAT);
    let lat_rad = clamped.to_radians();
    let merc = (lat_rad.tan() + 1.0 / lat_rad.cos()).ln();
    let raw = ((1.0 - merc / PI) / 2.0 * n).floor();
    let max_idx = (1u64 << z).saturating_sub(1) as f64;
    raw.clamp(0.0, max_idx) as u32
}

#[inline]
pub fn tile_bounds_wgs84(z: u32, x: u32, y: u32) -> [f64; 4] {
    let z = z.min(MAX_CURSOR_ZOOM);
    let n = (1u64 << z) as f64;
    let west = (f64::from(x) / n) * 360.0 - 180.0;
    let east = (f64::from(x + 1) / n) * 360.0 - 180.0;
    let north = (PI * (1.0 - 2.0 * f64::from(y) / n))
        .sinh()
        .atan()
        .to_degrees();
    let south = (PI * (1.0 - 2.0 * f64::from(y + 1) / n))
        .sinh()
        .atan()
        .to_degrees();
    [west, south, east, north]
}

/// Compute inclusive `(x_min, x_max, y_min, y_max)` tile indices for `bbox`
/// (`[west, south, east, north]`) at zoom `z`.
pub fn zoom_tile_range(bbox: [f64; 4], z: u32) -> (u32, u32, u32, u32) {
    let [west, south, east, north] = bbox;
    // Slight inward epsilon on east/south edges prevents pulling an extra
    // adjacent tile when the bbox aligns exactly with a tile boundary.
    let eps = 1e-11;
    let adj_east = if east > west + eps { east - eps } else { east };
    let adj_south = if north > south + eps {
        south + eps
    } else {
        south
    };
    let x_min = lon_to_tile_x(west, z);
    let x_max = lon_to_tile_x(adj_east, z).max(x_min);
    let y_min = lat_to_tile_y(north, z);
    let y_max = lat_to_tile_y(adj_south, z).max(y_min);
    (x_min, x_max, y_min, y_max)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TilePolygonRelation {
    Outside,
    Intersects,
    Inside,
}

#[derive(Clone, Debug)]
struct RingWithBounds {
    points: Vec<[f64; 2]>,
    bbox: [f64; 4],
}

impl RingWithBounds {
    fn from_ring(ring: &[[f64; 2]]) -> Option<Self> {
        let points: Vec<[f64; 2]> = ring
            .iter()
            .copied()
            .filter(|&[lon, lat]| lon.is_finite() && lat.is_finite())
            .collect();
        if points.len() < 3 {
            return None;
        }
        let mut west = f64::INFINITY;
        let mut south = f64::INFINITY;
        let mut east = f64::NEG_INFINITY;
        let mut north = f64::NEG_INFINITY;
        for &[lon, lat] in &points {
            if lon < west {
                west = lon;
            }
            if lon > east {
                east = lon;
            }
            if lat < south {
                south = lat;
            }
            if lat > north {
                north = lat;
            }
        }
        if !west.is_finite() || !south.is_finite() {
            return None;
        }
        Some(Self {
            points,
            bbox: [west, south, east, north],
        })
    }
}

#[inline]
fn bboxes_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

fn point_in_ring(px: f64, py: f64, ring: &[[f64; 2]]) -> bool {
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let [xi, yi] = ring[i];
        let [xj, yj] = ring[j];
        let crosses_y = (yi > py) != (yj > py);
        if crosses_y {
            let denom = yj - yi;
            if denom.abs() > 0.0 {
                let x_intersect = (xj - xi) * (py - yi) / denom + xi;
                if px < x_intersect {
                    inside = !inside;
                }
            }
        }
        j = i;
    }
    inside
}

#[inline]
fn orient2d(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

#[inline]
fn on_segment(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> bool {
    p[0] >= a[0].min(b[0]) - 1e-12
        && p[0] <= a[0].max(b[0]) + 1e-12
        && p[1] >= a[1].min(b[1]) - 1e-12
        && p[1] <= a[1].max(b[1]) + 1e-12
}

fn segments_intersect(a1: [f64; 2], a2: [f64; 2], b1: [f64; 2], b2: [f64; 2]) -> bool {
    let o1 = orient2d(a1, a2, b1);
    let o2 = orient2d(a1, a2, b2);
    let o3 = orient2d(b1, b2, a1);
    let o4 = orient2d(b1, b2, a2);

    if (o1 > 0.0 && o2 < 0.0 || o1 < 0.0 && o2 > 0.0)
        && (o3 > 0.0 && o4 < 0.0 || o3 < 0.0 && o4 > 0.0)
    {
        return true;
    }
    if o1.abs() <= 1e-12 && on_segment(a1, a2, b1) {
        return true;
    }
    if o2.abs() <= 1e-12 && on_segment(a1, a2, b2) {
        return true;
    }
    if o3.abs() <= 1e-12 && on_segment(b1, b2, a1) {
        return true;
    }
    if o4.abs() <= 1e-12 && on_segment(b1, b2, a2) {
        return true;
    }
    false
}

fn ring_edges_intersect_bbox(ring: &[[f64; 2]], bbox: [f64; 4]) -> bool {
    let [w, s, e, n] = bbox;
    let corners = [[w, s], [e, s], [e, n], [w, n]];
    let box_edges = [
        (corners[0], corners[1]),
        (corners[1], corners[2]),
        (corners[2], corners[3]),
        (corners[3], corners[0]),
    ];
    let len = ring.len();
    for i in 0..len {
        let p1 = ring[i];
        let p2 = ring[(i + 1) % len];
        let edge_box = [
            p1[0].min(p2[0]),
            p1[1].min(p2[1]),
            p1[0].max(p2[0]),
            p1[1].max(p2[1]),
        ];
        if !bboxes_overlap(edge_box, bbox) {
            continue;
        }
        for &(b1, b2) in &box_edges {
            if segments_intersect(p1, p2, b1, b2) {
                return true;
            }
        }
    }
    false
}

fn classify_tile_against_rings(
    tile_bbox: [f64; 4],
    rings: &[RingWithBounds],
) -> TilePolygonRelation {
    let [w, s, e, n] = tile_bbox;
    let corners = [[w, s], [e, s], [e, n], [w, n]];
    let mut corners_parity = [false; 4];
    let mut any_boundary_hit = false;

    // Evaluate even-odd XOR parity across ALL rings simultaneously so interior
    // GeoJSON holes carve out the exterior ring cleanly.
    for ring in rings {
        if !bboxes_overlap(tile_bbox, ring.bbox) {
            continue;
        }
        if ring_edges_intersect_bbox(&ring.points, tile_bbox) {
            any_boundary_hit = true;
        }
        if !any_boundary_hit
            && ring
                .points
                .iter()
                .any(|&[vx, vy]| vx >= w && vx <= e && vy >= s && vy <= n)
        {
            any_boundary_hit = true;
        }
        for (idx, &[cx, cy]) in corners.iter().enumerate() {
            if point_in_ring(cx, cy, &ring.points) {
                corners_parity[idx] = !corners_parity[idx];
            }
        }
    }

    let corners_inside = corners_parity.iter().filter(|&&inside| inside).count();
    if corners_inside == 4 && !any_boundary_hit {
        TilePolygonRelation::Inside
    } else if corners_inside > 0 || any_boundary_hit {
        TilePolygonRelation::Intersects
    } else {
        TilePolygonRelation::Outside
    }
}

#[derive(Clone, Debug)]
struct PolygonWithBounds {
    rings: Vec<RingWithBounds>,
    bbox: [f64; 4],
}

impl PolygonWithBounds {
    fn from_exterior_and_holes(exterior: &[[f64; 2]], holes: &[Vec<[f64; 2]>]) -> Option<Self> {
        let ext = RingWithBounds::from_ring(exterior)?;
        let mut bbox = ext.bbox;
        let mut rings = Vec::with_capacity(1 + holes.len());
        rings.push(ext);
        for hole in holes {
            if let Some(hr) = RingWithBounds::from_ring(hole) {
                bbox[0] = bbox[0].min(hr.bbox[0]);
                bbox[1] = bbox[1].min(hr.bbox[1]);
                bbox[2] = bbox[2].max(hr.bbox[2]);
                bbox[3] = bbox[3].max(hr.bbox[3]);
                rings.push(hr);
            }
        }
        Some(Self { rings, bbox })
    }
}

fn classify_tile_against_polygons(
    tile_bbox: [f64; 4],
    polygons: &[PolygonWithBounds],
) -> TilePolygonRelation {
    let mut any_intersects = false;
    for poly in polygons {
        if !bboxes_overlap(tile_bbox, poly.bbox) {
            continue;
        }
        match classify_tile_against_rings(tile_bbox, &poly.rings) {
            TilePolygonRelation::Inside => {
                // If any single polygon completely covers all 4 tile corners with
                // zero boundary/hole intersections on that polygon, the union
                // strictly covers the entire tile.
                return TilePolygonRelation::Inside;
            }
            TilePolygonRelation::Intersects => {
                any_intersects = true;
            }
            TilePolygonRelation::Outside => {}
        }
    }
    if any_intersects {
        TilePolygonRelation::Intersects
    } else {
        TilePolygonRelation::Outside
    }
}

#[derive(Clone, Copy, Debug)]
struct RectSpan {
    z: u32,
    x_min: u32,
    x_max: u32,
    y_max: u32,
    cur_x: u32,
    cur_y: u32,
}

impl RectSpan {
    fn new(z: u32, x_min: u32, x_max: u32, y_min: u32, y_max: u32) -> Self {
        Self {
            z,
            x_min,
            x_max,
            y_max,
            cur_x: x_min,
            cur_y: y_min,
        }
    }

    fn next_tile(&mut self) -> Option<(u32, u32, u32)> {
        if self.cur_y > self.y_max || self.cur_x > self.x_max {
            return None;
        }
        let tile = (self.z, self.cur_x, self.cur_y);
        if self.cur_x < self.x_max {
            self.cur_x += 1;
        } else {
            self.cur_x = self.x_min;
            self.cur_y = self.cur_y.saturating_add(1);
        }
        Some(tile)
    }
}

#[derive(Clone, Copy, Debug)]
struct QuadNode {
    z: u32,
    x: u32,
    y: u32,
}

#[derive(Clone, Debug)]
enum CursorMode {
    Rect {
        zoom_idx: usize,
        active: Option<RectSpan>,
    },
    Quadtree {
        polygons: Vec<PolygonWithBounds>,
        zoom_idx: usize,
        stack: Vec<QuadNode>,
        active_inside: Option<RectSpan>,
    },
}

/// Bounded-memory streaming XYZ tile iterator.
///
/// - Rectangular AOIs use O(1) memory (`RectSpan`).
/// - Polygon-clipped AOIs use an O(depth) quadtree DFS stack (`<= 4 * max_z`
///   frames, ~2 KB) with O(1) `Inside` subtree fast-paths, evaluating per-polygon
///   even-odd parity for holes and logical OR union across polygons.
#[derive(Clone, Debug)]
pub struct XyzTileCursor {
    bbox: [f64; 4],
    zoom_levels: Vec<u32>,
    mode: CursorMode,
}

impl XyzTileCursor {
    /// Construct a cursor from legacy flat rings (ring 0 = exterior, remaining rings = holes).
    pub fn new(
        bbox: [f64; 4],
        polygon_rings: Option<Vec<Vec<[f64; 2]>>>,
        zoom_levels: Vec<u32>,
    ) -> Self {
        let structured = polygon_rings.and_then(|rings| {
            let mut valid: Vec<Vec<[f64; 2]>> =
                rings.into_iter().filter(|r| r.len() >= 3).collect();
            if valid.is_empty() {
                None
            } else {
                let ext = valid.remove(0);
                Some(vec![(ext, valid)])
            }
        });
        Self::new_with_polygons(bbox, structured, zoom_levels)
    }

    /// Construct a cursor from structured `(exterior, interior_holes)` polygons,
    /// combining multiple polygons with union (`OR`) semantics while preserving
    /// even-odd hole exclusion within each polygon.
    pub fn new_with_polygons(
        bbox: [f64; 4],
        polygons: Option<Vec<crate::xyz_tile_task::spec::PolygonRingsWithHoles>>,
        mut zoom_levels: Vec<u32>,
    ) -> Self {
        for z in &mut zoom_levels {
            if *z > MAX_CURSOR_ZOOM {
                *z = MAX_CURSOR_ZOOM;
            }
        }
        zoom_levels.sort_unstable();
        zoom_levels.dedup();
        let parsed_polygons: Vec<PolygonWithBounds> = polygons
            .unwrap_or_default()
            .iter()
            .filter_map(|(ext, holes)| PolygonWithBounds::from_exterior_and_holes(ext, holes))
            .collect();

        let mode = if parsed_polygons.is_empty() {
            let active = zoom_levels.first().map(|&z| {
                let (x_min, x_max, y_min, y_max) = zoom_tile_range(bbox, z);
                RectSpan::new(z, x_min, x_max, y_min, y_max)
            });
            CursorMode::Rect {
                zoom_idx: 0,
                active,
            }
        } else {
            let mut stack = Vec::with_capacity(96);
            if let Some(&first_z) = zoom_levels.first() {
                push_root_nodes_for_zoom(bbox, first_z, &mut stack);
            }
            CursorMode::Quadtree {
                polygons: parsed_polygons,
                zoom_idx: 0,
                stack,
                active_inside: None,
            }
        };

        Self {
            bbox,
            zoom_levels,
            mode,
        }
    }

    /// Return a fresh cursor reset to the start of the same AOI & zoom levels.
    pub fn reset(&self) -> Self {
        let polygons = match &self.mode {
            CursorMode::Rect { .. } => None,
            CursorMode::Quadtree { polygons, .. } => Some(
                polygons
                    .iter()
                    .filter_map(|p| {
                        let (ext, holes) = p.rings.split_first()?;
                        Some((
                            ext.points.clone(),
                            holes.iter().map(|h| h.points.clone()).collect(),
                        ))
                    })
                    .collect(),
            ),
        };
        Self::new_with_polygons(self.bbox, polygons, self.zoom_levels.clone())
    }

    /// Exact count of tiles that this cursor will yield, computed in O(1) for
    /// rectangular AOIs and O(boundary tiles) with O(depth) stack for polygon
    /// AOIs — zero `Vec<(u32, u32, u32)>` materialization.
    pub fn count_total_tiles(&self) -> u64 {
        match &self.mode {
            CursorMode::Rect { .. } => {
                let mut total = 0u64;
                for &z in &self.zoom_levels {
                    let (x_min, x_max, y_min, y_max) = zoom_tile_range(self.bbox, z);
                    let w = u64::from(x_max - x_min) + 1;
                    let h = u64::from(y_max - y_min) + 1;
                    total = total.saturating_add(w.saturating_mul(h));
                }
                total
            }
            CursorMode::Quadtree { polygons, .. } => {
                let mut total = 0u64;
                let mut stack = Vec::with_capacity(96);
                for &target_z in &self.zoom_levels {
                    let (tx_min, tx_max, ty_min, ty_max) = zoom_tile_range(self.bbox, target_z);
                    stack.clear();
                    push_root_nodes_for_zoom(self.bbox, target_z, &mut stack);
                    while let Some(node) = stack.pop() {
                        let shift = target_z.saturating_sub(node.z);
                        let sub_x_min = node.x << shift;
                        let sub_x_max = ((node.x + 1) << shift).saturating_sub(1);
                        let sub_y_min = node.y << shift;
                        let sub_y_max = ((node.y + 1) << shift).saturating_sub(1);

                        // Prune nodes completely outside the clipped bbox range.
                        if sub_x_max < tx_min
                            || sub_x_min > tx_max
                            || sub_y_max < ty_min
                            || sub_y_min > ty_max
                        {
                            continue;
                        }

                        let tile_bbox = tile_bounds_wgs84(node.z, node.x, node.y);
                        match classify_tile_against_polygons(tile_bbox, polygons) {
                            TilePolygonRelation::Outside => {}
                            TilePolygonRelation::Inside => {
                                let cx_min = sub_x_min.max(tx_min);
                                let cx_max = sub_x_max.min(tx_max);
                                let cy_min = sub_y_min.max(ty_min);
                                let cy_max = sub_y_max.min(ty_max);
                                if cx_min <= cx_max && cy_min <= cy_max {
                                    let w = u64::from(cx_max - cx_min) + 1;
                                    let h = u64::from(cy_max - cy_min) + 1;
                                    total = total.saturating_add(w.saturating_mul(h));
                                }
                            }
                            TilePolygonRelation::Intersects => {
                                if node.z == target_z {
                                    total = total.saturating_add(1);
                                } else {
                                    let nz = node.z + 1;
                                    let nx = node.x << 1;
                                    let ny = node.y << 1;
                                    // Push in reverse order for deterministic top-left traversal.
                                    stack.push(QuadNode {
                                        z: nz,
                                        x: nx + 1,
                                        y: ny + 1,
                                    });
                                    stack.push(QuadNode {
                                        z: nz,
                                        x: nx,
                                        y: ny + 1,
                                    });
                                    stack.push(QuadNode {
                                        z: nz,
                                        x: nx + 1,
                                        y: ny,
                                    });
                                    stack.push(QuadNode {
                                        z: nz,
                                        x: nx,
                                        y: ny,
                                    });
                                }
                            }
                        }
                    }
                }
                total
            }
        }
    }
}

fn push_root_nodes_for_zoom(bbox: [f64; 4], target_z: u32, stack: &mut Vec<QuadNode>) {
    // Find the deepest single/small ancestor zoom level covering `bbox` with at
    // most 4x4 root tiles so DFS starts close to the AOI instead of Z=0.
    let mut start_z = 0u32;
    for z in (0..=target_z).rev() {
        let (x_min, x_max, y_min, y_max) = zoom_tile_range(bbox, z);
        if (x_max - x_min) < 4 && (y_max - y_min) < 4 {
            start_z = z;
            break;
        }
    }
    let (x_min, x_max, y_min, y_max) = zoom_tile_range(bbox, start_z);
    for y in (y_min..=y_max).rev() {
        for x in (x_min..=x_max).rev() {
            stack.push(QuadNode { z: start_z, x, y });
        }
    }
}

impl Iterator for XyzTileCursor {
    type Item = (u32, u32, u32);

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.mode {
            CursorMode::Rect { zoom_idx, active } => loop {
                if let Some(span) = active.as_mut() {
                    if let Some(tile) = span.next_tile() {
                        return Some(tile);
                    }
                }
                *zoom_idx += 1;
                if *zoom_idx >= self.zoom_levels.len() {
                    *active = None;
                    return None;
                }
                let z = self.zoom_levels[*zoom_idx];
                let (x_min, x_max, y_min, y_max) = zoom_tile_range(self.bbox, z);
                *active = Some(RectSpan::new(z, x_min, x_max, y_min, y_max));
            },
            CursorMode::Quadtree {
                polygons,
                zoom_idx,
                stack,
                active_inside,
            } => loop {
                if let Some(span) = active_inside.as_mut() {
                    if let Some(tile) = span.next_tile() {
                        return Some(tile);
                    }
                    *active_inside = None;
                }

                if *zoom_idx >= self.zoom_levels.len() {
                    return None;
                }
                let target_z = self.zoom_levels[*zoom_idx];
                let (tx_min, tx_max, ty_min, ty_max) = zoom_tile_range(self.bbox, target_z);

                let Some(node) = stack.pop() else {
                    *zoom_idx += 1;
                    if *zoom_idx >= self.zoom_levels.len() {
                        return None;
                    }
                    let next_z = self.zoom_levels[*zoom_idx];
                    push_root_nodes_for_zoom(self.bbox, next_z, stack);
                    continue;
                };

                let shift = target_z.saturating_sub(node.z);
                let sub_x_min = node.x << shift;
                let sub_x_max = ((node.x + 1) << shift).saturating_sub(1);
                let sub_y_min = node.y << shift;
                let sub_y_max = ((node.y + 1) << shift).saturating_sub(1);

                if sub_x_max < tx_min
                    || sub_x_min > tx_max
                    || sub_y_max < ty_min
                    || sub_y_min > ty_max
                {
                    continue;
                }

                let tile_bbox = tile_bounds_wgs84(node.z, node.x, node.y);
                match classify_tile_against_polygons(tile_bbox, polygons) {
                    TilePolygonRelation::Outside => {}
                    TilePolygonRelation::Inside => {
                        let cx_min = sub_x_min.max(tx_min);
                        let cx_max = sub_x_max.min(tx_max);
                        let cy_min = sub_y_min.max(ty_min);
                        let cy_max = sub_y_max.min(ty_max);
                        if cx_min <= cx_max && cy_min <= cy_max {
                            *active_inside =
                                Some(RectSpan::new(target_z, cx_min, cx_max, cy_min, cy_max));
                        }
                    }
                    TilePolygonRelation::Intersects => {
                        if node.z == target_z {
                            return Some((target_z, node.x, node.y));
                        }
                        let nz = node.z + 1;
                        let nx = node.x << 1;
                        let ny = node.y << 1;
                        stack.push(QuadNode {
                            z: nz,
                            x: nx + 1,
                            y: ny + 1,
                        });
                        stack.push(QuadNode {
                            z: nz,
                            x: nx,
                            y: ny + 1,
                        });
                        stack.push(QuadNode {
                            z: nz,
                            x: nx + 1,
                            y: ny,
                        });
                        stack.push(QuadNode {
                            z: nz,
                            x: nx,
                            y: ny,
                        });
                    }
                }
            },
        }
    }
}
