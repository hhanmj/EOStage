use insar_core::polygonal_topology::{
    MAX_AUTHORITATIVE_TOTAL_COORDS, MAX_POLYGONAL_COMPONENTS, MAX_POLYGONAL_COORDS_PER_RING,
};
use insar_core::{
    validated_already_canonical_polygonal_geojson, validated_authoritative_polygonal_geojson,
    validated_polygonal_geojson,
};
use serde_json::{json, Map, Value};

fn dense_polygon(position_count: usize) -> Map<String, Value> {
    assert!(position_count >= 4);
    let bottom_vertices = position_count - 3;
    let mut ring = (0..bottom_vertices)
        .map(|index| {
            let fraction = index as f64 / (bottom_vertices - 1) as f64;
            json!([113.0 + 7.0 * fraction, 36.0])
        })
        .collect::<Vec<_>>();
    ring.extend([
        json!([120.0, 43.0]),
        json!([113.0, 43.0]),
        json!([113.0, 36.0]),
    ]);
    json!({"type": "Polygon", "coordinates": [ring]})
        .as_object()
        .unwrap()
        .clone()
}

#[test]
fn authoritative_administrative_ring_is_not_rejected_by_the_asf_projection_bound() {
    // The national DataV authority reaches 4,995 positions in one ring. The
    // complete authority must remain bindable even though the independently
    // bounded ASF projection parser deliberately refuses it.
    let national_scale = dense_polygon(4_995);
    assert!(validated_authoritative_polygonal_geojson(&national_scale).is_some());
    assert!(validated_polygonal_geojson(&national_scale).is_none());

    assert!(validated_polygonal_geojson(&dense_polygon(1_549)).is_some());
    assert!(validated_polygonal_geojson(&dense_polygon(MAX_POLYGONAL_COORDS_PER_RING)).is_some());
    assert!(
        validated_polygonal_geojson(&dense_polygon(MAX_POLYGONAL_COORDS_PER_RING + 1)).is_none()
    );
}

fn disjoint_components(component_count: usize) -> Map<String, Value> {
    let components = (0..component_count)
        .map(|index| {
            let west = 100.0 + index as f64 * 0.01;
            vec![vec![
                json!([west, 20.0]),
                json!([west + 0.004, 20.0]),
                json!([west + 0.004, 20.004]),
                json!([west, 20.004]),
                json!([west, 20.0]),
            ]]
        })
        .collect::<Vec<_>>();
    json!({"type": "MultiPolygon", "coordinates": components})
        .as_object()
        .unwrap()
        .clone()
}

#[test]
fn authoritative_national_components_are_not_rejected_by_the_asf_projection_bound() {
    // The national DataV authority contains 277 provider components before
    // union. Authority admission is byte/topology bounded, not coupled to the
    // smaller remote-request projection budget.
    let national_scale = disjoint_components(277);
    assert!(validated_authoritative_polygonal_geojson(&national_scale).is_some());
    assert!(validated_polygonal_geojson(&national_scale).is_none());

    assert!(validated_polygonal_geojson(&disjoint_components(MAX_POLYGONAL_COMPONENTS)).is_some());
    assert!(
        validated_polygonal_geojson(&disjoint_components(MAX_POLYGONAL_COMPONENTS + 1)).is_none()
    );
}

