use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_store::{StoredAdministrativeBoundary, TaskStore};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

struct TempDatabase(PathBuf);

impl TempDatabase {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        Self(std::env::temp_dir().join(format!(
            "insar-admin-boundary-cache-{label}-{}-{nonce}.sqlite3",
            std::process::id()
        )))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDatabase {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = fs::remove_file(format!("{}{}", self.0.display(), suffix));
        }
    }
}

fn geometry(west: f64) -> Map<String, Value> {
    json!({
        "type": "Polygon",
        "coordinates": [[
            [west, 30.0], [west + 1.0, 30.0], [west + 1.0, 31.0],
            [west, 31.0], [west, 30.0]
        ]]
    })
    .as_object()
    .expect("geometry object")
    .clone()
}

fn entry(provider: &str, provider_object_id: &str) -> StoredAdministrativeBoundary {
    StoredAdministrativeBoundary {
        provider: provider.to_owned(),
        provider_object_id: provider_object_id.to_owned(),
        name: "巴东县".to_owned(),
        display_name: "湖北省 / 恩施土家族苗族自治州 / 巴东县".to_owned(),
        country_code: Some("CN".to_owned()),
        admin_level: Some("district".to_owned()),
        geometry: geometry(109.0),
        bbox: [109.0, 30.0, 110.0, 31.0],
        source: "DataV areas_v3".to_owned(),
        attribution: None,
        cached_at: "2026-08-22T00:00:00Z".to_owned(),
    }
}

#[test]
fn resolved_boundary_round_trips_across_store_reopen() {
    let database = TempDatabase::new("roundtrip");
    let expected = entry("datav", "422823");
    {
        let mut store = TaskStore::open(database.path()).expect("open store");
        store
            .upsert_administrative_boundary(&expected)
            .expect("persist validated boundary");
    }

    let reopened = TaskStore::open_existing(database.path()).expect("reopen store");
    let restored = reopened
        .load_administrative_boundary("datav", "422823")
        .expect("load boundary")
        .expect("cached boundary exists");
    assert_eq!(restored, expected);
}

#[test]
fn cache_rejects_invalid_identity_topology_and_non_derived_bbox() {
    let database = TempDatabase::new("write-validation");
    let mut store = TaskStore::open(database.path()).expect("open store");

    let mut invalid_datav = entry("datav", "relation:1");
    assert!(store
        .upsert_administrative_boundary(&invalid_datav)
        .is_err());

    invalid_datav = entry("nominatim", "relation:1");
    invalid_datav.geometry = json!({
        "type": "Polygon",
        "coordinates": [[[109.0, 30.0], [110.0, 31.0], [109.0, 31.0], [110.0, 30.0], [109.0, 30.0]]]
    })
    .as_object()
    .unwrap()
    .clone();
    assert!(store
        .upsert_administrative_boundary(&invalid_datav)
        .is_err());

    let mut wrong_bbox = entry("nominatim", "way:2");
    wrong_bbox.bbox[2] = 111.0;
    assert!(store.upsert_administrative_boundary(&wrong_bbox).is_err());
}

#[test]
fn cached_geometry_is_revalidated_when_loaded() {
    let database = TempDatabase::new("load-validation");
    {
        let mut store = TaskStore::open(database.path()).expect("open store");
        store
            .upsert_administrative_boundary(&entry("nominatim", "relation:7"))
            .expect("persist valid boundary");
    }

    let connection = Connection::open(database.path()).expect("open raw database");
    connection
        .execute(
            "UPDATE administrative_boundary_cache SET geometry_json = ?1 \
             WHERE provider = 'nominatim' AND provider_object_id = 'relation:7'",
            [json!({"type": "Point", "coordinates": [109.0, 30.0]}).to_string()],
        )
        .expect("tamper cache fixture");
    drop(connection);

    let reopened = TaskStore::open_existing(database.path()).expect("reopen store");
    assert!(reopened
        .load_administrative_boundary("nominatim", "relation:7")
        .is_err());
}

