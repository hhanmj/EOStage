use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use geo::kernels::{Kernel, Orientation, RobustKernel};
use geo::sweep::{Cross, Intersections, LineOrPoint};
use geo::{
    coordinate_position::{coord_pos_relative_to_ring, CoordPos, CoordinatePosition},
    line_intersection::{line_intersection, LineIntersection},
    Area, BooleanOps, BoundingRect, Coord, Geometry, Line, LineString, MultiPolygon, Polygon,
    Relate,
};
use geojson::Geometry as GeoJsonGeometry;
use serde_json::{Map, Value};

// These limits protect quadratic topology work for untrusted Provider product
// footprints and direct remote-query projection only. They are deliberately not
// the admission contract for an authoritative administrative/user AOI.
pub const MAX_POLYGONAL_COMPONENTS: usize = 64;
pub const MAX_POLYGONAL_RINGS_PER_POLYGON: usize = 32;
pub const MAX_POLYGONAL_COORDS_PER_RING: usize = 2_048;
pub const MAX_POLYGONAL_TOTAL_COORDS: usize = 4_096;

/// Matches the reviewed native administrative Provider response ceiling. This
/// is a transport/memory safety bound, not a polygon/ring product restriction.
pub const MAX_AUTHORITATIVE_POLYGONAL_JSON_BYTES: usize = 8 * 1024 * 1024;
/// Bounded authoritative geometry ceilings protecting sweep-line topology checks
/// against sub-8 MiB vertex/ring/polygon bombs while accommodating large real
/// administrative boundaries (prefectures, provinces, and complex coastlines).
pub const MAX_AUTHORITATIVE_POLYGONS: usize = 2_048;
pub const MAX_AUTHORITATIVE_RINGS: usize = 4_096;
pub const MAX_AUTHORITATIVE_TOTAL_COORDS: usize = 65_536;
const MAX_AUTHORITATIVE_SWEEP_INTERSECTIONS: usize = 500_000;
// These ceilings bound only derived longitude-domain topology work. They never
// reject or rewrite admitted exact AOI geometry.
const MAX_PROJECTED_TOPOLOGY_WORK: u64 = 250_000;
const MAX_PROJECTED_SWEEP_CANDIDATES: u64 = 2_000_000;

#[derive(Debug)]
pub(crate) struct ProjectedTopologyBudget {
    remaining_edge_work: u64,
    remaining_sweep_candidates: u64,
}

impl ProjectedTopologyBudget {
    pub(crate) fn new() -> Self {
        Self {
            remaining_edge_work: MAX_PROJECTED_TOPOLOGY_WORK,
            remaining_sweep_candidates: MAX_PROJECTED_SWEEP_CANDIDATES,
        }
    }

    fn consume_edge_work(&mut self, work: Option<u64>) -> bool {
        let Some(work) = work else {
            return false;
        };
        let Some(remaining) = self.remaining_edge_work.checked_sub(work) else {
            return false;
        };
        self.remaining_edge_work = remaining;
        true
    }

    fn consume_sweep_candidate(&mut self) -> bool {
        let Some(remaining) = self.remaining_sweep_candidates.checked_sub(1) else {
            return false;
        };
        self.remaining_sweep_candidates = remaining;
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedAuthoritativePolygonalGeometry {
    pub geometry: MultiPolygon<f64>,
    pub geojson: Map<String, Value>,
    pub bbox: [f64; 4],
}

enum AuthoritativeJsonLimit {
    Within,
    Exceeded,
    Malformed,
}

enum AlreadyCanonicalResult {
    Valid(ValidatedAuthoritativePolygonalGeometry),
    InvalidOrNonCanonical,
    ExceededBudget,
}

enum SweepOutcome {
    Clean(HashMap<(u64, u64), HashSet<LocalRingVisit>>),
    Invalid,
    ExceededBudget,
}

enum AuthoritativeTopologyOutcome {
    Valid,
    Invalid,
    ExceededBudget,
}

fn check_authoritative_json_limits(value: &Map<String, Value>) -> AuthoritativeJsonLimit {
    let Some(coordinates) = value.get("coordinates").and_then(Value::as_array) else {
        return AuthoritativeJsonLimit::Malformed;
    };
    let mut ring_count = 0usize;
    let mut coord_count = 0usize;
    let mut count_rings = |rings: &[Value]| -> AuthoritativeJsonLimit {
        let Some(next_rings) = ring_count.checked_add(rings.len()) else {
            return AuthoritativeJsonLimit::Exceeded;
        };
        if next_rings > MAX_AUTHORITATIVE_RINGS {
            return AuthoritativeJsonLimit::Exceeded;
        }
        ring_count = next_rings;
        for ring in rings {
            let Some(positions) = ring.as_array() else {
                return AuthoritativeJsonLimit::Malformed;
            };
            let Some(next_coords) = coord_count.checked_add(positions.len()) else {
                return AuthoritativeJsonLimit::Exceeded;
            };
            if next_coords > MAX_AUTHORITATIVE_TOTAL_COORDS {
                return AuthoritativeJsonLimit::Exceeded;
            }
            coord_count = next_coords;
        }
        AuthoritativeJsonLimit::Within
    };
    match value.get("type").and_then(Value::as_str) {
        Some("Polygon") => count_rings(coordinates),
        Some("MultiPolygon") => {
            if coordinates.len() > MAX_AUTHORITATIVE_POLYGONS {
                return AuthoritativeJsonLimit::Exceeded;
            }
            for polygon in coordinates {
                let Some(rings) = polygon.as_array() else {
                    return AuthoritativeJsonLimit::Malformed;
                };
                match count_rings(rings) {
                    AuthoritativeJsonLimit::Within => {}
                    other => return other,
                }
            }
            AuthoritativeJsonLimit::Within
        }
        _ => AuthoritativeJsonLimit::Malformed,
    }
}

fn normalize_zero(value: f64) -> f64 {
    if value == 0.0 {
        0.0
    } else {
        value
    }
}

fn normalize_ring_signed_zero(ring: LineString<f64>) -> LineString<f64> {
    LineString(
        ring.0
            .into_iter()
            .map(|coord| Coord {
                x: normalize_zero(coord.x),
                y: normalize_zero(coord.y),
            })
            .collect(),
    )
}

fn normalize_multipolygon_signed_zero(geometry: MultiPolygon<f64>) -> MultiPolygon<f64> {
    MultiPolygon(
        geometry
            .0
            .into_iter()
            .map(|polygon| {
                let (exterior, interiors) = polygon.into_inner();
                Polygon::new(
                    normalize_ring_signed_zero(exterior),
                    interiors
                        .into_iter()
                        .map(normalize_ring_signed_zero)
                        .collect(),
                )
            })
            .collect(),
    )
}

/// Validates a full, already-authoritative Polygon/MultiPolygon without applying
/// the smaller ASF projection limits. Clean geometries within the authoritative
/// byte, count, and sweep-intersection bounds pass via the exact O((n + k) log n)
/// sweep-line validator preserving exact vertex bits, geometry-derived bbox, and
/// strict 2D `{"type", "coordinates"}` output (zero Boolean-union fixed-point
/// quantization drift across provider -> store -> AOI). Non-canonical inputs
/// within budget fall through to a Boolean union whose changed area fails closed
/// rather than silently repairing an authority; over-budget inputs fail closed
/// immediately without attempting Boolean union.
pub fn validated_authoritative_polygonal_geojson(
    value: &Map<String, Value>,
) -> Option<ValidatedAuthoritativePolygonalGeometry> {
    let serialized = serde_json::to_vec(&Value::Object(value.clone())).ok()?;
    if serialized.len() > MAX_AUTHORITATIVE_POLYGONAL_JSON_BYTES {
        return None;
    }
    if !matches!(
        check_authoritative_json_limits(value),
        AuthoritativeJsonLimit::Within
    ) {
        return None;
    }
    let prefer_multi = value.get("type").and_then(Value::as_str) == Some("MultiPolygon");
    if let Some(geometry) = validated_polygonal_geojson(value) {
        let bbox = geometry_bbox(&geometry)?;
        let geojson = polygonal_geojson_map(&geometry, prefer_multi)?;
        return Some(ValidatedAuthoritativePolygonalGeometry {
            geometry,
            geojson,
            bbox,
        });
    }
    match validated_already_canonical_polygonal_inner(value) {
        AlreadyCanonicalResult::Valid(validated) => return Some(validated),
        AlreadyCanonicalResult::ExceededBudget => return None,
        AlreadyCanonicalResult::InvalidOrNonCanonical => {}
    }
    canonical_authoritative_polygonal_geojson(value, false)
}

/// Fast fail-closed validation for already-canonicalized authoritative
/// Polygon/MultiPolygon geometries (e.g., post-transform provider output or
/// SQLite boundary cache hits). Rejects malformed GeoJSON, non-finite or
/// out-of-range coordinates, unclosed/zero-edge rings, zero-area polygons,
/// oversized payloads/counts, sweep-intersection bombs, intra-ring
/// self-intersections, inter-ring crossings, invalid hole containment, and
/// overlapping polygon components via bounded O((n + k) log n) sweep-line
/// topology validation (without re-running an expensive Boolean union).
pub fn validated_already_canonical_polygonal_geojson(
    value: &Map<String, Value>,
) -> Option<ValidatedAuthoritativePolygonalGeometry> {
    let serialized = serde_json::to_vec(&Value::Object(value.clone())).ok()?;
    if serialized.len() > MAX_AUTHORITATIVE_POLYGONAL_JSON_BYTES {
        return None;
    }
    if !matches!(
        check_authoritative_json_limits(value),
        AuthoritativeJsonLimit::Within
    ) {
        return None;
    }
    match validated_already_canonical_polygonal_inner(value) {
        AlreadyCanonicalResult::Valid(validated) => Some(validated),
        AlreadyCanonicalResult::InvalidOrNonCanonical | AlreadyCanonicalResult::ExceededBudget => {
            None
        }
    }
}

fn validated_already_canonical_polygonal_inner(
    value: &Map<String, Value>,
) -> AlreadyCanonicalResult {
    let prefer_multi = value.get("type").and_then(Value::as_str) == Some("MultiPolygon");
    let Some(geometry) = parse_polygonal(value) else {
        return AlreadyCanonicalResult::InvalidOrNonCanonical;
    };
    if !structurally_valid_authoritative_geometry(&geometry) {
        return AlreadyCanonicalResult::InvalidOrNonCanonical;
    }
    match valid_authoritative_multipolygon(&geometry) {
        AuthoritativeTopologyOutcome::Valid => {}
        AuthoritativeTopologyOutcome::Invalid => {
            return AlreadyCanonicalResult::InvalidOrNonCanonical;
        }
        AuthoritativeTopologyOutcome::ExceededBudget => {
            return AlreadyCanonicalResult::ExceededBudget;
        }
    }
    let area = geometry.unsigned_area();
    if !area.is_finite() || area <= 0.0 {
        return AlreadyCanonicalResult::InvalidOrNonCanonical;
    }
    let Some(bbox) = geometry_bbox(&geometry) else {
        return AlreadyCanonicalResult::InvalidOrNonCanonical;
    };
    let Some(geojson) = polygonal_geojson_map(&geometry, prefer_multi) else {
        return AlreadyCanonicalResult::InvalidOrNonCanonical;
    };
    AlreadyCanonicalResult::Valid(ValidatedAuthoritativePolygonalGeometry {
        geometry,
        geojson,
        bbox,
    })
}

/// Canonicalizes a reviewed Provider/import Polygon/MultiPolygon before it
/// becomes AOI authority. This is the native equivalent of Golden's unary-union
/// repair and is intentionally separate from remote ASF request projection.
pub fn canonicalized_authoritative_polygonal_geojson(
    value: &Map<String, Value>,
) -> Option<ValidatedAuthoritativePolygonalGeometry> {
    canonical_authoritative_polygonal_geojson(value, true)
}

/// Unions individually valid polygonal features without treating their shared
/// interiors as holes under an even-odd fill rule. The result is authoritative
/// AOI geometry and therefore preserves the union area rather than requiring
/// the source components to be disjoint.
pub fn unioned_authoritative_polygonal_geojson(
    value: &Map<String, Value>,
) -> Option<ValidatedAuthoritativePolygonalGeometry> {
    let serialized = serde_json::to_vec(&Value::Object(value.clone())).ok()?;
    if serialized.len() > MAX_AUTHORITATIVE_POLYGONAL_JSON_BYTES
        || !raw_polygonal_rings_are_closed(value)
    {
        return None;
    }
    let mut polygons = parse_polygonal(value)?.0.into_iter();
    let first = polygons.next()?;
    if !valid_authoritative_union_component(&first) {
        return None;
    }
    let mut geometry = MultiPolygon(vec![first]);
    for polygon in polygons {
        if !valid_authoritative_union_component(&polygon) {
            return None;
        }
        let next = MultiPolygon(vec![polygon]);
        geometry = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| geometry.union(&next)))
            .ok()?;
        if !structurally_valid_authoritative_geometry(&geometry) {
            return None;
        }
    }
    let area = geometry.unsigned_area();
    if !area.is_finite() || area <= 0.0 {
        return None;
    }
    clean_union_geometry(&mut geometry)?;
    let bbox = geometry_bbox(&geometry)?;
    let geojson = polygonal_geojson_map(&geometry, false)?;
    let canonical_bytes = serde_json::to_vec(&Value::Object(geojson.clone())).ok()?;
    if canonical_bytes.len() > MAX_AUTHORITATIVE_POLYGONAL_JSON_BYTES {
        return None;
    }
    Some(ValidatedAuthoritativePolygonalGeometry {
        geometry,
        geojson,
        bbox,
    })
}