#[test]
fn catalogue_query_validation_scales_linearly_on_twenty_thousand_vertex_aoi_and_rejects_degenerate_rings(
) {
    let dense_aoi = dense_polygon(20_000);
    let query: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
        "logical_dataset": "optical.sentinel-2.l1c",
        "provider_id": "copernicus.dataspace.odata",
        "native_collection_id": "SENTINEL-2",
        "aoi_geojson": dense_aoi,
        "cursor": null,
        "result_limit": 100,
        "filters": {"product_type": "S2MSI1C"}
    }))
    .unwrap();
    let started = std::time::Instant::now();
    for _ in 0..40 {
        query
            .validate()
            .expect("20,000-vertex administrative AOI must validate");
    }
    assert!(
        started.elapsed().as_millis() < 500,
        "40 validations of 20,000-vertex AOI took {:?}",
        started.elapsed()
    );

    let degenerate: insar_core::CatalogSearchQuery = serde_json::from_value(json!({
        "logical_dataset": "optical.sentinel-2.l1c",
        "provider_id": "copernicus.dataspace.odata",
        "native_collection_id": "SENTINEL-2",
        "aoi_geojson": {
            "type": "Polygon",
            "coordinates": [[[117.0, 31.0], [118.0, 32.0], [117.0, 31.0], [117.0, 31.0]]]
        },
        "cursor": null,
        "result_limit": 10,
        "filters": {}
    }))
    .unwrap();
    assert!(degenerate
        .validate()
        .unwrap_err()
        .contains("three distinct positions"));
}

fn densified_asymmetric_bowtie(minimum_vertices: usize) -> Map<String, Value> {
    // Asymmetric bow-tie with bbox [110.0, 30.0, 120.0, 40.0] and strictly
    // positive net area (large right lobe vs small left lobe).
    let corners = [
        [110.0, 30.0],
        [120.0, 40.0],
        [120.0, 30.0],
        [110.0, 35.0],
        [110.0, 30.0],
    ];
    let subdivisions = minimum_vertices.div_ceil(corners.len() - 1).max(1);
    let mut ring = Vec::with_capacity((corners.len() - 1) * subdivisions + 1);
    for pair in corners.windows(2) {
        for step in 0..subdivisions {
            let t = step as f64 / subdivisions as f64;
            ring.push(json!([
                pair[0][0] + (pair[1][0] - pair[0][0]) * t,
                pair[0][1] + (pair[1][1] - pair[0][1]) * t
            ]));
        }
    }
    ring.push(json!(corners[0]));
    json!({"type": "Polygon", "coordinates": [ring]})
        .as_object()
        .unwrap()
        .clone()
}

fn densified_circle(segments: usize) -> Map<String, Value> {
    let mut ring = Vec::with_capacity(segments + 1);
    for index in 0..segments {
        let angle = std::f64::consts::TAU * index as f64 / segments as f64;
        ring.push(json!([114.3 + 0.5 * angle.cos(), 30.5 + 0.5 * angle.sin()]));
    }
    ring.push(ring[0].clone());
    json!({"type": "Polygon", "coordinates": [ring]})
        .as_object()
        .unwrap()
        .clone()
}

fn subdivided_coords(points: &[[f64; 2]], minimum_edges: usize) -> Vec<Value> {
    let edge_count = points.len() - 1;
    let subdivisions = minimum_edges.div_ceil(edge_count).max(1);
    let mut ring = Vec::with_capacity(edge_count * subdivisions + 1);
    for pair in points.windows(2) {
        for step in 0..subdivisions {
            let t = step as f64 / subdivisions as f64;
            ring.push(json!([
                pair[0][0] + (pair[1][0] - pair[0][0]) * t,
                pair[0][1] + (pair[1][1] - pair[0][1]) * t
            ]));
        }
    }
    ring.push(json!(points[0]));
    ring
}

#[test]
fn already_canonical_rejects_densified_asymmetric_bowtie_with_matching_bbox() {
    let bowtie = densified_asymmetric_bowtie(MAX_POLYGONAL_COORDS_PER_RING + 100);
    let coords = bowtie["coordinates"][0].as_array().unwrap();
    assert!(coords.len() > MAX_POLYGONAL_COORDS_PER_RING);

    // Sanity-check that the adversarial ring really has the target bbox and
    // nonzero net area before testing rejection.
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    let mut signed_area = 0.0;
    for pair in coords.windows(2) {
        let ax = pair[0][0].as_f64().unwrap();
        let ay = pair[0][1].as_f64().unwrap();
        let bx = pair[1][0].as_f64().unwrap();
        let by = pair[1][1].as_f64().unwrap();
        min_x = min_x.min(ax);
        min_y = min_y.min(ay);
        max_x = max_x.max(ax);
        max_y = max_y.max(ay);
        signed_area += (ax - 110.0) * (by - 30.0) - (bx - 110.0) * (ay - 30.0);
    }
    assert_eq!([min_x, min_y, max_x, max_y], [110.0, 30.0, 120.0, 40.0]);
    assert!(signed_area.abs() > 1.0);

    assert!(validated_already_canonical_polygonal_geojson(&bowtie).is_none());
}

