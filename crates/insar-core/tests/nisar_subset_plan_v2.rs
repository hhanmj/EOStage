use geo::{Coord, LineString, MultiPolygon, Polygon};
use insar_core::{
    canonicalize_nisar_subset_geojson_v2, canonicalize_nisar_subset_multipolygon_v2,
    derive_nisar_subset_dependency_closure_v2, derive_nisar_subset_geometry_authority_v2,
    NisarSubsetByteEstimateV2, NisarSubsetChecksumAlgorithm, NisarSubsetChecksumV1,
    NisarSubsetDependencyEvidenceAuthorityV2, NisarSubsetDependencyKindV2,
    NisarSubsetDependencyRelationV2, NisarSubsetFrequency, NisarSubsetFrequencyCapabilityV2,
    NisarSubsetGeometryInvalidReasonV2, NisarSubsetGeometryRoleV2, NisarSubsetPlanDraftV2,
    NisarSubsetPlanMetadataEvidenceV2, NisarSubsetPlanV2, NisarSubsetPlanV2Error,
    NisarSubsetPreparedIntentBuildInputV2, NisarSubsetPreparedIntentV2, NisarSubsetQualityStatusV2,
    NisarSubsetSourceAssetIdentityV2, NisarSubsetSourceCapabilityV2,
    NisarSubsetSourceDependencyEdgeV2, NisarSubsetSourceDependencyGraphV2,
    NisarSubsetSourceDependencyNodeKindV2, NisarSubsetSourceDependencyNodeV2,
    NisarSubsetSourceProductIdentityV2, NISAR_SUBSET_PLAN_V2_PRODUCT_SEMANTICS,
    NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_CONTRACT,
    NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_SCHEMA_VERSION,
};
use serde_json::{json, Map, Value};

fn geometry(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

fn rectangle(west: f64, south: f64, east: f64, north: f64) -> Map<String, Value> {
    geometry(json!({
        "type": "Polygon",
        "coordinates": [[[west, south], [east, south], [east, north], [west, north], [west, south]]]
    }))
}

fn product_identity() -> NisarSubsetSourceProductIdentityV2 {
    NisarSubsetSourceProductIdentityV2 {
        provider_id: "asf.nasa.earthdata".to_owned(),
        collection_id: "C2853145197-ASF".to_owned(),
        collection_profile_id: "asf.nisar.l.rslc.provisional.v1".to_owned(),
        provider_product_id: "G9900000001-ASF".to_owned(),
        provider_product_key: "PROVIDER::asf::ITEM::G9900000001-ASF".to_owned(),
        product_specification_version: "1.5.0".to_owned(),
        crid: "P05023".to_owned(),
        quality_status: NisarSubsetQualityStatusV2::Provisional,
    }
}

fn asset_identity() -> NisarSubsetSourceAssetIdentityV2 {
    NisarSubsetSourceAssetIdentityV2 {
        asset_key: "science-rslc-hdf5".to_owned(),
        stable_asset_key: "PROVIDER::asf::ITEM::G9900000001-ASF::ASSET::science-rslc-hdf5"
            .to_owned(),
        file_name: "NISAR_SOURCE.h5".to_owned(),
        checksum: Some(NisarSubsetChecksumV1 {
            algorithm: NisarSubsetChecksumAlgorithm::Sha256,
            value: "a".repeat(64),
        }),
    }
}

fn source_capability() -> NisarSubsetSourceCapabilityV2 {
    NisarSubsetSourceCapabilityV2 {
        evidence_sha256: "b".repeat(64),
        frequencies: vec![
            NisarSubsetFrequencyCapabilityV2 {
                frequency: NisarSubsetFrequency::B,
                available_polarizations: vec!["VV".to_owned()],
            },
            NisarSubsetFrequencyCapabilityV2 {
                frequency: NisarSubsetFrequency::A,
                available_polarizations: vec!["HV".to_owned(), "HH".to_owned()],
            },
        ],
    }
}

fn source_node(
    kind: NisarSubsetSourceDependencyNodeKindV2,
    source_path: impl Into<String>,
) -> NisarSubsetSourceDependencyNodeV2 {
    NisarSubsetSourceDependencyNodeV2 {
        source_path: source_path.into(),
        kind,
        attribute_name: (kind == NisarSubsetSourceDependencyNodeKindV2::Attribute)
            .then(|| "Conventions".to_owned()),
    }
}

fn source_edge(
    dependent_path: impl Into<String>,
    dependency_path: impl Into<String>,
    relation: NisarSubsetDependencyRelationV2,
) -> NisarSubsetSourceDependencyEdgeV2 {
    NisarSubsetSourceDependencyEdgeV2 {
        dependent_path: dependent_path.into(),
        dependency_path: dependency_path.into(),
        relation,
    }
}

fn dependency_graph() -> NisarSubsetSourceDependencyGraphV2 {
    use NisarSubsetDependencyRelationV2 as Relation;
    use NisarSubsetSourceDependencyNodeKindV2 as Kind;

    let identification = "/science/LSAR/identification/granuleId";
    let provenance = "/science/LSAR/identification/productVersion";
    let attribute = "/";
    let other = "/science/LSAR/RSLC/metadata/orbit";
    let mut nodes = vec![
        source_node(Kind::IdentificationMetadata, identification),
        source_node(Kind::ProvenanceMetadata, provenance),
        source_node(Kind::Attribute, attribute),
        source_node(Kind::OtherScientificDependency, other),
    ];
    let mut edges = Vec::new();
    for (frequency, polarizations) in [("A", &["HH", "HV"][..]), ("B", &["VV"][..])] {
        let coordinate =
            format!("/science/LSAR/RSLC/metadata/geolocationGrid/frequency{frequency}/coordinateX");
        let dimension = format!("/science/LSAR/RSLC/swaths/frequency{frequency}/zeroDopplerTime");
        let mask = format!("/science/LSAR/RSLC/swaths/frequency{frequency}/inputDataExceptionMask");
        nodes.extend([
            source_node(Kind::CoordinateDataset, &coordinate),
            source_node(Kind::DimensionScale, &dimension),
            source_node(Kind::ValidityMask, &mask),
        ]);
        for polarization in polarizations {
            let science = format!("/science/LSAR/RSLC/swaths/frequency{frequency}/{polarization}");
            nodes.push(source_node(Kind::ScienceDataset, &science));
            edges.extend([
                source_edge(&science, &coordinate, Relation::Coordinate),
                source_edge(&science, &dimension, Relation::DimensionScale),
                source_edge(&science, &mask, Relation::ValidityMask),
                source_edge(&science, identification, Relation::RequiredMetadata),
                source_edge(&science, provenance, Relation::Provenance),
                source_edge(&science, attribute, Relation::RequiredAttribute),
                source_edge(&science, other, Relation::OtherScientificDependency),
            ]);
        }
    }
    nodes.reverse();
    edges.reverse();
    NisarSubsetSourceDependencyGraphV2 {
        graph_contract: NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_CONTRACT.to_owned(),
        schema_version: NISAR_SUBSET_SOURCE_DEPENDENCY_GRAPH_V2_SCHEMA_VERSION,
        evidence_authority: NisarSubsetDependencyEvidenceAuthorityV2::ReviewedSourceEvidenceV1,
        evidence_sha256: "c".repeat(64),
        nodes,
        edges,
    }
}

fn draft(
    source_footprint: Map<String, Value>,
    requested_geometry: Map<String, Value>,
) -> NisarSubsetPlanDraftV2 {
    NisarSubsetPlanDraftV2 {
        source_product_identity: product_identity(),
        source_asset_identity: asset_identity(),
        source_capability: source_capability(),
        source_footprint,
        requested_geometry,
        selected_frequency: NisarSubsetFrequency::A,
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["HV".to_owned(), "HH".to_owned(), "HH".to_owned()],
        source_dependency_graph: dependency_graph(),
        source_estimate: Some(NisarSubsetByteEstimateV2 {
            bytes: 14_252_244_992,
            evidence_sha256: "d".repeat(64),
        }),
        transfer_estimate: None,
        derived_estimate: None,
        warnings: vec!["PROVISIONAL source product".to_owned()],
    }
}

fn plan() -> NisarSubsetPlanV2 {
    NisarSubsetPlanV2::build(draft(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.123456789012345, 2.0, 8.0, 8.0),
    ))
    .unwrap()
}

fn prepared_intent(
    source_footprint: Map<String, Value>,
    requested_geometry: Map<String, Value>,
) -> NisarSubsetPreparedIntentV2 {
    NisarSubsetPreparedIntentV2::build(NisarSubsetPreparedIntentBuildInputV2 {
        source_product_identity: product_identity(),
        source_asset_identity: asset_identity(),
        source_capability: source_capability(),
        source_footprint,
        requested_geometry,
        selected_frequency: NisarSubsetFrequency::A,
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["HV".to_owned(), "HH".to_owned(), "HH".to_owned()],
    })
    .unwrap()
}