#[test]
fn cache_capacity_constants_and_large_canonical_polygon_roundtrip_without_union() {
    use insar_store::{
        ADMIN_BOUNDARY_CACHE_DEFAULT_TTL_SECONDS, ADMIN_BOUNDARY_CACHE_MAX_BYTES,
        ADMIN_BOUNDARY_CACHE_MAX_ENTRIES,
    };

    assert_eq!(ADMIN_BOUNDARY_CACHE_MAX_ENTRIES, 1_024);
    assert_eq!(ADMIN_BOUNDARY_CACHE_MAX_BYTES, 128 * 1024 * 1024);
    assert_eq!(ADMIN_BOUNDARY_CACHE_DEFAULT_TTL_SECONDS, 90 * 24 * 60 * 60);

    // Construct a canonical ring with > 4,096 vertices so cache load exercises
    // the structural fast path (validated_already_canonical_polygonal_geojson).
    let steps = 4_500usize;
    let mut ring = Vec::with_capacity(steps + 1);
    for i in 0..steps {
        let angle = (i as f64) * std::f64::consts::TAU / (steps as f64);
        ring.push(json!([
            114.3 + 0.25 * angle.cos(),
            30.5 + 0.25 * angle.sin()
        ]));
    }
    ring.push(ring[0].clone());
    let large_geometry = json!({
        "type": "Polygon",
        "coordinates": [ring]
    })
    .as_object()
    .expect("large polygon object")
    .clone();
    let parsed = insar_core::validated_already_canonical_polygonal_geojson(&large_geometry)
        .expect("large canonical polygon validates");

    let mut large_entry = entry("datav", "420100");
    large_entry.geometry = large_geometry;
    large_entry.bbox = parsed.bbox;

    let database = TempDatabase::new("large-canonical");
    {
        let mut store = TaskStore::open(database.path()).expect("open store");
        store
            .upsert_administrative_boundary(&large_entry)
            .expect("persist large canonical boundary");
    }
    let reopened = TaskStore::open_existing(database.path()).expect("reopen store");
    let loaded = reopened
        .load_administrative_boundary("datav", "420100")
        .expect("load large canonical boundary")
        .expect("large boundary present");
    assert_eq!(loaded.provider_object_id, "420100");
}

#[test]
fn cached_densified_asymmetric_bowtie_is_rejected_on_load() {
    let database = TempDatabase::new("bowtie-load-rejection");
    let valid_rect = json!({
        "type": "Polygon",
        "coordinates": [[
            [110.0, 30.0],
            [120.0, 30.0],
            [120.0, 40.0],
            [110.0, 40.0],
            [110.0, 30.0]
        ]]
    })
    .as_object()
    .unwrap()
    .clone();

    let mut valid_entry = entry("nominatim", "relation:999");
    valid_entry.geometry = valid_rect;
    valid_entry.bbox = [110.0, 30.0, 120.0, 40.0];

    {
        let mut store = TaskStore::open(database.path()).expect("open store");
        store
            .upsert_administrative_boundary(&valid_entry)
            .expect("persist valid boundary");
    }

    // Build a >2,048-vertex asymmetric bow-tie with strictly positive area and
    // the exact same bbox [110.0, 30.0, 120.0, 40.0].
    let corners = [
        [110.0, 30.0],
        [120.0, 40.0],
        [120.0, 30.0],
        [110.0, 35.0],
        [110.0, 30.0],
    ];
    let subdivisions = 550usize; // 4 * 550 + 1 = 2,201 vertices (> 2,048)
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
    assert!(ring.len() > 2_048);

    let bowtie_json = json!({
        "type": "Polygon",
        "coordinates": [ring]
    })
    .to_string();

    let connection = Connection::open(database.path()).expect("open raw database");
    connection
        .execute(
            "UPDATE administrative_boundary_cache SET geometry_json = ?1 \
             WHERE provider = 'nominatim' AND provider_object_id = 'relation:999'",
            [bowtie_json],
        )
        .expect("tamper cache row with densified bowtie");
    drop(connection);

    let reopened = TaskStore::open_existing(database.path()).expect("reopen store");
    assert!(
        reopened
            .load_administrative_boundary("nominatim", "relation:999")
            .is_err(),
        "corrupted >2,048-vertex asymmetric bow-tie row must be rejected on cache load"
    );
}