#[test]
fn already_canonical_validates_ten_thousand_vertex_ring_fast() {
    let circle = densified_circle(10_000);
    let started = std::time::Instant::now();
    let validated = validated_already_canonical_polygonal_geojson(&circle)
        .expect("valid 10,000-vertex ring must pass");
    let elapsed = started.elapsed();
    println!("10,000-vertex already-canonical validation: {elapsed:?}");
    assert!(validated.bbox[0] < validated.bbox[2]);
    assert!(validated.bbox[1] < validated.bbox[3]);
    assert!(
        elapsed < std::time::Duration::from_millis(2_000),
        "10,000-vertex validation took {elapsed:?} (limit 2,000ms)"
    );
}

#[test]
fn already_canonical_validates_oversized_inter_ring_and_multipolygon_topology() {
    let min_edges = MAX_POLYGONAL_COORDS_PER_RING + 1;
    let outer = subdivided_coords(
        &[
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 20.0],
            [0.0, 20.0],
            [0.0, 0.0],
        ],
        min_edges,
    );

    // Hole outside exterior (> 2,048 vertices).
    let outside_hole = json!({
        "type": "Polygon",
        "coordinates": [
            outer,
            subdivided_coords(
                &[[30.0, 30.0], [32.0, 30.0], [32.0, 32.0], [30.0, 32.0], [30.0, 30.0]],
                min_edges,
            )
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(outside_hole.as_object().unwrap()).is_none()
    );

    // Hole nested inside another hole (> 2,048 vertices).
    let nested_hole = json!({
        "type": "Polygon",
        "coordinates": [
            outer,
            subdivided_coords(
                &[[2.0, 2.0], [18.0, 2.0], [18.0, 18.0], [2.0, 18.0], [2.0, 2.0]],
                min_edges,
            ),
            subdivided_coords(
                &[[5.0, 5.0], [15.0, 5.0], [15.0, 15.0], [5.0, 15.0], [5.0, 5.0]],
                min_edges,
            )
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(nested_hole.as_object().unwrap()).is_none()
    );

    // Hole touching exterior at a single vertex from inside (> 2,048 vertices).
    let touching_hole_inside = json!({
        "type": "Polygon",
        "coordinates": [
            outer,
            subdivided_coords(
                &[[0.0, 10.0], [4.0, 8.0], [4.0, 12.0], [0.0, 10.0]],
                min_edges,
            )
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        touching_hole_inside.as_object().unwrap()
    )
    .is_some());

    // Hole touching exterior at a single vertex while poking outside (> 2,048 vertices).
    let touching_hole_outside = json!({
        "type": "Polygon",
        "coordinates": [
            outer,
            subdivided_coords(
                &[[0.0, 10.0], [-4.0, 8.0], [-4.0, 12.0], [0.0, 10.0]],
                min_edges,
            )
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        touching_hole_outside.as_object().unwrap()
    )
    .is_none());

    // Inside-out hole wrapping the exterior (> 2,048 vertices).
    let inside_out = json!({
        "type": "Polygon",
        "coordinates": [
            [[5.0, 5.0], [10.0, 5.0], [10.0, 10.0], [5.0, 10.0], [5.0, 5.0]],
            outer,
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(inside_out.as_object().unwrap()).is_none()
    );

    // Valid island polygon inside a lake hole (> 2,048 vertices).
    let island_in_lake = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [
                outer,
                subdivided_coords(
                    &[[2.0, 2.0], [18.0, 2.0], [18.0, 18.0], [2.0, 18.0], [2.0, 2.0]],
                    min_edges,
                )
            ],
            [
                subdivided_coords(
                    &[[6.0, 6.0], [14.0, 6.0], [14.0, 14.0], [6.0, 14.0], [6.0, 6.0]],
                    min_edges,
                )
            ]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(island_in_lake.as_object().unwrap())
            .is_some()
    );

    // Invalid polygon strictly inside another polygon's exterior (> 2,048 vertices).
    let nested_polygons = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [outer],
            [
                subdivided_coords(
                    &[[6.0, 6.0], [14.0, 6.0], [14.0, 14.0], [6.0, 14.0], [6.0, 6.0]],
                    min_edges,
                )
            ]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(nested_polygons.as_object().unwrap())
            .is_none()
    );

    // Invalid MultiPolygon sharing a collinear boundary edge (> 2,048 vertices).
    let shared_edge = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [outer],
            [
                subdivided_coords(
                    &[[20.0, 0.0], [30.0, 0.0], [30.0, 20.0], [20.0, 20.0], [20.0, 0.0]],
                    min_edges,
                )
            ]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(shared_edge.as_object().unwrap()).is_none()
    );

    // Valid MultiPolygon touching at a single isolated vertex.
    let corner_touch = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]]],
            [[[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0], [10.0, 10.0]]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(corner_touch.as_object().unwrap()).is_some()
    );

    // Valid C-shape opening left with a sibling square inside its mouth.
    let c_shape_siblings = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 8.0], [8.0, 8.0], [8.0, 2.0], [0.0, 2.0], [0.0, 0.0]]],
            [[[0.0, 4.0], [2.0, 4.0], [2.0, 6.0], [0.0, 6.0], [0.0, 4.0]]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(c_shape_siblings.as_object().unwrap())
            .is_some()
    );

    // Valid island touching its enclosing lake hole at a single vertex.
    let island_touching_lake = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [
                [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
                [[2.0, 2.0], [18.0, 2.0], [18.0, 18.0], [2.0, 18.0], [2.0, 2.0]]
            ],
            [
                [[2.0, 10.0], [6.0, 8.0], [6.0, 12.0], [2.0, 10.0]]
            ]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        island_touching_lake.as_object().unwrap()
    )
    .is_some());
}