fn raw_polygonal_rings_are_closed(value: &Map<String, Value>) -> bool {
    let Some(coordinates) = value.get("coordinates").and_then(Value::as_array) else {
        return false;
    };
    match value.get("type").and_then(Value::as_str) {
        Some("Polygon") => coordinates.iter().all(raw_ring_is_closed),
        Some("MultiPolygon") => coordinates.iter().all(|polygon| {
            polygon
                .as_array()
                .is_some_and(|rings| rings.iter().all(raw_ring_is_closed))
        }),
        _ => false,
    }
}

fn raw_ring_is_closed(ring: &Value) -> bool {
    ring.as_array().is_some_and(|coordinates| {
        coordinates.len() >= 4 && coordinates.first() == coordinates.last()
    })
}

fn union_ring_spike(a: Coord<f64>, b: Coord<f64>, c: Coord<f64>) -> bool {
    let ab = Coord {
        x: b.x - a.x,
        y: b.y - a.y,
    };
    let bc = Coord {
        x: c.x - b.x,
        y: c.y - b.y,
    };
    a == c || (ab.x * bc.y - ab.y * bc.x == 0.0 && ab.x * bc.x + ab.y * bc.y < 0.0)
}

fn collapse_union_ring_chain(vertices: &mut Vec<Coord<f64>>) {
    let mut cleaned: Vec<Coord<f64>> = Vec::with_capacity(vertices.len());
    for coordinate in vertices.drain(..) {
        if cleaned.last() == Some(&coordinate) {
            continue;
        }
        cleaned.push(coordinate);
        while cleaned.len() >= 3 {
            let len = cleaned.len();
            if !union_ring_spike(cleaned[len - 3], cleaned[len - 2], cleaned[len - 1]) {
                break;
            }
            if cleaned[len - 3] == cleaned[len - 1] {
                cleaned.truncate(len - 2);
            } else {
                cleaned.remove(len - 2);
            }
        }
    }
    while cleaned.len() > 1 && cleaned.first() == cleaned.last() {
        cleaned.pop();
    }
    *vertices = cleaned;
}

fn clean_union_ring(ring: &LineString<f64>) -> Option<LineString<f64>> {
    let mut vertices = ring.0.clone();
    while vertices.len() > 1 && vertices.first() == vertices.last() {
        vertices.pop();
    }
    loop {
        collapse_union_ring_chain(&mut vertices);
        if vertices.len() < 3 {
            return None;
        }
        let seam_spike = (0..vertices.len()).find(|index| {
            let previous = (index + vertices.len() - 1) % vertices.len();
            let next = (index + 1) % vertices.len();
            union_ring_spike(vertices[previous], vertices[*index], vertices[next])
        });
        let Some(index) = seam_spike else {
            break;
        };
        vertices.remove(index);
    }
    let start = (0..vertices.len())
        .min_by(|left, right| {
            vertices[*left]
                .x
                .total_cmp(&vertices[*right].x)
                .then_with(|| vertices[*left].y.total_cmp(&vertices[*right].y))
        })
        .unwrap();
    vertices.rotate_left(start);
    vertices.push(vertices[0]);
    let cleaned = LineString::new(vertices);
    (cleaned.0.len() >= 4 && cleaned.0.windows(2).all(|edge| edge[0] != edge[1])).then_some(cleaned)
}

fn union_ring_area(ring: &LineString<f64>) -> f64 {
    ring.0
        .windows(2)
        .map(|edge| edge[0].x * edge[1].y - edge[1].x * edge[0].y)
        .sum::<f64>()
        .abs()
        / 2.0
}

fn clean_union_geometry(geometry: &mut MultiPolygon<f64>) -> Option<()> {
    for polygon in &mut geometry.0 {
        let exterior = clean_union_ring(polygon.exterior())?;
        let exterior_area = union_ring_area(&exterior);
        if !exterior_area.is_finite() || exterior_area <= 0.0 {
            return None;
        }
        let mut interiors = Vec::new();
        for hole in polygon.interiors() {
            let Some(hole) = clean_union_ring(hole) else {
                continue;
            };
            let hole_area = union_ring_area(&hole);
            let hairline = hole_area <= 1e-10
                || (hole_area * 12_391.0 < 0.01 && hole_area < exterior_area * 1e-5);
            if hole_area.is_finite() && hole_area > 0.0 && !hairline {
                interiors.push(hole);
            }
        }
        *polygon = Polygon::new(exterior, interiors);
    }
    Some(())
}

/// Parses only raw GeoJSON Polygon/MultiPolygon and proves bounded simple-feature topology.
///
/// Feature wrappers and geometry collections deliberately have no implicit union authority.
pub fn validated_polygonal_geojson(value: &Map<String, Value>) -> Option<MultiPolygon<f64>> {
    let geometry = GeoJsonGeometry::from_json_value(Value::Object(value.clone())).ok()?;
    let geometry = Geometry::try_from(geometry.value).ok()?;
    let geometry = match geometry {
        Geometry::Polygon(polygon) => MultiPolygon(vec![polygon]),
        Geometry::MultiPolygon(polygons) => polygons,
        _ => return None,
    };
    let geometry = normalize_multipolygon_signed_zero(geometry);
    valid_multipolygon(&geometry).then_some(geometry)
}

/// Returns the exact geographic envelope of a validated raw Polygon/MultiPolygon.
///
/// This is the shared fixed-scalar projection used by persistence boundaries; it
/// deliberately does not accept Feature wrappers or manufacture a bbox for an
/// invalid topology.
pub fn validated_polygonal_bbox(value: &Map<String, Value>) -> Option<[f64; 4]> {
    let geometry = validated_polygonal_geojson(value)?;
    let envelope = geometry.bounding_rect()?;
    let bbox = [
        envelope.min().x,
        envelope.min().y,
        envelope.max().x,
        envelope.max().y,
    ];
    (bbox.iter().all(|coordinate| coordinate.is_finite())
        && bbox[0] >= -180.0
        && bbox[2] <= 180.0
        && bbox[1] >= -90.0
        && bbox[3] <= 90.0
        && bbox[0] < bbox[2]
        && bbox[1] < bbox[3])
        .then_some(bbox)
}

pub fn validated_authoritative_polygonal_bbox(value: &Map<String, Value>) -> Option<[f64; 4]> {
    validated_authoritative_polygonal_geojson(value).map(|value| value.bbox)
}