fn validated_product_identity() -> NisarSubsetSourceProductIdentityV2 {
    NisarSubsetSourceProductIdentityV2 {
        provider_id: "asf.nasa.earthdata".to_owned(),
        collection_id: "C3622236985-ASF".to_owned(),
        collection_profile_id: "asf.nisar.l.rslc.validated.v1".to_owned(),
        provider_product_id: "G4417671784-ASF".to_owned(),
        provider_product_key:
            "PROVIDER::asf.nasa.earthdata::COLLECTION::C3622236985-ASF::ITEM::G4417671784-ASF"
                .to_owned(),
        product_specification_version: "1.6.0".to_owned(),
        crid: "P05036".to_owned(),
        quality_status: NisarSubsetQualityStatusV2::Validated,
    }
}

fn validated_prepared_intent(
    source_footprint: Map<String, Value>,
    requested_geometry: Map<String, Value>,
) -> NisarSubsetPreparedIntentV2 {
    NisarSubsetPreparedIntentV2::build(NisarSubsetPreparedIntentBuildInputV2 {
        source_product_identity: validated_product_identity(),
        source_asset_identity: asset_identity(),
        source_capability: source_capability(),
        source_footprint,
        requested_geometry,
        selected_frequency: NisarSubsetFrequency::A,
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["HH".to_owned()],
    })
    .unwrap()
}

fn metadata_evidence(warnings: Vec<String>) -> NisarSubsetPlanMetadataEvidenceV2 {
    NisarSubsetPlanMetadataEvidenceV2 {
        source_estimate: Some(NisarSubsetByteEstimateV2 {
            bytes: 14_252_244_992,
            evidence_sha256: "d".repeat(64),
        }),
        transfer_estimate: None,
        derived_estimate: None,
        warnings,
    }
}

fn sband_product_identity() -> NisarSubsetSourceProductIdentityV2 {
    NisarSubsetSourceProductIdentityV2 {
        provider_id: "isro.nrsc.bhoonidhi".to_owned(),
        collection_id: "NISAR_SSAR_RSLC".to_owned(),
        collection_profile_id: "isro.nrsc.bhoonidhi.nisar.s.ssar.rslc.v1".to_owned(),
        provider_product_id: "NISAR_S1_PR_RSLC_FIXTURE".to_owned(),
        provider_product_key: "PROVIDER::bhoonidhi::ITEM::NISAR_S1_PR_RSLC_FIXTURE".to_owned(),
        product_specification_version: "1.2.1".to_owned(),
        crid: "P00500".to_owned(),
        quality_status: NisarSubsetQualityStatusV2::Provisional,
    }
}

fn sband_source_capability() -> NisarSubsetSourceCapabilityV2 {
    NisarSubsetSourceCapabilityV2 {
        evidence_sha256: "e".repeat(64),
        frequencies: vec![NisarSubsetFrequencyCapabilityV2 {
            frequency: NisarSubsetFrequency::A,
            available_polarizations: vec!["RH".to_owned(), "RV".to_owned()],
        }],
    }
}

fn sband_dependency_graph() -> NisarSubsetSourceDependencyGraphV2 {
    let mut graph = dependency_graph();
    let translate = |value: &str| {
        value
            .replace("/science/LSAR/", "/science/SSAR/")
            .replace("/frequencyA/HH", "/frequencyA/RH")
            .replace("/frequencyA/HV", "/frequencyA/RV")
    };
    for node in &mut graph.nodes {
        node.source_path = translate(&node.source_path);
    }
    for edge in &mut graph.edges {
        edge.dependent_path = translate(&edge.dependent_path);
        edge.dependency_path = translate(&edge.dependency_path);
    }
    graph
}

#[test]
fn sband_plan_binds_dependency_closure_to_ssar_source_identity() {
    let mut sband = draft(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    sband.source_product_identity = sband_product_identity();
    sband.source_capability = sband_source_capability();
    sband.source_dependency_graph = sband_dependency_graph();
    sband.selected_frequency = NisarSubsetFrequency::A;
    sband.selected_polarizations = vec!["RV".to_owned(), "RH".to_owned()];

    let plan = NisarSubsetPlanV2::build(sband).expect("reviewed S-band plan");
    let science = plan
        .required_dependencies
        .items
        .iter()
        .filter(|item| item.kind == NisarSubsetDependencyKindV2::SelectedScienceDataset)
        .map(|item| item.source_path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        science,
        [
            "/science/SSAR/RSLC/swaths/frequencyA/RH",
            "/science/SSAR/RSLC/swaths/frequencyA/RV",
        ]
    );
    assert!(plan.required_dependencies.items.iter().any(|item| {
        item.kind == NisarSubsetDependencyKindV2::ValidityMask
            && item.source_path == "/science/SSAR/RSLC/swaths/frequencyA/inputDataExceptionMask"
    }));
    assert!(plan
        .required_dependencies
        .items
        .iter()
        .all(|item| !item.source_path.starts_with("/science/LSAR/")));

    let mut mismatched = draft(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    mismatched.source_product_identity = sband_product_identity();
    mismatched.source_capability = sband_source_capability();
    mismatched.selected_frequency = NisarSubsetFrequency::A;
    mismatched.selected_polarizations = vec!["RH".to_owned(), "RV".to_owned()];
    assert!(matches!(
        NisarSubsetPlanV2::build(mismatched),
        Err(NisarSubsetPlanV2Error::DependencyClosureInvalid(_))
    ));
}

#[test]
fn normal_polygon_uses_true_effective_intersection_and_preserves_decimals() {
    let plan = plan();
    assert_eq!(plan.requested_geometry, plan.effective_geometry);
    assert_eq!(plan.selected_polarizations, ["HH", "HV"]);
    assert!(plan.canonical_json().unwrap().contains("2.123456789012345"));
    assert_eq!(
        plan.provenance.product_semantics,
        NISAR_SUBSET_PLAN_V2_PRODUCT_SEMANTICS
    );
    assert_eq!(
        plan.provenance.plan_identity_sha256,
        plan.canonical_semantic_plan_digest
    );
}

#[test]
fn polygon_hole_and_multipolygon_topology_are_preserved() {
    let with_hole = geometry(json!({
        "type": "Polygon",
        "coordinates": [
            [[1.0, 1.0], [9.0, 1.0], [9.0, 9.0], [1.0, 9.0], [1.0, 1.0]],
            [[4.0, 4.0], [4.0, 6.0], [6.0, 6.0], [6.0, 4.0], [4.0, 4.0]]
        ]
    }));
    let authority =
        derive_nisar_subset_geometry_authority_v2(&rectangle(0.0, 0.0, 10.0, 10.0), &with_hole)
            .unwrap();
    assert_eq!(authority.effective_geometry.ring_count, 2);
    assert_eq!(
        authority.effective_geometry.canonical_geojson["coordinates"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let multi = geometry(json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[7.0, 7.0], [8.0, 7.0], [8.0, 8.0], [7.0, 8.0], [7.0, 7.0]]],
            [[[2.0, 2.0], [3.0, 2.0], [3.0, 3.0], [2.0, 3.0], [2.0, 2.0]]]
        ]
    }));
    let authority =
        derive_nisar_subset_geometry_authority_v2(&rectangle(0.0, 0.0, 10.0, 10.0), &multi)
            .unwrap();
    assert_eq!(authority.requested_geometry.component_count, 2);
    assert_eq!(authority.effective_geometry.component_count, 2);
    assert_eq!(
        authority.effective_geometry.canonical_geojson["type"],
        "MultiPolygon"
    );
}

#[test]
fn authoritative_administrative_polygon_over_two_thousand_vertices_is_admitted_for_subset() {
    let vertex_count = 2_400usize;
    let mut ring = Vec::with_capacity(vertex_count + 1);
    for index in 0..vertex_count {
        let angle = (index as f64) * std::f64::consts::TAU / (vertex_count as f64);
        let lon = 85.0 + 6.0 * angle.cos();
        let lat = 31.0 + 3.0 * angle.sin();
        ring.push(json!([lon, lat]));
    }
    ring.push(ring[0].clone());
    let large_admin_aoi = geometry(json!({
        "type": "Polygon",
        "coordinates": [ring]
    }));
    let footprint = rectangle(79.5, 29.5, 82.0, 32.0);
    let authority =
        derive_nisar_subset_geometry_authority_v2(&footprint, &large_admin_aoi).unwrap();
    assert_eq!(
        authority.requested_geometry.vertex_count,
        (vertex_count + 1) as u32
    );
    assert!(authority.effective_geometry.vertex_count >= 5);
}

#[test]
fn partial_intersection_and_requested_larger_than_footprint_use_polygon_authority() {
    let requested = rectangle(3.0, -1.0, 7.0, 3.0);
    let authority =
        derive_nisar_subset_geometry_authority_v2(&rectangle(0.0, 0.0, 5.0, 5.0), &requested)
            .unwrap();
    let expected = canonicalize_nisar_subset_geojson_v2(
        &rectangle(3.0, 0.0, 5.0, 3.0),
        NisarSubsetGeometryRoleV2::Effective,
    )
    .unwrap();
    assert_eq!(authority.effective_geometry, expected);

    let footprint = rectangle(1.0, 1.0, 4.0, 4.0);
    let authority =
        derive_nisar_subset_geometry_authority_v2(&footprint, &rectangle(0.0, 0.0, 8.0, 8.0))
            .unwrap();
    let expected =
        canonicalize_nisar_subset_geojson_v2(&footprint, NisarSubsetGeometryRoleV2::Effective)
            .unwrap();
    assert_eq!(authority.effective_geometry, expected);
}