#[test]
fn already_canonical_validates_local_sectors_for_vertex_crossings_and_t_junctions() {
    // (a) Overlapping rectangles [0,6]x[2,4] and [2,4]x[0,6] with explicit
    // vertices inserted at all four crossings (2,2), (4,2), (4,4), (2,4).
    let cross_split = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[
                [0.0, 2.0], [2.0, 2.0], [4.0, 2.0], [6.0, 2.0],
                [6.0, 4.0], [4.0, 4.0], [2.0, 4.0], [0.0, 4.0],
                [0.0, 2.0]
            ]],
            [[
                [2.0, 0.0], [4.0, 0.0], [4.0, 2.0], [4.0, 4.0],
                [4.0, 6.0], [2.0, 6.0], [2.0, 4.0], [2.0, 2.0],
                [2.0, 0.0]
            ]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(cross_split.as_object().unwrap()).is_none(),
        "overlapping rectangles split at all 4 crossing vertices must be rejected"
    );

    // (a-variant) True vertex-vertex crossing without collinear rays (diamond
    // overlapping square with explicit corner vertices).
    let vertex_crossing = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[0.0, 2.0], [2.0, 2.0], [4.0, 2.0], [6.0, 2.0], [6.0, 4.0], [0.0, 4.0], [0.0, 2.0]]],
            [[[2.0, 2.0], [3.0, 0.0], [4.0, 2.0], [3.0, 3.0], [2.0, 2.0]]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(vertex_crossing.as_object().unwrap())
            .is_none(),
        "polygon poking through another polygon's explicit vertices must be rejected"
    );

    // (b) Legitimate single-vertex corner touch between two disjoint polygons.
    let corner_touch = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]]],
            [[[10.0, 10.0], [20.0, 10.0], [20.0, 20.0], [10.0, 20.0], [10.0, 10.0]]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(corner_touch.as_object().unwrap()).is_some()
    );

    // (c) T-junction: vertex touches interior of another polygon's edge from
    // outside (valid) vs poking inside (rejected).
    let t_junction_outside = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]]],
            [[[5.0, 0.0], [3.0, -3.0], [7.0, -3.0], [5.0, 0.0]]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(t_junction_outside.as_object().unwrap())
            .is_some()
    );

    let t_junction_inside = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]]],
            [[[5.0, 0.0], [7.0, 3.0], [3.0, 3.0], [5.0, 0.0]]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(t_junction_inside.as_object().unwrap())
            .is_none()
    );

    // (d) Hole touching exterior at a single vertex from inside (valid) vs
    // poking outside (rejected). Also verify valid/invalid hole-hole vertex
    // touches and island poking out of a lake hole into the surrounding polygon.
    let hole_inside_touch = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]],
            [[0.0, 5.0], [4.0, 7.0], [4.0, 3.0], [0.0, 5.0]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(hole_inside_touch.as_object().unwrap())
            .is_some()
    );

    let hole_outside_poke = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]],
            [[0.0, 5.0], [-4.0, 3.0], [-4.0, 7.0], [0.0, 5.0]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(hole_outside_poke.as_object().unwrap())
            .is_none()
    );

    let hole_straddling_exterior = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]],
            [[0.0, 5.0], [-3.0, 7.0], [4.0, 7.0], [0.0, 5.0]]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        hole_straddling_exterior.as_object().unwrap()
    )
    .is_none());

    let two_holes_disjoint_touch = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
            [[10.0, 10.0], [6.0, 8.0], [6.0, 12.0], [10.0, 10.0]],
            [[10.0, 10.0], [14.0, 12.0], [14.0, 8.0], [10.0, 10.0]]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        two_holes_disjoint_touch.as_object().unwrap()
    )
    .is_some());

    let two_holes_overlapping_at_vertex = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
            [[10.0, 10.0], [14.0, 14.0], [6.0, 14.0], [10.0, 10.0]],
            [[10.0, 10.0], [12.0, 16.0], [8.0, 16.0], [10.0, 10.0]]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        two_holes_overlapping_at_vertex.as_object().unwrap()
    )
    .is_none());

    let island_poking_into_parent = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [
                [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
                [[5.0, 5.0], [15.0, 5.0], [15.0, 15.0], [5.0, 15.0], [5.0, 5.0]]
            ],
            [
                [[5.0, 10.0], [2.0, 8.0], [2.0, 12.0], [5.0, 10.0]]
            ]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        island_poking_into_parent.as_object().unwrap()
    )
    .is_none());

    // Island touching lake hole at a corner from inside, with exterior NOT at
    // the contact point.
    let island_touching_lake_valid = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [
                [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
                [[5.0, 5.0], [15.0, 5.0], [15.0, 15.0], [5.0, 15.0], [5.0, 5.0]]
            ],
            [
                [[5.0, 10.0], [8.0, 8.0], [8.0, 12.0], [5.0, 10.0]]
            ]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        island_touching_lake_valid.as_object().unwrap()
    )
    .is_some());

    // Triangle whose interior touches another polygon from inside at its
    // leftmost vertex (must be rejected even though leftmost is a touch point).
    let nested_triangle_left_touch = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]]],
            [[[0.0, 5.0], [4.0, 3.0], [4.0, 7.0], [0.0, 5.0]]]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        nested_triangle_left_touch.as_object().unwrap()
    )
    .is_none());
}