fn canonical_authoritative_polygonal_geojson(
    value: &Map<String, Value>,
    repair: bool,
) -> Option<ValidatedAuthoritativePolygonalGeometry> {
    let serialized = serde_json::to_vec(&Value::Object(value.clone())).ok()?;
    if serialized.len() > MAX_AUTHORITATIVE_POLYGONAL_JSON_BYTES {
        return None;
    }
    if !matches!(
        check_authoritative_json_limits(value),
        AuthoritativeJsonLimit::Within
    ) {
        return None;
    }
    let prefer_multi = value.get("type").and_then(Value::as_str) == Some("MultiPolygon");
    let geometry = parse_polygonal(value)?;
    if !structurally_valid_authoritative_geometry(&geometry) {
        return None;
    }
    let source_area = geometry.unsigned_area();
    if !source_area.is_finite() || source_area <= 0.0 {
        return None;
    }
    let canonical = catch_boolean_union(&geometry)?;
    if !structurally_valid_authoritative_geometry(&canonical) {
        return None;
    }
    let canonical_area = canonical.unsigned_area();
    if !canonical_area.is_finite() || canonical_area <= 0.0 {
        return None;
    }
    if !repair {
        let scale = source_area.abs().max(canonical_area.abs()).max(1.0);
        if (source_area - canonical_area).abs() > scale * 1.0e-9 {
            return None;
        }
    }
    let bbox = geometry_bbox(&canonical)?;
    let geojson = polygonal_geojson_map(&canonical, prefer_multi)?;
    let canonical_bytes = serde_json::to_vec(&Value::Object(geojson.clone())).ok()?;
    if canonical_bytes.len() > MAX_AUTHORITATIVE_POLYGONAL_JSON_BYTES {
        return None;
    }
    Some(ValidatedAuthoritativePolygonalGeometry {
        geometry: canonical,
        geojson,
        bbox,
    })
}

fn parse_polygonal(value: &Map<String, Value>) -> Option<MultiPolygon<f64>> {
    let geometry = GeoJsonGeometry::from_json_value(Value::Object(value.clone())).ok()?;
    let geometry = Geometry::try_from(geometry.value).ok()?;
    let geometry = match geometry {
        Geometry::Polygon(polygon) => MultiPolygon(vec![polygon]),
        Geometry::MultiPolygon(polygons) => polygons,
        _ => return None,
    };
    Some(normalize_multipolygon_signed_zero(geometry))
}

fn structurally_valid_authoritative_polygon(polygon: &Polygon<f64>) -> bool {
    std::iter::once(polygon.exterior())
        .chain(polygon.interiors().iter())
        .all(|ring| {
            ring.0.len() >= 4
                && ring.0.first() == ring.0.last()
                && ring.0.windows(2).all(|edge| edge[0] != edge[1])
                && ring.0.iter().all(|coord| {
                    coord.x.is_finite()
                        && coord.y.is_finite()
                        && (-180.0..=180.0).contains(&coord.x)
                        && (-90.0..=90.0).contains(&coord.y)
                })
        })
}

fn structurally_valid_authoritative_geometry(geometry: &MultiPolygon<f64>) -> bool {
    !geometry.0.is_empty()
        && geometry
            .0
            .iter()
            .all(structurally_valid_authoritative_polygon)
}

fn authoritative_component_within_bounds(polygon: &Polygon<f64>) -> bool {
    if polygon.interiors().len() + 1 > MAX_POLYGONAL_RINGS_PER_POLYGON {
        return false;
    }
    std::iter::once(polygon.exterior())
        .chain(polygon.interiors().iter())
        .try_fold(0usize, |total, ring| {
            if ring.0.len() > MAX_POLYGONAL_COORDS_PER_RING {
                return None;
            }
            let total = total.checked_add(ring.0.len())?;
            (total <= MAX_POLYGONAL_TOTAL_COORDS).then_some(total)
        })
        .is_some()
}

/// Keeps the exact bounded simple-feature checks for small components, while
/// oversized authoritative components use an O(N log N) intersection sweep to
/// prove ring simplicity and pairwise ring disjointness before any union work.
/// Valid polygons with holes must also survive the sweep-line unary union with
/// one component, the same hole count, and the same un-abs'd net area.
fn valid_authoritative_union_component(polygon: &Polygon<f64>) -> bool {
    if !structurally_valid_authoritative_polygon(polygon) {
        return false;
    }
    if authoritative_component_within_bounds(polygon) {
        return valid_polygon(polygon);
    }
    if !valid_authoritative_polygon_areas(polygon) {
        return false;
    }

    if !matches!(
        rings_pass_intersection_sweep(std::slice::from_ref(polygon), false),
        SweepOutcome::Clean(_)
    ) {
        return false;
    }

    if polygon.interiors().is_empty() {
        return true;
    }
    let net_area = ring_signed_area_shifted(polygon.exterior()).abs()
        - polygon
            .interiors()
            .iter()
            .map(|hole| ring_signed_area_shifted(hole).abs())
            .sum::<f64>();
    let source = MultiPolygon(vec![polygon.clone()]);
    let Some(canonical) = catch_boolean_union(&source) else {
        return false;
    };
    if canonical.0.len() != 1
        || canonical.0[0].interiors().len() != polygon.interiors().len()
        || !structurally_valid_authoritative_polygon(&canonical.0[0])
    {
        return false;
    }
    let canonical_area = canonical.unsigned_area();
    canonical_area.is_finite()
        && canonical_area > 0.0
        && (net_area - canonical_area).abs() <= net_area * 1.0e-9
}

fn ring_signed_area_shifted(ring: &LineString<f64>) -> f64 {
    let Some(&origin) = ring.0.first() else {
        return 0.0;
    };
    ring.0
        .windows(2)
        .map(|edge| {
            let ax = edge[0].x - origin.x;
            let ay = edge[0].y - origin.y;
            let bx = edge[1].x - origin.x;
            let by = edge[1].y - origin.y;
            ax * by - bx * ay
        })
        .sum::<f64>()
        / 2.0
}

fn valid_authoritative_polygon_areas(polygon: &Polygon<f64>) -> bool {
    let exterior_area = ring_signed_area_shifted(polygon.exterior()).abs();
    if !exterior_area.is_finite() || exterior_area <= 0.0 {
        return false;
    }
    let mut holes_area = 0.0;
    for hole in polygon.interiors() {
        let area = ring_signed_area_shifted(hole).abs();
        if !area.is_finite() || area <= 0.0 {
            return false;
        }
        holes_area += area;
    }
    let net_area = exterior_area - holes_area;
    let unsigned_area = polygon.unsigned_area();
    net_area.is_finite() && net_area > 0.0 && unsigned_area.is_finite() && unsigned_area > 0.0
}

/// Validates any structurally valid authoritative MultiPolygon (no arbitrary
/// vertex-, ring-, or component-count bypass) using an O((n + k) log n)
/// Bentley-Ottmann intersection sweep, O(k log k) exact local interior-sector
/// validation around every shared contact point, and an O(n log n) sweep-line
/// containment-tree check.
fn valid_authoritative_multipolygon(geometry: &MultiPolygon<f64>) -> AuthoritativeTopologyOutcome {
    if geometry.0.is_empty() || !geometry.0.iter().all(valid_authoritative_polygon_areas) {
        return AuthoritativeTopologyOutcome::Invalid;
    }
    let contacts = match rings_pass_intersection_sweep(&geometry.0, true) {
        SweepOutcome::Clean(contacts) => contacts,
        SweepOutcome::Invalid => return AuthoritativeTopologyOutcome::Invalid,
        SweepOutcome::ExceededBudget => return AuthoritativeTopologyOutcome::ExceededBudget,
    };
    if authoritative_topology_is_valid(&geometry.0, &contacts) {
        AuthoritativeTopologyOutcome::Valid
    } else {
        AuthoritativeTopologyOutcome::Invalid
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum LocalRingVisit {
    Corner { ring_id: usize, vertex_idx: usize },
    EdgeInterior { ring_id: usize, edge_id: usize },
}

fn local_visit_for_edge(edge: &AuthoritativeRingEdge, point: Coord<f64>) -> LocalRingVisit {
    if point == edge.line.start {
        LocalRingVisit::Corner {
            ring_id: edge.ring_id,
            vertex_idx: edge.edge_id,
        }
    } else if point == edge.line.end {
        LocalRingVisit::Corner {
            ring_id: edge.ring_id,
            vertex_idx: (edge.edge_id + 1) % edge.edge_count,
        }
    } else {
        LocalRingVisit::EdgeInterior {
            ring_id: edge.ring_id,
            edge_id: edge.edge_id,
        }
    }
}

/// Runs an O((n + k) log n) Bentley-Ottmann sweep over all edges of all rings
/// across `polygons`.
///
/// - Same ring: only adjacent edges sharing their exact common endpoint as a
///   non-proper single point are permitted.
/// - Distinct rings: collinear overlaps and proper crossings are rejected.
///   When `allow_intra_polygon_vertex_touch` is false, distinct rings in the
///   same polygon may not touch at all; otherwise all non-proper single-point
///   contacts (vertex-vertex and vertex-edge-interior T-junctions) are
///   returned for exact local interior-sector verification.
fn rings_pass_intersection_sweep(
    polygons: &[Polygon<f64>],
    allow_intra_polygon_vertex_touch: bool,
) -> SweepOutcome {
    let mut ring_id = 0usize;
    let total_edges: usize = polygons
        .iter()
        .map(|polygon| {
            std::iter::once(polygon.exterior())
                .chain(polygon.interiors().iter())
                .map(|ring| ring.0.len() - 1)
                .sum::<usize>()
        })
        .sum();
    let mut edges = Vec::with_capacity(total_edges);
    for (polygon_id, polygon) in polygons.iter().enumerate() {
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors().iter()) {
            let edge_count = ring.0.len() - 1;
            for (edge_id, edge) in ring.0.windows(2).enumerate() {
                edges.push(AuthoritativeRingEdge {
                    polygon_id,
                    ring_id,
                    edge_id,
                    edge_count,
                    line: Line::new(edge[0], edge[1]),
                });
            }
            ring_id += 1;
        }
    }

    let mut contacts: HashMap<(u64, u64), HashSet<LocalRingVisit>> = HashMap::new();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut intersection_count = 0usize;
        for (first, second, intersection) in Intersections::from_iter(edges) {
            intersection_count += 1;
            if intersection_count > MAX_AUTHORITATIVE_SWEEP_INTERSECTIONS {
                return SweepOutcome::ExceededBudget;
            }
            if first.ring_id == second.ring_id {
                if first.edge_count != second.edge_count {
                    return SweepOutcome::Invalid;
                }
                let first_before_second = (first.edge_id + 1) % first.edge_count == second.edge_id;
                let second_before_first = (second.edge_id + 1) % second.edge_count == first.edge_id;
                if !first_before_second && !second_before_first {
                    return SweepOutcome::Invalid;
                }
                let shared = if first_before_second {
                    first.line.end
                } else {
                    second.line.end
                };
                if !matches!(
                    intersection,
                    LineIntersection::SinglePoint {
                        intersection: point,
                        is_proper: false
                    } if point == shared
                ) {
                    return SweepOutcome::Invalid;
                }
            } else if !allow_intra_polygon_vertex_touch && first.polygon_id == second.polygon_id {
                return SweepOutcome::Invalid;
            } else {
                match intersection {
                    LineIntersection::SinglePoint {
                        intersection: point,
                        is_proper: false,
                    } => {
                        let visits = contacts.entry(coord_key(point)).or_default();
                        visits.insert(local_visit_for_edge(&first, point));
                        visits.insert(local_visit_for_edge(&second, point));
                    }
                    _ => return SweepOutcome::Invalid,
                }
            }
        }
        SweepOutcome::Clean(contacts)
    }));

    outcome.unwrap_or(SweepOutcome::Invalid)
}