#[test]
fn empty_self_intersecting_degenerate_and_out_of_range_geometry_fail_closed() {
    let source = rectangle(0.0, 0.0, 5.0, 5.0);
    assert_eq!(
        derive_nisar_subset_geometry_authority_v2(&source, &rectangle(6.0, 6.0, 7.0, 7.0)),
        Err(NisarSubsetPlanV2Error::EmptyEffectiveGeometry)
    );
    for invalid in [
        geometry(json!({
            "type": "Polygon",
            "coordinates": [[[1.0, 1.0], [4.0, 4.0], [1.0, 4.0], [4.0, 1.0], [1.0, 1.0]]]
        })),
        geometry(json!({
            "type": "Polygon",
            "coordinates": [[[1.0, 1.0], [2.0, 1.0], [3.0, 1.0], [1.0, 1.0]]]
        })),
    ] {
        assert!(matches!(
            derive_nisar_subset_geometry_authority_v2(&source, &invalid),
            Err(NisarSubsetPlanV2Error::GeometryInvalid {
                geometry: NisarSubsetGeometryRoleV2::Requested,
                reason: NisarSubsetGeometryInvalidReasonV2::InvalidTopology,
            })
        ));
    }
    let invalid_coordinate = rectangle(181.0, 1.0, 182.0, 2.0);
    assert!(matches!(
        derive_nisar_subset_geometry_authority_v2(&source, &invalid_coordinate),
        Err(NisarSubsetPlanV2Error::GeometryInvalid {
            reason: NisarSubsetGeometryInvalidReasonV2::CoordinateOutOfRange,
            ..
        })
    ));
}

#[test]
fn non_finite_coordinate_and_antimeridian_have_closed_typed_errors() {
    for invalid_x in [f64::NAN, f64::INFINITY] {
        let non_finite = MultiPolygon(vec![Polygon::new(
            LineString::new(vec![
                Coord { x: 0.0, y: 0.0 },
                Coord {
                    x: invalid_x,
                    y: 0.0,
                },
                Coord { x: 1.0, y: 1.0 },
                Coord { x: 0.0, y: 0.0 },
            ]),
            Vec::new(),
        )]);
        assert!(matches!(
            canonicalize_nisar_subset_multipolygon_v2(
                &non_finite,
                NisarSubsetGeometryRoleV2::Requested
            ),
            Err(NisarSubsetPlanV2Error::GeometryInvalid {
                reason: NisarSubsetGeometryInvalidReasonV2::InvalidCoordinate,
                ..
            })
        ));
    }

    let crossing = geometry(json!({
        "type": "Polygon",
        "coordinates": [[[179.0, -1.0], [-179.0, -1.0], [-179.0, 1.0], [179.0, 1.0], [179.0, -1.0]]]
    }));
    assert_eq!(
        derive_nisar_subset_geometry_authority_v2(&rectangle(-10.0, -10.0, 10.0, 10.0), &crossing),
        Err(NisarSubsetPlanV2Error::AntimeridianUnsupported {
            geometry: NisarSubsetGeometryRoleV2::Requested,
        })
    );
}

#[test]
fn json_roundtrip_and_semantic_digest_are_stable() {
    let first = plan();
    let encoded = serde_json::to_string(&first).unwrap();
    let roundtrip: NisarSubsetPlanV2 = serde_json::from_str(&encoded).unwrap();
    roundtrip.validate().unwrap();
    assert_eq!(
        first.canonical_json().unwrap(),
        roundtrip.canonical_json().unwrap()
    );
    assert_eq!(
        first.canonical_semantic_plan_digest,
        roundtrip.canonical_semantic_plan_digest
    );
    assert_eq!(
        first.source_footprint_geometry,
        roundtrip.source_footprint_geometry
    );
    assert_eq!(
        first.source_footprint_sha256,
        roundtrip.source_footprint_sha256
    );
}

#[test]
fn key_ring_component_and_dependency_order_do_not_change_identity() {
    let canonical = geometry(json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[2.0, 2.0], [3.0, 2.0], [3.0, 3.0], [2.0, 3.0], [2.0, 2.0]]],
            [[[6.0, 6.0], [7.0, 6.0], [7.0, 7.0], [6.0, 7.0], [6.0, 6.0]]]
        ]
    }));
    let mut reordered = Map::new();
    reordered.insert(
        "coordinates".to_owned(),
        json!([
            [[[7.0, 7.0], [7.0, 6.0], [6.0, 6.0], [6.0, 7.0], [7.0, 7.0]]],
            [[[3.0, 3.0], [3.0, 2.0], [2.0, 2.0], [2.0, 3.0], [3.0, 3.0]]]
        ]),
    );
    reordered.insert("type".to_owned(), json!("MultiPolygon"));
    let first =
        NisarSubsetPlanV2::build(draft(rectangle(0.0, 0.0, 10.0, 10.0), canonical)).unwrap();
    let mut reordered_draft = draft(rectangle(0.0, 0.0, 10.0, 10.0), reordered);
    reordered_draft.source_dependency_graph.nodes.reverse();
    reordered_draft.source_dependency_graph.edges.reverse();
    let second = NisarSubsetPlanV2::build(reordered_draft).unwrap();
    assert_eq!(
        first.canonical_geometry_digest,
        second.canonical_geometry_digest
    );
    assert_eq!(
        first.canonical_semantic_plan_digest,
        second.canonical_semantic_plan_digest
    );
}

#[test]
fn polarization_duplicates_normalize_but_noncanonical_persisted_plan_is_rejected() {
    let plan = plan();
    assert_eq!(plan.selected_polarizations, ["HH", "HV"]);
    let mut duplicate = plan;
    duplicate.selected_polarizations.push("HH".to_owned());
    assert!(matches!(
        duplicate.validate(),
        Err(NisarSubsetPlanV2Error::PolarizationInvalid(_))
    ));
}

#[test]
fn circular_sband_polarizations_are_canonical_subset_values() {
    let capability = NisarSubsetSourceCapabilityV2 {
        evidence_sha256: "e".repeat(64),
        frequencies: vec![NisarSubsetFrequencyCapabilityV2 {
            frequency: NisarSubsetFrequency::A,
            available_polarizations: vec!["RV".to_owned(), "RH".to_owned()],
        }],
    };
    let intent = NisarSubsetPreparedIntentV2::build(NisarSubsetPreparedIntentBuildInputV2 {
        source_product_identity: product_identity(),
        source_asset_identity: asset_identity(),
        source_capability: capability,
        source_footprint: rectangle(0.0, 0.0, 10.0, 10.0),
        requested_geometry: rectangle(2.0, 2.0, 8.0, 8.0),
        selected_frequency: NisarSubsetFrequency::A,
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["RV".to_owned(), "RH".to_owned()],
    })
    .expect("circular S-band polarization vocabulary is valid");

    assert_eq!(intent.selected_polarizations, ["RH", "RV"]);
    assert_eq!(
        intent.source_capability.frequencies[0].available_polarizations,
        ["RH", "RV"]
    );
}

#[test]
fn source_identity_and_effective_geometry_changes_change_semantic_identity() {
    let first = plan();
    let mut changed_source = draft(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.123456789012345, 2.0, 8.0, 8.0),
    );
    changed_source.source_product_identity.provider_product_id = "G9900000002-ASF".to_owned();
    let changed_source = NisarSubsetPlanV2::build(changed_source).unwrap();
    assert_ne!(
        first.canonical_semantic_plan_digest,
        changed_source.canonical_semantic_plan_digest
    );

    let changed_effective = NisarSubsetPlanV2::build(draft(
        rectangle(0.0, 0.0, 5.0, 5.0),
        rectangle(2.123456789012345, 2.0, 8.0, 8.0),
    ))
    .unwrap();
    assert_ne!(
        first.canonical_geometry_digest.effective_sha256,
        changed_effective.canonical_geometry_digest.effective_sha256
    );
    assert_ne!(
        first.canonical_semantic_plan_digest,
        changed_effective.canonical_semantic_plan_digest
    );
}