#[test]
fn already_canonical_scales_on_two_thousand_stacked_rectangles_with_shared_min_x() {
    let count = 2_000usize;
    let components = (0..count)
        .map(|index| {
            let south = -80.0 + index as f64 * 0.05;
            vec![vec![
                json!([0.0, south]),
                json!([1.0, south]),
                json!([1.0, south + 0.02]),
                json!([0.0, south + 0.02]),
                json!([0.0, south]),
            ]]
        })
        .collect::<Vec<_>>();
    let stacked = json!({"type": "MultiPolygon", "coordinates": components});

    let started = std::time::Instant::now();
    let validated = validated_already_canonical_polygonal_geojson(stacked.as_object().unwrap())
        .expect("2,000 stacked disjoint rectangles sharing min_x = 0.0 must pass");
    let elapsed = started.elapsed();
    println!("2,000 stacked shared-min_x rectangles validation: {elapsed:?}");
    assert_eq!(validated.geometry.0.len(), count);
    assert!(
        elapsed < std::time::Duration::from_millis(2_000),
        "2,000 stacked rectangles took {elapsed:?} (limit 2,000ms)"
    );
}

#[test]
fn already_canonical_rejects_disconnected_interiors_and_allows_acyclic_touches() {
    // 1. Square [0,10]x[0,10] with diamond hole touching exterior at (5,0) and
    //    (5,10) splits the polygon interior into two disconnected halves.
    let diamond_split = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]],
            [[5.0, 0.0], [4.0, 5.0], [5.0, 10.0], [6.0, 5.0], [5.0, 0.0]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(diamond_split.as_object().unwrap()).is_none(),
        "diamond hole touching exterior at two vertices must be rejected"
    );

    // 2a. Chain of two touching holes where both also touch the exterior.
    let hole_chain_to_exterior = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]],
            [[5.0, 0.0], [4.0, 2.5], [5.0, 5.0], [6.0, 2.5], [5.0, 0.0]],
            [[5.0, 5.0], [4.0, 7.5], [5.0, 10.0], [6.0, 7.5], [5.0, 5.0]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(hole_chain_to_exterior.as_object().unwrap())
            .is_none(),
        "chain of two touching holes anchored to exterior at both ends must be rejected"
    );

    // 2b. Three mutually touching holes forming a cycle (enclosing an isolated
    //     interior island inside the same polygon).
    let three_hole_cycle = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
            [[6.0, 6.0], [10.0, 6.0], [8.0, 4.0], [6.0, 6.0]],
            [[10.0, 6.0], [12.0, 10.0], [14.0, 6.0], [10.0, 6.0]],
            [[6.0, 6.0], [8.0, 12.0], [12.0, 10.0], [6.0, 6.0]]
        ]
    });
    assert!(
        validated_already_canonical_polygonal_geojson(three_hole_cycle.as_object().unwrap())
            .is_none(),
        "cycle of three mutually touching holes must be rejected"
    );

    // 3a. Isolated single-vertex touch between hole and exterior (acyclic).
    let single_hole_exterior_touch = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0], [0.0, 0.0]],
            [[5.0, 0.0], [3.0, 4.0], [7.0, 4.0], [5.0, 0.0]]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        single_hole_exterior_touch.as_object().unwrap()
    )
    .is_some());

    // 3b. Two holes touching at one point with no cycle.
    let single_hole_pair_touch = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
            [[10.0, 10.0], [6.0, 8.0], [6.0, 12.0], [10.0, 10.0]],
            [[10.0, 10.0], [14.0, 12.0], [14.0, 8.0], [10.0, 10.0]]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        single_hole_pair_touch.as_object().unwrap()
    )
    .is_some());

    // 3c. Three holes all meeting at ONE shared vertex (bipartite star/tree,
    //     zero cycles, interior remains connected).
    let three_holes_star_touch = json!({
        "type": "Polygon",
        "coordinates": [
            [[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0], [0.0, 0.0]],
            [[10.0, 10.0], [14.0, 9.0], [14.0, 11.0], [10.0, 10.0]],
            [[10.0, 10.0], [9.0, 14.0], [11.0, 14.0], [10.0, 10.0]],
            [[10.0, 10.0], [6.0, 11.0], [6.0, 9.0], [10.0, 10.0]]
        ]
    });
    assert!(validated_already_canonical_polygonal_geojson(
        three_holes_star_touch.as_object().unwrap()
    )
    .is_some());
}