#[derive(Clone, Debug)]
struct AuthoritativeRingEdge {
    polygon_id: usize,
    ring_id: usize,
    edge_id: usize,
    edge_count: usize,
    line: Line<f64>,
}

impl Cross for AuthoritativeRingEdge {
    type Scalar = f64;

    fn line(&self) -> LineOrPoint<f64> {
        self.line.into()
    }
}

struct AuthoritativeRingMeta<'a> {
    polygon_id: usize,
    exterior_ring_id: usize,
    is_exterior: bool,
    ring: &'a LineString<f64>,
    signed_area: f64,
}

fn ray_half_plane(origin: Coord<f64>, target: Coord<f64>) -> u8 {
    if target.y > origin.y || (target.y == origin.y && target.x > origin.x) {
        0
    } else {
        1
    }
}

fn compare_ray_dirs(origin: Coord<f64>, a: Coord<f64>, b: Coord<f64>) -> Ordering {
    match ray_half_plane(origin, a).cmp(&ray_half_plane(origin, b)) {
        Ordering::Equal => match RobustKernel::orient2d(origin, a, b) {
            Orientation::CounterClockwise => Ordering::Less,
            Orientation::Clockwise => Ordering::Greater,
            Orientation::Collinear => Ordering::Equal,
        },
        other => other,
    }
}