#[test]
fn unknown_or_incomplete_dependencies_and_non_range_mode_fail_closed() {
    let mut incomplete = draft(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    incomplete.source_dependency_graph.nodes[0].kind =
        NisarSubsetSourceDependencyNodeKindV2::Unknown;
    assert!(matches!(
        NisarSubsetPlanV2::build(incomplete),
        Err(NisarSubsetPlanV2Error::DependencyGraphInvalid(_))
    ));

    let mut value = serde_json::to_value(plan()).unwrap();
    value["required_dependencies"]["items"][0]["kind"] = json!("unknown_dependency");
    assert!(serde_json::from_value::<NisarSubsetPlanV2>(value).is_err());
    let mut value = serde_json::to_value(plan()).unwrap();
    value["transfer_mode"] = json!("complete_local");
    assert!(serde_json::from_value::<NisarSubsetPlanV2>(value).is_err());
}

#[test]
fn source_footprint_is_frozen_canonical_and_changes_semantic_identity() {
    let first = plan();
    let second = NisarSubsetPlanV2::build(draft(
        rectangle(-1.0, -1.0, 11.0, 11.0),
        rectangle(2.123456789012345, 2.0, 8.0, 8.0),
    ))
    .unwrap();
    assert_eq!(first.effective_geometry, second.effective_geometry);
    assert_ne!(
        first.source_footprint_sha256,
        second.source_footprint_sha256
    );
    assert_ne!(
        first.canonical_semantic_plan_digest,
        second.canonical_semantic_plan_digest
    );
    assert_eq!(
        first.provenance.source_footprint_sha256,
        first.source_footprint_sha256
    );

    for (stored, role) in [
        (
            &first.source_footprint_geometry,
            NisarSubsetGeometryRoleV2::SourceFootprint,
        ),
        (
            &first.requested_geometry,
            NisarSubsetGeometryRoleV2::Requested,
        ),
        (
            &first.effective_geometry,
            NisarSubsetGeometryRoleV2::Effective,
        ),
    ] {
        assert_eq!(
            canonicalize_nisar_subset_geojson_v2(&stored.canonical_geojson, role).unwrap(),
            *stored
        );
    }
}

#[test]
fn geometry_authority_rejects_outside_or_non_intersection_effective_geometry() {
    let mut outside_request = plan();
    outside_request.effective_geometry = canonicalize_nisar_subset_geojson_v2(
        &rectangle(1.0, 1.0, 3.0, 3.0),
        NisarSubsetGeometryRoleV2::Effective,
    )
    .unwrap();
    assert!(matches!(
        outside_request.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(_))
    ));

    let mut outside_source = NisarSubsetPlanV2::build(draft(
        rectangle(2.0, 2.0, 8.0, 8.0),
        rectangle(0.0, 0.0, 10.0, 10.0),
    ))
    .unwrap();
    outside_source.effective_geometry = canonicalize_nisar_subset_geojson_v2(
        &rectangle(1.0, 1.0, 3.0, 3.0),
        NisarSubsetGeometryRoleV2::Effective,
    )
    .unwrap();
    assert!(matches!(
        outside_source.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(_))
    ));

    let mut smaller_but_legal = plan();
    smaller_but_legal.effective_geometry = canonicalize_nisar_subset_geojson_v2(
        &rectangle(3.0, 3.0, 7.0, 7.0),
        NisarSubsetGeometryRoleV2::Effective,
    )
    .unwrap();
    assert!(matches!(
        smaller_but_legal.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(_))
    ));

    let mut footprint_digest_tamper = plan();
    footprint_digest_tamper.source_footprint_sha256 = "0".repeat(64);
    assert!(matches!(
        footprint_digest_tamper.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(_))
    ));
}

#[test]
fn dependency_planner_derives_exact_science_paths_and_shared_dependencies() {
    let graph = dependency_graph();
    let hh = derive_nisar_subset_dependency_closure_v2(
        &graph,
        &NisarSubsetFrequency::A,
        &["HH".to_owned()],
    )
    .unwrap();
    let hh_science = hh
        .items
        .iter()
        .filter(|item| item.kind == NisarSubsetDependencyKindV2::SelectedScienceDataset)
        .map(|item| item.source_path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(hh_science, ["/science/LSAR/RSLC/swaths/frequencyA/HH"]);
    assert!(hh.complete);
    assert_eq!(hh.unknown_dependency_count, 0);

    let dual = derive_nisar_subset_dependency_closure_v2(
        &graph,
        &NisarSubsetFrequency::A,
        &["HV".to_owned(), "HH".to_owned()],
    )
    .unwrap();
    let science = dual
        .items
        .iter()
        .filter(|item| item.kind == NisarSubsetDependencyKindV2::SelectedScienceDataset)
        .map(|item| item.source_path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        science,
        [
            "/science/LSAR/RSLC/swaths/frequencyA/HH",
            "/science/LSAR/RSLC/swaths/frequencyA/HV"
        ]
    );
    let coordinate = dual
        .items
        .iter()
        .find(|item| item.kind == NisarSubsetDependencyKindV2::CoordinateDataset)
        .unwrap();
    assert_eq!(
        coordinate.required_by,
        [
            "/science/LSAR/RSLC/swaths/frequencyA/HH",
            "/science/LSAR/RSLC/swaths/frequencyA/HV"
        ]
    );

    let frequency_b = derive_nisar_subset_dependency_closure_v2(
        &graph,
        &NisarSubsetFrequency::B,
        &["VV".to_owned()],
    )
    .unwrap();
    assert!(frequency_b.items.iter().any(|item| {
        item.kind == NisarSubsetDependencyKindV2::SelectedScienceDataset
            && item.source_path == "/science/LSAR/RSLC/swaths/frequencyB/VV"
    }));
    assert!(frequency_b.items.iter().any(|item| {
        item.kind == NisarSubsetDependencyKindV2::ValidityMask
            && item.source_path == "/science/LSAR/RSLC/swaths/frequencyB/inputDataExceptionMask"
    }));
}

#[test]
fn standalone_dependency_closure_infers_ssar_root_and_rejects_mixed_science_roots() {
    let graph = sband_dependency_graph();
    let closure = derive_nisar_subset_dependency_closure_v2(
        &graph,
        &NisarSubsetFrequency::A,
        &["RH".to_owned(), "RV".to_owned()],
    )
    .expect("standalone closure must infer the reviewed SSAR swaths root");
    let science = closure
        .items
        .iter()
        .filter(|item| item.kind == NisarSubsetDependencyKindV2::SelectedScienceDataset)
        .map(|item| item.source_path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        science,
        [
            "/science/SSAR/RSLC/swaths/frequencyA/RH",
            "/science/SSAR/RSLC/swaths/frequencyA/RV",
        ]
    );
    assert!(closure.items.iter().any(|item| {
        item.kind == NisarSubsetDependencyKindV2::ValidityMask
            && item.source_path == "/science/SSAR/RSLC/swaths/frequencyA/inputDataExceptionMask"
    }));

    let mut mixed = graph;
    let old = "/science/SSAR/RSLC/swaths/frequencyA/RV";
    let new = "/science/LSAR/RSLC/swaths/frequencyA/RV";
    for node in &mut mixed.nodes {
        if node.source_path == old {
            node.source_path = new.to_owned();
        }
    }
    for edge in &mut mixed.edges {
        if edge.dependent_path == old {
            edge.dependent_path = new.to_owned();
        }
        if edge.dependency_path == old {
            edge.dependency_path = new.to_owned();
        }
    }
    assert!(matches!(
        derive_nisar_subset_dependency_closure_v2(
            &mixed,
            &NisarSubsetFrequency::A,
            &["RH".to_owned(), "RV".to_owned()]
        ),
        Err(NisarSubsetPlanV2Error::DependencyGraphInvalid(_))
    ));
}

#[test]
fn canonical_hdf5_root_is_valid_only_as_a_path_while_noncanonical_forms_remain_closed() {
    let graph_with_attribute_path = |attribute_path: &str| {
        let mut graph = dependency_graph();
        let old_path = graph
            .nodes
            .iter()
            .find(|node| node.kind == NisarSubsetSourceDependencyNodeKindV2::Attribute)
            .unwrap()
            .source_path
            .clone();
        graph
            .nodes
            .iter_mut()
            .find(|node| node.source_path == old_path)
            .unwrap()
            .source_path = attribute_path.to_owned();
        for edge in &mut graph.edges {
            if edge.dependency_path == old_path {
                edge.dependency_path = attribute_path.to_owned();
            }
        }
        graph
    };

    let root = graph_with_attribute_path("/");
    let closure = derive_nisar_subset_dependency_closure_v2(
        &root,
        &NisarSubsetFrequency::A,
        &["HH".to_owned(), "HV".to_owned()],
    )
    .unwrap();
    assert!(closure.items.iter().any(|item| {
        item.kind == NisarSubsetDependencyKindV2::Attribute && item.source_path == "/"
    }));

    let mut root_with_non_attribute_kind = root.clone();
    root_with_non_attribute_kind
        .nodes
        .iter_mut()
        .find(|node| node.source_path == "/")
        .unwrap()
        .kind = NisarSubsetSourceDependencyNodeKindV2::OtherScientificDependency;
    for edge in &mut root_with_non_attribute_kind.edges {
        if edge.dependency_path == "/" {
            edge.relation = NisarSubsetDependencyRelationV2::OtherScientificDependency;
        }
    }
    assert!(derive_nisar_subset_dependency_closure_v2(
        &root_with_non_attribute_kind,
        &NisarSubsetFrequency::A,
        &["HH".to_owned(), "HV".to_owned()],
    )
    .is_err());

    for invalid in [
        "",
        "//",
        "/science//LSAR",
        "/science/",
        "/science/./LSAR",
        "/science/LSAR/..",
        "/science/../LSAR",
        "/science\\LSAR",
    ] {
        assert!(derive_nisar_subset_dependency_closure_v2(
            &graph_with_attribute_path(invalid),
            &NisarSubsetFrequency::A,
            &["HH".to_owned(), "HV".to_owned()],
        )
        .is_err());
    }
}

#[test]
fn attribute_nodes_require_an_exact_valid_name_and_non_attributes_cannot_carry_one() {
    let mut missing = dependency_graph();
    missing
        .nodes
        .iter_mut()
        .find(|node| node.kind == NisarSubsetSourceDependencyNodeKindV2::Attribute)
        .unwrap()
        .attribute_name = None;
    assert!(derive_nisar_subset_dependency_closure_v2(
        &missing,
        &NisarSubsetFrequency::A,
        &["HH".to_owned(), "HV".to_owned()],
    )
    .is_err());

    for invalid in ["", ".", "..", "grid/mapping", "grid\\mapping"] {
        let mut graph = dependency_graph();
        graph
            .nodes
            .iter_mut()
            .find(|node| node.kind == NisarSubsetSourceDependencyNodeKindV2::Attribute)
            .unwrap()
            .attribute_name = Some(invalid.to_owned());
        assert!(derive_nisar_subset_dependency_closure_v2(
            &graph,
            &NisarSubsetFrequency::A,
            &["HH".to_owned(), "HV".to_owned()],
        )
        .is_err());
    }

    let mut non_attribute = dependency_graph();
    non_attribute
        .nodes
        .iter_mut()
        .find(|node| node.kind == NisarSubsetSourceDependencyNodeKindV2::CoordinateDataset)
        .unwrap()
        .attribute_name = Some("Conventions".to_owned());
    assert!(derive_nisar_subset_dependency_closure_v2(
        &non_attribute,
        &NisarSubsetFrequency::A,
        &["HH".to_owned(), "HV".to_owned()],
    )
    .is_err());
}

#[test]
fn graph_and_edge_order_do_not_change_graph_or_closure_identity() {
    let graph = dependency_graph();
    let first = derive_nisar_subset_dependency_closure_v2(
        &graph,
        &NisarSubsetFrequency::A,
        &["HH".to_owned(), "HV".to_owned()],
    )
    .unwrap();
    let mut reordered = graph;
    reordered.nodes.reverse();
    reordered.edges.reverse();
    let second = derive_nisar_subset_dependency_closure_v2(
        &reordered,
        &NisarSubsetFrequency::A,
        &["HV".to_owned(), "HH".to_owned()],
    )
    .unwrap();
    assert_eq!(first.source_graph_sha256, second.source_graph_sha256);
    assert_eq!(first, second);
}

#[test]
fn graph_content_and_selected_polarization_change_closure_and_plan_identity() {
    let first = plan();
    let old_path = "/science/LSAR/RSLC/metadata/orbit";
    let new_path = "/science/LSAR/RSLC/metadata/orbitStateVectors";
    let mut changed_graph = draft(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.123456789012345, 2.0, 8.0, 8.0),
    );
    changed_graph
        .source_dependency_graph
        .nodes
        .iter_mut()
        .find(|node| node.source_path == old_path)
        .unwrap()
        .source_path = new_path.to_owned();
    for edge in &mut changed_graph.source_dependency_graph.edges {
        if edge.dependency_path == old_path {
            edge.dependency_path = new_path.to_owned();
        }
    }
    let changed_graph = NisarSubsetPlanV2::build(changed_graph).unwrap();
    assert_ne!(
        first.required_dependencies.source_graph_sha256,
        changed_graph.required_dependencies.source_graph_sha256
    );
    assert_ne!(
        first.canonical_semantic_plan_digest,
        changed_graph.canonical_semantic_plan_digest
    );

    let mut hh_only = draft(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.123456789012345, 2.0, 8.0, 8.0),
    );
    hh_only.selected_polarizations = vec!["HH".to_owned()];
    let hh_only = NisarSubsetPlanV2::build(hh_only).unwrap();
    assert_ne!(first.required_dependencies, hh_only.required_dependencies);
    assert_ne!(
        first.canonical_semantic_plan_digest,
        hh_only.canonical_semantic_plan_digest
    );
}