#[test]
fn authoritative_rejects_over_ceiling_and_star_intersection_dos_fast() {
    // 1. Over-ceiling single ring (> MAX_AUTHORITATIVE_TOTAL_COORDS) fails closed
    //    fast without running sweep-line or Boolean union fallback.
    let huge_ring = dense_polygon(MAX_AUTHORITATIVE_TOTAL_COORDS + 10);
    let started = std::time::Instant::now();
    assert!(validated_already_canonical_polygonal_geojson(&huge_ring).is_none());
    assert!(validated_authoritative_polygonal_geojson(&huge_ring).is_none());
    assert!(
        started.elapsed() < std::time::Duration::from_millis(2_000),
        "over-ceiling rejection took {:?}",
        started.elapsed()
    );

    // 2. Star-of-triangles sharing (0, 0) stays within polygon/ring/coord
    //    ceilings (1,200 triangles) yet produces C(2,400, 2) = 2.88M sweep
    //    intersections (> 500,000 budget). Must fail closed cleanly and fast
    //    with no Boolean-union fallback hang.
    let triangle_count = 1_200usize;
    let mut components = Vec::with_capacity(triangle_count);
    for idx in 0..triangle_count {
        let theta1 = std::f64::consts::TAU * (idx as f64) / (triangle_count as f64);
        let theta2 = std::f64::consts::TAU * (idx as f64 + 0.4) / (triangle_count as f64);
        components.push(vec![vec![
            json!([0.0, 0.0]),
            json!([10.0 * theta1.cos(), 10.0 * theta1.sin()]),
            json!([10.0 * theta2.cos(), 10.0 * theta2.sin()]),
            json!([0.0, 0.0]),
        ]]);
    }
    let star = json!({"type": "MultiPolygon", "coordinates": components});
    let star_obj = star.as_object().unwrap();
    let started = std::time::Instant::now();
    assert!(validated_already_canonical_polygonal_geojson(star_obj).is_none());
    assert!(validated_authoritative_polygonal_geojson(star_obj).is_none());
    assert!(
        started.elapsed() < std::time::Duration::from_millis(5_000),
        "star-of-triangles DoS rejection took {:?}",
        started.elapsed()
    );
}