/// Checks exact local angular-sector disjointness around a single shared
/// contact point `origin` (handling vertex-vertex contacts, T-junctions,
/// exterior-hole touches, hole-hole touches, and multi-polygon contacts) in
/// O(d log d) time with exact `RobustKernel::orient2d` polar ordering.
fn local_sectors_are_valid(
    origin: Coord<f64>,
    visits: &HashSet<LocalRingVisit>,
    rings: &[AuthoritativeRingMeta<'_>],
) -> bool {
    if visits.len() < 2 {
        return true;
    }

    // Each wedge is (polygon_id, is_hole, arc_start_target, arc_end_target),
    // representing the open CCW angular sector (arc_start, arc_end) of the
    // ring's own interior (solid interior for an exterior ring, cutout for a
    // hole ring).
    let mut wedges: Vec<(usize, bool, Coord<f64>, Coord<f64>)> = Vec::with_capacity(visits.len());
    let mut rays: Vec<Coord<f64>> = Vec::with_capacity(visits.len() * 2);
    let mut ext_incident: HashSet<usize> = HashSet::new();
    let mut hole_incident: HashSet<usize> = HashSet::new();

    for &visit in visits {
        let (ring_id, raw_in, raw_out) = match visit {
            LocalRingVisit::Corner {
                ring_id,
                vertex_idx,
            } => {
                let ring = &rings[ring_id].ring.0;
                let n = ring.len() - 1;
                (
                    ring_id,
                    ring[(vertex_idx + n - 1) % n],
                    ring[(vertex_idx + 1) % n],
                )
            }
            LocalRingVisit::EdgeInterior { ring_id, edge_id } => {
                let ring = &rings[ring_id].ring.0;
                (ring_id, ring[edge_id], ring[edge_id + 1])
            }
        };
        let meta = &rings[ring_id];
        if raw_in == origin || raw_out == origin {
            return false;
        }
        let (in_pt, out_pt) = if meta.signed_area > 0.0 {
            (raw_in, raw_out)
        } else {
            (raw_out, raw_in)
        };
        if compare_ray_dirs(origin, out_pt, in_pt) == Ordering::Equal {
            return false;
        }
        let is_hole = !meta.is_exterior;
        if is_hole {
            hole_incident.insert(meta.polygon_id);
        } else if !ext_incident.insert(meta.polygon_id) {
            return false;
        }
        wedges.push((meta.polygon_id, is_hole, out_pt, in_pt));
        rays.push(out_pt);
        rays.push(in_pt);
    }

    rays.sort_by(|a, b| compare_ray_dirs(origin, *a, *b));
    let mut unique_rays: Vec<Coord<f64>> = Vec::with_capacity(rays.len());
    for ray in rays {
        if unique_rays
            .last()
            .is_none_or(|prev| compare_ray_dirs(origin, *prev, ray) != Ordering::Equal)
        {
            unique_rays.push(ray);
        }
    }
    let ray_count = unique_rays.len();
    if ray_count < 2 {
        return false;
    }

    let mut ext_state: HashMap<usize, i32> = HashMap::new();
    let mut hole_state: HashMap<usize, i32> = HashMap::new();
    let mut invalid_polys: HashSet<usize> = HashSet::new();
    let mut solid_polys: HashSet<usize> = HashSet::new();

    // If a polygon's hole touches `origin` without its exterior touching
    // `origin`, `origin` lies strictly inside that exterior (verified by the
    // containment sweep), so its exterior covers all sectors around `origin`.
    for &polygon_id in &hole_incident {
        if !ext_incident.contains(&polygon_id) {
            ext_state.insert(polygon_id, 1);
            solid_polys.insert(polygon_id);
        }
    }

    let update_poly = |polygon_id: usize,
                       ext_state: &HashMap<usize, i32>,
                       hole_state: &HashMap<usize, i32>,
                       ext_incident: &HashSet<usize>,
                       invalid_polys: &mut HashSet<usize>,
                       solid_polys: &mut HashSet<usize>| {
        let ext = *ext_state.get(&polygon_id).unwrap_or(&0);
        let hole = *hole_state.get(&polygon_id).unwrap_or(&0);
        let invalid = ext < 0
            || hole < 0
            || ext > 1
            || hole > 1
            || (ext_incident.contains(&polygon_id) && hole > ext);
        if invalid {
            invalid_polys.insert(polygon_id);
        } else {
            invalid_polys.remove(&polygon_id);
        }
        if ext > 0 && hole == 0 {
            solid_polys.insert(polygon_id);
        } else {
            solid_polys.remove(&polygon_id);
        }
    };

    let mut events: Vec<(usize, usize, bool, i32)> = Vec::with_capacity(wedges.len() * 2);
    for (polygon_id, is_hole, start_pt, end_pt) in wedges {
        let Ok(s_idx) = unique_rays.binary_search_by(|r| compare_ray_dirs(origin, *r, start_pt))
        else {
            return false;
        };
        let Ok(e_idx) = unique_rays.binary_search_by(|r| compare_ray_dirs(origin, *r, end_pt))
        else {
            return false;
        };
        if s_idx == e_idx {
            return false;
        }
        if s_idx > e_idx {
            if is_hole {
                *hole_state.entry(polygon_id).or_default() += 1;
            } else {
                *ext_state.entry(polygon_id).or_default() += 1;
            }
            update_poly(
                polygon_id,
                &ext_state,
                &hole_state,
                &ext_incident,
                &mut invalid_polys,
                &mut solid_polys,
            );
            events.push((e_idx, polygon_id, is_hole, -1));
            events.push((s_idx, polygon_id, is_hole, 1));
        } else {
            events.push((s_idx, polygon_id, is_hole, 1));
            events.push((e_idx, polygon_id, is_hole, -1));
        }
    }

    events.sort_by_key(|event| event.0);

    let mut cursor = 0usize;
    while cursor < events.len() && events[cursor].0 == 0 {
        let (_, polygon_id, is_hole, delta) = events[cursor];
        if is_hole {
            *hole_state.entry(polygon_id).or_default() += delta;
        } else {
            *ext_state.entry(polygon_id).or_default() += delta;
        }
        update_poly(
            polygon_id,
            &ext_state,
            &hole_state,
            &ext_incident,
            &mut invalid_polys,
            &mut solid_polys,
        );
        cursor += 1;
    }
    if !invalid_polys.is_empty() || solid_polys.len() > 1 {
        return false;
    }

    while cursor < events.len() {
        let sector_idx = events[cursor].0;
        if sector_idx >= ray_count {
            break;
        }
        while cursor < events.len() && events[cursor].0 == sector_idx {
            let (_, polygon_id, is_hole, delta) = events[cursor];
            if is_hole {
                *hole_state.entry(polygon_id).or_default() += delta;
            } else {
                *ext_state.entry(polygon_id).or_default() += delta;
            }
            update_poly(
                polygon_id,
                &ext_state,
                &hole_state,
                &ext_incident,
                &mut invalid_polys,
                &mut solid_polys,
            );
            cursor += 1;
        }
        if !invalid_polys.is_empty() || solid_polys.len() > 1 {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, Debug)]
enum ContainmentSweepEvent {
    Remove {
        x: f64,
        y: f64,
        edge_id: usize,
    },
    Insert {
        left: Coord<f64>,
        right: Coord<f64>,
        edge_id: usize,
    },
}

#[derive(Clone, Copy, Debug)]
struct ContainmentSweepEdge {
    ring_id: usize,
    left: Coord<f64>,
    right: Coord<f64>,
    interior_is_above: bool,
}

#[derive(Clone, Copy, Debug)]
struct ActiveContainmentEdge {
    edge_id: usize,
    ring_id: usize,
    left: Coord<f64>,
    right: Coord<f64>,
    interior_is_above: bool,
}

fn compare_active_edges(
    a_left: Coord<f64>,
    a_right: Coord<f64>,
    a_id: usize,
    b_left: Coord<f64>,
    b_right: Coord<f64>,
    b_id: usize,
) -> Ordering {
    if a_id == b_id {
        return Ordering::Equal;
    }
    let (a_left, a_right, a_id, b_left, b_right, b_id, flipped) =
        match a_left.x.total_cmp(&b_left.x) {
            Ordering::Greater => (b_left, b_right, b_id, a_left, a_right, a_id, true),
            _ => (a_left, a_right, a_id, b_left, b_right, b_id, false),
        };
    let ord = match RobustKernel::orient2d(a_left, a_right, b_left) {
        Orientation::CounterClockwise => Ordering::Less,
        Orientation::Clockwise => Ordering::Greater,
        Orientation::Collinear => match RobustKernel::orient2d(a_left, a_right, b_right) {
            Orientation::CounterClockwise => Ordering::Less,
            Orientation::Clockwise => Ordering::Greater,
            Orientation::Collinear => a_id.cmp(&b_id),
        },
    };
    if flipped {
        ord.reverse()
    } else {
        ord
    }
}

impl ActiveContainmentEdge {
    fn from_edge(edge_id: usize, edge: ContainmentSweepEdge) -> Self {
        Self {
            edge_id,
            ring_id: edge.ring_id,
            left: edge.left,
            right: edge.right,
            interior_is_above: edge.interior_is_above,
        }
    }
}

impl PartialEq for ActiveContainmentEdge {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for ActiveContainmentEdge {}

impl PartialOrd for ActiveContainmentEdge {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ActiveContainmentEdge {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_active_edges(
            self.left,
            self.right,
            self.edge_id,
            other.left,
            other.right,
            other.edge_id,
        )
    }
}

fn coord_key(coord: Coord<f64>) -> (u64, u64) {
    (
        normalize_zero(coord.x).to_bits(),
        normalize_zero(coord.y).to_bits(),
    )
}

/// Checks OGC Simple Features interior connectivity for every polygon by
/// building the bipartite incidence graph between each polygon's rings and
/// its intra-polygon contact points and rejecting any cycle via union-find.
///
/// - Double touch between a hole and exterior forms a 4-cycle -> rejected.
/// - Double touch between two holes forms a 4-cycle -> rejected.
/// - A chain of holes touching each other and the exterior at two points, or
///   a closed ring of touching holes, forms a cycle -> rejected.
/// - Isolated single-point touches (including three holes meeting at one
///   shared vertex) form a forest with zero cycles -> accepted.
fn intra_polygon_interiors_are_connected(
    total_rings: usize,
    rings: &[AuthoritativeRingMeta<'_>],
    contacts: &HashMap<(u64, u64), HashSet<LocalRingVisit>>,
) -> bool {
    let mut parent: Vec<usize> = (0..total_rings).collect();
    let mut rank: Vec<u8> = vec![0; total_rings];

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }

    fn union_no_cycle(parent: &mut [usize], rank: &mut [u8], a: usize, b: usize) -> bool {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra == rb {
            return false;
        }
        match rank[ra].cmp(&rank[rb]) {
            Ordering::Less => parent[ra] = rb,
            Ordering::Greater => parent[rb] = ra,
            Ordering::Equal => {
                parent[rb] = ra;
                rank[ra] = rank[ra].saturating_add(1);
            }
        }
        true
    }

    let mut per_poly_rings: Vec<(usize, usize)> = Vec::new();
    for visits in contacts.values() {
        per_poly_rings.clear();
        for &visit in visits {
            let ring_id = match visit {
                LocalRingVisit::Corner { ring_id, .. }
                | LocalRingVisit::EdgeInterior { ring_id, .. } => ring_id,
            };
            per_poly_rings.push((rings[ring_id].polygon_id, ring_id));
        }
        per_poly_rings.sort_unstable();
        per_poly_rings.dedup();

        let mut start = 0usize;
        while start < per_poly_rings.len() {
            let polygon_id = per_poly_rings[start].0;
            let mut end = start + 1;
            while end < per_poly_rings.len() && per_poly_rings[end].0 == polygon_id {
                end += 1;
            }
            if end - start >= 2 {
                let contact_node = parent.len();
                parent.push(contact_node);
                rank.push(0);
                for &(_, ring_id) in &per_poly_rings[start..end] {
                    if !union_no_cycle(&mut parent, &mut rank, ring_id, contact_node) {
                        return false;
                    }
                }
            }
            start = end;
        }
    }
    true
}

/// Validates exact local interior sectors at every shared contact point and
/// verifies the full laminar containment hierarchy in strictly O(n log n) time:
///
/// - When inserting the first (leftmost-lowest) non-vertical edge `e` of ring
///   `R` (ordered by `(x, y, slope)`), `interior_is_above(e)` is always true,
///   so the single immediate predecessor edge `below` in the active `BTreeSet`
///   determines `parent(R)` in O(log n) with zero linear scans or fallbacks.
/// - Every hole's immediate enclosing ring must be its own polygon's exterior.
/// - Every exterior's immediate enclosing ring must be `None` or a hole of a
///   different polygon (allowing islands inside lakes while rejecting any
///   overlapping polygon interiors).
fn authoritative_topology_is_valid(
    polygons: &[Polygon<f64>],
    contacts: &HashMap<(u64, u64), HashSet<LocalRingVisit>>,
) -> bool {
    let total_rings: usize = polygons.iter().map(|p| 1 + p.interiors().len()).sum();
    if total_rings <= 1 && contacts.is_empty() {
        return true;
    }

    let mut rings = Vec::with_capacity(total_rings);
    let mut sweep_edges = Vec::new();
    let mut events = Vec::new();

    for (polygon_id, polygon) in polygons.iter().enumerate() {
        let exterior_ring_id = rings.len();
        for (offset, ring) in std::iter::once(polygon.exterior())
            .chain(polygon.interiors().iter())
            .enumerate()
        {
            let ring_id = rings.len();
            let signed_area = ring_signed_area_shifted(ring);
            let abs_area = signed_area.abs();
            if !abs_area.is_finite() || abs_area <= 0.0 {
                return false;
            }
            rings.push(AuthoritativeRingMeta {
                polygon_id,
                exterior_ring_id,
                is_exterior: offset == 0,
                ring,
                signed_area,
            });
            for edge in ring.0.windows(2) {
                let a = edge[0];
                let b = edge[1];
                if a.x == b.x {
                    continue;
                }
                let goes_right = a.x < b.x;
                let (left, right) = if goes_right { (a, b) } else { (b, a) };
                let interior_is_above = (signed_area > 0.0) == goes_right;
                let edge_id = sweep_edges.len();
                sweep_edges.push(ContainmentSweepEdge {
                    ring_id,
                    left,
                    right,
                    interior_is_above,
                });
                events.push(ContainmentSweepEvent::Insert {
                    left,
                    right,
                    edge_id,
                });
                events.push(ContainmentSweepEvent::Remove {
                    x: right.x,
                    y: right.y,
                    edge_id,
                });
            }
        }
    }

    // Validate local angular sectors at every shared contact point before
    // trusting the containment sweep.
    for (&(x_bits, y_bits), visits) in contacts {
        let origin = Coord {
            x: f64::from_bits(x_bits),
            y: f64::from_bits(y_bits),
        };
        if !local_sectors_are_valid(origin, visits, &rings) {
            return false;
        }
    }

    // Reject any polygon whose interior is disconnected by a cycle in its
    // bipartite ring-to-contact-point incidence graph.
    if !contacts.is_empty() && !intra_polygon_interiors_are_connected(total_rings, &rings, contacts)
    {
        return false;
    }

    if total_rings <= 1 {
        return true;
    }

    events.sort_by(|left, right| match (*left, *right) {
        (
            ContainmentSweepEvent::Remove {
                x: lx,
                y: ly,
                edge_id: lid,
            },
            ContainmentSweepEvent::Remove {
                x: rx,
                y: ry,
                edge_id: rid,
            },
        ) => lx
            .total_cmp(&rx)
            .then_with(|| ly.total_cmp(&ry))
            .then_with(|| lid.cmp(&rid)),
        (
            ContainmentSweepEvent::Remove { x: lx, .. },
            ContainmentSweepEvent::Insert { left: r, .. },
        ) => lx.total_cmp(&r.x).then(Ordering::Less),
        (
            ContainmentSweepEvent::Insert { left: l, .. },
            ContainmentSweepEvent::Remove { x: rx, .. },
        ) => l.x.total_cmp(&rx).then(Ordering::Greater),
        (
            ContainmentSweepEvent::Insert {
                left: ll,
                right: lr,
                edge_id: lid,
            },
            ContainmentSweepEvent::Insert {
                left: rl,
                right: rr,
                edge_id: rid,
            },
        ) => {
            ll.x.total_cmp(&rl.x)
                .then_with(|| ll.y.total_cmp(&rl.y))
                .then_with(|| match RobustKernel::orient2d(ll, lr, rr) {
                    Orientation::CounterClockwise => Ordering::Less,
                    Orientation::Clockwise => Ordering::Greater,
                    Orientation::Collinear => lid.cmp(&rid),
                })
        }
    });

    let mut parents: Vec<Option<Option<usize>>> = vec![None; total_rings];
    let mut active: BTreeSet<ActiveContainmentEdge> = BTreeSet::new();
    for event in events {
        match event {
            ContainmentSweepEvent::Remove { edge_id, .. } => {
                let entry = ActiveContainmentEdge::from_edge(edge_id, sweep_edges[edge_id]);
                active.remove(&entry);
            }
            ContainmentSweepEvent::Insert { edge_id, .. } => {
                let edge = sweep_edges[edge_id];
                let entry = ActiveContainmentEdge::from_edge(edge_id, edge);
                if parents[edge.ring_id].is_none() {
                    if !edge.interior_is_above {
                        return false;
                    }
                    let resolved_parent = match active.range(..entry).next_back() {
                        None => None,
                        Some(below) => {
                            if below.interior_is_above {
                                Some(below.ring_id)
                            } else {
                                let Some(parent_of_below) = parents[below.ring_id] else {
                                    return false;
                                };
                                parent_of_below
                            }
                        }
                    };
                    parents[edge.ring_id] = Some(resolved_parent);
                }
                active.insert(entry);
            }
        }
    }

    for (ring_id, meta) in rings.iter().enumerate() {
        let Some(parent) = parents[ring_id] else {
            return false;
        };
        if meta.is_exterior {
            if let Some(parent_id) = parent {
                let parent_meta = &rings[parent_id];
                if parent_meta.is_exterior || parent_meta.polygon_id == meta.polygon_id {
                    return false;
                }
            }
        } else if parent != Some(meta.exterior_ring_id) {
            return false;
        }
    }
    true
}

fn catch_boolean_union(geometry: &MultiPolygon<f64>) -> Option<MultiPolygon<f64>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        MultiPolygon(Vec::new()).union(geometry)
    }))
    .ok()
}