#[test]
fn missing_coordinate_dimension_or_mask_dependencies_fail_closed() {
    use NisarSubsetDependencyRelationV2 as Relation;
    use NisarSubsetSourceDependencyNodeKindV2 as Kind;

    for (kind, relation) in [
        (Kind::CoordinateDataset, Relation::Coordinate),
        (Kind::DimensionScale, Relation::DimensionScale),
        (Kind::ValidityMask, Relation::ValidityMask),
    ] {
        let mut invalid = draft(
            rectangle(0.0, 0.0, 10.0, 10.0),
            rectangle(2.0, 2.0, 8.0, 8.0),
        );
        invalid
            .source_dependency_graph
            .nodes
            .retain(|node| !(node.kind == kind && node.source_path.contains("frequencyA")));
        invalid.source_dependency_graph.edges.retain(|edge| {
            !(edge.relation == relation && edge.dependency_path.contains("frequencyA"))
        });
        assert!(matches!(
            NisarSubsetPlanV2::build(invalid),
            Err(NisarSubsetPlanV2Error::DependencyClosureInvalid(_))
        ));
    }
}

#[test]
fn ssar_scale_less_dependency_graph_is_valid_when_source_has_no_scale_attachments() {
    use NisarSubsetDependencyKindV2 as DependencyKind;
    use NisarSubsetDependencyRelationV2 as Relation;
    use NisarSubsetSourceDependencyNodeKindV2 as Kind;

    let mut graph = dependency_graph();
    graph.nodes.retain(|node| node.kind != Kind::DimensionScale);
    graph
        .edges
        .retain(|edge| edge.relation != Relation::DimensionScale);
    for node in &mut graph.nodes {
        node.source_path = node.source_path.replace("/science/LSAR/", "/science/SSAR/");
    }
    for edge in &mut graph.edges {
        edge.dependent_path = edge
            .dependent_path
            .replace("/science/LSAR/", "/science/SSAR/");
        edge.dependency_path = edge
            .dependency_path
            .replace("/science/LSAR/", "/science/SSAR/");
    }

    let closure = derive_nisar_subset_dependency_closure_v2(
        &graph,
        &NisarSubsetFrequency::A,
        &["HH".to_owned(), "HV".to_owned()],
    )
    .unwrap();

    assert!(!closure
        .items
        .iter()
        .any(|item| item.kind == DependencyKind::DimensionScale));
    for kind in [
        DependencyKind::CoordinateDataset,
        DependencyKind::ValidityMask,
        DependencyKind::IdentificationMetadata,
        DependencyKind::ProvenanceMetadata,
        DependencyKind::Attribute,
        DependencyKind::OtherScientificDependency,
    ] {
        assert!(closure.items.iter().any(|item| item.kind == kind));
    }
}

#[test]
fn unknown_or_orphan_graph_evidence_and_caller_completion_fields_fail_closed() {
    let mut unknown = dependency_graph();
    unknown.nodes[0].kind = NisarSubsetSourceDependencyNodeKindV2::Unknown;
    assert!(matches!(
        derive_nisar_subset_dependency_closure_v2(
            &unknown,
            &NisarSubsetFrequency::A,
            &["HH".to_owned()]
        ),
        Err(NisarSubsetPlanV2Error::DependencyGraphInvalid(_))
    ));

    let mut orphan = dependency_graph();
    orphan.nodes.push(source_node(
        NisarSubsetSourceDependencyNodeKindV2::OtherScientificDependency,
        "/science/LSAR/RSLC/metadata/orphanRequiredNode",
    ));
    assert!(matches!(
        derive_nisar_subset_dependency_closure_v2(
            &orphan,
            &NisarSubsetFrequency::A,
            &["HH".to_owned()]
        ),
        Err(NisarSubsetPlanV2Error::DependencyGraphInvalid(_))
    ));

    let mut caller_claim = serde_json::to_value(dependency_graph()).unwrap();
    caller_claim["complete"] = json!(true);
    caller_claim["unknown_dependency_count"] = json!(0);
    caller_claim["source_graph_sha256"] = json!("f".repeat(64));
    caller_claim["items"] = json!([]);
    assert!(serde_json::from_value::<NisarSubsetSourceDependencyGraphV2>(caller_claim).is_err());
}

#[test]
fn dependency_closure_is_deterministic_and_persisted_tampering_is_rejected() {
    let first = plan();
    let second = plan();
    assert_eq!(first.required_dependencies, second.required_dependencies);
    assert_eq!(
        first.required_dependencies.source_graph_sha256,
        second.required_dependencies.source_graph_sha256
    );

    let mut tampered = first;
    tampered.required_dependencies.complete = false;
    assert!(matches!(
        tampered.validate(),
        Err(NisarSubsetPlanV2Error::DependencyClosureInvalid(_))
    ));
}