#[test]
fn authoritative_normalizes_3d_and_foreign_fields_to_strict_2d_preserving_exact_bits() {
    let lon_bits_sample = 113.123_456_789_012_34_f64;
    let lat_bits_sample = 36.987_654_321_098_76_f64;
    let count = MAX_POLYGONAL_COORDS_PER_RING + 150;
    let bottom_vertices = count - 3;
    let mut ring_3d = (0..bottom_vertices)
        .map(|index| {
            let fraction = index as f64 / (bottom_vertices - 1) as f64;
            let lon = if index == 1 {
                lon_bits_sample
            } else {
                113.0 + 7.0 * fraction
            };
            let lat = if index == 1 { lat_bits_sample } else { 36.0 };
            json!([lon, lat, 1234.5])
        })
        .collect::<Vec<_>>();
    ring_3d.extend([
        json!([120.0, 43.0, 999.0]),
        json!([113.0, 43.0, 888.0]),
        ring_3d[0].clone(),
    ]);
    let noisy_large = json!({
        "type": "Polygon",
        "coordinates": [ring_3d],
        "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:OGC:1.3:CRS84"}},
        "bbox": [0.0, 0.0, 1.0, 1.0],
        "extra_meta": "must_be_stripped"
    });
    let validated_large = validated_authoritative_polygonal_geojson(
        noisy_large.as_object().unwrap(),
    )
    .expect("clean >2048-vertex polygon with 3D/foreign fields must normalize to strict 2D");
    assert_eq!(validated_large.geojson.len(), 2);
    assert_eq!(
        validated_large.geojson.get("type").and_then(Value::as_str),
        Some("Polygon")
    );
    let out_ring = validated_large
        .geojson
        .get("coordinates")
        .and_then(Value::as_array)
        .and_then(|rings| rings.first())
        .and_then(Value::as_array)
        .unwrap();
    assert_eq!(out_ring.len(), count);
    assert!(out_ring
        .iter()
        .all(|pos| pos.as_array().is_some_and(|coords| coords.len() == 2)));
    assert_eq!(
        out_ring[1][0].as_f64().unwrap().to_bits(),
        lon_bits_sample.to_bits()
    );
    assert_eq!(
        out_ring[1][1].as_f64().unwrap().to_bits(),
        lat_bits_sample.to_bits()
    );
    assert_eq!(validated_large.bbox, [113.0, 36.0, 120.0, 43.0]);

    // Also verify the <= 2,048 fast path strips 3D altitude and foreign members.
    let noisy_small = json!({
        "type": "Polygon",
        "coordinates": [[[113.0, 36.0, 50.0], [114.0, 36.0, 60.0], [114.0, 37.0, 70.0], [113.0, 36.0, 50.0]]],
        "crs": {"type": "name", "properties": {"name": "EPSG:4326"}},
        "bbox": [0.0, 0.0, 1.0, 1.0]
    });
    let validated_small = validated_authoritative_polygonal_geojson(
        noisy_small.as_object().unwrap(),
    )
    .expect("clean <=2048-vertex polygon with 3D/foreign fields must normalize to strict 2D");
    assert_eq!(validated_small.geojson.len(), 2);
    let small_ring = validated_small.geojson["coordinates"][0]
        .as_array()
        .unwrap();
    assert!(small_ring
        .iter()
        .all(|pos| pos.as_array().is_some_and(|coords| coords.len() == 2)));
}