/// Serializes a polygonal geometry without changing its coordinates.
///
/// Render authorities use this after native longitude projection has produced
/// copies outside the canonical [-180, 180] interval.
pub fn polygonal_geojson_map(
    geometry: &MultiPolygon<f64>,
    prefer_multi: bool,
) -> Option<Map<String, Value>> {
    let geometry = if geometry.0.len() == 1 && !prefer_multi {
        GeoJsonGeometry::new(geojson::Value::from(&geometry.0[0]))
    } else {
        GeoJsonGeometry::new(geojson::Value::from(geometry))
    };
    serde_json::to_value(geometry).ok()?.as_object().cloned()
}

pub(crate) fn geometry_bbox(geometry: &MultiPolygon<f64>) -> Option<[f64; 4]> {
    let envelope = geometry.bounding_rect()?;
    let bbox = [
        envelope.min().x,
        envelope.min().y,
        envelope.max().x,
        envelope.max().y,
    ];
    (bbox.iter().all(|coordinate| coordinate.is_finite())
        && bbox[0] >= -180.0
        && bbox[2] <= 180.0
        && bbox[1] >= -90.0
        && bbox[3] <= 90.0
        && bbox[0] < bbox[2]
        && bbox[1] < bbox[3])
        .then_some(bbox)
}

fn valid_ring(ring: &LineString<f64>) -> bool {
    ring.0.len() >= 4
        && ring.0.first() == ring.0.last()
        && ring
            .0
            .iter()
            .all(|coord| coord.x.is_finite() && coord.y.is_finite())
        && ring.0.windows(2).all(|edge| edge[0] != edge[1])
        && ring_is_simple(ring)
}

fn valid_polygon(polygon: &Polygon<f64>) -> bool {
    valid_ring(polygon.exterior())
        && polygon.interiors().iter().all(valid_ring)
        && polygon
            .interiors()
            .iter()
            .all(|hole| ring_is_strictly_inside(hole, polygon.exterior()))
        && polygon.interiors().iter().enumerate().all(|(index, hole)| {
            polygon.interiors()[index + 1..]
                .iter()
                .all(|other| rings_are_disjoint(hole, other))
        })
        && polygon.unsigned_area().is_finite()
        && polygon.unsigned_area() > 0.0
}

pub(crate) fn projected_polygon_has_valid_topology(
    polygon: &Polygon<f64>,
    budget: &mut ProjectedTopologyBudget,
) -> bool {
    consume_projected_polygon_validation_work(polygon, budget) && valid_polygon(polygon)
}

fn ring_edge_count(ring: &LineString<f64>) -> Option<u64> {
    u64::try_from(ring.0.len().checked_sub(1)?).ok()
}

fn ring_validation_work(ring: &LineString<f64>) -> Option<u64> {
    let edges = ring_edge_count(ring)?;
    let non_adjacent_pairs = if edges < 3 {
        0
    } else {
        edges.checked_mul(edges.checked_sub(3)?)?.checked_div(2)?
    };
    edges.checked_add(non_adjacent_pairs)
}

fn polygon_total_edges(polygon: &Polygon<f64>) -> Option<u64> {
    std::iter::once(polygon.exterior())
        .chain(polygon.interiors().iter())
        .try_fold(0u64, |total, ring| {
            total.checked_add(ring_edge_count(ring)?)
        })
}

fn consume_projected_polygon_validation_work(
    polygon: &Polygon<f64>,
    budget: &mut ProjectedTopologyBudget,
) -> bool {
    for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors().iter()) {
        if !budget.consume_edge_work(ring_validation_work(ring)) {
            return false;
        }
    }

    let Some(exterior_edges) = ring_edge_count(polygon.exterior()) else {
        return false;
    };
    for hole in polygon.interiors() {
        let relation_work = ring_edge_count(hole)
            .and_then(|hole_edges| hole_edges.checked_mul(exterior_edges))
            .and_then(|work| work.checked_mul(2));
        if !budget.consume_edge_work(relation_work) {
            return false;
        }
    }
    for (index, hole) in polygon.interiors().iter().enumerate() {
        let Some(hole_edges) = ring_edge_count(hole) else {
            return false;
        };
        for other in &polygon.interiors()[index + 1..] {
            let relation_work = ring_edge_count(other).and_then(|other_edges| {
                hole_edges
                    .checked_mul(other_edges)?
                    .checked_add(hole_edges)?
                    .checked_add(other_edges)
            });
            if !budget.consume_edge_work(relation_work) {
                return false;
            }
        }
    }
    budget.consume_edge_work(polygon_total_edges(polygon).and_then(|work| work.checked_mul(2)))
}

fn valid_multipolygon(geometry: &MultiPolygon<f64>) -> bool {
    geometry_within_bounds(geometry)
        && !geometry.0.is_empty()
        && geometry.0.iter().all(valid_polygon)
        && geometry.0.iter().enumerate().all(|(index, polygon)| {
            geometry.0[index + 1..]
                .iter()
                .all(|other| polygons_are_disjoint(polygon, other))
        })
}

fn geometry_within_bounds(geometry: &MultiPolygon<f64>) -> bool {
    if geometry.0.len() > MAX_POLYGONAL_COMPONENTS {
        return false;
    }

    let mut total_coordinates = 0usize;
    for polygon in &geometry.0 {
        if polygon.interiors().len() + 1 > MAX_POLYGONAL_RINGS_PER_POLYGON {
            return false;
        }
        for ring in std::iter::once(polygon.exterior()).chain(polygon.interiors().iter()) {
            if ring.0.len() > MAX_POLYGONAL_COORDS_PER_RING {
                return false;
            }
            let Some(next_total) = total_coordinates.checked_add(ring.0.len()) else {
                return false;
            };
            total_coordinates = next_total;
            if total_coordinates > MAX_POLYGONAL_TOTAL_COORDS {
                return false;
            }
        }
    }
    true
}

fn ring_is_simple(ring: &LineString<f64>) -> bool {
    let edge_count = ring.0.len() - 1;
    (0..edge_count).all(|first| {
        ((first + 1)..edge_count).all(|second| {
            let adjacent = second == first + 1 || (first == 0 && second + 1 == edge_count);
            adjacent
                || !segments_have_disallowed_intersection(
                    ring.0[first],
                    ring.0[first + 1],
                    ring.0[second],
                    ring.0[second + 1],
                    false,
                )
        })
    })
}

fn ring_is_strictly_inside(inner: &LineString<f64>, outer: &LineString<f64>) -> bool {
    !rings_have_disallowed_intersection(inner, outer, false)
        && inner
            .0
            .iter()
            .take(inner.0.len() - 1)
            .all(|point| coord_pos_relative_to_ring(*point, outer) == CoordPos::Inside)
}

fn rings_are_disjoint(first: &LineString<f64>, second: &LineString<f64>) -> bool {
    !rings_have_disallowed_intersection(first, second, false)
        && coord_pos_relative_to_ring(first.0[0], second) == CoordPos::Outside
        && coord_pos_relative_to_ring(second.0[0], first) == CoordPos::Outside
}

fn polygons_are_disjoint(first: &Polygon<f64>, second: &Polygon<f64>) -> bool {
    !polygon_exterior_has_disallowed_intersection(first, second)
        && !polygon_exterior_has_disallowed_intersection(second, first)
        && first
            .exterior()
            .0
            .iter()
            .take(first.exterior().0.len() - 1)
            .all(|point| second.coordinate_position(point) != CoordPos::Inside)
        && second
            .exterior()
            .0
            .iter()
            .take(second.exterior().0.len() - 1)
            .all(|point| first.coordinate_position(point) != CoordPos::Inside)
}