#[test]
fn prepared_intent_preserves_phase_one_polygonal_authority_and_normalizes_selection() {
    let with_hole = geometry(json!({
        "type": "Polygon",
        "coordinates": [
            [[1.0, 1.0], [9.0, 1.0], [9.0, 9.0], [1.0, 9.0], [1.0, 1.0]],
            [[4.0, 4.0], [4.0, 6.0], [6.0, 6.0], [6.0, 4.0], [4.0, 4.0]]
        ]
    }));
    let hole = prepared_intent(rectangle(0.0, 0.0, 10.0, 10.0), with_hole);
    assert_eq!(hole.effective_geometry.ring_count, 2);
    assert_eq!(hole.selected_polarizations, ["HH", "HV"]);

    let multi = geometry(json!({
        "type": "MultiPolygon",
        "coordinates": [
            [[[7.0, -1.0], [9.0, -1.0], [9.0, 2.0], [7.0, 2.0], [7.0, -1.0]]],
            [[[2.0, 2.0], [3.0, 2.0], [3.0, 3.0], [2.0, 3.0], [2.0, 2.0]]]
        ]
    }));
    let partial = prepared_intent(rectangle(0.0, 0.0, 8.0, 8.0), multi);
    assert_eq!(partial.requested_geometry.component_count, 2);
    assert_eq!(partial.effective_geometry.component_count, 2);
    partial.validate().unwrap();
}