#[test]
fn authoritative_normalizes_negative_zero_across_meridian_and_equator() {
    // Two disjoint polygons meeting at the origin mixing -0.0 and +0.0, with
    // one polygon's exterior exceeding 2,048 vertices to force the sweep-line
    // validator path.
    let min_edges = MAX_POLYGONAL_COORDS_PER_RING + 1;
    let neg_zero_quad = subdivided_coords(
        &[
            [-0.0, -0.0],
            [10.0, -0.0],
            [10.0, 10.0],
            [-0.0, 10.0],
            [-0.0, -0.0],
        ],
        min_edges,
    );
    let poly_with_mixed_zero = json!({
        "type": "MultiPolygon",
        "coordinates": [
            [neg_zero_quad],
            [[[0.0, 0.0], [-5.0, 0.0], [-5.0, -5.0], [0.0, -5.0], [0.0, 0.0]]]
        ]
    });
    let validated =
        validated_already_canonical_polygonal_geojson(poly_with_mixed_zero.as_object().unwrap())
            .expect("valid polygons touching at mixed -0.0 / +0.0 origin must pass");
    for coord in validated
        .geometry
        .0
        .iter()
        .flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors().iter()))
        .flat_map(|ring| ring.0.iter())
    {
        if coord.x == 0.0 {
            assert!(coord.x.is_sign_positive(), "expected +0.0, got -0.0 for x");
        }
        if coord.y == 0.0 {
            assert!(coord.y.is_sign_positive(), "expected +0.0, got -0.0 for y");
        }
    }
    let out_x = validated.geojson["coordinates"][0][0][0][0]
        .as_f64()
        .unwrap();
    let out_y = validated.geojson["coordinates"][0][0][0][1]
        .as_f64()
        .unwrap();
    assert!(out_x.is_sign_positive() && out_y.is_sign_positive());
}