#[derive(Clone, Copy, Debug)]
struct ProjectedComponentBounds {
    index: usize,
    west: f64,
    east: f64,
    south: f64,
    north: f64,
    exterior_edges: u64,
    total_edges: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectedSweepAxis {
    Longitude,
    Latitude,
}

impl ProjectedSweepAxis {
    fn other(self) -> Self {
        match self {
            Self::Longitude => Self::Latitude,
            Self::Latitude => Self::Longitude,
        }
    }
}

impl ProjectedComponentBounds {
    fn interval(self, axis: ProjectedSweepAxis) -> (f64, f64) {
        match axis {
            ProjectedSweepAxis::Longitude => (self.west, self.east),
            ProjectedSweepAxis::Latitude => (self.south, self.north),
        }
    }
}

fn projected_component_bounds(polygons: &[Polygon<f64>]) -> Option<Vec<ProjectedComponentBounds>> {
    let mut bounds = Vec::with_capacity(polygons.len());
    for (index, polygon) in polygons.iter().enumerate() {
        let envelope = polygon.bounding_rect()?;
        let values = [
            envelope.min().x,
            envelope.max().x,
            envelope.min().y,
            envelope.max().y,
        ];
        if !values.into_iter().all(f64::is_finite) {
            return None;
        }
        bounds.push(ProjectedComponentBounds {
            index,
            west: values[0],
            east: values[1],
            south: values[2],
            north: values[3],
            exterior_edges: ring_edge_count(polygon.exterior())?,
            total_edges: polygon_total_edges(polygon)?,
        });
    }
    Some(bounds)
}

fn projected_polygon_pair_work(
    first: ProjectedComponentBounds,
    second: ProjectedComponentBounds,
) -> Option<u64> {
    first
        .exterior_edges
        .checked_mul(second.total_edges)?
        .checked_add(second.exterior_edges.checked_mul(first.total_edges)?)?
        .checked_mul(2)
}

fn projected_relate_pair_work(
    first: ProjectedComponentBounds,
    second: ProjectedComponentBounds,
) -> Option<u64> {
    let total_edges = first.total_edges.checked_add(second.total_edges)?;
    // `Relate` nodes every ring in both inputs before computing their mutual
    // topology. The square expands to a² + b² + 2ab, covering both self-node
    // sets and both cross interactions. Add fixed per-edge setup and apply a
    // safety factor before any untrusted robust-topology work begins.
    total_edges
        .checked_mul(total_edges)?
        .checked_add(total_edges.checked_mul(4)?)?
        .checked_mul(2)
}

fn projected_sweep_candidate_count(
    bounds: &[ProjectedComponentBounds],
    axis: ProjectedSweepAxis,
) -> Option<u64> {
    let mut starts = bounds
        .iter()
        .map(|bound| bound.interval(axis).0)
        .collect::<Vec<_>>();
    let mut ends = bounds
        .iter()
        .map(|bound| bound.interval(axis).1)
        .collect::<Vec<_>>();
    starts.sort_by(f64::total_cmp);
    ends.sort_by(f64::total_cmp);

    let mut ended = 0usize;
    let mut candidates = 0u64;
    for (position, start) in starts.into_iter().enumerate() {
        while ended < ends.len() && ends[ended] < start {
            ended += 1;
        }
        let active = position.checked_sub(ended)?;
        candidates = candidates.checked_add(u64::try_from(active).ok()?)?;
    }
    Some(candidates)
}

fn preferred_projected_sweep_axis(
    bounds: &[ProjectedComponentBounds],
) -> Option<(ProjectedSweepAxis, u64)> {
    let longitude = projected_sweep_candidate_count(bounds, ProjectedSweepAxis::Longitude)?;
    let latitude = projected_sweep_candidate_count(bounds, ProjectedSweepAxis::Latitude)?;
    if latitude < longitude {
        Some((ProjectedSweepAxis::Latitude, latitude))
    } else {
        Some((ProjectedSweepAxis::Longitude, longitude))
    }
}

/// Checks the pairwise relationships that can change when already-validated
/// polygon components are translated into different periodic world copies.
pub(crate) fn projected_components_have_valid_topology(
    geometry: &MultiPolygon<f64>,
    budget: &mut ProjectedTopologyBudget,
) -> bool {
    projected_polygon_pairs_satisfy(
        &geometry.0,
        budget,
        projected_polygon_pair_work,
        polygons_are_disjoint,
    )
}

/// Periodic copies are scored independently, so coincident boundaries are
/// harmless but overlapping interiors would double-count coverage.
pub(crate) fn projected_copies_have_non_overlapping_interiors(
    polygons: &[Polygon<f64>],
    budget: &mut ProjectedTopologyBudget,
) -> bool {
    projected_polygon_pairs_satisfy(
        polygons,
        budget,
        projected_relate_pair_work,
        polygons_have_disjoint_interiors,
    )
}

fn projected_polygon_pairs_satisfy(
    polygons: &[Polygon<f64>],
    budget: &mut ProjectedTopologyBudget,
    pair_work: impl Fn(ProjectedComponentBounds, ProjectedComponentBounds) -> Option<u64>,
    relation_is_valid: impl Fn(&Polygon<f64>, &Polygon<f64>) -> bool,
) -> bool {
    let Some(mut bounds) = projected_component_bounds(polygons) else {
        return false;
    };
    let Some((axis, _)) = preferred_projected_sweep_axis(&bounds) else {
        return false;
    };
    let other_axis = axis.other();
    bounds.sort_by(|left, right| {
        let (left_start, left_end) = left.interval(axis);
        let (right_start, right_end) = right.interval(axis);
        let (left_other_start, left_other_end) = left.interval(other_axis);
        let (right_other_start, right_other_end) = right.interval(other_axis);
        left_start
            .total_cmp(&right_start)
            .then_with(|| left_end.total_cmp(&right_end))
            .then_with(|| left_other_start.total_cmp(&right_other_start))
            .then_with(|| left_other_end.total_cmp(&right_other_end))
            .then_with(|| left.index.cmp(&right.index))
    });
    for (position, current) in bounds.iter().copied().enumerate() {
        let (_, current_end) = current.interval(axis);
        let (current_other_start, current_other_end) = current.interval(other_axis);
        for other in bounds[position + 1..].iter().copied() {
            let (other_start, _) = other.interval(axis);
            if other_start > current_end {
                break;
            }
            if !budget.consume_sweep_candidate() {
                return false;
            }
            let (other_other_start, other_other_end) = other.interval(other_axis);
            if other_other_start > current_other_end || other_other_end < current_other_start {
                continue;
            }
            if !budget.consume_edge_work(pair_work(current, other))
                || !relation_is_valid(&polygons[current.index], &polygons[other.index])
            {
                return false;
            }
        }
    }
    true
}

fn polygons_have_disjoint_interiors(first: &Polygon<f64>, second: &Polygon<f64>) -> bool {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let relation = first.relate(second);
        relation.is_disjoint() || relation.is_touches()
    }))
    .unwrap_or(false)
}

fn polygon_exterior_has_disallowed_intersection(
    source: &Polygon<f64>,
    target: &Polygon<f64>,
) -> bool {
    std::iter::once(target.exterior())
        .chain(target.interiors().iter())
        .any(|target_ring| rings_have_disallowed_intersection(source.exterior(), target_ring, true))
}

fn rings_have_disallowed_intersection(
    first: &LineString<f64>,
    second: &LineString<f64>,
    allow_non_proper_point_touch: bool,
) -> bool {
    first.0.windows(2).any(|first_edge| {
        second.0.windows(2).any(|second_edge| {
            segments_have_disallowed_intersection(
                first_edge[0],
                first_edge[1],
                second_edge[0],
                second_edge[1],
                allow_non_proper_point_touch,
            )
        })
    })
}