#[test]
fn prepared_intent_json_roundtrip_preserves_exact_digest_and_excludes_execution_evidence() {
    let first = prepared_intent(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    let canonical = first.canonical_json().unwrap();
    assert!(!canonical.contains("source_dependency_graph"));
    assert!(!canonical.contains("required_dependencies"));
    assert!(!canonical.contains("warnings"));
    assert!(!canonical.contains("destination"));
    assert!(!canonical.contains("canonical_semantic_plan_digest"));
    let roundtrip: NisarSubsetPreparedIntentV2 = serde_json::from_str(&canonical).unwrap();
    roundtrip.validate().unwrap();
    assert_eq!(
        first.canonical_intent_sha256,
        roundtrip.canonical_intent_sha256
    );
    assert_eq!(canonical, roundtrip.canonical_json().unwrap());
}

#[test]
fn prepared_intent_digest_binds_source_geometry_frequency_and_polarizations() {
    let base = prepared_intent(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    let mut source_change = NisarSubsetPreparedIntentBuildInputV2 {
        source_product_identity: product_identity(),
        source_asset_identity: asset_identity(),
        source_capability: source_capability(),
        source_footprint: rectangle(0.0, 0.0, 10.0, 10.0),
        requested_geometry: rectangle(2.0, 2.0, 8.0, 8.0),
        selected_frequency: NisarSubsetFrequency::A,
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["HH".to_owned(), "HV".to_owned()],
    };
    source_change
        .source_asset_identity
        .checksum
        .as_mut()
        .unwrap()
        .value = "e".repeat(64);
    let changed_source = NisarSubsetPreparedIntentV2::build(source_change.clone()).unwrap();
    assert_ne!(
        base.canonical_intent_sha256,
        changed_source.canonical_intent_sha256
    );

    source_change.source_asset_identity = asset_identity();
    source_change.source_capability.evidence_sha256 = "f".repeat(64);
    let changed_capability = NisarSubsetPreparedIntentV2::build(source_change.clone()).unwrap();
    assert_ne!(
        base.canonical_intent_sha256,
        changed_capability.canonical_intent_sha256
    );

    source_change.source_capability = source_capability();
    source_change.requested_geometry = rectangle(3.0, 2.0, 8.0, 8.0);
    let changed_geometry = NisarSubsetPreparedIntentV2::build(source_change.clone()).unwrap();
    assert_ne!(
        base.canonical_intent_sha256,
        changed_geometry.canonical_intent_sha256
    );

    let mut frequency_a_input = NisarSubsetPreparedIntentBuildInputV2 {
        source_product_identity: product_identity(),
        source_asset_identity: asset_identity(),
        source_capability: source_capability(),
        source_footprint: rectangle(0.0, 0.0, 10.0, 10.0),
        requested_geometry: rectangle(2.0, 2.0, 8.0, 8.0),
        selected_frequency: NisarSubsetFrequency::A,
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["HH".to_owned()],
    };
    frequency_a_input
        .source_capability
        .frequencies
        .iter_mut()
        .find(|capability| capability.frequency == NisarSubsetFrequency::B)
        .unwrap()
        .available_polarizations = vec!["HH".to_owned(), "HV".to_owned()];
    let frequency_a = NisarSubsetPreparedIntentV2::build(frequency_a_input.clone()).unwrap();
    let mut frequency_b_input = frequency_a_input.clone();
    frequency_b_input.selected_frequency = NisarSubsetFrequency::B;
    let frequency_b = NisarSubsetPreparedIntentV2::build(frequency_b_input).unwrap();
    assert_ne!(
        frequency_a.canonical_intent_sha256,
        frequency_b.canonical_intent_sha256
    );

    let mut polarization_hv_input = frequency_a_input;
    polarization_hv_input.selected_polarizations = vec!["HV".to_owned()];
    let polarization_hv = NisarSubsetPreparedIntentV2::build(polarization_hv_input).unwrap();
    assert_ne!(
        frequency_a.canonical_intent_sha256,
        polarization_hv.canonical_intent_sha256
    );
}

#[test]
fn prepared_intent_antimeridian_fails_closed() {
    let crossing = geometry(json!({
        "type": "Polygon",
        "coordinates": [[[179.0, -1.0], [-179.0, -1.0], [-179.0, 1.0], [179.0, 1.0], [179.0, -1.0]]]
    }));
    assert_eq!(
        NisarSubsetPreparedIntentV2::build(NisarSubsetPreparedIntentBuildInputV2 {
            source_product_identity: product_identity(),
            source_asset_identity: asset_identity(),
            source_capability: source_capability(),
            source_footprint: rectangle(-10.0, -10.0, 10.0, 10.0),
            requested_geometry: crossing,
            selected_frequency: NisarSubsetFrequency::A,
            selected_frequencies: Vec::new(),
            selected_polarizations: vec!["HH".to_owned()],
        }),
        Err(NisarSubsetPlanV2Error::AntimeridianUnsupported {
            geometry: NisarSubsetGeometryRoleV2::Requested,
        })
    );
}

#[test]
fn validated_rslc_prepared_intent_builds_lsar_plan_without_relabeling() {
    let intent = validated_prepared_intent(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    let plan = NisarSubsetPlanV2::build_from_prepared_intent(
        intent,
        dependency_graph(),
        metadata_evidence(vec!["VALIDATED source product".to_owned()]),
    )
    .expect("Validated RSLC must use the reviewed LSAR science root");
    assert_eq!(
        plan.source_product_identity.collection_id,
        "C3622236985-ASF"
    );
    assert_eq!(plan.source_product_identity.crid, "P05036");
    assert_eq!(
        plan.source_product_identity.product_specification_version,
        "1.6.0"
    );
    assert_eq!(
        plan.source_product_identity.quality_status,
        NisarSubsetQualityStatusV2::Validated
    );
    assert!(plan.required_dependencies.items.iter().any(|item| {
        item.kind == NisarSubsetDependencyKindV2::SelectedScienceDataset
            && item.source_path == "/science/LSAR/RSLC/swaths/frequencyA/HH"
    }));
}

#[test]
fn final_plan_is_exactly_bound_to_prepared_intent_while_warnings_are_not_intent_identity() {
    let intent = prepared_intent(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    let first = NisarSubsetPlanV2::build_from_prepared_intent(
        intent.clone(),
        dependency_graph(),
        metadata_evidence(vec!["warning one".to_owned()]),
    )
    .unwrap();
    let second = NisarSubsetPlanV2::build_from_prepared_intent(
        intent.clone(),
        dependency_graph(),
        metadata_evidence(vec!["warning two".to_owned()]),
    )
    .unwrap();
    assert_eq!(first.prepared_intent_sha256, intent.canonical_intent_sha256);
    assert_eq!(
        second.prepared_intent_sha256,
        intent.canonical_intent_sha256
    );
    assert_eq!(first.prepared_intent_sha256, second.prepared_intent_sha256);

    let other = prepared_intent(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(3.0, 2.0, 8.0, 8.0),
    );
    let mut tampered = first;
    tampered.prepared_intent_sha256 = other.canonical_intent_sha256;
    assert!(matches!(
        tampered.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(_))
    ));
}

#[test]
fn legacy_single_frequency_json_remains_valid_and_dual_frequency_is_bound() {
    let legacy = prepared_intent(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    assert!(legacy.selected_frequencies.is_empty());
    let legacy_json = legacy.canonical_json().unwrap();
    assert!(!legacy_json.contains("selected_frequencies"));
    let restored: NisarSubsetPreparedIntentV2 = serde_json::from_str(&legacy_json).unwrap();
    restored.validate().unwrap();
    assert_eq!(restored.canonical_json().unwrap(), legacy_json);

    let mut input = NisarSubsetPreparedIntentBuildInputV2 {
        source_product_identity: product_identity(),
        source_asset_identity: asset_identity(),
        source_capability: source_capability(),
        source_footprint: rectangle(0.0, 0.0, 10.0, 10.0),
        requested_geometry: rectangle(2.0, 2.0, 8.0, 8.0),
        selected_frequency: NisarSubsetFrequency::A,
        selected_frequencies: Vec::new(),
        selected_polarizations: vec!["HH".to_owned(), "HV".to_owned()],
    };
    let single = NisarSubsetPreparedIntentV2::build(input.clone()).unwrap();
    input.selected_frequencies = vec![NisarSubsetFrequency::A, NisarSubsetFrequency::B];
    let dual = NisarSubsetPreparedIntentV2::build(input).unwrap();
    dual.validate().unwrap();
    assert_ne!(dual.canonical_intent_sha256, single.canonical_intent_sha256);
    let restored: NisarSubsetPreparedIntentV2 =
        serde_json::from_str(&dual.canonical_json().unwrap()).unwrap();
    assert_eq!(restored, dual);
}

fn strip_trailing_dot_zero_in_json(value: Value) -> Value {
    match value {
        Value::Number(number) => {
            if let Some(float) = number.as_f64() {
                if float.is_finite() && float.fract() == 0.0 {
                    if float == 0.0 {
                        return Value::Number(serde_json::Number::from(0_u64));
                    }
                    if float > 0.0 && float <= (u64::MAX as f64) {
                        return Value::Number(serde_json::Number::from(float as u64));
                    }
                    if float < 0.0 && float >= (i64::MIN as f64) {
                        return Value::Number(serde_json::Number::from(float as i64));
                    }
                }
            }
            Value::Number(number)
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(strip_trailing_dot_zero_in_json)
                .collect(),
        ),
        Value::Object(object) => Value::Object(
            object
                .into_iter()
                .map(|(key, value)| (key, strip_trailing_dot_zero_in_json(value)))
                .collect(),
        ),
        other => other,
    }
}

#[test]
fn js_roundtrip_integer_lat_lon_coordinates_preserve_intent_and_plan_validity_and_digests() {
    for (footprint, requested) in [
        // Positive integers (e.g. 32, 94) + zero (0, -0.0) across all three geometries
        (
            rectangle(0.0, -0.0, 96.0, 34.0),
            rectangle(32.0, 0.0, 94.0, 32.0),
        ),
        // Negative + zero + positive integers intersecting across all three geometries
        (
            rectangle(-120.0, 0.0, -10.0, 32.0),
            rectangle(-122.0, -2.0, -110.0, 30.0),
        ),
        // Mixed sign longitudes/latitudes crossing zero with fractional + integral edges
        (
            rectangle(-10.0, -5.0, 32.0, 15.0),
            rectangle(-12.0, 0.0, 10.0, 16.0),
        ),
    ] {
        let intent = prepared_intent(footprint.clone(), requested.clone());
        let plan = NisarSubsetPlanV2::build(draft(footprint, requested)).unwrap();

        // Simulate JS JSON.parse / JSON.stringify stripping `.0` from integral coordinates
        // inside source_footprint_geometry, requested_geometry, and effective_geometry.
        let mut js_intent_value = serde_json::to_value(&intent).unwrap();
        for field in [
            "source_footprint_geometry",
            "requested_geometry",
            "effective_geometry",
        ] {
            js_intent_value[field]["canonical_geojson"] =
                strip_trailing_dot_zero_in_json(js_intent_value[field]["canonical_geojson"].take());
        }
        let js_intent_json = serde_json::to_string(&js_intent_value).unwrap();
        assert!(
            !js_intent_json.contains(".0,"),
            "simulated JS JSON should strip .0: {js_intent_json}"
        );

        let roundtrip_intent: NisarSubsetPreparedIntentV2 =
            serde_json::from_str(&js_intent_json).unwrap();
        roundtrip_intent.validate().unwrap();
        assert_eq!(roundtrip_intent, intent);
        assert_eq!(
            roundtrip_intent.canonical_geometry_digest,
            intent.canonical_geometry_digest
        );
        assert_eq!(
            roundtrip_intent.source_footprint_sha256,
            intent.source_footprint_sha256
        );
        assert_eq!(
            roundtrip_intent.canonical_intent_sha256,
            intent.canonical_intent_sha256
        );
        assert_eq!(
            roundtrip_intent.canonical_json().unwrap(),
            intent.canonical_json().unwrap()
        );

        let mut js_plan_value = serde_json::to_value(&plan).unwrap();
        for field in [
            "source_footprint_geometry",
            "requested_geometry",
            "effective_geometry",
        ] {
            js_plan_value[field]["canonical_geojson"] =
                strip_trailing_dot_zero_in_json(js_plan_value[field]["canonical_geojson"].take());
        }
        let js_plan_json = serde_json::to_string(&js_plan_value).unwrap();
        let roundtrip_plan: NisarSubsetPlanV2 = serde_json::from_str(&js_plan_json).unwrap();
        roundtrip_plan.validate().unwrap();
        assert_eq!(roundtrip_plan, plan);
        assert_eq!(
            roundtrip_plan.canonical_geometry_digest,
            plan.canonical_geometry_digest
        );
        assert_eq!(
            roundtrip_plan.source_footprint_sha256,
            plan.source_footprint_sha256
        );
        assert_eq!(
            roundtrip_plan.canonical_semantic_plan_digest,
            plan.canonical_semantic_plan_digest
        );
        assert_eq!(
            roundtrip_plan.canonical_json().unwrap(),
            plan.canonical_json().unwrap()
        );

        // In-memory geometry mutation with integer JSON numbers also normalizes consistently.
        let mut in_memory_intent = intent.clone();
        in_memory_intent.requested_geometry.canonical_geojson = strip_trailing_dot_zero_in_json(
            Value::Object(in_memory_intent.requested_geometry.canonical_geojson),
        )
        .as_object()
        .unwrap()
        .clone();
        assert_eq!(in_memory_intent, intent);
        in_memory_intent.validate().unwrap();
        assert_eq!(
            in_memory_intent.canonical_json().unwrap(),
            intent.canonical_json().unwrap()
        );
    }

    // Tampering a coordinate after JS round-trip must still fail closed.
    let intent = prepared_intent(
        rectangle(0.0, 0.0, 96.0, 34.0),
        rectangle(32.0, 0.0, 94.0, 32.0),
    );
    let mut tampered = serde_json::to_value(&intent).unwrap();
    tampered["requested_geometry"]["canonical_geojson"] =
        strip_trailing_dot_zero_in_json(tampered["requested_geometry"]["canonical_geojson"].take());
    tampered["requested_geometry"]["canonical_geojson"]["coordinates"][0][2][1] = json!(33);
    let tampered_intent: NisarSubsetPreparedIntentV2 = serde_json::from_value(tampered).unwrap();
    assert!(matches!(
        tampered_intent.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(_))
    ));
}

#[test]
fn real_diagonal_nisar_footprints_with_nyingchi_aoi_validate_after_plan_build() {
    let scene1_footprint = geometry(json!({
        "type": "Polygon",
        "coordinates": [[
            [93.64106, 30.16086],
            [92.98793, 28.03302],
            [95.47107, 27.41496],
            [96.21365, 29.51744],
            [93.64106, 30.16086]
        ]]
    }));
    let scene2_footprint = geometry(json!({
        "type": "Polygon",
        "coordinates": [[
            [93.70879, 30.17986],
            [93.03285, 28.05746],
            [95.4835, 27.44703],
            [96.22441, 29.55],
            [93.70879, 30.17986]
        ]]
    }));
    let nyingchi_aoi = rectangle(94.7793, 29.4192, 95.2082, 29.8398);

    for (label, footprint) in [
        ("scene1-4005-dhdh", scene1_footprint.clone()),
        ("scene2-2005-qpdh", scene2_footprint),
    ] {
        let intent = NisarSubsetPreparedIntentV2::build(NisarSubsetPreparedIntentBuildInputV2 {
            source_product_identity: validated_product_identity(),
            source_asset_identity: asset_identity(),
            source_capability: source_capability(),
            source_footprint: footprint.clone(),
            requested_geometry: nyingchi_aoi.clone(),
            selected_frequency: NisarSubsetFrequency::A,
            selected_frequencies: vec![NisarSubsetFrequency::A, NisarSubsetFrequency::B],
            selected_polarizations: vec!["HH".to_owned()],
        })
        .unwrap();
        intent.validate().unwrap();
        let intent_roundtrip: NisarSubsetPreparedIntentV2 =
            serde_json::from_str(&intent.canonical_json().unwrap()).unwrap();
        intent_roundtrip
            .validate()
            .unwrap_or_else(|err| panic!("{label} intent roundtrip validate failed: {err}"));
        assert_eq!(intent_roundtrip, intent);
        let plan = NisarSubsetPlanV2::build_from_prepared_intent(
            intent,
            dependency_graph(),
            metadata_evidence(vec![
                "Physical subset byte estimates are deferred.".to_owned()
            ]),
        )
        .unwrap_or_else(|err| panic!("{label} plan build failed: {err}"));
        plan.validate()
            .unwrap_or_else(|err| panic!("{label} plan validate failed: {err}"));
        let json_str = plan.canonical_json().unwrap();
        let roundtrip: NisarSubsetPlanV2 = serde_json::from_str(&json_str).unwrap();
        roundtrip
            .validate()
            .unwrap_or_else(|err| panic!("{label} roundtrip validate failed: {err}"));
        assert_eq!(roundtrip, plan);
    }

    // Rotated diagonal AOI and concave L-shaped AOI crossing a diagonal swath edge.
    let diagonal_aoi = geometry(json!({
        "type": "Polygon",
        "coordinates": [[
            [94.7, 29.4],
            [95.3, 29.6],
            [95.1, 30.0],
            [94.5, 29.8],
            [94.7, 29.4]
        ]]
    }));
    let concave_aoi = geometry(json!({
        "type": "Polygon",
        "coordinates": [[
            [94.5, 29.2],
            [95.5, 29.2],
            [95.5, 29.9],
            [95.1, 29.9],
            [95.1, 29.5],
            [94.8, 29.5],
            [94.8, 29.9],
            [94.5, 29.9],
            [94.5, 29.2]
        ]]
    }));
    for (label, aoi) in [("diagonal-aoi", diagonal_aoi), ("concave-aoi", concave_aoi)] {
        let mut plan_draft = draft(scene1_footprint.clone(), aoi);
        plan_draft.selected_frequencies = vec![NisarSubsetFrequency::A, NisarSubsetFrequency::B];
        plan_draft.selected_polarizations = vec!["HH".to_owned()];
        let plan = NisarSubsetPlanV2::build(plan_draft)
            .unwrap_or_else(|err| panic!("{label} build failed: {err}"));
        plan.validate()
            .unwrap_or_else(|err| panic!("{label} validate failed: {err}"));
    }
}

#[test]
fn tampered_effective_geometry_beyond_quantization_tolerance_and_concave_bridge_fail_closed() {
    let footprint = geometry(json!({
        "type": "Polygon",
        "coordinates": [[
            [93.64106, 30.16086],
            [92.98793, 28.03302],
            [95.47107, 27.41496],
            [96.21365, 29.51744],
            [93.64106, 30.16086]
        ]]
    }));
    let nyingchi_aoi = rectangle(94.7793, 29.4192, 95.2082, 29.8398);
    let mut outside_source =
        NisarSubsetPlanV2::build(draft(footprint.clone(), nyingchi_aoi)).unwrap();
    // Perturb an intersection vertex outward from source_footprint by 1e-4 deg (~11 m).
    let mut coords = outside_source.effective_geometry.canonical_geojson["coordinates"]
        .as_array()
        .unwrap()
        .clone();
    let ring = coords[0].as_array_mut().unwrap();
    for pt in ring.iter_mut() {
        let pair = pt.as_array_mut().unwrap();
        let x = pair[0].as_f64().unwrap();
        let y = pair[1].as_f64().unwrap();
        if (x - 95.2082).abs() < 1e-6 && y > 29.6 {
            pair[1] = json!(y + 1e-4);
        }
    }
    let last_pt = ring[0].clone();
    let last_idx = ring.len() - 1;
    ring[last_idx] = last_pt;
    outside_source
        .effective_geometry
        .canonical_geojson
        .insert("coordinates".to_owned(), Value::Array(coords));
    outside_source.effective_geometry = canonicalize_nisar_subset_geojson_v2(
        &outside_source.effective_geometry.canonical_geojson,
        NisarSubsetGeometryRoleV2::Effective,
    )
    .unwrap();
    assert_eq!(
        outside_source.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(
            "effective geometry extends outside the frozen source footprint".to_owned(),
        ))
    );

    // Extending beyond requested_geometry by 1e-4 deg must also fail closed.
    let mut outside_request = NisarSubsetPlanV2::build(draft(
        rectangle(93.0, 27.0, 97.0, 31.0),
        rectangle(94.7793, 29.4192, 95.2082, 29.8398),
    ))
    .unwrap();
    outside_request.effective_geometry = canonicalize_nisar_subset_geojson_v2(
        &rectangle(94.7793, 29.4192, 95.2083, 29.8398),
        NisarSubsetGeometryRoleV2::Effective,
    )
    .unwrap();
    assert_eq!(
        outside_request.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(
            "effective geometry extends outside the requested geometry".to_owned(),
        ))
    );

    // Bridging across a concave notch where all vertices lie on the requested boundary must fail.
    let u_shaped_aoi = geometry(json!({
        "type": "Polygon",
        "coordinates": [[
            [94.0, 28.0],
            [95.0, 28.0],
            [95.0, 29.0],
            [94.7, 29.0],
            [94.7, 28.3],
            [94.3, 28.3],
            [94.3, 29.0],
            [94.0, 29.0],
            [94.0, 28.0]
        ]]
    }));
    let mut bridged = NisarSubsetPlanV2::build(draft(footprint, u_shaped_aoi)).unwrap();
    bridged.effective_geometry = canonicalize_nisar_subset_geojson_v2(
        &rectangle(94.0, 28.0, 95.0, 29.0),
        NisarSubsetGeometryRoleV2::Effective,
    )
    .unwrap();
    assert_eq!(
        bridged.validate(),
        Err(NisarSubsetPlanV2Error::IdentityMismatch(
            "effective geometry extends outside the requested geometry".to_owned(),
        ))
    );
}

#[test]
fn diagnostic_code_returns_static_labels_without_leaking_untrusted_node_names() {
    let mut graph = dependency_graph();
    graph.nodes.push(NisarSubsetSourceDependencyNodeV2 {
        source_path: "/group/Bearer abc123".to_owned(),
        kind: NisarSubsetSourceDependencyNodeKindV2::Unknown,
        attribute_name: None,
    });
    let err = NisarSubsetPlanV2::build_from_prepared_intent(
        NisarSubsetPreparedIntentV2::build(NisarSubsetPreparedIntentBuildInputV2 {
            source_product_identity: validated_product_identity(),
            source_asset_identity: asset_identity(),
            source_capability: source_capability(),
            source_footprint: rectangle(120.0, 20.0, 122.0, 22.0),
            requested_geometry: rectangle(120.2, 20.2, 121.2, 21.2),
            selected_frequency: NisarSubsetFrequency::A,
            selected_frequencies: vec![NisarSubsetFrequency::A],
            selected_polarizations: vec!["HH".to_owned()],
        })
        .unwrap(),
        graph,
        metadata_evidence(vec![]),
    )
    .unwrap_err();
    let code = err.diagnostic_code();
    assert_eq!(code, "unknown_dependency_node");
    assert!(!code.contains("Bearer") && !code.contains("abc123") && !code.contains("/group"));
    assert_eq!(
        NisarSubsetPlanV2Error::IdentityMismatch(
            "effective geometry extends outside the frozen source footprint".to_owned()
        )
        .diagnostic_code(),
        "effective_outside_source_footprint"
    );
    assert_eq!(
        NisarSubsetPlanV2Error::IdentityMismatch(
            "effective geometry extends outside the requested geometry".to_owned()
        )
        .diagnostic_code(),
        "effective_outside_requested_geometry"
    );
    assert_eq!(
        NisarSubsetPlanV2Error::IdentityMismatch("/group/Bearer abc123".to_owned())
            .diagnostic_code(),
        "identity_mismatch"
    );
}

#[test]
fn rslc_concat_mode_changes_core_v2_intent_digest_and_validates() {
    let base = prepared_intent(
        rectangle(0.0, 0.0, 10.0, 10.0),
        rectangle(2.0, 2.0, 8.0, 8.0),
    );
    assert!(!base.concat_adjacent_rslc_frames);
    let base_json = serde_json::to_string(&base).unwrap();
    assert!(
        !base_json.contains("concat_adjacent_rslc_frames"),
        "false concat mode must remain omitted for backwards compatibility"
    );

    let concat_on = base.clone().with_rslc_concat_mode(true).unwrap();
    assert!(concat_on.concat_adjacent_rslc_frames);
    assert_ne!(
        base.canonical_intent_sha256, concat_on.canonical_intent_sha256,
        "toggling concat_adjacent_rslc_frames MUST change core V2 intent digest"
    );
    let concat_json = serde_json::to_string(&concat_on).unwrap();
    assert!(concat_json.contains("\"concat_adjacent_rslc_frames\":true"));
    let roundtrip: NisarSubsetPreparedIntentV2 = serde_json::from_str(&concat_json).unwrap();
    roundtrip.validate().unwrap();
    assert_eq!(roundtrip, concat_on);

    // Tampering with concat flag without recomputing digest must fail validation
    let mut tampered = base.clone();
    tampered.concat_adjacent_rslc_frames = true;
    assert!(tampered.validate().is_err());

    // Toggling back to false restores exact original digest
    let back_off = concat_on.with_rslc_concat_mode(false).unwrap();
    assert_eq!(
        back_off.canonical_intent_sha256,
        base.canonical_intent_sha256
    );
}