#[test]
fn linzhi_scale_2200_vertex_multipolygon_preserves_exact_bbox_bits_across_store_roundtrip() {
    // Models Linzhi (540400): >2,048 vertices with non-integer decimal coords
    // where a redundant Boolean union (i_overlay fixed-point snap) shifts bbox
    // bits by ~1e-9 deg and previously triggered V3_STORE_INVALID_SNAPSHOT.
    let steps = 2_199usize; // 2,200 positions including closing vertex
    let mut ring = Vec::with_capacity(steps + 1);
    for i in 0..steps {
        let angle = (i as f64) * std::f64::consts::TAU / (steps as f64);
        let radius_x = 3.294_144_780_536_495;
        let radius_y = 1.554_869_008_069_312;
        ring.push(json!([
            95.458_939_043_068_45 + radius_x * angle.cos(),
            29.113_790_195_597_082 + radius_y * angle.sin()
        ]));
    }
    ring.push(ring[0].clone());
    assert_eq!(ring.len(), 2_200);

    let multipolygon = json!({
        "type": "MultiPolygon",
        "coordinates": [[ring]]
    })
    .as_object()
    .expect("multipolygon object")
    .clone();

    let fast = insar_core::validated_already_canonical_polygonal_geojson(&multipolygon)
        .expect("fast validator accepts clean 2,200-vertex MultiPolygon");
    let auth = insar_core::validated_authoritative_polygonal_geojson(&multipolygon)
        .expect("authoritative validator accepts clean 2,200-vertex MultiPolygon");
    for i in 0..4 {
        assert_eq!(
            fast.bbox[i].to_bits(),
            auth.bbox[i].to_bits(),
            "bbox[{i}] must stay bit-identical between provider and store validators"
        );
    }

    let mut linzhi = entry("datav", "540400");
    linzhi.name = "林芝市".to_owned();
    linzhi.display_name = "西藏自治区 / 林芝市".to_owned();
    linzhi.admin_level = Some("city".to_owned());
    linzhi.geometry = multipolygon;
    linzhi.bbox = fast.bbox;

    let database = TempDatabase::new("linzhi-2200");
    {
        let mut store = TaskStore::open(database.path()).expect("open store");
        store
            .upsert_administrative_boundary(&linzhi)
            .expect("upsert 2,200-vertex Linzhi MultiPolygon without InvalidSnapshot");
    }
    let reopened = TaskStore::open_existing(database.path()).expect("reopen store");
    let loaded = reopened
        .load_administrative_boundary("datav", "540400")
        .expect("load 2,200-vertex boundary")
        .expect("cached 540400 row present");
    assert_eq!(loaded.bbox, fast.bbox);
    assert_eq!(loaded.geometry, linzhi.geometry);

    // Self-intersecting bowtie (>2,048 vertices) must still be strictly rejected.
    let corners = [
        [110.0, 30.0],
        [120.0, 40.0],
        [120.0, 30.0],
        [110.0, 35.0],
        [110.0, 30.0],
    ];
    let subdivisions = 550usize;
    let mut bow = Vec::with_capacity((corners.len() - 1) * subdivisions + 1);
    for pair in corners.windows(2) {
        for step in 0..subdivisions {
            let t = step as f64 / subdivisions as f64;
            bow.push(json!([
                pair[0][0] + (pair[1][0] - pair[0][0]) * t,
                pair[0][1] + (pair[1][1] - pair[0][1]) * t
            ]));
        }
    }
    bow.push(json!(corners[0]));
    let bow_geom = json!({"type": "Polygon", "coordinates": [bow]})
        .as_object()
        .unwrap()
        .clone();
    assert!(insar_core::validated_authoritative_polygonal_geojson(&bow_geom).is_none());

    // Out-of-range longitude must still be strictly rejected.
    let bad_range = json!({
        "type": "Polygon",
        "coordinates": [[[181.0, 30.0], [182.0, 30.0], [182.0, 31.0], [181.0, 31.0], [181.0, 30.0]]]
    })
    .as_object()
    .unwrap()
    .clone();
    assert!(insar_core::validated_authoritative_polygonal_geojson(&bad_range).is_none());

    // Oversized JSON payload (>8 MiB DoS ceiling) must still be strictly rejected.
    let mut bomb = Vec::with_capacity(450_000);
    for i in 0..450_000usize {
        let a = (i as f64) * std::f64::consts::TAU / 450_000.0;
        bomb.push(json!([114.0 + 0.1 * a.cos(), 30.0 + 0.1 * a.sin()]));
    }
    bomb.push(bomb[0].clone());
    let bomb_geom = json!({"type": "Polygon", "coordinates": [bomb]})
        .as_object()
        .unwrap()
        .clone();
    assert!(insar_core::validated_authoritative_polygonal_geojson(&bomb_geom).is_none());
}