fn segments_have_disallowed_intersection(
    first_start: Coord<f64>,
    first_end: Coord<f64>,
    second_start: Coord<f64>,
    second_end: Coord<f64>,
    allow_non_proper_point_touch: bool,
) -> bool {
    match line_intersection(
        Line::new(first_start, first_end),
        Line::new(second_start, second_end),
    ) {
        None => false,
        Some(LineIntersection::Collinear { .. }) => true,
        Some(LineIntersection::SinglePoint { is_proper, .. }) => {
            is_proper || !allow_non_proper_point_touch
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subdivided_ring(points: &[[f64; 2]], minimum_edges: usize) -> LineString<f64> {
        let edge_count = points.len() - 1;
        let subdivisions = minimum_edges.div_ceil(edge_count).max(1);
        let mut ring = Vec::with_capacity(edge_count * subdivisions + 1);
        for (index, pair) in points.windows(2).enumerate() {
            for step in 0..subdivisions {
                let t = step as f64 / subdivisions as f64;
                ring.push(Coord {
                    x: pair[0][0] + (pair[1][0] - pair[0][0]) * t,
                    y: pair[0][1] + (pair[1][1] - pair[0][1]) * t,
                });
            }
            if index + 2 == points.len() {
                ring.push(Coord {
                    x: pair[1][0],
                    y: pair[1][1],
                });
            }
        }
        LineString::new(ring)
    }

    fn polygon_value(polygon: &Polygon<f64>) -> Value {
        serde_json::to_value(geojson::Geometry::new(geojson::Value::from(polygon))).unwrap()
    }

    fn multipolygon_value(polygons: &[Polygon<f64>]) -> Value {
        let geometry = MultiPolygon(polygons.to_vec());
        serde_json::to_value(geojson::Geometry::new(geojson::Value::from(&geometry))).unwrap()
    }

    #[test]
    fn authoritative_union_scales_to_fifty_thousand_vertices() {
        let segments = 50_000;
        let mut ring = (0..segments)
            .map(|index| {
                let angle = std::f64::consts::TAU * index as f64 / segments as f64;
                Coord {
                    x: angle.cos(),
                    y: angle.sin(),
                }
            })
            .collect::<Vec<_>>();
        ring.push(ring[0]);
        let mut hole = (0..256)
            .map(|index| {
                let angle = std::f64::consts::TAU * index as f64 / 256.0;
                Coord {
                    x: 0.2 * angle.cos(),
                    y: 0.2 * angle.sin(),
                }
            })
            .collect::<Vec<_>>();
        hole.push(hole[0]);
        let circle = Polygon::new(LineString::new(ring), vec![LineString::new(hole)]);
        let overlap = Polygon::new(
            subdivided_ring(
                &[
                    [0.9, -0.1],
                    [1.1, -0.1],
                    [1.1, 0.1],
                    [0.9, 0.1],
                    [0.9, -0.1],
                ],
                4,
            ),
            Vec::new(),
        );
        let value = multipolygon_value(&[circle, overlap]);
        let started = std::time::Instant::now();
        let union = unioned_authoritative_polygonal_geojson(value.as_object().unwrap())
            .expect("high-resolution authoritative union");
        let elapsed = started.elapsed();
        assert_eq!(union.geometry.0.len(), 1);
        assert_eq!(union.geometry.0[0].interiors().len(), 1);
        assert!(
            elapsed < std::time::Duration::from_secs(10),
            "union took {elapsed:?}"
        );
        println!("50,000-vertex authoritative union: {elapsed:?}");
    }

    #[test]
    fn authoritative_union_rejects_invalid_components_at_all_sizes() {
        for minimum_edges in [4, MAX_POLYGONAL_COORDS_PER_RING + 1] {
            let exterior = subdivided_ring(
                &[
                    [0.0, 0.0],
                    [10.0, 0.0],
                    [10.0, 10.0],
                    [0.0, 10.0],
                    [0.0, 0.0],
                ],
                minimum_edges,
            );
            let bowtie = Polygon::new(
                subdivided_ring(
                    &[
                        [0.0, 0.0],
                        [2.0, 2.0],
                        [0.0, 2.0],
                        [2.0, 0.0],
                        [3.0, -1.0],
                        [0.0, 0.0],
                    ],
                    minimum_edges,
                ),
                Vec::new(),
            );
            assert!(unioned_authoritative_polygonal_geojson(
                polygon_value(&bowtie).as_object().unwrap()
            )
            .is_none());

            let outside_hole = Polygon::new(
                exterior.clone(),
                vec![subdivided_ring(
                    &[
                        [20.0, 20.0],
                        [21.0, 20.0],
                        [21.0, 21.0],
                        [20.0, 21.0],
                        [20.0, 20.0],
                    ],
                    minimum_edges,
                )],
            );
            assert!(unioned_authoritative_polygonal_geojson(
                polygon_value(&outside_hole).as_object().unwrap()
            )
            .is_none());

            let overlapping_holes = Polygon::new(
                exterior.clone(),
                vec![
                    subdivided_ring(
                        &[[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0], [2.0, 2.0]],
                        minimum_edges,
                    ),
                    subdivided_ring(
                        &[[3.0, 3.0], [5.0, 3.0], [5.0, 5.0], [3.0, 5.0], [3.0, 3.0]],
                        minimum_edges,
                    ),
                ],
            );
            assert!(unioned_authoritative_polygonal_geojson(
                polygon_value(&overlapping_holes).as_object().unwrap()
            )
            .is_none());

            let zero_area = Polygon::new(
                subdivided_ring(
                    &[[0.0, 0.0], [1.0, 0.0], [2.0, 0.0], [0.0, 0.0]],
                    minimum_edges,
                ),
                Vec::new(),
            );
            assert!(unioned_authoritative_polygonal_geojson(
                polygon_value(&zero_area).as_object().unwrap()
            )
            .is_none());

            let mut unclosed = exterior;
            unclosed.0.pop();
            let unclosed_coordinates = unclosed
                .0
                .iter()
                .map(|coord| [coord.x, coord.y])
                .collect::<Vec<_>>();
            assert!(unioned_authoritative_polygonal_geojson(
                serde_json::json!({"type": "Polygon", "coordinates": [unclosed_coordinates]})
                    .as_object()
                    .unwrap()
            )
            .is_none());
        }
        let non_finite = Polygon::new(
            LineString::new(vec![
                Coord { x: 0.0, y: 0.0 },
                Coord {
                    x: f64::NAN,
                    y: 0.0,
                },
                Coord { x: 1.0, y: 1.0 },
                Coord { x: 0.0, y: 0.0 },
            ]),
            Vec::new(),
        );
        assert!(!valid_authoritative_union_component(&non_finite));
        let out_of_range = Polygon::new(
            subdivided_ring(
                &[
                    [0.0, 0.0],
                    [181.0, 0.0],
                    [181.0, 1.0],
                    [0.0, 1.0],
                    [0.0, 0.0],
                ],
                MAX_POLYGONAL_COORDS_PER_RING + 1,
            ),
            Vec::new(),
        );
        assert!(!valid_authoritative_union_component(&out_of_range));
    }

    #[test]
    fn authoritative_union_rejects_oversized_inside_out_and_balanced_bowtie() {
        let exterior = vec![
            serde_json::json!([1.0, 1.0]),
            serde_json::json!([2.0, 1.0]),
            serde_json::json!([2.0, 2.0]),
            serde_json::json!([1.0, 2.0]),
            serde_json::json!([1.0, 1.0]),
        ];
        let mut inside_out_hole = (0..=2_050)
            .map(|index| serde_json::json!([10.0 * index as f64 / 2_050.0, 0.0]))
            .collect::<Vec<_>>();
        inside_out_hole.extend([
            serde_json::json!([10.0, 10.0]),
            serde_json::json!([0.0, 10.0]),
            serde_json::json!([0.0, 0.0]),
        ]);
        assert!(inside_out_hole.len() > MAX_POLYGONAL_COORDS_PER_RING);
        let inside_out = serde_json::json!({
            "type": "Polygon",
            "coordinates": [exterior, inside_out_hole],
        });
        assert!(unioned_authoritative_polygonal_geojson(inside_out.as_object().unwrap()).is_none());

        let mut balanced_ring = (0..=2_050)
            .map(|index| serde_json::json!([10.0 * index as f64 / 2_050.0, 0.0]))
            .collect::<Vec<_>>();
        balanced_ring.extend([
            serde_json::json!([10.0, 7.0]),
            serde_json::json!([12.0, 7.0]),
            serde_json::json!([12.0, 4.0]),
            serde_json::json!([10.0, 4.0]),
            serde_json::json!([10.0, 10.0]),
            serde_json::json!([0.0, 10.0]),
            serde_json::json!([0.0, 3.0]),
            serde_json::json!([2.0, 3.0]),
            serde_json::json!([2.0, 6.0]),
            serde_json::json!([0.0, 6.0]),
            serde_json::json!([0.0, 0.0]),
        ]);
        assert!(balanced_ring.len() > MAX_POLYGONAL_COORDS_PER_RING);
        let balanced = serde_json::json!({
            "type": "Polygon",
            "coordinates": [balanced_ring],
        });
        assert!(unioned_authoritative_polygonal_geojson(balanced.as_object().unwrap()).is_none());
    }

    #[test]
    fn explicit_union_combines_overlapping_polygon_interiors() {
        let value = serde_json::json!({
            "type": "MultiPolygon",
            "coordinates": [
                [[[0.0,0.0],[1.01,0.0],[1.01,1.0],[0.0,1.0],[0.0,0.0]]],
                [[[1.0,0.0],[2.0,0.0],[2.0,1.0],[1.0,1.0],[1.0,0.0]]]
            ]
        });
        let union = unioned_authoritative_polygonal_geojson(value.as_object().unwrap()).unwrap();
        assert_eq!(union.geometry.0.len(), 1);
        assert!((union.geometry.unsigned_area() - 2.0).abs() < 1e-9);
        assert_eq!(union.bbox, [0.0, 0.0, 2.0, 1.0]);
        assert_eq!(union.geojson["type"], "Polygon");
    }

    #[test]
    fn explicit_union_removes_hairline_holes_and_preserves_genuine_enclaves() {
        let value = serde_json::json!({
            "type": "MultiPolygon",
            "coordinates": [
                [[[0.0,0.0],[2.0,0.0],[2.0,0.9],[0.9,0.9],[0.9,1.1],[2.0,1.1],[2.0,1.5],[0.9,1.5],[0.9,1.500000001],[2.0,1.500000001],[2.0,2.0],[0.0,2.0],[0.0,0.0]]],
                [[[0.0,0.0],[2.0,0.0],[2.0,2.0],[0.0,2.0],[0.0,1.500000001],[1.1,1.500000001],[1.1,1.5],[0.0,1.5],[0.0,1.1],[1.1,1.1],[1.1,0.9],[0.0,0.9],[0.0,0.0]]]
            ]
        });
        let union = unioned_authoritative_polygonal_geojson(value.as_object().unwrap()).unwrap();
        assert_eq!(union.geometry.0.len(), 1);
        let polygon = &union.geometry.0[0];
        assert_eq!(
            polygon.interiors().len(),
            1,
            "geometry: {}",
            serde_json::to_value(&union.geojson).unwrap()
        );
        assert!((union_ring_area(&polygon.interiors()[0]) - 0.04).abs() < 1e-9);
        assert!(std::iter::once(polygon.exterior())
            .chain(polygon.interiors())
            .all(|ring| union_ring_area(ring) > 0.0));
    }

    #[test]
    fn union_ring_cleanup_is_rotation_invariant_for_collinear_and_fold_spikes() {
        let expected = vec![
            Coord { x: 0.0, y: 0.0 },
            Coord { x: 1.0, y: 0.0 },
            Coord { x: 1.0, y: 1.0 },
            Coord { x: 0.0, y: 1.0 },
            Coord { x: 0.0, y: 0.0 },
        ];
        let cases = [
            vec![
                [0.0, 0.0],
                [2.0, 0.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.0, 1.0],
                [0.0, 0.0],
            ],
            vec![
                [1.0, 0.0],
                [1.0, 1.0],
                [0.0, 1.0],
                [0.0, 0.0],
                [2.0, 0.0],
                [1.0, 0.0],
            ],
            vec![
                [2.0, 0.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.0, 1.0],
                [0.0, 0.0],
                [2.0, 0.0],
            ],
            vec![
                [0.0, 0.0],
                [1.0, 0.0],
                [2.0, 0.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.0, 1.0],
                [0.0, 0.0],
            ],
            vec![
                [2.0, 0.0],
                [1.0, 0.0],
                [1.0, 1.0],
                [0.0, 1.0],
                [0.0, 0.0],
                [1.0, 0.0],
                [2.0, 0.0],
            ],
        ];
        for coordinates in cases {
            let ring = LineString::new(
                coordinates
                    .into_iter()
                    .map(|[x, y]| Coord { x, y })
                    .collect::<Vec<_>>(),
            );
            let cleaned = clean_union_ring(&ring).expect("closed cleaned ring");
            assert_eq!(cleaned.0, expected);
            assert!((union_ring_area(&cleaned) - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn union_cleanup_removes_zero_area_holes_and_backtracking_spikes() {
        let mut geometry = MultiPolygon(vec![Polygon::new(
            LineString::new(vec![
                Coord { x: 0.0, y: 0.0 },
                Coord { x: 4.0, y: 0.0 },
                Coord { x: 4.0, y: 4.0 },
                Coord { x: 0.0, y: 4.0 },
                Coord { x: 0.0, y: 0.0 },
            ]),
            vec![
                LineString::new(vec![
                    Coord { x: 1.0, y: 1.0 },
                    Coord { x: 1.5, y: 1.0 },
                    Coord { x: 1.0, y: 1.0 },
                ]),
                LineString::new(vec![
                    Coord { x: 2.0, y: 2.0 },
                    Coord { x: 2.1, y: 2.0 },
                    Coord { x: 2.2, y: 2.0 },
                    Coord { x: 2.2, y: 2.2 },
                    Coord { x: 2.0, y: 2.2 },
                    Coord { x: 2.0, y: 2.0 },
                ]),
            ],
        )]);
        assert!(clean_union_ring(geometry.0[0].exterior()).is_some());
        clean_union_geometry(&mut geometry).unwrap();
        assert_eq!(geometry.0[0].interiors().len(), 1);
        assert!(geometry.0[0]
            .interiors()
            .iter()
            .all(|ring| union_ring_area(ring) > 0.0));
    }

    #[test]
    fn projected_topology_sweep_chooses_sparse_axis_for_vertical_component_stacks() {
        let geometry = MultiPolygon(
            (0..4_096)
                .map(|index| {
                    let south = -80.0 + index as f64 * 0.03;
                    Polygon::new(
                        LineString::new(vec![
                            Coord { x: 0.0, y: south },
                            Coord { x: 1.0, y: south },
                            Coord {
                                x: 1.0,
                                y: south + 0.01,
                            },
                            Coord {
                                x: 0.0,
                                y: south + 0.01,
                            },
                            Coord { x: 0.0, y: south },
                        ]),
                        Vec::new(),
                    )
                })
                .collect(),
        );
        let bounds = projected_component_bounds(&geometry.0).unwrap();
        let (axis, _) = preferred_projected_sweep_axis(&bounds).unwrap();

        assert_eq!(axis, ProjectedSweepAxis::Latitude);
        assert_eq!(projected_sweep_candidate_count(&bounds, axis), Some(0));
    }
}
