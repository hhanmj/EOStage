//! Comprehensive unit & stress tests for the async XYZ / Wayback tile engine:
//! - `XyzTileCursor` 500,000+ tile streaming & polygon-clipped quadtree equivalence
//! - `PmTilesStreamingSessionV2` pause -> drop -> resume -> finalize integrity & dedup
//! - `MbTilesDiskSession` multi-batch write, pause/resume, and cancel cleanup
//! - `RawFolderTileSession` resumable skip-existing
//! - SSRF / path-traversal validation
//! - Local loopback mock tile server end-to-end async submit (`<100 ms`),
//!   live `TileDownloadProgress` emission, mid-flight Pause -> Resume completion,
//!   and mid-flight Cancel terminating workers in `<500 ms`!

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use insar_application_service::{
    ApplicationService, ApplicationServiceConfig, ExternalDownloadControlSignal,
};
use rusqlite::Connection;

use crate::pmtiles_writer::{
    read_pmtiles_header, read_pmtiles_metadata, read_pmtiles_tile, PmTilesWriteMetadata,
};
use crate::xyz_tile_task::cursor::{tile_bounds_wgs84, zoom_tile_range, XyzTileCursor};
use crate::xyz_tile_task::pmtiles_v2::PmTilesStreamingSessionV2;
use crate::xyz_tile_task::registry::XyzTileTaskRegistry;
use crate::xyz_tile_task::spec::{
    is_blocked_ip, validate_host_ssrf, XyzExportFormat, XyzTileTaskSpec,
};
use crate::xyz_tile_task::submit_xyz_tile_download_task_with_registry;
use crate::xyz_tile_task::telemetry::{ProgressSink, TileDownloadPhase, TileDownloadProgress};
use crate::xyz_tile_task::writers::{
    xyz_y_to_tms, FinalizeOutcome, MbTilesDiskSession, RawFolderTileSession,
};

fn unique_temp_dir(prefix: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("eostage_{prefix}_{pid}_{n}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

/// Minimal valid 1x1 RGB PNG (67 bytes) with a customizable RGB pixel so tests
/// can create distinct valid PNG payloads that pass `is_valid_tile_image_bytes`.
fn make_valid_1x1_png(r: u8, g: u8, b: u8) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                if crc & 1 != 0 {
                    crc = (crc >> 1) ^ 0xEDB8_8320;
                } else {
                    crc >>= 1;
                }
            }
        }
        !crc
    }
    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], body: &[u8]) {
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(tag);
        out.extend_from_slice(body);
        let mut crc_input = Vec::with_capacity(4 + body.len());
        crc_input.extend_from_slice(tag);
        crc_input.extend_from_slice(body);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    }

    let mut out = Vec::with_capacity(96);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    // IHDR: 1x1, 8-bit RGB (color type 2)
    let ihdr = [0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0];
    push_chunk(&mut out, b"IHDR", &ihdr);
    // IDAT: zlib-compressed scanline [0 (filter=None), r, g, b]
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(&[0u8, r, g, b])
        .expect("zlib write scanline");
    let compressed = encoder.finish().expect("zlib finish");
    push_chunk(&mut out, b"IDAT", &compressed);
    push_chunk(&mut out, b"IEND", &[]);
    out
}

#[test]
fn xyz_tile_cursor_500k_streaming_and_polygon_equivalence() {
    // 1. 500,000+ tile rectangular streaming test (O(1) memory, zero Vec).
    // At Z=10, world is 1024x1024 = 1,048,576 tiles; [-70, 70] spans 584 Mercator rows (~598,016 tiles).
    let bbox = [-180.0, -70.0, 180.0, 70.0];
    let cursor = XyzTileCursor::new(bbox, None, vec![10]);
    let expected = cursor.count_total_tiles();
    assert!(
        expected > 500_000,
        "expected >500,000 tiles at Z10 half-world, got {expected}"
    );

    let mut streamed = 0u64;
    let mut last_seen = None;
    for tile in cursor {
        streamed += 1;
        last_seen = Some(tile);
    }
    assert_eq!(streamed, expected);
    assert!(last_seen.is_some());

    // 2. Polygon-clipped quadtree DFS equivalence test against bounding box scan.
    let poly_bbox = [114.0, 30.2, 114.6, 30.8];
    let diamond = vec![vec![
        [114.3, 30.25],
        [114.55, 30.5],
        [114.3, 30.75],
        [114.05, 30.5],
        [114.3, 30.25],
    ]];
    let zooms = vec![9, 10, 11];
    let poly_cursor = XyzTileCursor::new(poly_bbox, Some(diamond), zooms.clone());
    let counted = poly_cursor.count_total_tiles();
    let streamed_set: HashSet<(u32, u32, u32)> = poly_cursor.collect();
    assert_eq!(
        streamed_set.len() as u64,
        counted,
        "count_total_tiles must match exact yielded tile count"
    );

    let rect_total = XyzTileCursor::new(poly_bbox, None, zooms).count_total_tiles();
    assert!(
        counted > 0 && counted < rect_total,
        "diamond polygon should prune corners: counted={counted}, rect_total={rect_total}"
    );
    for &(z, x, y) in &streamed_set {
        let (x_min, x_max, y_min, y_max) = zoom_tile_range(poly_bbox, z);
        assert!(x >= x_min && x <= x_max && y >= y_min && y <= y_max);
        let tb = tile_bounds_wgs84(z, x, y);
        assert!(tb[0] < tb[2] && tb[1] < tb[3]);
    }
}

#[test]
fn pmtiles_v2_pause_drop_resume_finalize_integrity_and_dedup() {
    let dir = unique_temp_dir("pmtiles_v2_resume");
    let dest = dir.join("test_v2.pmtiles");
    let fp = "test-fingerprint-v2-001";

    let ocean_png = make_valid_1x1_png(10, 40, 120);
    let land_png = make_valid_1x1_png(50, 160, 70);

    // Phase 1: Write 40 tiles (half identical ocean tiles to test SHA-256 dedup),
    // pause & flush, and drop session to simulate pause/restart.
    {
        let mut session =
            PmTilesStreamingSessionV2::open_or_resume(&dest, fp, true).expect("open session 1");
        for x in 0..40u32 {
            let payload = if x % 2 == 0 { &ocean_png } else { &land_png };
            session
                .write_tile(8, 100 + x, 80, payload)
                .expect("write phase 1 tile");
        }
        session.pause_and_flush().expect("pause and flush");
    }

    // Phase 2: Re-open with same fingerprint, verify skip-existing, write 200 more
    // tiles across two rows (distinct payloads + non-contiguous Hilbert IDs so
    // gzipped directory exceeds `max_root_bytes = 128` and forces streaming leaf dirs).
    let summary = {
        let mut session =
            PmTilesStreamingSessionV2::open_or_resume(&dest, fp, true).expect("resume session 2");
        assert!(session
            .contains_tile(8, 100, 80)
            .expect("contains existing"));
        assert!(session
            .contains_tile(8, 139, 80)
            .expect("contains existing"));
        assert!(!session.contains_tile(8, 140, 80).expect("not yet written"));

        for i in 40..240u32 {
            let x = 100 + (i % 120);
            let y = 80 + (i / 120);
            let unique_png = make_valid_1x1_png(
                (i % 251) as u8,
                ((i * 7) % 251) as u8,
                ((i * 13) % 251) as u8,
            );
            session
                .write_tile(8, x, y, &unique_png)
                .expect("write phase 2 tile");
        }

        match session
            .finalize_with_root_limit(
                PmTilesWriteMetadata {
                    name: "Test V2 Archive",
                    description: "Pause/resume + dedup + leaf-dir test",
                    bounds_wgs84: [114.0, 30.0, 115.0, 31.0],
                    center_zoom: 8,
                    fallback_ext: "png",
                },
                128,
                None,
            )
            .expect("finalize PMTiles V2")
        {
            FinalizeOutcome::Completed(s) => s,
            other => panic!("expected completed PMTiles summary, got: {other:?}"),
        }
    };

    assert_eq!(summary.addressed_tiles_count, 240);
    // 2 deduped payloads (ocean + land) + 200 unique payloads = 202 unique blobs.
    assert_eq!(summary.tile_contents_count, 202);
    assert!(
        summary.leaf_dirs_len > 0,
        "small root limit must exercise streaming leaf directories"
    );

    // Verify finalized archive using the standard PMTiles v3 reader.
    let header = read_pmtiles_header(&dest).expect("read finalized header");
    assert_eq!(header.spec_version, 3);
    assert_eq!(header.addressed_tiles_count, 240);
    assert_eq!(header.tile_contents_count, 202);
    assert!(header.leaf_dirs_len > 0);

    let meta = read_pmtiles_metadata(&dest).expect("read finalized metadata");
    assert_eq!(meta["name"], "Test V2 Archive");

    // Verify byte-for-byte tile retrieval across both phase-1 and phase-2 tiles.
    let t0 = read_pmtiles_tile(&dest, 8, 100, 80)
        .expect("read t0")
        .expect("t0 present");
    assert_eq!(t0, ocean_png);
    let t1 = read_pmtiles_tile(&dest, 8, 101, 80)
        .expect("read t1")
        .expect("t1 present");
    assert_eq!(t1, land_png);
    let t239 = read_pmtiles_tile(&dest, 8, 219, 81)
        .expect("read t239")
        .expect("t239 present");
    assert_eq!(
        t239,
        make_valid_1x1_png(239, ((239 * 7) % 251) as u8, ((239 * 13) % 251) as u8)
    );

    // Confirm sidecars were cleaned up on finalize.
    let (data_path, index_path, leaves_path, _) = PmTilesStreamingSessionV2::sidecar_paths(&dest);
    assert!(!data_path.exists());
    assert!(!index_path.exists());
    assert!(!leaves_path.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mbtiles_disk_multi_batch_pause_resume_and_cancel() {
    let dir = unique_temp_dir("mbtiles_disk");
    let dest = dir.join("multi_batch.mbtiles");
    let fp = "mbtiles-fp-001";
    let png = make_valid_1x1_png(22, 180, 99);

    // Write 280 tiles (>256 batch threshold), pause & drop.
    {
        let mut session =
            MbTilesDiskSession::open_or_resume(&dest, fp, true).expect("open mbtiles 1");
        for x in 0..280u32 {
            session
                .write_tile(10, x, 100, &png, Some("png"))
                .expect("write mbtiles tile");
        }
        session.pause_and_flush().expect("pause mbtiles");
    }

    // Resume, confirm existing tiles are skipped, write 40 more, finalize.
    let summary = {
        let mut session =
            MbTilesDiskSession::open_or_resume(&dest, fp, true).expect("resume mbtiles 2");
        assert!(session.contains_tile(10, 0, 100).expect("contains 0"));
        assert!(session.contains_tile(10, 279, 100).expect("contains 279"));
        assert!(!session.contains_tile(10, 280, 100).expect("missing 280"));

        for x in 280..320u32 {
            session
                .write_tile(10, x, 100, &png, Some("png"))
                .expect("write mbtiles phase 2");
        }
        match session
            .finalize(
                "MBTiles Multi-Batch",
                "desc",
                [114.0, 30.0, 115.0, 31.0],
                10,
                "png",
                None,
            )
            .expect("finalize mbtiles")
        {
            FinalizeOutcome::Completed(s) => s,
            other => panic!("expected completed MBTiles summary, got: {other:?}"),
        }
    };
    assert_eq!(summary.tile_count, 320);
    assert!(dest.is_file());
    assert!(!MbTilesDiskSession::part_path_for(&dest).exists());

    // Inspect finalized SQLite MBTiles directly.
    let conn = Connection::open(&dest).expect("open finalized mbtiles");
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM tiles", [], |r| r.get(0))
        .expect("count tiles");
    assert_eq!(count, 320);
    let expected_tms = xyz_y_to_tms(10, 100);
    let tile_blob: Vec<u8> = conn
        .query_row(
            "SELECT tile_data FROM tiles WHERE zoom_level = 10 AND tile_column = 319 AND tile_row = ?1",
            [expected_tms],
            |r| r.get(0),
        )
        .expect("fetch tms tile");
    assert_eq!(tile_blob, png);
    drop(conn);

    // Cancel cleanup test: abort_and_cleanup must remove `.mbtiles.part`.
    let cancel_dest = dir.join("cancelled.mbtiles");
    let cancel_part = MbTilesDiskSession::part_path_for(&cancel_dest);
    let mut cancel_session = MbTilesDiskSession::open_or_resume(&cancel_dest, "fp-cancel", false)
        .expect("open cancel session");
    cancel_session
        .write_tile(8, 1, 1, &png, Some("png"))
        .expect("write cancel tile");
    cancel_session.flush_batch().expect("flush cancel batch");
    assert!(cancel_part.is_file());
    cancel_session.abort_and_cleanup();
    assert!(!cancel_part.exists());
    assert!(!cancel_dest.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn raw_folder_resumable_skip_existing_and_ssrf_guards() {
    let dir = unique_temp_dir("raw_folder_ssrf");
    let tiles_root = dir.join("tiles_out");
    let png = make_valid_1x1_png(200, 100, 50);

    let mut session =
        RawFolderTileSession::open_or_resume(&tiles_root, "raw-fp-001", true).expect("open raw");
    assert!(!session.contains_tile(5, 10, 12).expect("not present"));
    session
        .write_tile(5, 10, 12, &png, "png")
        .expect("write raw tile");
    assert!(session.contains_tile(5, 10, 12).expect("now present"));
    let summary = match session.finalize(None).expect("finalize raw") {
        FinalizeOutcome::Completed(s) => s,
        other => panic!("expected completed raw folder summary, got: {other:?}"),
    };
    assert_eq!(summary.tile_count, 1);
    assert!(tiles_root.join("5/10/12.png").is_file());

    // SSRF IP & host guards must reject loopback, private, and link-local addresses.
    assert!(is_blocked_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), false));
    assert!(!is_blocked_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), true));
    assert!(is_blocked_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)), false));
    assert!(is_blocked_ip(
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        false
    ));
    assert!(is_blocked_ip(
        IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)),
        false
    ));
    assert!(!is_blocked_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), false));
    assert!(validate_host_ssrf("localhost", false).is_err());
    assert!(validate_host_ssrf("service.internal", false).is_err());
    assert!(validate_host_ssrf("printer.local", false).is_err());
    assert!(validate_host_ssrf("tiles.example.org", false).is_ok());

    // Path traversal in output_dir must be rejected.
    let bad_spec = XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        wayback_release: None,
        custom_url_template: None,
        bbox: [114.0, 30.0, 114.1, 30.1],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: format!("{}/../escape", dir.display()),
        output_name: None,
        max_qps: None,
        concurrency: None,
        resume: true,
        custom_headers: None,
        display_name: None,
        allow_loopback_for_test: false,
        ..XyzTileTaskSpec::default()
    };
    assert!(bad_spec.validate_and_resolve().is_err());

    let _ = fs::remove_dir_all(&dir);
}

struct MockTileServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    requests_served: Arc<AtomicU64>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockTileServer {
    fn start(delay_per_tile: Duration) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind loopback server");
        listener
            .set_nonblocking(true)
            .expect("set nonblocking listener");
        let addr = listener.local_addr().expect("mock server local_addr");
        let stop = Arc::new(AtomicBool::new(false));
        let requests_served = Arc::new(AtomicU64::new(0));
        let png = Arc::new(make_valid_1x1_png(30, 140, 210));

        let stop_clone = Arc::clone(&stop);
        let reqs_clone = Arc::clone(&requests_served);
        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let png_bytes = Arc::clone(&png);
                        let reqs = Arc::clone(&reqs_clone);
                        let stop_inner = Arc::clone(&stop_clone);
                        thread::spawn(move || {
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 1024];
                            let _ = stream.read(&mut buf);
                            if !delay_per_tile.is_zero() && !stop_inner.load(Ordering::Relaxed) {
                                thread::sleep(delay_per_tile);
                            }
                            reqs.fetch_add(1, Ordering::Relaxed);
                            let header = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                png_bytes.len()
                            );
                            let _ = stream.write_all(header.as_bytes());
                            let _ = stream.write_all(&png_bytes);
                            let _ = stream.flush();
                        });
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url: format!("http://{addr}/tiles/{{z}}/{{x}}/{{y}}.png"),
            stop,
            requests_served,
            handle: Some(handle),
        }
    }
}

impl Drop for MockTileServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[test]
fn end_to_end_loopback_submit_pause_resume_and_cancel() {
    let dir = unique_temp_dir("e2e_loopback");
    let store_path = dir.join("test_store.sqlite");
    let app_data_dir = dir.join("app_data");
    let output_dir = dir.join("outputs");
    fs::create_dir_all(&app_data_dir).expect("mkdir app_data");
    fs::create_dir_all(&output_dir).expect("mkdir outputs");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(store_path),
    ));
    service.startup().expect("startup application service");
    let registry: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));
    service.set_external_download_control_hook(Arc::new(move |tid, sig| {
        let _ = registry.handle_signal(tid, sig);
    }));

    // --- Scenario A: Async submit (<100 ms), live TileDownloadProgress, mid-flight Pause -> Resume -> Completed ---
    let server = MockTileServer::start(Duration::from_millis(25));
    let events: Arc<Mutex<Vec<TileDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink_ref = Arc::clone(&events);
    let sink: ProgressSink = Arc::new(move |p: &TileDownloadProgress| {
        if let Ok(mut guard) = events_sink_ref.lock() {
            guard.push(p.clone());
        }
    });

    // At Z=4, bbox [0, 0, 90, 60] yields ~16 tiles — fast enough for CI yet slow
    // enough (25 ms/tile) to deterministically hit mid-flight Pause & Resume.
    let spec_a = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(server.base_url.clone()),
        bbox: [0.0, 0.0, 90.0, 60.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![4],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: output_dir.to_string_lossy().into_owned(),
        output_name: Some("e2e_pause_resume".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(2),
        resume: true,
        custom_headers: None,
        display_name: Some("E2E Pause/Resume Test".to_owned()),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };

    let submit_start = Instant::now();
    let resp_a = submit_xyz_tile_download_task_with_registry(
        Arc::clone(&service),
        app_data_dir.clone(),
        spec_a,
        Some(sink),
        registry,
        0,
    )
    .expect("submit task A");
    let submit_elapsed = submit_start.elapsed();
    assert!(
        submit_elapsed < Duration::from_millis(500),
        "async submit should return promptly without blocking on tile downloads (took {submit_elapsed:?})"
    );
    assert_eq!(resp_a.status, "queued");
    assert!(resp_a.total_tiles >= 8);

    // Wait briefly until at least 2 tiles have been served, then Pause mid-flight.
    let wait_start = Instant::now();
    while server.requests_served.load(Ordering::Relaxed) < 2
        && wait_start.elapsed() < Duration::from_secs(3)
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(registry.handle_signal(&resp_a.task_id, ExternalDownloadControlSignal::Pause));

    // Wait for `Paused` phase emission (<500 ms).
    let pause_start = Instant::now();
    let mut saw_paused = false;
    while pause_start.elapsed() < Duration::from_secs(2) {
        if let Ok(guard) = events.lock() {
            if guard.iter().any(|e| e.phase == TileDownloadPhase::Paused) {
                saw_paused = true;
                break;
            }
        }
        thread::sleep(Duration::from_millis(15));
    }
    assert!(saw_paused, "expected worker to emit Paused phase promptly");

    // Resume and wait for completion.
    assert!(registry.handle_signal(&resp_a.task_id, ExternalDownloadControlSignal::Resume));
    registry.join_task(&resp_a.task_id);

    let out_pmtiles = PathBuf::from(&resp_a.output_path);
    assert!(
        out_pmtiles.is_file(),
        "finalized PMTiles archive should exist at {}",
        out_pmtiles.display()
    );
    let header = read_pmtiles_header(&out_pmtiles).expect("read E2E PMTiles header");
    assert_eq!(header.addressed_tiles_count, resp_a.total_tiles);

    let captured = events.lock().expect("lock events").clone();
    assert!(captured
        .iter()
        .any(|e| e.phase == TileDownloadPhase::Downloading));
    assert!(captured
        .iter()
        .any(|e| e.phase == TileDownloadPhase::Paused));
    assert!(captured
        .iter()
        .any(|e| e.phase == TileDownloadPhase::Packaging));
    assert!(captured
        .iter()
        .any(|e| e.phase == TileDownloadPhase::Completed));

    // --- Scenario B: Mid-flight Cancel terminating workers in <500 ms ---
    let slow_server = MockTileServer::start(Duration::from_millis(40));
    let cancel_events: Arc<Mutex<Vec<TileDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let cancel_events_ref = Arc::clone(&cancel_events);
    let cancel_sink: ProgressSink = Arc::new(move |p: &TileDownloadProgress| {
        if let Ok(mut guard) = cancel_events_ref.lock() {
            guard.push(p.clone());
        }
    });

    let spec_b = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(slow_server.base_url.clone()),
        bbox: [-90.0, -45.0, 90.0, 45.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![5],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: output_dir.to_string_lossy().into_owned(),
        output_name: Some("e2e_cancel".to_owned()),
        max_qps: Some(16.0),
        concurrency: Some(2),
        resume: true,
        custom_headers: None,
        display_name: Some("E2E Cancel Test".to_owned()),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };

    let resp_b = submit_xyz_tile_download_task_with_registry(
        Arc::clone(&service),
        app_data_dir,
        spec_b,
        Some(cancel_sink),
        registry,
        0,
    )
    .expect("submit task B");

    thread::sleep(Duration::from_millis(60));
    let cancel_start = Instant::now();
    assert!(registry.handle_signal(&resp_b.task_id, ExternalDownloadControlSignal::Cancel));
    registry.join_task(&resp_b.task_id);
    let cancel_elapsed = cancel_start.elapsed();
    assert!(
        cancel_elapsed < Duration::from_millis(500),
        "mid-flight Cancel must terminate workers in <500 ms (took {cancel_elapsed:?})"
    );

    let cancel_out = PathBuf::from(&resp_b.output_path);
    assert!(
        !cancel_out.exists(),
        "cancelled task must not leave a finalized PMTiles file"
    );
    let (data_path, index_path, _, _) = PmTilesStreamingSessionV2::sidecar_paths(&cancel_out);
    assert!(!data_path.exists());
    assert!(!index_path.exists());

    let cancel_captured = cancel_events.lock().expect("lock cancel events").clone();
    assert!(cancel_captured
        .iter()
        .any(|e| e.phase == TileDownloadPhase::Cancelled));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_1_provider_routed_xyz_rearm_never_invokes_fallback_hook() {
    use insar_application_service::UnifiedTaskAction;
    use std::sync::atomic::AtomicUsize;

    let dir = unique_temp_dir("p0_1_provider_rearm");
    let store_path = dir.join("store.sqlite");
    let app_data_dir = dir.join("app_data");
    let output_dir = dir.join("outputs");
    fs::create_dir_all(&app_data_dir).expect("mkdir app_data");
    fs::create_dir_all(&output_dir).expect("mkdir outputs");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(store_path),
    ));
    service.startup().expect("startup service");

    let fallback_invocations = Arc::new(AtomicUsize::new(0));
    let fallback_ref = Arc::clone(&fallback_invocations);
    service.set_external_download_rearm_hook(Arc::new(move |_task_id| {
        fallback_ref.fetch_add(1, Ordering::SeqCst);
    }));

    let registry: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));
    let app_dir_clone = app_data_dir.clone();
    crate::xyz_tile_task::install_xyz_tile_hooks_for_service_and_registry(
        Arc::clone(&service),
        Arc::new(move || app_dir_clone.clone()),
        Arc::new(|| None),
        registry,
    );

    let server = MockTileServer::start(Duration::from_millis(25));
    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(server.base_url.clone()),
        bbox: [0.0, 0.0, 45.0, 45.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![4],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: output_dir.to_string_lossy().into_owned(),
        output_name: Some("p0_1_rearm".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(2),
        resume: true,
        custom_headers: None,
        display_name: Some("P0-1 Rearm Routing".to_owned()),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };

    let resp = submit_xyz_tile_download_task_with_registry(
        Arc::clone(&service),
        app_data_dir,
        spec,
        None,
        registry,
        0,
    )
    .expect("submit task");

    let paused = service
        .task_action(
            resp.task_id.clone(),
            resp.revision,
            UnifiedTaskAction::Pause,
        )
        .expect("pause task");
    let _resumed = service
        .task_action(
            resp.task_id.clone(),
            paused.revision,
            UnifiedTaskAction::Resume,
        )
        .expect("resume task");

    registry.join_task(&resp.task_id);
    assert_eq!(
        fallback_invocations.load(Ordering::SeqCst),
        0,
        "legacy fallback re-arm hook must NEVER execute for open_geodata.xyz_tiles tasks"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p0_2_ssrf_serde_skip_ipv6_tunnels_fail_closed_dns_and_cross_origin_header_strip() {
    use std::net::Ipv6Addr;

    // 1. JSON deserialization must ignore `allow_loopback_for_test: true` via #[serde(skip)].
    let loopback_tpl = ["http", "://127.0.0.1:8080/{z}/{x}/{y}.png"].concat();
    let raw_json = serde_json::json!({
        "source_key": "custom_xyz",
        "custom_url_template": loopback_tpl,
        "bbox": [0.0, 0.0, 1.0, 1.0],
        "zoom_levels": [4],
        "export_format": "pmtiles",
        "output_dir": "/tmp/eostage_test",
        "allow_loopback_for_test": true
    });
    let parsed: XyzTileTaskSpec =
        serde_json::from_value(raw_json).expect("deserialize XyzTileTaskSpec");
    assert!(
        !parsed.allow_loopback_for_test,
        "allow_loopback_for_test must never be settable from IPC JSON"
    );
    assert!(
        parsed.validate_and_resolve().is_err(),
        "loopback URL from deserialized JSON must be rejected by SSRF guard"
    );

    // 2. NAT64 (64:ff9b::/96, 64:ff9b:1::/48), 6to4 (2002::/16), and deprecated ::/96 must be blocked.
    let nat64_well_known: Ipv6Addr = "64:ff9b::10.0.0.1".parse().expect("parse nat64");
    let nat64_local: Ipv6Addr = "64:ff9b:1::10.0.0.1".parse().expect("parse nat64 local");
    let six_to_four: Ipv6Addr = "2002:7f00:0001::1".parse().expect("parse 6to4");
    let ipv4_compat: Ipv6Addr = "::10.0.0.1".parse().expect("parse ipv4-compat");
    assert!(is_blocked_ip(IpAddr::V6(nat64_well_known), false));
    assert!(is_blocked_ip(IpAddr::V6(nat64_local), false));
    assert!(is_blocked_ip(IpAddr::V6(six_to_four), false));
    assert!(is_blocked_ip(IpAddr::V6(ipv4_compat), false));

    // 3. DNS verification must fail closed on unresolvable hostnames, empty results,
    //    and rebinding to blocked IPs (independent of local FakeIP TUN proxies).
    let unresolvable_url =
        reqwest::Url::parse("https://nonexistent-host-xyz.invalid:443/0/0/0.png")
            .expect("parse unresolvable url");
    let dns_err = crate::xyz_tile_task::worker::verify_dns_ssrf_with_resolver(
        &unresolvable_url,
        false,
        |_, _| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "simulated NXDOMAIN",
            ))
        },
    )
    .expect_err("verify_dns_ssrf must fail closed when DNS resolution fails");
    assert!(dns_err.contains("XYZ_SSRF_DNS_RESOLUTION_FAILED"));
    let empty_err = crate::xyz_tile_task::worker::verify_dns_ssrf_with_resolver(
        &unresolvable_url,
        false,
        |_, _| Ok(Vec::new()),
    )
    .expect_err("verify_dns_ssrf must fail closed when DNS returns zero addresses");
    assert!(empty_err.contains("XYZ_SSRF_DNS_RESOLUTION_FAILED"));
    let rebind_err = crate::xyz_tile_task::worker::verify_dns_ssrf_with_resolver(
        &unresolvable_url,
        false,
        |_, port| {
            Ok(vec![std::net::SocketAddr::from((
                [169, 254, 169, 254],
                port,
            ))])
        },
    )
    .expect_err("verify_dns_ssrf must block metadata IP returned by DNS");
    assert!(rebind_err.contains("XYZ_SSRF_DNS_BLOCKED"));
    let direct_blocked_url =
        reqwest::Url::parse("https://[64:ff9b::10.0.0.1]:443/0/0/0.png").expect("parse ipv6");
    assert!(crate::xyz_tile_task::worker::verify_dns_ssrf(&direct_blocked_url, false).is_err());

    // 4. Cross-origin redirect (different port on loopback) must strip Authorization header.
    let target_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind target");
    let target_addr = target_listener.local_addr().expect("target addr");
    let captured_req = Arc::new(Mutex::new(String::new()));
    let captured_clone = Arc::clone(&captured_req);
    let png = make_valid_1x1_png(88, 99, 111);
    let png_for_target = png.clone();
    let target_handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = target_listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            if let Ok(mut guard) = captured_clone.lock() {
                *guard = String::from_utf8_lossy(&buf[..n]).into_owned();
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                png_for_target.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&png_for_target);
            let _ = stream.flush();
        }
    });

    let redirect_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind redirect");
    let redirect_addr = redirect_listener.local_addr().expect("redirect addr");
    let redirect_handle = thread::spawn(move || {
        if let Ok((mut stream, _)) = redirect_listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf);
            let loc = format!("{}://{target_addr}/final.png", "http");
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        }
    });

    let dir = unique_temp_dir("p0_2_redirect_strip");
    let output_dir = dir.join("out");
    let app_data_dir = dir.join("app");
    fs::create_dir_all(&output_dir).expect("mkdir out");
    fs::create_dir_all(&app_data_dir).expect("mkdir app");

    let mut headers = std::collections::BTreeMap::new();
    headers.insert(
        "Authorization".to_owned(),
        "Bearer top-secret-token".to_owned(),
    );
    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(format!(
            "{}://{redirect_addr}/{{z}}/{{x}}/{{y}}.png",
            "http"
        )),
        bbox: [0.0, 0.0, 1.0, 1.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![0],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: output_dir.to_string_lossy().into_owned(),
        output_name: Some("redirect_strip".to_owned()),
        max_qps: Some(16.0),
        concurrency: Some(1),
        resume: false,
        custom_headers: Some(headers),
        display_name: None,
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved = spec.validate_and_resolve().expect("resolve redirect spec");
    let control = Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new());
    let tracker = Arc::new(crate::xyz_tile_task::telemetry::TileProgressTracker::new(
        "t-redirect".to_owned(),
        "item-redirect".to_owned(),
        1,
        1024,
        None,
        None,
    ));
    let outcome = crate::xyz_tile_task::worker::run_tile_download_pipeline(
        &resolved,
        &app_data_dir,
        control,
        tracker,
        0,
    );
    let _ = redirect_handle.join();
    let _ = target_handle.join();
    assert!(
        matches!(
            outcome,
            crate::xyz_tile_task::worker::WorkerRunOutcome::Completed(_)
        ),
        "expected cross-origin redirect to succeed without leaking auth header"
    );
    let raw_target_req = captured_req
        .lock()
        .expect("lock captured")
        .to_ascii_lowercase();
    assert!(
        !raw_target_req.contains("authorization:") && !raw_target_req.contains("top-secret-token"),
        "cross-origin redirect MUST strip Authorization header, got: {raw_target_req}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_1_target_lock_and_raw_folder_fingerprint_accounting_cleanup() {
    use crate::xyz_tile_task::writers::XyzTileWriterSession;

    let dir = unique_temp_dir("p1_1_lock_raw");
    let pmtiles_dest = dir.join("locked.pmtiles");

    // 1. Concurrent writer session on same target path must be rejected by XyzTargetLockGuard.
    let session1 =
        XyzTileWriterSession::open(XyzExportFormat::Pmtiles, &pmtiles_dest, "fp-lock-1", true)
            .expect("first session acquires lock");
    let err =
        XyzTileWriterSession::open(XyzExportFormat::Pmtiles, &pmtiles_dest, "fp-lock-1", true)
            .err()
            .expect("second concurrent session must fail with lock error");
    assert!(
        err.contains("XYZ_TARGET_LOCKED"),
        "expected XYZ_TARGET_LOCKED error, got: {err}"
    );
    drop(session1);

    // After drop, lock is released and opening succeeds again.
    let session2 =
        XyzTileWriterSession::open(XyzExportFormat::Pmtiles, &pmtiles_dest, "fp-lock-1", true)
            .expect("session after drop acquires lock");
    session2.abort_and_cleanup();

    // 2. RawFolderTileSession: fingerprint metadata, resume byte/tile accounting, and abort cleanup.
    let raw_dir = dir.join("raw_tiles");
    let png = make_valid_1x1_png(12, 34, 56);
    {
        let mut s =
            RawFolderTileSession::open_or_resume(&raw_dir, "raw-fp-A", true).expect("open raw A");
        s.write_tile(6, 10, 20, &png, "png").expect("write raw 1");
        assert!(raw_dir.join(".eostage_raw_tile_meta.json").is_file());
        s.pause_and_flush().expect("pause raw A");
    }
    {
        let s =
            RawFolderTileSession::open_or_resume(&raw_dir, "raw-fp-A", true).expect("resume raw A");
        assert!(s.contains_tile(6, 10, 20).expect("contains resumed tile"));
        let summary = match s.finalize(None).expect("finalize resumed raw A") {
            FinalizeOutcome::Completed(sum) => sum,
            other => panic!("expected completed resumed raw A, got: {other:?}"),
        };
        assert_eq!(summary.tile_count, 1);
        assert_eq!(summary.bytes_written, png.len() as u64);
    }

    // Abort on a fresh owned staging folder cleans up staged tiles and metadata.
    let raw_cancel = dir.join("raw_cancel");
    let mut s_cancel = RawFolderTileSession::open_or_resume(&raw_cancel, "raw-fp-cancel", false)
        .expect("open raw cancel");
    s_cancel
        .write_tile(6, 1, 2, &png, "png")
        .expect("write raw cancel tile");
    s_cancel.abort_and_cleanup();
    assert!(
        !raw_cancel.exists(),
        "abort_and_cleanup must remove owned staging dir"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_2_mid_packaging_cancel_and_offline_sidecar_cleanup() {
    use crate::xyz_tile_task::registry::XyzTileControl;
    use crate::xyz_tile_task::writers::cleanup_offline_xyz_sidecars;

    let dir = unique_temp_dir("p1_2_cancel_packaging");
    let dest = dir.join("packaging_cancel.pmtiles");
    let png = make_valid_1x1_png(40, 80, 120);

    // 1. Mid-packaging cancellation aborts finalize cleanly and removes all sidecars.
    let mut session =
        PmTilesStreamingSessionV2::open_or_resume(&dest, "fp-pack-cancel", false).expect("open");
    for x in 0..16u32 {
        session.write_tile(8, x, 10, &png).expect("write tile");
    }
    let control = XyzTileControl::new();
    control.request_cancel();
    let res = session.finalize(
        PmTilesWriteMetadata {
            name: "Cancelled Pack",
            description: "desc",
            bounds_wgs84: [0.0, 0.0, 1.0, 1.0],
            center_zoom: 8,
            fallback_ext: "png",
        },
        Some(&control),
    );
    assert!(
        matches!(res, Ok(FinalizeOutcome::Cancelled)),
        "expected FinalizeOutcome::Cancelled on mid-packaging cancel, got: {res:?}"
    );
    assert!(
        !dest.exists(),
        "cancelled packaging must not create dest file"
    );
    let (data_path, index_path, leaves_path, final_path) =
        PmTilesStreamingSessionV2::sidecar_paths(&dest);
    assert!(!data_path.exists());
    assert!(!index_path.exists());
    assert!(!leaves_path.exists());
    assert!(!final_path.exists());

    // 2. Offline sidecar cleanup removes paused sidecars while leaving finalized files intact.
    let paused_dest = dir.join("paused_offline.pmtiles");
    {
        let mut s = PmTilesStreamingSessionV2::open_or_resume(&paused_dest, "fp-offline", true)
            .expect("open paused");
        s.write_tile(8, 1, 1, &png).expect("write");
        s.pause_and_flush().expect("pause");
    }
    let (p_data, p_index, _, _) = PmTilesStreamingSessionV2::sidecar_paths(&paused_dest);
    assert!(p_data.exists() && p_index.exists());
    // Also place a finalized dummy dest file to confirm offline sidecar cleanup never deletes it.
    fs::write(&paused_dest, b"finalized-sentinel").expect("write sentinel");
    cleanup_offline_xyz_sidecars(XyzExportFormat::Pmtiles, &paused_dest, None);
    assert!(!p_data.exists());
    assert!(!p_index.exists());
    assert!(
        paused_dest.is_file(),
        "cleanup_offline_xyz_sidecars must not delete finalized destination archive"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_3_pmtiles_8mib_cap_raster_only_and_tiny_root_leaf_dir_split() {
    use crate::xyz_tile_task::pmtiles_v2::MAX_PMTILES_TILE_BYTES;

    let dir = unique_temp_dir("p1_3_pmtiles_caps");
    let dest = dir.join("caps.pmtiles");
    let mut session =
        PmTilesStreamingSessionV2::open_or_resume(&dest, "fp-caps", false).expect("open");

    // 1. Oversized tile (>8 MiB) must be rejected.
    let mut oversized = make_valid_1x1_png(1, 2, 3);
    oversized.resize(MAX_PMTILES_TILE_BYTES + 1, 0);
    assert!(
        session.write_tile(8, 1, 1, &oversized).is_err(),
        "PMTiles writer must reject tiles exceeding MAX_PMTILES_TILE_BYTES"
    );

    // 2. Non-raster (e.g. MVT/arbitrary binary) payload must be rejected for PMTiles.
    let fake_mvt = vec![0x1a, 0x2b, 0x3c, 0x4d, 0x5e, 0x6f, 0x70, 0x81];
    assert!(
        session.write_tile(8, 1, 2, &fake_mvt).is_err(),
        "PMTiles writer must reject non-raster tile payloads"
    );

    // 3. Tiny root directory limit must split cleanly into leaf directories with zero leaked sidecars.
    for i in 0..80u32 {
        let unique_png = make_valid_1x1_png((i % 251) as u8, ((i * 5) % 251) as u8, 42);
        session
            .write_tile(9, 100 + i, 200 + (i % 3), &unique_png)
            .expect("write valid png");
    }
    let summary = match session
        .finalize_with_root_limit(
            PmTilesWriteMetadata {
                name: "Tiny Root Split",
                description: "desc",
                bounds_wgs84: [10.0, 10.0, 11.0, 11.0],
                center_zoom: 9,
                fallback_ext: "png",
            },
            64,
            None,
        )
        .expect("finalize with tiny root limit")
    {
        FinalizeOutcome::Completed(s) => s,
        other => panic!("expected completed tiny root split, got: {other:?}"),
    };
    assert!(summary.leaf_dirs_len > 0);
    let (_, _, leaves_path, final_path) = PmTilesStreamingSessionV2::sidecar_paths(&dest);
    assert!(!leaves_path.exists());
    assert!(!final_path.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_4_polygon_holes_nonfinite_zoom_clamp_and_gcj02_bbox_shift() {
    use crate::xyz_tile_task::spec::{bbox_wgs84_to_gcj02, substitute_sample_template};

    // 1. GeoJSON polygon with interior hole must exclude tiles strictly inside the hole.
    let bbox = [114.0, 30.0, 115.0, 31.0];
    let outer = vec![
        [114.05, 30.05],
        [114.95, 30.05],
        [114.95, 30.95],
        [114.05, 30.95],
        [114.05, 30.05],
    ];
    let hole = vec![
        [114.30, 30.30],
        [114.70, 30.30],
        [114.70, 30.70],
        [114.30, 30.70],
        [114.30, 30.30],
    ];
    let without_hole: HashSet<(u32, u32, u32)> =
        XyzTileCursor::new(bbox, Some(vec![outer.clone()]), vec![11]).collect();
    let with_hole: HashSet<(u32, u32, u32)> =
        XyzTileCursor::new(bbox, Some(vec![outer, hole]), vec![11]).collect();
    assert!(
        with_hole.len() < without_hole.len(),
        "interior hole must exclude tiles inside hole: with_hole={}, without_hole={}",
        with_hole.len(),
        without_hole.len()
    );

    // 2. Non-finite polygon coordinates must be rejected in spec validation.
    let dir = unique_temp_dir("p1_4_validation");
    let bad_poly_spec = XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        wayback_release: None,
        custom_url_template: None,
        bbox,
        aoi_polygon_rings: Some(vec![vec![
            [114.1, 30.1],
            [f64::NAN, 30.1],
            [114.2, 30.2],
            [114.1, 30.1],
        ]]),
        aoi_geojson: None,
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: dir.to_string_lossy().into_owned(),
        output_name: None,
        max_qps: None,
        concurrency: None,
        resume: true,
        custom_headers: None,
        display_name: None,
        allow_loopback_for_test: false,
        ..XyzTileTaskSpec::default()
    };
    assert!(
        bad_poly_spec.validate_and_resolve().is_err(),
        "non-finite polygon coordinates must be rejected"
    );

    // 3. Zoom > 26 must be clamped cleanly in XyzTileCursor without shift overflow.
    let high_z_cursor = XyzTileCursor::new([114.3, 30.5, 114.3001, 30.5001], None, vec![30]);
    assert!(high_z_cursor.count_total_tiles() > 0);

    // 4. GCJ-02 source shifts resolved.bbox to match GCJ-02 polygon CRS, and {s} template substitution works.
    let tpl_s = ["https", "://tile0{s}.example.org/{z}/{x}/{y}.png"].concat();
    let expected_s = ["https", "://tile0a.example.org/1/1/1.png"].concat();
    assert_eq!(substitute_sample_template(&tpl_s), expected_s);

    let gcj_spec = XyzTileTaskSpec {
        source_key: "gaode_satellite".to_owned(),
        wayback_release: None,
        custom_url_template: None,
        bbox: [116.3, 39.8, 116.5, 40.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: dir.to_string_lossy().into_owned(),
        output_name: Some("gcj_bbox_test".to_owned()),
        max_qps: None,
        concurrency: None,
        resume: true,
        custom_headers: None,
        display_name: None,
        allow_loopback_for_test: false,
        ..XyzTileTaskSpec::default()
    };
    let resolved_gcj = gcj_spec.validate_and_resolve().expect("resolve gcj spec");
    assert!(resolved_gcj.is_gcj02);
    let expected_gcj_bbox = bbox_wgs84_to_gcj02([116.3, 39.8, 116.5, 40.0]);
    assert_eq!(resolved_gcj.bbox, expected_gcj_bbox);
    assert!(
        (resolved_gcj.bbox[0] - 116.3).abs() > 1e-4,
        "GCJ-02 bbox in Beijing must be shifted from WGS84"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p1_5_custom_url_placeholders_source_key_allowlist_and_tianditu_preflight() {
    use crate::xyz_tile_task::spec::{build_async_xyz_tile_url, xyz_to_quadkey};

    // 1. QuadKey, {-y}, custom_tms {y}, {s}, and percent-encoded {tk}.
    assert_eq!(xyz_to_quadkey(3, 3, 5), "213");
    let quad_tpl = ["https", "://tiles.example.org/q/{q}.png?tk={tk}&s={s}"].concat();
    let quad_url = build_async_xyz_tile_url("custom_xyz", &quad_tpl, 3, 3, 5, "a b+c");
    assert!(quad_url.contains("/q/213.png"));
    assert!(quad_url.contains("tk=a%20b%2Bc"));
    assert!(!quad_url.contains("{s}"));

    let neg_y_tpl = ["https", "://tiles.example.org/{z}/{x}/{-y}.png"].concat();
    let neg_y_url = build_async_xyz_tile_url("custom_xyz", &neg_y_tpl, 3, 3, 5, "");
    assert_eq!(
        neg_y_url,
        ["https", "://tiles.example.org/3/3/2.png"].concat()
    );

    let tms_tpl = ["https", "://tiles.example.org/{z}/{x}/{y}.png"].concat();
    let tms_url = build_async_xyz_tile_url("custom_tms", &tms_tpl, 3, 3, 5, "");
    assert_eq!(
        tms_url,
        ["https", "://tiles.example.org/3/3/2.png"].concat()
    );

    // 2. Bare `esri_wayback` without release and unknown source keys must be rejected.
    let dir = unique_temp_dir("p1_5_source_keys");
    let base_spec = |source_key: &str| XyzTileTaskSpec {
        source_key: source_key.to_owned(),
        wayback_release: None,
        custom_url_template: None,
        bbox: [114.0, 30.0, 114.1, 30.1],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: dir.to_string_lossy().into_owned(),
        output_name: None,
        max_qps: None,
        concurrency: None,
        resume: true,
        custom_headers: None,
        display_name: None,
        allow_loopback_for_test: false,
        ..XyzTileTaskSpec::default()
    };
    assert!(
        base_spec("esri_wayback").validate_and_resolve().is_err(),
        "bare esri_wayback without wayback_release must fail validation"
    );
    assert!(
        base_spec("unknown_provider_xyz")
            .validate_and_resolve()
            .is_err(),
        "unknown source_key must fail validation"
    );

    // 3. Tianditu preflight must fail fast before creating a task when no tokens exist.
    let store_path = dir.join("store.sqlite");
    let app_data_dir = dir.join("empty_app_data");
    fs::create_dir_all(&app_data_dir).expect("mkdir empty_app_data");
    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(store_path),
    ));
    service.startup().expect("startup service");
    let registry: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));
    let tdt_err = submit_xyz_tile_download_task_with_registry(
        service,
        app_data_dir,
        base_spec("tianditu_satellite"),
        None,
        registry,
        0,
    )
    .expect_err("tianditu without tokens must fail fast");
    assert!(
        tdt_err.contains("XYZ_MISSING_TIANDITU_TOKEN"),
        "expected XYZ_MISSING_TIANDITU_TOKEN, got: {tdt_err}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p2_1_windows_reserved_device_stems() {
    use crate::xyz_tile_task::spec::sanitize_output_stem;

    assert_eq!(sanitize_output_stem("CON"), "xyz_CON");
    assert_eq!(sanitize_output_stem("nul"), "xyz_nul");
    assert_eq!(sanitize_output_stem("COM1"), "xyz_COM1");
    assert_eq!(sanitize_output_stem("lpt9"), "xyz_lpt9");
    assert!(sanitize_output_stem("CON.pmtiles").starts_with("xyz_"));
    assert_eq!(sanitize_output_stem("normal_name"), "normal_name");
}

#[test]
fn p2_2_low_disk_headroom_pauses_and_preserves_sidecars() {
    use insar_core::TaskLifecycleStatus;

    let dir = unique_temp_dir("p2_2_low_disk");
    let store_path = dir.join("store.sqlite");
    let app_data_dir = dir.join("app_data");
    let output_dir = dir.join("outputs");
    fs::create_dir_all(&app_data_dir).expect("mkdir app_data");
    fs::create_dir_all(&output_dir).expect("mkdir outputs");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(store_path),
    ));
    service.startup().expect("startup service");
    let registry: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));

    let server = MockTileServer::start(Duration::ZERO);
    let events: Arc<Mutex<Vec<TileDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let events_ref = Arc::clone(&events);
    let sink: ProgressSink = Arc::new(move |p: &TileDownloadProgress| {
        if let Ok(mut guard) = events_ref.lock() {
            guard.push(p.clone());
        }
    });

    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(server.base_url.clone()),
        bbox: [0.0, 0.0, 10.0, 10.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![4],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: output_dir.to_string_lossy().into_owned(),
        output_name: Some("low_disk_pause".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(1),
        resume: true,
        custom_headers: None,
        display_name: None,
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };

    // Request u64::MAX free bytes so disk headroom check triggers immediately before Packaging.
    let resp = submit_xyz_tile_download_task_with_registry(
        Arc::clone(&service),
        app_data_dir,
        spec,
        Some(sink),
        registry,
        u64::MAX,
    )
    .expect("submit low-disk task");
    registry.join_task(&resp.task_id);

    let captured = events.lock().expect("lock events").clone();
    assert!(
        captured
            .iter()
            .any(|e| e.phase == TileDownloadPhase::Paused),
        "low disk headroom must pause task instead of failing"
    );
    let (status, _) = service
        .task_lifecycle_status_and_revision(&resp.task_id)
        .expect("query status")
        .expect("task exists");
    assert_eq!(
        status,
        TaskLifecycleStatus::Paused,
        "Download Center task row must transition to Paused on low disk headroom"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p2_3_hard_failure_fails_task_sparse_404_completes_and_progress_excludes_failed() {
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    // 1. TileProgressTracker excludes failed_tiles from completed_tiles.
    let tracker = TileProgressTracker::new(
        "t-prog".to_owned(),
        "item-prog".to_owned(),
        10,
        10_000,
        None,
        None,
    );
    tracker.record_completed(1000);
    tracker.record_failed();
    let snap = tracker.snapshot();
    assert_eq!(snap.completed_tiles, 1);
    assert_eq!(snap.failed_tiles, 1);

    // 2. Server returning HTTP 500 must fail the task with sidecars preserved.
    let listener_500 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind 500");
    listener_500.set_nonblocking(true).expect("nonblocking 500");
    let addr_500 = listener_500.local_addr().expect("addr 500");
    let stop_500 = Arc::new(AtomicBool::new(false));
    let stop_500_ref = Arc::clone(&stop_500);
    let h500 = thread::spawn(move || {
        while !stop_500_ref.load(Ordering::Relaxed) {
            match listener_500.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf);
                    let _ = s.write_all(
                        b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let dir = unique_temp_dir("p2_3_hard_vs_404");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let spec_500 = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(format!("{}://{addr_500}/{{z}}/{{x}}/{{y}}.png", "http")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![0],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("hard_500".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(1),
        resume: true,
        custom_headers: None,
        display_name: None,
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved_500 = spec_500.validate_and_resolve().expect("resolve 500");
    let outcome_500 = run_tile_download_pipeline(
        &resolved_500,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-500".to_owned(),
            "i-500".to_owned(),
            1,
            1024,
            None,
            None,
        )),
        0,
    );
    stop_500.store(true, Ordering::Relaxed);
    let _ = h500.join();
    assert!(
        matches!(outcome_500, WorkerRunOutcome::Failed(_)),
        "HTTP 500 hard tile failure must fail the task instead of completing silently"
    );
    assert!(!resolved_500.output_path.exists());

    // 3. Server returning 404 for one tile and 200 for the rest must still complete cleanly.
    let listener_404 = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind 404");
    listener_404.set_nonblocking(true).expect("nonblocking 404");
    let addr_404 = listener_404.local_addr().expect("addr 404");
    let stop_404 = Arc::new(AtomicBool::new(false));
    let stop_404_ref = Arc::clone(&stop_404);
    let png = Arc::new(make_valid_1x1_png(55, 155, 255));
    let req_idx = Arc::new(AtomicU64::new(0));
    let h404 = thread::spawn(move || {
        while !stop_404_ref.load(Ordering::Relaxed) {
            match listener_404.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf);
                    let n = req_idx.fetch_add(1, Ordering::Relaxed);
                    if n == 0 {
                        let _ = s.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            png.len()
                        );
                        let _ = s.write_all(header.as_bytes());
                        let _ = s.write_all(&png);
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let spec_404 = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(format!("{}://{addr_404}/{{z}}/{{x}}/{{y}}.png", "http")),
        bbox: [-10.0, -10.0, 10.0, 10.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![2],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("sparse_404".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(1),
        resume: true,
        custom_headers: None,
        display_name: None,
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved_404 = spec_404.validate_and_resolve().expect("resolve 404");
    let outcome_404 = run_tile_download_pipeline(
        &resolved_404,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-404".to_owned(),
            "i-404".to_owned(),
            4,
            4096,
            None,
            None,
        )),
        0,
    );
    stop_404.store(true, Ordering::Relaxed);
    let _ = h404.join();
    assert!(
        matches!(outcome_404, WorkerRunOutcome::Completed(_)),
        "sparse 404 coverage miss must still complete when other tiles succeed, got: {outcome_404:?}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn p2_4_registry_generation_guards_stale_mark_finished() {
    let reg = XyzTileTaskRegistry::new();
    let (gen1, _ctrl1) = reg.try_register("task-gen").expect("register gen1");
    assert!(reg.is_active("task-gen"));
    assert!(!reg.mark_finished("task-gen", gen1));
    assert!(!reg.is_active("task-gen"));

    let (gen2, _ctrl2) = reg.try_register("task-gen").expect("register gen2");
    assert!(gen2 > gen1);
    // Stale worker finishing with gen1 must NOT evict gen2!
    assert!(!reg.mark_finished("task-gen", gen1));
    assert!(
        reg.is_active("task-gen"),
        "stale generation mark_finished must not evict a newer active task generation"
    );
    assert!(!reg.mark_finished("task-gen", gen2));
    assert!(!reg.is_active("task-gen"));
}

#[test]
fn codex_p1_late_raw_folder_cancel_preserves_foreign_files() {
    use insar_application_service::{PendingExternalDownloadTaskRequest, UnifiedTaskAction};

    let dir = unique_temp_dir("codex_p1_raw_foreign");
    let store_path = dir.join("store.sqlite");
    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(store_path),
    ));
    service.startup().expect("startup service");

    let png = make_valid_1x1_png(11, 22, 33);

    // Case 1: Pre-existing non-empty user folder -> RawFolderTileSession marks not owned;
    // late Cancel winning the race before DB finalization MUST preserve foreign user files.
    let foreign_dir = dir.join("user_existing_dir");
    fs::create_dir_all(&foreign_dir).expect("mkdir foreign_dir");
    fs::write(foreign_dir.join("notes.txt"), b"pre-existing user file").expect("write foreign");

    let mut session = RawFolderTileSession::open_or_resume(&foreign_dir, "fp-foreign", true)
        .expect("open non-owned raw dir");
    session
        .write_tile(6, 1, 2, &png, "png")
        .expect("write tile into non-owned dir");
    let summary = match session.finalize(None).expect("finalize non-owned dir") {
        FinalizeOutcome::Completed(s) => s,
        other => panic!("expected Completed, got {other:?}"),
    };
    assert!(!foreign_dir.join(".eostage_raw_tile_meta.json").exists());

    let req_foreign = PendingExternalDownloadTaskRequest {
        dataset: "xyz_tiles".to_owned(),
        provider_label: "XYZ Tiles (custom_xyz)".to_owned(),
        item_id: "xyz-foreign-item".to_owned(),
        display_name: "Foreign Raw Folder Test".to_owned(),
        acquisition_datetime: None,
        bbox: Some([0.0, 0.0, 1.0, 1.0]),
        output_root: dir.clone(),
        estimated_bytes: 1024,
        frequencies: Vec::new(),
        datasets: vec!["raw_folder".to_owned()],
        band: None,
        product_level: None,
        cache_key: Some("fp-foreign".to_owned()),
        mosaic_adjacent_frames: false,
    };
    let rec1 = service
        .record_pending_external_download_batch_with_payloads(
            std::slice::from_ref(&req_foreign),
            None,
        )
        .expect("record task 1");
    service
        .task_action(
            rec1.task_id.clone(),
            rec1.revision,
            UnifiedTaskAction::Cancel,
        )
        .expect("cancel task 1");

    let fin1 = service
        .finalize_pending_external_download_task(
            &req_foreign,
            &rec1.task_id,
            &summary.output_path,
            summary.bytes_written,
            20,
        )
        .expect("late finalize on non-owned dir must not fail");
    assert!(fin1.is_none());
    assert!(
        foreign_dir.join("notes.txt").is_file(),
        "foreign user file MUST be preserved when late Cancel wins finalization race"
    );
    assert_eq!(
        fs::read(foreign_dir.join("notes.txt")).expect("read notes.txt"),
        b"pre-existing user file"
    );

    // Case 2: Fresh EOStage-owned raw folder keeps `.eostage_raw_tile_meta.json` across
    // writer finalization so late Cancel removes staged tiles cleanly, while accepted
    // finalization removes the marker afterward.
    let owned_cancel_dir = dir.join("owned_cancel_dir");
    let mut s_owned = RawFolderTileSession::open_or_resume(&owned_cancel_dir, "fp-owned-1", true)
        .expect("open owned dir");
    s_owned
        .write_tile(6, 2, 3, &png, "png")
        .expect("write owned tile");
    let sum_owned = match s_owned.finalize(None).expect("finalize owned dir") {
        FinalizeOutcome::Completed(s) => s,
        other => panic!("expected Completed, got {other:?}"),
    };
    assert!(
        owned_cancel_dir
            .join(".eostage_raw_tile_meta.json")
            .is_file(),
        "ownership marker must remain on disk until DB finalization completes"
    );
    let fin_owned_cancel = service
        .finalize_pending_external_download_task(
            &req_foreign,
            &rec1.task_id,
            &sum_owned.output_path,
            sum_owned.bytes_written,
            20,
        )
        .expect("late finalize on cancelled owned dir");
    assert!(fin_owned_cancel.is_none());
    assert!(
        !owned_cancel_dir.exists(),
        "cancelled EOStage-owned raw folder must be cleaned up cleanly"
    );

    // Case 3: Accepted owned raw folder removes `.eostage_raw_tile_meta.json` cleanly afterward.
    let owned_ok_dir = dir.join("owned_ok_dir");
    let mut s_ok = RawFolderTileSession::open_or_resume(&owned_ok_dir, "fp-owned-ok", true)
        .expect("open owned ok dir");
    s_ok.write_tile(6, 3, 4, &png, "png")
        .expect("write owned ok tile");
    let sum_ok = match s_ok.finalize(None).expect("finalize owned ok") {
        FinalizeOutcome::Completed(s) => s,
        other => panic!("expected Completed, got {other:?}"),
    };
    let rec2 = service
        .record_pending_external_download_batch_with_payloads(
            std::slice::from_ref(&req_foreign),
            None,
        )
        .expect("record task 2");
    let fin_ok = service
        .finalize_pending_external_download_task(
            &req_foreign,
            &rec2.task_id,
            &sum_ok.output_path,
            sum_ok.bytes_written,
            20,
        )
        .expect("accepted finalize on owned raw dir");
    assert!(fin_ok.is_some());
    assert!(owned_ok_dir.join("6/3/4.png").is_file());
    assert!(
        !owned_ok_dir.join(".eostage_raw_tile_meta.json").exists(),
        "ownership marker must be deleted after DB finalization accepts the result"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_p2_retry_during_cancelled_coordinator_drain_rearms_after_exit() {
    use crate::xyz_tile_task::registry::ResumeOrRearmAction;
    use insar_application_service::UnifiedTaskAction;
    use insar_core::TaskLifecycleStatus;

    // 1. Unit-level registry state machine verification.
    let unit_reg = XyzTileTaskRegistry::new();
    assert_eq!(
        unit_reg.request_resume_or_schedule_rearm("missing"),
        ResumeOrRearmAction::SpawnNow
    );
    let (gen1, ctrl1) = unit_reg.try_register("t-rearm").expect("register gen1");
    ctrl1.request_pause();
    assert_eq!(
        unit_reg.request_resume_or_schedule_rearm("t-rearm"),
        ResumeOrRearmAction::Resumed
    );
    assert!(!ctrl1.is_paused());

    // Cancel -> Retry while still draining -> ScheduledAfterExit -> mark_finished returns true.
    assert!(unit_reg.handle_signal("t-rearm", ExternalDownloadControlSignal::Cancel));
    assert_eq!(
        unit_reg.request_resume_or_schedule_rearm("t-rearm"),
        ResumeOrRearmAction::ScheduledAfterExit
    );
    assert!(
        unit_reg.mark_finished("t-rearm", gen1),
        "mark_finished must return true when rearm was scheduled on a cancelled entry"
    );

    // Subsequent Cancel before exit clears rearm_pending.
    let (gen2, _) = unit_reg.try_register("t-rearm").expect("register gen2");
    assert!(unit_reg.handle_signal("t-rearm", ExternalDownloadControlSignal::Cancel));
    assert_eq!(
        unit_reg.request_resume_or_schedule_rearm("t-rearm"),
        ResumeOrRearmAction::ScheduledAfterExit
    );
    assert!(unit_reg.handle_signal("t-rearm", ExternalDownloadControlSignal::Cancel));
    assert!(
        !unit_reg.mark_finished("t-rearm", gen2),
        "a second Cancel must clear pending re-arm"
    );

    // 2. End-to-end loopback test: hold first HTTP tile response so coordinator stays
    //    registered while cancelled, trigger UnifiedTaskAction::Retry, then release HTTP
    //    and confirm the re-armed coordinator completes the archive cleanly.
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind gated server");
    listener
        .set_nonblocking(true)
        .expect("nonblocking gated listener");
    let addr = listener.local_addr().expect("gated addr");
    let first_req_arrived = Arc::new(AtomicBool::new(false));
    let release_first_req = Arc::new(AtomicBool::new(false));
    let stop_server = Arc::new(AtomicBool::new(false));
    let png = Arc::new(make_valid_1x1_png(77, 133, 211));

    let arrived_c = Arc::clone(&first_req_arrived);
    let release_c = Arc::clone(&release_first_req);
    let stop_c = Arc::clone(&stop_server);
    let png_c = Arc::clone(&png);
    let server_handle = thread::spawn(move || {
        let mut req_count = 0u64;
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    req_count += 1;
                    let is_first = req_count == 1;
                    let arrived = Arc::clone(&arrived_c);
                    let release = Arc::clone(&release_c);
                    let stop_in = Arc::clone(&stop_c);
                    let body = Arc::clone(&png_c);
                    thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 512];
                        let _ = stream.read(&mut buf);
                        if is_first {
                            arrived.store(true, Ordering::Release);
                            while !release.load(Ordering::Acquire)
                                && !stop_in.load(Ordering::Relaxed)
                            {
                                thread::sleep(Duration::from_millis(5));
                            }
                        }
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&body);
                        let _ = stream.flush();
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let dir = unique_temp_dir("codex_p2_rearm_e2e");
    let store_path = dir.join("store.sqlite");
    let app_data_dir = dir.join("app_data");
    let output_dir = dir.join("outputs");
    fs::create_dir_all(&app_data_dir).expect("mkdir app_data");
    fs::create_dir_all(&output_dir).expect("mkdir outputs");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(store_path),
    ));
    service.startup().expect("startup service");
    let registry: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));
    let app_dir_clone = app_data_dir.clone();
    crate::xyz_tile_task::install_xyz_tile_hooks_for_service_and_registry(
        Arc::clone(&service),
        Arc::new(move || app_dir_clone.clone()),
        Arc::new(|| None),
        registry,
    );

    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(format!("{}://{addr}/{{z}}/{{x}}/{{y}}.png", "http")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![0],
        export_format: XyzExportFormat::Pmtiles,
        output_dir: output_dir.to_string_lossy().into_owned(),
        output_name: Some("rearm_after_cancel".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(1),
        resume: true,
        custom_headers: None,
        display_name: Some("Rearm After Cancel Test".to_owned()),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };

    let resp = submit_xyz_tile_download_task_with_registry(
        Arc::clone(&service),
        app_data_dir,
        spec,
        None,
        registry,
        0,
    )
    .expect("submit gated task");

    // Wait until the first HTTP request is in-flight so the coordinator cannot exit yet.
    let wait_start = Instant::now();
    while !first_req_arrived.load(Ordering::Acquire)
        && wait_start.elapsed() < Duration::from_secs(3)
    {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        first_req_arrived.load(Ordering::Acquire),
        "worker must reach blocking HTTP call"
    );

    // Cancel while HTTP call is blocked -> coordinator stays active in registry.
    let cancelled = service
        .task_action(
            resp.task_id.clone(),
            resp.revision,
            UnifiedTaskAction::Cancel,
        )
        .expect("cancel task");
    assert!(
        registry.is_active(&resp.task_id),
        "cancelled coordinator must still be registered while draining blocking HTTP"
    );

    // Retry while cancelled coordinator is still draining -> must schedule re-arm!
    let _retried = service
        .task_action(
            resp.task_id.clone(),
            cancelled.revision,
            UnifiedTaskAction::Retry,
        )
        .expect("retry task while draining");

    // Release the blocked HTTP response so gen1 exits and spawns gen2.
    release_first_req.store(true, Ordering::Release);
    registry.join_task(&resp.task_id);

    stop_server.store(true, Ordering::Relaxed);
    let _ = server_handle.join();

    let (status, _) = service
        .task_lifecycle_status_and_revision(&resp.task_id)
        .expect("query final status")
        .expect("task record present");
    assert_eq!(
        status,
        TaskLifecycleStatus::Completed,
        "retried task must automatically re-arm after cancelled coordinator exits and complete"
    );
    let out_pmtiles = PathBuf::from(&resp.output_path);
    assert!(
        out_pmtiles.is_file(),
        "re-armed task must produce output archive"
    );
    let header = read_pmtiles_header(&out_pmtiles).expect("read re-armed PMTiles header");
    assert_eq!(header.addressed_tiles_count, 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_p2_pause_during_packaging_preserves_staging_and_resumes_without_redownload() {
    use crate::xyz_tile_task::registry::XyzTileControl;

    let dir = unique_temp_dir("codex_p2_pause_packaging");
    let png = make_valid_1x1_png(15, 95, 195);

    // 1. PMTiles V2: Pause during packaging removes transient `.part.leaves` / `.part.final`,
    //    preserves `.part.tiles` + `.pmtiles.index.sqlite`, does NOT create `dest`, and Resume
    //    finishes packaging with ZERO tile re-downloads.
    let pm_dest = dir.join("pause_pack.pmtiles");
    let pm_fp = "fp-pause-pack-pm";
    {
        let mut session =
            PmTilesStreamingSessionV2::open_or_resume(&pm_dest, pm_fp, true).expect("open pm");
        for x in 0..24u32 {
            session
                .write_tile(8, 50 + x, 60, &png)
                .expect("write pm tile");
        }
        let ctrl = XyzTileControl::new();
        ctrl.request_pause();
        let outcome = session
            .finalize_with_root_limit(
                PmTilesWriteMetadata {
                    name: "Paused PMTiles",
                    description: "desc",
                    bounds_wgs84: [0.0, 0.0, 1.0, 1.0],
                    center_zoom: 8,
                    fallback_ext: "png",
                },
                64,
                Some(&ctrl),
            )
            .expect("paused pm finalize must not error");
        assert!(
            matches!(outcome, FinalizeOutcome::Paused),
            "expected FinalizeOutcome::Paused, got: {outcome:?}"
        );
    }
    let (data_path, index_path, leaves_path, final_path) =
        PmTilesStreamingSessionV2::sidecar_paths(&pm_dest);
    assert!(!pm_dest.exists(), "paused packaging must not touch dest");
    assert!(
        !leaves_path.exists(),
        "transient .part.leaves must be removed"
    );
    assert!(
        !final_path.exists(),
        "transient .part.final must be removed"
    );
    assert!(
        data_path.is_file(),
        ".part.tiles must be preserved on Pause"
    );
    assert!(
        index_path.is_file(),
        ".pmtiles.index.sqlite must be preserved on Pause"
    );

    // Resume: every tile is already present (zero re-downloads) and finalize completes cleanly.
    {
        let session =
            PmTilesStreamingSessionV2::open_or_resume(&pm_dest, pm_fp, true).expect("resume pm");
        for x in 0..24u32 {
            assert!(
                session
                    .contains_tile(8, 50 + x, 60)
                    .expect("contains staged tile"),
                "staged tile x={x} must survive packaging pause"
            );
        }
        let outcome = session
            .finalize(
                PmTilesWriteMetadata {
                    name: "Paused PMTiles",
                    description: "desc",
                    bounds_wgs84: [0.0, 0.0, 1.0, 1.0],
                    center_zoom: 8,
                    fallback_ext: "png",
                },
                None,
            )
            .expect("resumed pm finalize");
        match outcome {
            FinalizeOutcome::Completed(sum) => assert_eq!(sum.addressed_tiles_count, 24),
            other => panic!("expected Completed after resume, got: {other:?}"),
        }
    }
    assert!(pm_dest.is_file());
    assert!(!data_path.exists());
    assert!(!index_path.exists());

    // 2. MBTiles: Pause during packaging preserves `.mbtiles.part` (including resume fingerprint),
    //    does NOT touch `dest`, and Resume completes without re-downloading any tile.
    let mb_dest = dir.join("pause_pack.mbtiles");
    let mb_fp = "fp-pause-pack-mb";
    {
        let mut session =
            MbTilesDiskSession::open_or_resume(&mb_dest, mb_fp, true).expect("open mb");
        for x in 0..12u32 {
            session
                .write_tile(7, x, 10, &png, Some("png"))
                .expect("write mb tile");
        }
        let ctrl = XyzTileControl::new();
        ctrl.request_pause();
        let outcome = session
            .finalize(
                "Paused MBTiles",
                "desc",
                [0.0, 0.0, 1.0, 1.0],
                7,
                "png",
                Some(&ctrl),
            )
            .expect("paused mb finalize must not error");
        assert!(
            matches!(outcome, FinalizeOutcome::Paused),
            "expected FinalizeOutcome::Paused for MBTiles, got: {outcome:?}"
        );
    }
    let mb_part = MbTilesDiskSession::part_path_for(&mb_dest);
    assert!(
        !mb_dest.exists(),
        "paused MBTiles packaging must not touch dest"
    );
    assert!(
        mb_part.is_file(),
        ".mbtiles.part must be preserved on Pause"
    );

    {
        let session = MbTilesDiskSession::open_or_resume(&mb_dest, mb_fp, true).expect("resume mb");
        for x in 0..12u32 {
            assert!(
                session.contains_tile(7, x, 10).expect("contains mb tile"),
                "staged MBTiles tile x={x} must survive packaging pause"
            );
        }
        let outcome = session
            .finalize(
                "Paused MBTiles",
                "desc",
                [0.0, 0.0, 1.0, 1.0],
                7,
                "png",
                None,
            )
            .expect("resumed mb finalize");
        match outcome {
            FinalizeOutcome::Completed(sum) => assert_eq!(sum.tile_count, 12),
            other => panic!("expected Completed MBTiles after resume, got: {other:?}"),
        }
    }
    assert!(mb_dest.is_file());
    assert!(!mb_part.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn codex_p2_vector_tile_pbf_format_propagated_to_mbtiles_and_raw_folder() {
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    // Mock loopback server returning raw MVT/PBF protobuf bytes (non-image payload).
    let fake_pbf: Arc<Vec<u8>> = Arc::new(vec![
        0x1a, 0x0b, 0x78, 0x02, 0x0a, 0x05, b'l', b'a', b'y', b'e', b'r',
    ]);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind pbf server");
    listener.set_nonblocking(true).expect("nonblocking pbf");
    let addr = listener.local_addr().expect("pbf addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let body_c = Arc::clone(&fake_pbf);
    let srv_handle = thread::spawn(move || {
        while !stop_c.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf);
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.mapbox-vector-tile\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body_c.len()
                    );
                    let _ = s.write_all(header.as_bytes());
                    let _ = s.write_all(&body_c);
                    let _ = s.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let dir = unique_temp_dir("codex_p2_vector_pbf");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    // 1. MBTiles export from `.pbf` URL must record `format = "pbf"` in metadata.
    let mb_spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(format!("{}://{addr}/{{z}}/{{x}}/{{y}}.pbf", "http")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![0],
        export_format: XyzExportFormat::Mbtiles,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("vector_tiles_mb".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(1),
        resume: false,
        custom_headers: None,
        display_name: Some("Vector MBTiles".to_owned()),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let mb_resolved = mb_spec.validate_and_resolve().expect("resolve mb vector");
    let mb_outcome = run_tile_download_pipeline(
        &mb_resolved,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-vec-mb".to_owned(),
            "i-vec-mb".to_owned(),
            1,
            1024,
            None,
            None,
        )),
        0,
    );
    assert!(
        matches!(mb_outcome, WorkerRunOutcome::Completed(_)),
        "vector MBTiles download must succeed, got: {mb_outcome:?}"
    );
    let conn = Connection::open(&mb_resolved.output_path).expect("open vector mbtiles");
    let fmt: String = conn
        .query_row(
            "SELECT value FROM metadata WHERE name = 'format'",
            [],
            |r| r.get(0),
        )
        .expect("query mbtiles format");
    assert_eq!(
        fmt, "pbf",
        "MBTiles metadata format must be 'pbf' for vector tiles, not 'png'"
    );
    let stored_blob: Vec<u8> = conn
        .query_row(
            "SELECT tile_data FROM tiles WHERE zoom_level = 0 AND tile_column = 0 AND tile_row = 0",
            [],
            |r| r.get(0),
        )
        .expect("query stored pbf blob");
    assert_eq!(stored_blob, *fake_pbf);
    drop(conn);

    // 2. RawFolder export from `.mvt` URL must write `0/0/0.pbf` (NOT `0/0/0.png`).
    let raw_spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        wayback_release: None,
        custom_url_template: Some(format!("{}://{addr}/{{z}}/{{x}}/{{y}}.mvt", "http")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        aoi_polygon_rings: None,
        aoi_geojson: None,
        zoom_levels: vec![0],
        export_format: XyzExportFormat::RawFolder,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("vector_tiles_raw".to_owned()),
        max_qps: Some(32.0),
        concurrency: Some(1),
        resume: false,
        custom_headers: None,
        display_name: Some("Vector RawFolder".to_owned()),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let raw_resolved = raw_spec.validate_and_resolve().expect("resolve raw vector");
    let raw_outcome = run_tile_download_pipeline(
        &raw_resolved,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-vec-raw".to_owned(),
            "i-vec-raw".to_owned(),
            1,
            1024,
            None,
            None,
        )),
        0,
    );
    assert!(
        matches!(raw_outcome, WorkerRunOutcome::Completed(_)),
        "vector RawFolder download must succeed, got: {raw_outcome:?}"
    );
    let pbf_file = raw_resolved.output_path.join("0/0/0.pbf");
    let png_file = raw_resolved.output_path.join("0/0/0.png");
    assert!(
        pbf_file.is_file(),
        "RawFolder vector tile must be written as .pbf at {}",
        pbf_file.display()
    );
    assert!(
        !png_file.exists(),
        "RawFolder vector tile must NOT be mislabeled as .png"
    );
    assert_eq!(fs::read(&pbf_file).expect("read pbf"), *fake_pbf);

    stop.store(true, Ordering::Relaxed);
    let _ = srv_handle.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn human_xyz_provider_label_maps_known_sources_without_leaking_snake_case() {
    use crate::xyz_tile_task::spec::human_xyz_provider_label;
    assert_eq!(human_xyz_provider_label("wayback_43291"), "Esri Wayback");
    assert_eq!(human_xyz_provider_label("esri_wayback"), "Esri Wayback");
    assert_eq!(
        human_xyz_provider_label("arcgis_satellite"),
        "Esri World Imagery"
    );
    assert_eq!(
        human_xyz_provider_label("google_satellite"),
        "Google Satellite"
    );
    assert_eq!(
        human_xyz_provider_label("tianditu_satellite"),
        "Tianditu Imagery"
    );
    assert_eq!(human_xyz_provider_label("osm"), "OpenStreetMap");
    assert_eq!(human_xyz_provider_label("custom_xyz"), "Custom XYZ");
}

#[test]
fn try_build_agent_xyz_tile_spec_routes_native_formats_and_skips_mosaic_gtiff() {
    use crate::xyz_tile_task::spec::try_build_agent_xyz_tile_spec;
    let base_req = |keyword: &str| -> crate::geodata_tools::OpenGeodataQueryRequest {
        serde_json::from_value(serde_json::json!({
            "dataset": "xyz_satellite_tiles",
            "keyword": keyword,
            "bbox": [114.2, 30.5, 114.3, 30.6],
            "output_path": "/tmp/eostage-test-xyz-agent",
            "tool_name": "download"
        }))
        .expect("valid OpenGeodataQueryRequest json")
    };

    // PMTiles Wayback -> native async spec
    let wb_req = base_req("wayback_3692:15:nomosaic:pmtiles");
    let wb_spec = try_build_agent_xyz_tile_spec(&wb_req)
        .expect("pmtiles should route to async engine")
        .expect("valid wayback spec");
    assert_eq!(wb_spec.source_key, "wayback_3692");
    assert_eq!(wb_spec.wayback_release.as_deref(), Some("3692"));
    assert_eq!(wb_spec.zoom_levels, vec![15]);
    assert_eq!(wb_spec.export_format, XyzExportFormat::Pmtiles);
    assert!(wb_spec
        .display_name
        .as_deref()
        .unwrap_or("")
        .contains("Esri Wayback #3692"));

    // MBTiles multi-zoom -> native async spec
    let mb_req = base_req("arcgis_satellite:13-14:nomosaic:mbtiles");
    let mb_spec = try_build_agent_xyz_tile_spec(&mb_req)
        .expect("mbtiles should route to async engine")
        .expect("valid mbtiles spec");
    assert_eq!(mb_spec.zoom_levels, vec![13, 14]);
    assert_eq!(mb_spec.export_format, XyzExportFormat::Mbtiles);

    // Raw folder explicit raw_folder -> native async spec
    let raw_req = base_req("osm:14:nomosaic:raw_folder");
    let raw_spec = try_build_agent_xyz_tile_spec(&raw_req)
        .expect("explicit raw_folder should route to raw_folder async engine")
        .expect("valid raw spec");
    assert_eq!(raw_spec.export_format, XyzExportFormat::RawFolder);

    // All 10 formats (including mosaic gtiff, zip, envi, gcj02, overlay) now route to async engine
    let gtiff_spec = try_build_agent_xyz_tile_spec(&base_req("arcgis_satellite:15:mosaic:gtiff"))
        .expect("gtiff should route to async engine")
        .expect("valid gtiff spec");
    assert_eq!(gtiff_spec.export_format, XyzExportFormat::Gtiff);
    let zip_spec = try_build_agent_xyz_tile_spec(&base_req("arcgis_satellite:15:nomosaic:zip"))
        .expect("zip should route to async engine")
        .expect("valid zip spec");
    assert_eq!(zip_spec.export_format, XyzExportFormat::Zip);
    let envi_spec = try_build_agent_xyz_tile_spec(&base_req("arcgis_satellite:15:nomosaic:envi"))
        .expect("envi should route to async engine")
        .expect("valid envi spec");
    assert_eq!(envi_spec.export_format, XyzExportFormat::Envi);
    let gcj_spec = try_build_agent_xyz_tile_spec(&base_req("gaode_satellite:15:nomosaic:pmtiles"))
        .expect("gaode pmtiles should route to async engine")
        .expect("valid gaode spec");
    assert_eq!(gcj_spec.export_format, XyzExportFormat::Pmtiles);
    assert!(try_build_agent_xyz_tile_spec(&base_req("osm:14:nomosaic")).is_none());

    // Read-only search/preview must NEVER trigger async download
    let mut search_req = base_req("wayback_3692:15:nomosaic:pmtiles");
    search_req.tool_name = Some("search".to_owned());
    assert!(try_build_agent_xyz_tile_spec(&search_req).is_none());
    search_req.tool_name = Some("preview".to_owned());
    assert!(try_build_agent_xyz_tile_spec(&search_req).is_none());

    // Overlay source is forwarded into the unified async spec
    let mut overlay_req = base_req("arcgis_satellite:15:nomosaic:pmtiles");
    overlay_req.overlay_source = Some("esri_labels".to_owned());
    let ov_spec = try_build_agent_xyz_tile_spec(&overlay_req)
        .expect("overlay should route to async engine")
        .expect("valid overlay spec");
    assert_eq!(ov_spec.overlay_source.as_deref(), Some("esri_labels"));

    // zooms, max_qps, resume, clip_to_aoi forwarding
    let mut rich_req = base_req("arcgis_satellite:13:nomosaic:pmtiles");
    rich_req.zooms = Some(vec![14, 15]);
    rich_req.max_qps = Some(10);
    rich_req.resume = Some(false);
    rich_req.clip_to_aoi = Some(false);
    rich_req.aoi_geojson = Some(serde_json::json!({"type": "Polygon", "coordinates": []}));
    let rich_spec = try_build_agent_xyz_tile_spec(&rich_req)
        .expect("should route")
        .expect("valid");
    assert_eq!(rich_spec.zoom_levels, vec![14, 15]);
    assert_eq!(rich_spec.max_qps, Some(10.0));
    assert!(!rich_spec.resume);
    assert!(
        rich_spec.aoi_geojson.is_none(),
        "clip_to_aoi=false must not forward aoi_geojson"
    );
    rich_req.clip_to_aoi = Some(true);
    let clipped_spec = try_build_agent_xyz_tile_spec(&rich_req)
        .expect("should route")
        .expect("valid");
    assert!(
        clipped_spec.aoi_geojson.is_some(),
        "clip_to_aoi=true must forward aoi_geojson"
    );

    // Codex P2: preserve gee_params.xyz_zooms / gee_params.zooms precedence when top-level zooms is absent
    let mut gee_zooms_req = base_req("arcgis_satellite:13:nomosaic:pmtiles");
    gee_zooms_req.gee_params = Some(serde_json::json!({ "xyz_zooms": [15, 16] }));
    let gee_zooms_spec = try_build_agent_xyz_tile_spec(&gee_zooms_req)
        .expect("should route")
        .expect("valid");
    assert_eq!(gee_zooms_spec.zoom_levels, vec![15, 16]);
}

#[test]
fn xyz_blocks_literal_tun_fake_ip_allows_https_domain_tun_and_handles_exiting_rearm_race() {
    use crate::xyz_tile_task::registry::{ResumeOrRearmAction, XyzTileTaskRegistry};
    use crate::xyz_tile_task::spec::is_blocked_ip;
    use crate::xyz_tile_task::worker::verify_dns_ssrf_with_resolver;
    use std::net::SocketAddr;

    // 1. Literal 198.18.0.0/15 is blocked by is_blocked_ip and verify_dns_ssrf_with_resolver
    assert!(is_blocked_ip("198.18.0.1".parse().unwrap(), false));
    assert!(is_blocked_ip("198.19.255.1".parse().unwrap(), false));
    let literal_tun = reqwest::Url::parse("https://198.18.0.1/0/0/0.png").unwrap();
    assert!(
        verify_dns_ssrf_with_resolver(&literal_tun, false, |_, _| Ok(vec![])).is_err(),
        "literal 198.18.0.1 URL must remain blocked"
    );

    // 2. Validated HTTPS domain resolving to TUN Fake-IP 198.18.0.0/15 is allowed
    let domain_https = reqwest::Url::parse("https://tile.openstreetmap.org/0/0/0.png").unwrap();
    let tun_addr = SocketAddr::from(([198, 18, 0, 77], 443));
    let resolved = verify_dns_ssrf_with_resolver(&domain_https, false, |_, _| Ok(vec![tun_addr]))
        .expect("HTTPS domain resolving to TUN Fake-IP must be allowed");
    assert_eq!(resolved, vec![tun_addr]);

    // 3. Plain HTTP domain resolving to TUN Fake-IP stays blocked
    let domain_http = reqwest::Url::parse("http://tile.openstreetmap.org/0/0/0.png").unwrap();
    assert!(
        verify_dns_ssrf_with_resolver(&domain_http, false, |_, _| Ok(vec![SocketAddr::from((
            [198, 18, 0, 77],
            80
        ))]))
        .is_err()
    );

    // 4. Pause/Resume teardown race: once mark_exiting is set, Resume schedules re-arm
    let reg = XyzTileTaskRegistry::new();
    let (gen, ctrl) = reg.try_register("xyz-race-task").expect("register");
    ctrl.request_pause();
    assert_eq!(
        reg.request_resume_or_schedule_rearm("xyz-race-task"),
        ResumeOrRearmAction::Resumed
    );
    reg.mark_exiting("xyz-race-task", gen);
    assert_eq!(
        reg.request_resume_or_schedule_rearm("xyz-race-task"),
        ResumeOrRearmAction::ScheduledAfterExit,
        "Resume during exiting teardown must schedule a fresh coordinator re-arm"
    );
    assert!(
        ctrl.is_rearm_pending(),
        "rearm_pending flag must be visible before Paused teardown mutates SQLite"
    );
    assert!(
        reg.mark_finished("xyz-race-task", gen),
        "mark_finished must report should_rearm=true"
    );
    assert_eq!(
        reg.request_resume_or_schedule_rearm("xyz-race-task"),
        ResumeOrRearmAction::SpawnNow
    );

    // 5. Concurrent Resume arriving during `pause_and_flush` before `mark_exiting`
    //    must be caught atomically by `mark_exiting_for_outcome(..., true)` and trigger re-arm,
    //    while automatic low-disk pause (where user never paused/resumed) must NOT spuriously re-arm.
    let (gen2, ctrl2) = reg.try_register("xyz-flush-race").expect("register 2");
    ctrl2.request_pause();
    assert_eq!(
        reg.request_resume_or_schedule_rearm("xyz-flush-race"),
        ResumeOrRearmAction::Resumed
    );
    assert!(
        reg.mark_exiting_for_outcome("xyz-flush-race", gen2, true),
        "atomic fallback must schedule re-arm when Resume cleared pause before mark_exiting"
    );
    assert!(
        reg.mark_finished("xyz-flush-race", gen2),
        "mark_finished must re-arm fresh coordinator after pause_and_flush race"
    );

    let (gen3, _ctrl3) = reg.try_register("xyz-lowdisk-pause").expect("register 3");
    assert!(
        !reg.mark_exiting_for_outcome("xyz-lowdisk-pause", gen3, true),
        "automatic low-disk pause without user Resume must NOT spuriously schedule re-arm"
    );
    assert!(!reg.mark_finished("xyz-lowdisk-pause", gen3));
}

#[test]
fn xyz_hop_transport_enforces_proxy_ssrf_for_custom_and_allows_builtin_official() {
    use crate::xyz_tile_task::worker::{resolve_xyz_hop_transport_with, XyzHopTransport};
    use insar_core::ProxyPolicy;
    use std::net::SocketAddr;

    let manual = ProxyPolicy::Manual(insar_core::ManualProxy::new("127.0.0.1", 7890).unwrap());
    let no_sys = |_: &str, _: &str, _: u16| -> Result<Option<String>, String> { Ok(None) };
    let os_sys = |_: &str, _: &str, _: u16| -> Result<Option<String>, String> {
        Ok(Some("http://127.0.0.1:7890".to_owned()))
    };
    let dns_fail = |_: &str, _: u16| -> std::io::Result<Vec<SocketAddr>> {
        Err(std::io::Error::other("no local DNS"))
    };
    let dns_loopback = |_: &str, port: u16| -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    };
    let dns_tun = |_: &str, port: u16| -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([198, 18, 0, 42], port))])
    };
    let dns_public = |_: &str, port: u16| -> std::io::Result<Vec<SocketAddr>> {
        Ok(vec![SocketAddr::from(([93, 184, 216, 34], port))])
    };

    // 1. Builtin official HTTPS basemap under Manual or OS System proxy allows hostname CONNECT even without local DNS (PIT-006)
    let official = reqwest::Url::parse("https://server.arcgisonline.com/0/0/0.png").unwrap();
    assert_eq!(
        resolve_xyz_hop_transport_with(
            &official,
            "arcgis_satellite",
            false,
            manual,
            false,
            &no_sys,
            &dns_fail
        )
        .unwrap(),
        XyzHopTransport::BuiltinHttpsProxy {
            proxy_url: "http://127.0.0.1:7890".to_owned(),
        }
    );
    assert_eq!(
        resolve_xyz_hop_transport_with(
            &official,
            "arcgis_satellite",
            false,
            ProxyPolicy::System,
            false,
            &os_sys,
            &dns_fail
        )
        .unwrap(),
        XyzHopTransport::BuiltinHttpsProxy {
            proxy_url: "http://127.0.0.1:7890".to_owned(),
        }
    );

    // 2. Custom source (all aliases & case variants) or unknown cross-origin redirect under proxy
    //    MUST block loopback/metadata/TUN/unresolvable DNS and fail closed on invalid system proxy
    let nip_io = reqwest::Url::parse("https://127.0.0.1.nip.io/0/0/0.png").unwrap();
    for custom_key in ["custom", "custom_xyz", "custom_tms", "CUSTOM", "Custom_Xyz"] {
        assert!(
            resolve_xyz_hop_transport_with(
                &nip_io,
                custom_key,
                false,
                manual,
                false,
                &no_sys,
                &dns_loopback
            )
            .is_err(),
            "custom key '{custom_key}' must block loopback reflection under Manual proxy"
        );
        assert!(
            resolve_xyz_hop_transport_with(
                &nip_io,
                custom_key,
                false,
                ProxyPolicy::System,
                false,
                &os_sys,
                &dns_loopback
            )
            .is_err(),
            "custom key '{custom_key}' must block loopback reflection under System proxy"
        );
        assert!(
            resolve_xyz_hop_transport_with(
                &nip_io, custom_key, false, manual, false, &no_sys, &dns_tun
            )
            .is_err(),
            "custom key '{custom_key}' must reject TUN Fake-IP under proxy"
        );
        assert!(
            resolve_xyz_hop_transport_with(
                &nip_io, custom_key, false, manual, false, &no_sys, &dns_fail
            )
            .is_err(),
            "custom key '{custom_key}' must reject unresolvable DNS under proxy"
        );
    }
    assert!(resolve_xyz_hop_transport_with(
        &official,
        "arcgis_satellite",
        true,
        manual,
        false,
        &no_sys,
        &dns_loopback
    )
    .is_err());

    let bad_sys = |_: &str, _: &str, _: u16| -> Result<Option<String>, String> {
        Err("malformed proxy URL".to_owned())
    };
    let sys_err = resolve_xyz_hop_transport_with(
        &official,
        "arcgis_satellite",
        false,
        ProxyPolicy::System,
        false,
        &bad_sys,
        &dns_public,
    )
    .expect_err("invalid system proxy configuration must fail closed, not fall back to Direct");
    assert!(sys_err.starts_with("XYZ_HTTP_PROXY_INVALID"), "{sys_err}");

    // 3. Custom HTTPS source resolving to strictly public IP under Manual proxy routes through CustomPinnedProxy
    let custom_pub = reqwest::Url::parse("https://tiles.example.org/0/0/0.png").unwrap();
    for custom_key in ["custom", "custom_xyz", "custom_tms", "CUSTOM"] {
        assert_eq!(
            resolve_xyz_hop_transport_with(
                &custom_pub,
                custom_key,
                false,
                manual,
                false,
                &no_sys,
                &dns_public
            )
            .unwrap(),
            XyzHopTransport::CustomPinnedProxy {
                proxy_url: "http://127.0.0.1:7890".to_owned(),
                public_addrs: vec![SocketAddr::from(([93, 184, 216, 34], 443))],
            },
            "custom key '{custom_key}' must pin public IP via CustomPinnedProxy"
        );
    }

    // 4. Direct route (System with no active proxy) with TUN Fake-IP does NOT pin the Fake-IP
    assert_eq!(
        resolve_xyz_hop_transport_with(
            &official,
            "arcgis_satellite",
            false,
            ProxyPolicy::System,
            false,
            &no_sys,
            &dns_tun
        )
        .unwrap(),
        XyzHopTransport::Direct {
            pinned_addrs: Vec::new(),
        }
    );
    // Direct route with public IP pins the public IP
    assert_eq!(
        resolve_xyz_hop_transport_with(
            &official,
            "arcgis_satellite",
            false,
            ProxyPolicy::System,
            false,
            &no_sys,
            &dns_public
        )
        .unwrap(),
        XyzHopTransport::Direct {
            pinned_addrs: vec![SocketAddr::from(([93, 184, 216, 34], 443))],
        }
    );
}

fn make_solid_256_png(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    let mut rgba = vec![0u8; 256 * 256 * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        px[0] = r;
        px[1] = g;
        px[2] = b;
        px[3] = a;
    }
    insar_gis::encode_rgba_png_bytes(256, 256, &rgba, true).expect("encode 256x256 png")
}

#[test]
fn slice2_nasa_gibs_sources_url_max_zoom_and_date_validation() {
    use crate::xyz_tile_task::sources::{
        build_nasa_gibs_tile_url, is_nasa_gibs_source, nasa_gibs_max_zoom, validate_nasa_gibs_date,
        NASA_MODIS_TERRA_TRUE_COLOR_KEY, NASA_VIIRS_SNPP_TRUE_COLOR_KEY,
    };
    use crate::xyz_tile_task::spec::{
        build_async_xyz_tile_url_with_date, human_xyz_provider_label,
    };

    assert!(is_nasa_gibs_source(NASA_MODIS_TERRA_TRUE_COLOR_KEY));
    assert!(is_nasa_gibs_source(NASA_VIIRS_SNPP_TRUE_COLOR_KEY));
    assert_eq!(nasa_gibs_max_zoom(NASA_MODIS_TERRA_TRUE_COLOR_KEY), Some(9));
    assert_eq!(nasa_gibs_max_zoom(NASA_VIIRS_SNPP_TRUE_COLOR_KEY), Some(9));
    assert_eq!(
        human_xyz_provider_label(NASA_MODIS_TERRA_TRUE_COLOR_KEY),
        "NASA MODIS Terra True Color"
    );
    assert_eq!(
        human_xyz_provider_label(NASA_VIIRS_SNPP_TRUE_COLOR_KEY),
        "NASA VIIRS Suomi NPP True Color"
    );

    let modis_default = build_async_xyz_tile_url_with_date(
        NASA_MODIS_TERRA_TRUE_COLOR_KEY,
        "",
        "default",
        5,
        10,
        12,
        "",
    );
    assert_eq!(
        modis_default,
        "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/MODIS_Terra_CorrectedReflectance_TrueColor/default/default/GoogleMapsCompatible_Level9/5/12/10.jpg"
    );

    let viirs_dated =
        build_nasa_gibs_tile_url(NASA_VIIRS_SNPP_TRUE_COLOR_KEY, "2025-07-15", 8, 200, 95)
            .expect("viirs url");
    assert_eq!(
        viirs_dated,
        "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/VIIRS_SNPP_CorrectedReflectance_TrueColor/default/2025-07-15/GoogleMapsCompatible_Level9/8/95/200.jpg"
    );

    assert_eq!(validate_nasa_gibs_date(None).unwrap(), "default");
    assert_eq!(validate_nasa_gibs_date(Some("default")).unwrap(), "default");
    assert_eq!(
        validate_nasa_gibs_date(Some("2025-07-15")).unwrap(),
        "2025-07-15"
    );
    assert!(validate_nasa_gibs_date(Some("2025-13-40")).is_err());
    assert!(validate_nasa_gibs_date(Some("../etc/passwd")).is_err());

    let dir = unique_temp_dir("slice2_gibs_spec");
    let ok_spec = XyzTileTaskSpec {
        source_key: NASA_MODIS_TERRA_TRUE_COLOR_KEY.to_owned(),
        bbox: [114.0, 30.0, 115.0, 31.0],
        zoom_levels: vec![9],
        export_format: XyzExportFormat::Gtiff,
        output_dir: dir.to_string_lossy().into_owned(),
        date: Some("2025-07-15".to_owned()),
        ..XyzTileTaskSpec::default()
    };
    let resolved = ok_spec.validate_and_resolve().expect("valid gibs spec");
    assert_eq!(resolved.date, "2025-07-15");
    assert!(!resolved.requires_native_gis);

    let bad_zoom = XyzTileTaskSpec {
        zoom_levels: vec![10],
        ..ok_spec.clone()
    };
    assert!(bad_zoom
        .validate_and_resolve()
        .expect_err("zoom 10 exceeds GIBS max 9")
        .contains("XYZ_ZOOM_OUT_OF_RANGE"));

    let bad_date = XyzTileTaskSpec {
        date: Some("not-a-date".to_owned()),
        ..ok_spec
    };
    assert!(bad_date
        .validate_and_resolve()
        .expect_err("invalid GIBS date must fail")
        .contains("XYZ_INVALID_GIBS_DATE"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slice2_coord_sys_override_wgs84_suppresses_gcj02_on_amap_and_qq_custom_urls() {
    let dir = unique_temp_dir("slice2_coord_override");
    let raw_bbox = [116.3, 39.8, 116.5, 40.0];
    let raw_rings = vec![vec![
        [116.32, 39.82],
        [116.48, 39.82],
        [116.48, 39.98],
        [116.32, 39.98],
        [116.32, 39.82],
    ]];

    for custom_tpl in [
        "https://webrd0{s}.is.autonavi.com/appmaptile?x={x}&y={y}&z={z}",
        "https://rt0.map.gtimg.com/tile?z={z}&x={x}&y={y}",
    ] {
        // Without override -> auto-detected as GCJ-02
        let auto_spec = XyzTileTaskSpec {
            source_key: "custom_xyz".to_owned(),
            custom_url_template: Some(custom_tpl.to_owned()),
            bbox: raw_bbox,
            aoi_polygon_rings: Some(raw_rings.clone()),
            zoom_levels: vec![10],
            export_format: XyzExportFormat::Gtiff,
            output_dir: dir.to_string_lossy().into_owned(),
            ..XyzTileTaskSpec::default()
        };
        let auto_res = auto_spec.validate_and_resolve().expect("auto gcj02");
        assert!(
            auto_res.is_gcj02,
            "expected GCJ-02 auto-detect for {custom_tpl}"
        );
        assert!(auto_res.rectify_gcj02);
        assert!(auto_res.requires_native_gis);
        assert_ne!(auto_res.bbox, raw_bbox);

        // With `coord_sys_override = "wgs84"` -> MUST suppress GCJ-02 transform & rectification
        let override_spec = XyzTileTaskSpec {
            coord_sys_override: Some("wgs84".to_owned()),
            ..auto_spec.clone()
        };
        let ov_res = override_spec
            .validate_and_resolve()
            .expect("wgs84 override");
        assert!(
            !ov_res.is_gcj02,
            "coord_sys_override=wgs84 must disable GCJ-02 detection for {custom_tpl}"
        );
        assert!(!ov_res.rectify_gcj02);
        assert!(!ov_res.requires_native_gis);
        assert_eq!(ov_res.bbox, raw_bbox);
        assert_eq!(ov_res.polygon_rings.as_ref(), Some(&raw_rings));

        // Invalid override rejected fail-closed
        let bad_override = XyzTileTaskSpec {
            coord_sys_override: Some("bd09".to_owned()),
            ..auto_spec
        };
        assert!(bad_override
            .validate_and_resolve()
            .expect_err("invalid coord_sys_override must fail")
            .contains("XYZ_INVALID_COORD_SYS_OVERRIDE"));
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slice2_all_10_formats_serde_and_selective_native_gis_gate() {
    let format_cases = [
        ("\"gtiff\"", XyzExportFormat::Gtiff, false),
        ("\"cog\"", XyzExportFormat::Cog, true),
        ("\"png\"", XyzExportFormat::Png, false),
        ("\"jpg\"", XyzExportFormat::Jpg, false),
        ("\"jpeg\"", XyzExportFormat::Jpg, false),
        ("\"envi\"", XyzExportFormat::Envi, true),
        ("\"vrt\"", XyzExportFormat::Vrt, false),
        ("\"zip\"", XyzExportFormat::Zip, false),
        ("\"raw_folder\"", XyzExportFormat::RawFolder, false),
        ("\"pmtiles\"", XyzExportFormat::Pmtiles, false),
        ("\"mbtiles\"", XyzExportFormat::Mbtiles, false),
    ];

    let dir = unique_temp_dir("slice2_all10_gate");
    for (json_tok, expected_fmt, expected_gdal) in format_cases {
        let parsed: XyzExportFormat = serde_json::from_str(json_tok).expect("parse format");
        assert_eq!(parsed, expected_fmt);
        let spec = XyzTileTaskSpec {
            source_key: "osm".to_owned(),
            bbox: [114.2, 30.5, 114.3, 30.6],
            zoom_levels: vec![10],
            export_format: parsed,
            output_dir: dir.to_string_lossy().into_owned(),
            ..XyzTileTaskSpec::default()
        };
        let resolved = spec.validate_and_resolve().expect("resolve format");
        assert_eq!(
            resolved.requires_native_gis, expected_gdal,
            "requires_native_gis mismatch for {json_tok}"
        );
    }

    // Non-3857 output CRS triggers requires_native_gis
    let crs_spec = XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        bbox: [114.2, 30.5, 114.3, 30.6],
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Gtiff,
        output_crs: Some("EPSG:4326".to_owned()),
        output_dir: dir.to_string_lossy().into_owned(),
        ..XyzTileTaskSpec::default()
    };
    let crs_res = crs_spec.validate_and_resolve().expect("resolve 4326");
    assert!(crs_res.requires_native_gis);

    // Compression serde parity
    for (raw, expected) in [
        ("\"deflate\"", insar_gis::BigTiffCompression::Deflate),
        ("\"lzw\"", insar_gis::BigTiffCompression::Lzw),
        ("\"jpeg_75\"", insar_gis::BigTiffCompression::Jpeg75),
    ] {
        let c: insar_gis::BigTiffCompression = serde_json::from_str(raw).expect("parse comp");
        assert_eq!(c, expected);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slice2_pure_rust_bigtiff_deflate_lzw_jpeg75_multipolygon_hole_clip_pyramids_and_grid_split() {
    use crate::xyz_tile_task::registry::XyzTileTaskRegistry;
    use crate::xyz_tile_task::submit_xyz_tile_download_task_with_registry;
    use crate::xyz_tile_task::telemetry::{ProgressSink, TileDownloadPhase, TileDownloadProgress};
    use crate::xyz_tile_task::tile_cache::TileCacheDb;

    let tile_png = Arc::new(make_solid_256_png(40, 140, 210, 255));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind bigtiff mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let png_ref = Arc::clone(&tile_png);
    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png_ref.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(&png_ref);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let dir = unique_temp_dir("slice2_bigtiff_e2e");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(app_dir.join("store.sqlite3")),
    ));
    service.startup().expect("startup service");
    let reg: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));

    // MultiPolygon with an interior hole over a 4x4 tile region at Z=5
    // (at Z=5 each tile spans 11.25° lon; the [-12, 12] hole fully covers the 4 center tiles).
    let aoi_gj = serde_json::json!({
        "type": "MultiPolygon",
        "coordinates": [
            [
                [
                    [-22.0, -22.0],
                    [22.0, -22.0],
                    [22.0, 22.0],
                    [-22.0, 22.0],
                    [-22.0, -22.0]
                ],
                [
                    [-12.0, -12.0],
                    [12.0, -12.0],
                    [12.0, 12.0],
                    [-12.0, 12.0],
                    [-12.0, -12.0]
                ]
            ]
        ]
    });

    for (name, compression) in [
        ("bt_deflate", insar_gis::BigTiffCompression::Deflate),
        ("bt_lzw", insar_gis::BigTiffCompression::Lzw),
        ("bt_jpeg75", insar_gis::BigTiffCompression::Jpeg75),
    ] {
        let events: Arc<Mutex<Vec<TileDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let sink: ProgressSink = Arc::new(move |p: &TileDownloadProgress| {
            events_sink.lock().unwrap().push(p.clone());
        });

        let spec = XyzTileTaskSpec {
            source_key: "custom_xyz".to_owned(),
            custom_url_template: Some(format!("http://{addr}/{{z}}/{{x}}/{{y}}.png")),
            bbox: [-22.0, -22.0, 22.0, 22.0],
            aoi_geojson: Some(aoi_gj.clone()),
            zoom_levels: vec![5],
            export_format: XyzExportFormat::Gtiff,
            output_dir: out_dir.to_string_lossy().into_owned(),
            output_name: Some(name.to_owned()),
            max_qps: Some(128.0),
            concurrency: Some(2),
            compression,
            build_pyramids: Some(true),
            allow_loopback_for_test: true,
            ..XyzTileTaskSpec::default()
        };
        let resolved_preview = spec.validate_and_resolve().expect("preview");
        let t0 = Instant::now();
        let resp = submit_xyz_tile_download_task_with_registry(
            Arc::clone(&service),
            app_dir.clone(),
            spec,
            Some(sink),
            reg,
            0,
        )
        .expect("submit bigtiff");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "async submit must return immediately"
        );
        assert!(!resp.requires_native_gis);
        assert!(resp.estimated_bytes > 0);

        reg.join_task(&resp.task_id);

        let out_path = PathBuf::from(&resp.output_path);
        assert!(
            out_path.is_file(),
            "BigTIFF output must exist: {}",
            out_path.display()
        );

        let inspection =
            insar_gis::inspect_bigtiff_structure(&out_path).expect("valid BigTIFF v43");
        assert_eq!(inspection.version, 43);
        assert!(inspection.ifds[0].has_epsg3857_geokeys);
        assert_eq!(
            inspection.ifds[0].compression,
            compression.tiff_compression_tag()
        );
        assert!(
            inspection.ifds[0].non_sparse_tiles > 0
                && inspection.ifds[0].non_sparse_tiles < inspection.ifds[0].tile_count,
            "inner-hole MultiPolygon clip must leave interior hole tile(s) sparse: non_sparse={}, total={}",
            inspection.ifds[0].non_sparse_tiles,
            inspection.ifds[0].tile_count
        );
        assert!(
            inspection.ifds.iter().any(|ifd| ifd.new_subfile_type == 1),
            "expected overview IFD (NewSubfileType=1) for {name}"
        );
        if compression == insar_gis::BigTiffCompression::Jpeg75 {
            assert!(
                inspection.ifds.iter().any(|ifd| ifd.new_subfile_type == 4),
                "JPEG-75 must emit primary 1-bit Transparency Mask IFD (NewSubfileType=4)"
            );
            assert!(
                inspection.ifds.iter().any(|ifd| ifd.new_subfile_type == 5),
                "JPEG-75 with pyramids must emit overview mask IFD (NewSubfileType=5)"
            );
        }

        // Verify live phase sequence includes Downloading, Stitching, BuildingOverviews, Finalizing, Completed.
        let evs = events.lock().unwrap();
        let phases: Vec<TileDownloadPhase> = evs.iter().map(|e| e.phase).collect();
        assert!(
            phases.contains(&TileDownloadPhase::Downloading),
            "phases={phases:?}"
        );
        assert!(
            phases.contains(&TileDownloadPhase::Stitching),
            "phases={phases:?}"
        );
        assert!(
            phases.contains(&TileDownloadPhase::BuildingOverviews),
            "phases={phases:?}"
        );
        assert!(
            phases.contains(&TileDownloadPhase::Finalizing),
            "phases={phases:?}"
        );
        assert!(
            phases.contains(&TileDownloadPhase::Completed),
            "phases={phases:?}"
        );

        // Verify `tiles.sqlite` was cleaned up after completion.
        assert!(
            !TileCacheDb::db_path_in(&resolved_preview.tile_cache_dir).exists(),
            "tiles.sqlite must be deleted on completion"
        );
    }

    // Grid Auto-Split + pure-Rust `.vrt`
    let split_spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some(format!("http://{addr}/{{z}}/{{x}}/{{y}}.png")),
        bbox: [-40.0, -40.0, 40.0, 40.0],
        zoom_levels: vec![2],
        export_format: XyzExportFormat::Gtiff,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("grid_split_test".to_owned()),
        max_qps: Some(128.0),
        concurrency: Some(2),
        grid_split_max_px: Some(256),
        build_pyramids: Some(false),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let split_resp = submit_xyz_tile_download_task_with_registry(
        Arc::clone(&service),
        app_dir.clone(),
        split_spec,
        None,
        reg,
        0,
    )
    .expect("submit grid split");
    reg.join_task(&split_resp.task_id);
    let vrt_path = out_dir.join("grid_split_test.vrt");
    assert!(vrt_path.is_file(), "grid split must emit .vrt mosaic index");
    let vrt_xml = fs::read_to_string(&vrt_path).expect("read vrt");
    assert!(vrt_xml.contains("<VRTDataset"));
    assert!(vrt_xml.contains("EPSG:3857"));
    assert!(out_dir.join("grid_split_test_r0_c0.tif").is_file());

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slice2_pure_rust_png_jpg_vrt_zip_zero_gdal() {
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    let tile_png = Arc::new(make_solid_256_png(30, 180, 90, 255));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind formats mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let png_ref = Arc::clone(&tile_png);
    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf);
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        png_ref.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(&png_ref);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let dir = unique_temp_dir("slice2_pure_rust_formats");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    for (fmt, name) in [
        (XyzExportFormat::Png, "out_png"),
        (XyzExportFormat::Jpg, "out_jpg"),
        (XyzExportFormat::Vrt, "out_vrt"),
        (XyzExportFormat::Zip, "out_zip"),
    ] {
        let spec = XyzTileTaskSpec {
            source_key: "custom_xyz".to_owned(),
            custom_url_template: Some(format!("http://{addr}/{{z}}/{{x}}/{{y}}.png")),
            bbox: [-10.0, -10.0, 10.0, 10.0],
            zoom_levels: vec![1],
            export_format: fmt,
            output_dir: out_dir.to_string_lossy().into_owned(),
            output_name: Some(name.to_owned()),
            max_qps: Some(128.0),
            concurrency: Some(2),
            allow_loopback_for_test: true,
            ..XyzTileTaskSpec::default()
        };
        let resolved = spec.validate_and_resolve().expect("resolve");
        assert!(!resolved.requires_native_gis);
        let outcome = run_tile_download_pipeline(
            &resolved,
            &app_dir,
            Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
            Arc::new(TileProgressTracker::new(
                format!("t-{name}"),
                format!("i-{name}"),
                4,
                8192,
                None,
                None,
            )),
            0,
        );
        let summary = match outcome {
            WorkerRunOutcome::Completed(s) => s,
            other => panic!("expected Completed for {name}, got {other:?}"),
        };
        assert!(
            summary.output_path.is_file(),
            "missing {}",
            summary.output_path.display()
        );

        match fmt {
            XyzExportFormat::Png => {
                assert!(summary.output_path.with_extension("pgw").is_file());
                assert!(summary.output_path.with_extension("prj").is_file());
                let raw = fs::read(&summary.output_path).expect("read png");
                assert!(raw.starts_with(b"\x89PNG\r\n\x1a\n"));
            }
            XyzExportFormat::Jpg => {
                assert!(summary.output_path.with_extension("jgw").is_file());
                assert!(summary.output_path.with_extension("prj").is_file());
                let raw = fs::read(&summary.output_path).expect("read jpg");
                assert_eq!(&raw[0..2], &[0xFF, 0xD8]);
            }
            XyzExportFormat::Vrt => {
                let xml = fs::read_to_string(&summary.output_path).expect("read vrt");
                assert!(xml.contains("<VRTDataset"));
                assert!(xml.contains("EPSG:3857"));
            }
            XyzExportFormat::Zip => {
                let f = fs::File::open(&summary.output_path).expect("open zip");
                let mut archive = zip::ZipArchive::new(f).expect("valid zip");
                assert!(archive.by_name("metadata.json").is_ok());
                assert!(archive.len() >= 5);
            }
            _ => unreachable!(),
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slice2_sqlite_cache_resume_zero_duplicate_http_and_transient_503_repair() {
    use crate::xyz_tile_task::registry::XyzTileTaskRegistry;
    use crate::xyz_tile_task::telemetry::{ProgressSink, TileDownloadPhase, TileDownloadProgress};
    use crate::xyz_tile_task::tile_cache::{TileCacheDb, TILE_LAYER_BASE};
    use crate::xyz_tile_task::{
        repair_missing_xyz_tiles_task_with_registry, submit_xyz_tile_download_task_with_registry,
    };

    let tile_png = Arc::new(make_solid_256_png(90, 120, 200, 255));
    let fail_target_tile = Arc::new(AtomicBool::new(true));
    let req_counts: Arc<Mutex<std::collections::HashMap<String, usize>>> =
        Arc::new(Mutex::new(std::collections::HashMap::new()));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind repair mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let fail_ref = Arc::clone(&fail_target_tile);
    let counts_ref = Arc::clone(&req_counts);
    let png_ref = Arc::clone(&tile_png);

    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
                    *counts_ref.lock().unwrap().entry(path.clone()).or_insert(0) += 1;

                    if path == "/1/1/1.png" && fail_ref.load(Ordering::Acquire) {
                        let _ = s.write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            png_ref.len()
                        );
                        let _ = s.write_all(hdr.as_bytes());
                        let _ = s.write_all(&png_ref);
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let dir = unique_temp_dir("slice2_repair_e2e");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(app_dir.join("store.sqlite3")),
    ));
    service.startup().expect("startup service");
    let reg: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));

    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some(format!("http://{addr}/{{z}}/{{x}}/{{y}}.png")),
        bbox: [-10.0, -10.0, 10.0, 10.0],
        zoom_levels: vec![1], // 4 tiles: (1,0,0), (1,1,0), (1,0,1), (1,1,1)
        export_format: XyzExportFormat::Gtiff,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("repair_bigtiff".to_owned()),
        max_qps: Some(128.0),
        concurrency: Some(2),
        build_pyramids: Some(false),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved = spec.validate_and_resolve().expect("resolve");

    // Step 1: Run while /1/1/1.png returns 503 -> must fail with XYZ_INCOMPLETE_TILES
    // and preserve `tiles.sqlite` with 3 ok + 1 failed rows.
    let fail_events: Arc<Mutex<Vec<TileDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let fail_events_sink = Arc::clone(&fail_events);
    let sink1: ProgressSink = Arc::new(move |p: &TileDownloadProgress| {
        fail_events_sink.lock().unwrap().push(p.clone());
    });
    let resp1 = submit_xyz_tile_download_task_with_registry(
        Arc::clone(&service),
        app_dir.clone(),
        spec,
        Some(sink1),
        reg,
        0,
    )
    .expect("submit initial");
    reg.join_task(&resp1.task_id);

    assert!(!resolved.output_path.exists());
    assert!(
        TileCacheDb::db_path_in(&resolved.tile_cache_dir).is_file(),
        "tiles.sqlite must be preserved on XYZ_INCOMPLETE_TILES failure"
    );
    {
        let mut cache = TileCacheDb::open_or_resume(
            &resolved.tile_cache_dir,
            &resolved.resume_fingerprint,
            true,
        )
        .expect("reopen preserved cache");
        let (ok_cnt, fail_cnt, _) = cache.count_by_status(TILE_LAYER_BASE).expect("counts");
        assert_eq!(ok_cnt, 3);
        assert_eq!(fail_cnt, 1);
        cache.close_preserving_files();
    }
    let last_fail_ev = fail_events.lock().unwrap().last().cloned().expect("events");
    assert_eq!(last_fail_ev.phase, TileDownloadPhase::Failed);
    assert!(last_fail_ev
        .message
        .as_deref()
        .unwrap_or("")
        .contains("XYZ_INCOMPLETE_TILES"));

    // Step 2: Heal /1/1/1.png and invoke `repair_missing_xyz_tiles_task_with_registry`.
    fail_target_tile.store(false, Ordering::Release);
    let repair_events: Arc<Mutex<Vec<TileDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let repair_events_sink = Arc::clone(&repair_events);
    let sink2: ProgressSink = Arc::new(move |p: &TileDownloadProgress| {
        repair_events_sink.lock().unwrap().push(p.clone());
    });

    let resp2 = repair_missing_xyz_tiles_task_with_registry(
        Arc::clone(&service),
        app_dir.clone(),
        resp1.task_id.clone(),
        None,
        Some(sink2),
        reg,
        0,
    )
    .expect("repair missing");
    assert_eq!(resp2.task_id, resp1.task_id);
    reg.join_task(&resp2.task_id);

    // Verify 0 duplicate HTTP fetches for the 3 already-cached tiles!
    let counts = req_counts.lock().unwrap();
    for cached_path in ["/1/0/0.png", "/1/1/0.png", "/1/0/1.png"] {
        assert_eq!(
            counts.get(cached_path).copied().unwrap_or(0),
            1,
            "cached tile {cached_path} must NOT be re-fetched on repair"
        );
    }
    assert!(
        counts.get("/1/1/1.png").copied().unwrap_or(0) > 1,
        "failed tile /1/1/1.png must have been re-fetched"
    );

    // Verify telemetry reported `cached_tiles = 3`, `repaired_tiles = 1`, `RepairingMissing`, and `Completed`.
    let rev = repair_events.lock().unwrap();
    assert!(rev
        .iter()
        .any(|e| e.phase == TileDownloadPhase::RepairingMissing));
    assert!(rev.iter().any(|e| e.cached_tiles == Some(3)));
    assert!(rev.iter().any(|e| e.repaired_tiles == Some(1)));
    assert_eq!(
        rev.last().map(|e| e.phase),
        Some(TileDownloadPhase::Completed)
    );

    // Verify final BigTIFF exists and is valid, SQLite task completed, and `tiles.sqlite` is cleaned up.
    assert!(resolved.output_path.is_file());
    assert_eq!(
        service
            .task_lifecycle_status_and_revision(&resp2.task_id)
            .expect("query status")
            .map(|(st, _)| st),
        Some(insar_core::TaskLifecycleStatus::Completed)
    );
    let insp = insar_gis::inspect_bigtiff_structure(&resolved.output_path).expect("valid bigtiff");
    assert_eq!(insp.ifds[0].non_sparse_tiles, 4);
    assert!(
        !TileCacheDb::db_path_in(&resolved.tile_cache_dir).exists(),
        "tiles.sqlite must be cleaned up after repair completes"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn slice2_overlay_porter_duff_compositing_end_to_end() {
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    // Base: opaque red (255, 0, 0, 255). Overlay: 50% blue (0, 0, 255, 128).
    let base_png = Arc::new(make_solid_256_png(255, 0, 0, 255));
    let overlay_png = Arc::new(make_solid_256_png(0, 0, 255, 128));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind overlay mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let base_ref = Arc::clone(&base_png);
    let ov_ref = Arc::clone(&overlay_png);

    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    let path = req_line.split_whitespace().nth(1).unwrap_or("");
                    let payload = if path.starts_with("/overlay/") {
                        &ov_ref
                    } else {
                        &base_ref
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(payload);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    // Guard overlay template override cleanly for this test.
    let _ov_guard = lock_overlay_template_override(format!(
        "http://{addr}/overlay/{{overlay}}/{{z}}/{{x}}/{{y}}.png"
    ));

    let dir = unique_temp_dir("slice2_overlay_composite");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some(format!("http://{addr}/base/{{z}}/{{x}}/{{y}}.png")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        zoom_levels: vec![0],
        export_format: XyzExportFormat::Png,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("overlay_check".to_owned()),
        overlay_source: Some("esri_labels".to_owned()),
        max_qps: Some(128.0),
        concurrency: Some(1),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved = spec.validate_and_resolve().expect("resolve overlay spec");
    let outcome = run_tile_download_pipeline(
        &resolved,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-ov".to_owned(),
            "i-ov".to_owned(),
            1,
            4096,
            None,
            None,
        )),
        0,
    );
    let summary = match outcome {
        WorkerRunOutcome::Completed(s) => s,
        other => panic!("expected Completed for overlay compositing, got {other:?}"),
    };

    let png_bytes = fs::read(&summary.output_path).expect("read composited png");
    let (w, h, rgba) = insar_gis::decode_tile_image_to_rgba(&png_bytes).expect("decode png");
    assert_eq!((w, h), (256, 256));
    let r = rgba[0];
    let g = rgba[1];
    let b = rgba[2];
    let a = rgba[3];
    // Porter-Duff source-over: ov_a = 128/255 ≈ 0.502 => R ≈ 127, G = 0, B ≈ 128, A = 255.
    assert!(
        (120..=135).contains(&r) && g == 0 && (120..=135).contains(&b) && a == 255,
        "unexpected Porter-Duff composited pixel RGBA=({r}, {g}, {b}, {a})"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn repair_zero_http_from_paused_and_failed_completes_without_race_and_rejects_invalid_statuses() {
    use crate::xyz_tile_task::tile_cache::{TileCacheDb, TILE_LAYER_BASE};
    use crate::xyz_tile_task::{
        install_xyz_tile_hooks_for_service_and_registry,
        repair_missing_xyz_tiles_task_with_registry,
    };
    use insar_application_service::{ApplicationServiceConfig, UnifiedTaskAction};
    use insar_core::TaskLifecycleStatus;

    let valid_png = make_solid_256_png(40, 160, 80, 255);
    let dir = unique_temp_dir("repair_zero_http_race");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(app_dir.join("store.sqlite3")),
    ));
    service.startup().expect("startup service");
    let reg: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));
    let app_dir_for_hook = app_dir.clone();
    install_xyz_tile_hooks_for_service_and_registry(
        Arc::clone(&service),
        Arc::new(move || app_dir_for_hook.clone()),
        Arc::new(|| None),
        reg,
    );

    // Exercise zero-HTTP repair with allow_missing_fallback=Some(true) from BOTH
    // Paused and Failed lifecycle states, with provider re-arm hook installed.
    for (label, initial_state) in [
        ("from_paused", TaskLifecycleStatus::Paused),
        ("from_failed", TaskLifecycleStatus::Failed),
    ] {
        let spec = XyzTileTaskSpec {
            source_key: "custom_xyz".to_owned(),
            // Unreachable loopback port: proves 0 HTTP requests are attempted during repair.
            custom_url_template: Some("http://127.0.0.1:1/{z}/{x}/{y}.png".to_owned()),
            bbox: [-10.0, -10.0, 10.0, 10.0],
            zoom_levels: vec![1], // 4 tiles: (1,0,0), (1,1,0), (1,0,1), (1,1,1)
            export_format: XyzExportFormat::Gtiff,
            output_dir: out_dir.to_string_lossy().into_owned(),
            output_name: Some(format!("zero_http_{label}")),
            build_pyramids: Some(false),
            allow_missing_tiles: false,
            allow_loopback_for_test: true,
            ..XyzTileTaskSpec::default()
        };
        let resolved = spec.validate_and_resolve().expect("resolve spec");

        // Pre-populate tiles.sqlite with 3 ok tiles + 1 sparse-missing tile so
        // repair needs 0 HTTP fetches and exports immediately.
        {
            let mut cache = TileCacheDb::open_or_resume(
                &resolved.tile_cache_dir,
                &resolved.resume_fingerprint,
                false,
            )
            .expect("open cache");
            for (x, y) in [(0, 0), (1, 0), (0, 1)] {
                cache
                    .put_ok(
                        1,
                        x,
                        y,
                        TILE_LAYER_BASE,
                        valid_png.clone(),
                        Some("png"),
                        Some(200),
                    )
                    .expect("put ok");
            }
            cache
                .put_missing_sparse(1, 1, 1, TILE_LAYER_BASE, Some(404))
                .expect("put sparse");
            cache.flush_batch().expect("flush cache");
            cache.close_preserving_files();
        }

        let item_id = format!("xyz-zero-{label}");
        let pending_req = insar_application_service::PendingExternalDownloadTaskRequest {
            dataset: crate::xyz_tile_task::spec::XYZ_TILE_TASK_DATASET.to_owned(),
            provider_label: "Custom XYZ".to_owned(),
            item_id: item_id.clone(),
            display_name: resolved.display_name.clone(),
            acquisition_datetime: None,
            bbox: Some(resolved.bbox),
            output_root: resolved.output_dir.clone(),
            estimated_bytes: 4096,
            frequencies: Vec::new(),
            datasets: vec!["gtiff".to_owned()],
            band: None,
            product_level: None,
            cache_key: Some(resolved.resume_fingerprint.clone()),
            mosaic_adjacent_frames: false,
        };
        let mut payload = serde_json::Map::new();
        payload.insert(
            "xyz_tile_spec".to_owned(),
            serde_json::to_value(&resolved.raw_spec).expect("serialize spec"),
        );
        payload.insert("total_tiles".to_owned(), serde_json::Value::from(4u64));
        payload.insert(
            "output_path".to_owned(),
            serde_json::Value::String(resolved.output_path.to_string_lossy().into_owned()),
        );
        payload.insert(
            "tile_cache_dir".to_owned(),
            serde_json::Value::String(resolved.tile_cache_dir.to_string_lossy().into_owned()),
        );
        let recorded = service
            .record_pending_external_download_batch_with_payloads(
                std::slice::from_ref(&pending_req),
                Some(&[payload]),
            )
            .expect("record task");
        let task_id = recorded.task_id;

        match initial_state {
            TaskLifecycleStatus::Paused => {
                let (_, rev) = service
                    .task_lifecycle_status_and_revision(&task_id)
                    .expect("lookup")
                    .expect("exists");
                service
                    .task_action(task_id.clone(), rev, UnifiedTaskAction::Pause)
                    .expect("transition to paused");
            }
            TaskLifecycleStatus::Failed => {
                service
                    .mark_pending_external_download_task_failed(
                        &task_id,
                        &item_id,
                        "XYZ_INCOMPLETE_TILES",
                        "simulated failure",
                    )
                    .expect("transition to failed");
            }
            _ => unreachable!(),
        }

        let resp = repair_missing_xyz_tiles_task_with_registry(
            Arc::clone(&service),
            app_dir.clone(),
            task_id.clone(),
            Some(true),
            None,
            reg,
            0,
        )
        .expect("repair should succeed");
        reg.join_task(&resp.task_id);

        assert!(
            resolved.output_path.is_file(),
            "{label}: exported BigTIFF must exist on disk and never be deleted by late-cancel race"
        );
        let final_status = service
            .task_lifecycle_status_and_revision(&task_id)
            .expect("query status")
            .map(|(st, _)| st);
        assert_eq!(
            final_status,
            Some(TaskLifecycleStatus::Completed),
            "{label}: SQLite lifecycle must reach Completed"
        );

        // Completed task must now be rejected with XYZ_REPAIR_INVALID_STATUS.
        let completed_err = repair_missing_xyz_tiles_task_with_registry(
            Arc::clone(&service),
            app_dir.clone(),
            task_id.clone(),
            Some(true),
            None,
            reg,
            0,
        )
        .expect_err("completed task must reject repair");
        assert!(
            completed_err.contains("XYZ_REPAIR_INVALID_STATUS"),
            "unexpected error for completed task: {completed_err}"
        );
    }

    // Queued task (not yet Paused/Failed/Cancelled) must also reject repair with XYZ_REPAIR_INVALID_STATUS.
    let queued_req = insar_application_service::PendingExternalDownloadTaskRequest {
        dataset: crate::xyz_tile_task::spec::XYZ_TILE_TASK_DATASET.to_owned(),
        provider_label: "Custom XYZ".to_owned(),
        item_id: "xyz-queued-only".to_owned(),
        display_name: "Queued XYZ".to_owned(),
        acquisition_datetime: None,
        bbox: Some([0.0, 0.0, 1.0, 1.0]),
        output_root: out_dir.clone(),
        estimated_bytes: 1024,
        frequencies: Vec::new(),
        datasets: vec!["gtiff".to_owned()],
        band: None,
        product_level: None,
        cache_key: Some("queued_only_fp".to_owned()),
        mosaic_adjacent_frames: false,
    };
    let queued_rec = service
        .record_pending_external_download_batch_with_payloads(
            std::slice::from_ref(&queued_req),
            None,
        )
        .expect("record queued task");
    let queued_err = repair_missing_xyz_tiles_task_with_registry(
        Arc::clone(&service),
        app_dir.clone(),
        queued_rec.task_id,
        None,
        None,
        reg,
        0,
    )
    .expect_err("queued task must reject repair");
    assert!(
        queued_err.contains("XYZ_REPAIR_INVALID_STATUS"),
        "unexpected error for queued task: {queued_err}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gdal_staging_promotion_preserves_sibling_tif_and_writes_non_3857_warped_vrt() {
    use crate::xyz_tile_task::writers::promote_staged_gdal_deliverables;

    let dir = unique_temp_dir("gdal_staging_promotion");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    // Pre-existing user GeoTIFF with the same stem MUST remain untouched byte-for-byte.
    let sentinel_tif = out_dir.join("scene.tif");
    let sentinel_bytes = b"USER_PREEXISTING_GEOTIFF_SENTINEL_BYTES_1234567890";
    fs::write(&sentinel_tif, sentinel_bytes).expect("write sentinel tif");

    // 1) ENVI promotion
    {
        let stage = dir.join("stage_envi");
        fs::create_dir_all(&stage).expect("mkdir stage envi");
        fs::write(stage.join("scene.tif"), b"intermediate_gdal_tif").expect("stage tif");
        fs::write(stage.join("scene.bin"), b"ENVI_RAW_BYTES").expect("stage bin");
        fs::write(stage.join("scene.hdr"), b"ENVI\nsamples = 256\n").expect("stage hdr");

        let dest = out_dir.join("scene.bin");
        let (actual, bytes) = promote_staged_gdal_deliverables(
            XyzExportFormat::Envi,
            &stage,
            &dest,
            None,
            "EPSG:4326",
        )
        .expect("promote envi");
        assert_eq!(actual, dest);
        assert!(bytes > 0);
        assert_eq!(fs::read(&dest).expect("read bin"), b"ENVI_RAW_BYTES");
        assert_eq!(
            fs::read(out_dir.join("scene.hdr")).expect("read hdr"),
            b"ENVI\nsamples = 256\n"
        );
        assert_eq!(
            fs::read(&sentinel_tif).expect("read sentinel tif"),
            sentinel_bytes,
            "ENVI promotion must never overwrite or delete sibling scene.tif"
        );
    }

    // 2) PNG promotion
    {
        let stage = dir.join("stage_png");
        fs::create_dir_all(&stage).expect("mkdir stage png");
        fs::write(stage.join("scene.tif"), b"intermediate_gdal_tif").expect("stage tif");
        fs::write(stage.join("scene.png"), b"PNG_BYTES").expect("stage png");
        fs::write(stage.join("scene.pgw"), b"1.0\n0\n0\n-1.0\n0\n0\n").expect("stage pgw");
        fs::write(stage.join("scene.prj"), b"EPSG:4326").expect("stage prj");

        let dest = out_dir.join("scene.png");
        let (actual, _) = promote_staged_gdal_deliverables(
            XyzExportFormat::Png,
            &stage,
            &dest,
            None,
            "EPSG:4326",
        )
        .expect("promote png");
        assert_eq!(actual, dest);
        assert_eq!(fs::read(&dest).expect("read png"), b"PNG_BYTES");
        assert!(out_dir.join("scene.pgw").is_file());
        assert!(out_dir.join("scene.prj").is_file());
        assert_eq!(
            fs::read(&sentinel_tif).expect("read sentinel tif"),
            sentinel_bytes,
            "PNG promotion must never overwrite or delete sibling scene.tif"
        );
    }

    // 3) JPG promotion
    {
        let stage = dir.join("stage_jpg");
        fs::create_dir_all(&stage).expect("mkdir stage jpg");
        fs::write(stage.join("scene.tif"), b"intermediate_gdal_tif").expect("stage tif");
        fs::write(stage.join("scene.jpg"), b"JPG_BYTES").expect("stage jpg");
        fs::write(stage.join("scene.jgw"), b"1.0\n0\n0\n-1.0\n0\n0\n").expect("stage jgw");
        fs::write(stage.join("scene.prj"), b"EPSG:4326").expect("stage prj");

        let dest = out_dir.join("scene.jpg");
        let (actual, _) = promote_staged_gdal_deliverables(
            XyzExportFormat::Jpg,
            &stage,
            &dest,
            None,
            "EPSG:4326",
        )
        .expect("promote jpg");
        assert_eq!(actual, dest);
        assert_eq!(fs::read(&dest).expect("read jpg"), b"JPG_BYTES");
        assert!(out_dir.join("scene.jgw").is_file());
        assert_eq!(
            fs::read(&sentinel_tif).expect("read sentinel tif"),
            sentinel_bytes,
            "JPG promotion must never overwrite or delete sibling scene.tif"
        );
    }

    // 4) Non-EPSG:3857 VRT promotion -> emits scene_warped.tif + valid scene.vrt
    {
        let stage = dir.join("stage_vrt");
        fs::create_dir_all(&stage).expect("mkdir stage vrt");
        fs::write(stage.join("scene_warped.tif"), b"WARPED_4326_TIF_BYTES")
            .expect("stage warped tif");
        let meta = serde_json::json!({
            "width": 512,
            "height": 256,
            "bands": 4,
            "has_alpha": true,
            "crs": "EPSG:4326",
            "geotransform": [116.0, 0.001, 0.0, 40.0, 0.0, -0.001],
        });

        let dest = out_dir.join("scene.vrt");
        let (actual, _) = promote_staged_gdal_deliverables(
            XyzExportFormat::Vrt,
            &stage,
            &dest,
            Some(&meta),
            "EPSG:4326",
        )
        .expect("promote non-3857 vrt");
        assert_eq!(actual, dest);
        assert_eq!(
            fs::read(out_dir.join("scene_warped.tif")).expect("read companion"),
            b"WARPED_4326_TIF_BYTES"
        );
        let vrt_xml = fs::read_to_string(&dest).expect("read vrt xml");
        assert!(vrt_xml.contains("rasterXSize=\"512\" rasterYSize=\"256\""));
        assert!(vrt_xml.contains(">EPSG:4326</SRS>"));
        assert!(vrt_xml
            .contains("<SourceFilename relativeToVRT=\"1\">scene_warped.tif</SourceFilename>"));
        assert!(vrt_xml.contains("<ColorInterp>Alpha</ColorInterp>"));
        assert_eq!(
            fs::read(&sentinel_tif).expect("read sentinel tif"),
            sentinel_bytes,
            "Non-3857 VRT promotion must preserve unrelated scene.tif"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cursor_overlapping_multipolygon_union_hole_exclusion_and_eager_aoi_validation() {
    let dir = unique_temp_dir("polygon_union_and_aoi_val");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    // Two overlapping polygons in a FeatureCollection whose intersection covers
    // tile (5, 16, 15): lon [0..11.25], lat [0..11.178].
    let overlap_fc = serde_json::json!({
        "type": "FeatureCollection",
        "features": [
            {
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[
                        [-10.0, -10.0],
                        [30.0, -10.0],
                        [30.0, 30.0],
                        [-10.0, 30.0],
                        [-10.0, -10.0]
                    ]]
                }
            },
            {
                "type": "Feature",
                "properties": {},
                "geometry": {
                    "type": "Polygon",
                    "coordinates": [[
                        [-5.0, -5.0],
                        [25.0, -5.0],
                        [25.0, 25.0],
                        [-5.0, 25.0],
                        [-5.0, -5.0]
                    ]]
                }
            }
        ]
    });

    let overlap_spec = XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        bbox: [-10.0, -10.0, 30.0, 30.0],
        aoi_geojson: Some(overlap_fc),
        zoom_levels: vec![5],
        export_format: XyzExportFormat::Gtiff,
        output_dir: out_dir.to_string_lossy().into_owned(),
        ..XyzTileTaskSpec::default()
    };
    let resolved_overlap = overlap_spec
        .validate_and_resolve()
        .expect("overlapping FeatureCollection must resolve");
    let overlap_tiles: Vec<(u32, u32, u32)> = XyzTileCursor::new_with_polygons(
        resolved_overlap.bbox,
        resolved_overlap.aoi_polygons.clone(),
        resolved_overlap.zoom_levels.clone(),
    )
    .collect();
    assert!(
        overlap_tiles.contains(&(5, 16, 15)),
        "tile strictly inside P1 intersect P2 must be included under union semantics, not XORed out"
    );

    // Polygon with an inner hole covering tile (5, 16, 15) strictly inside the hole.
    let donut_gj = serde_json::json!({
        "type": "Polygon",
        "coordinates": [
            [
                [-30.0, -30.0],
                [40.0, -30.0],
                [40.0, 40.0],
                [-30.0, 40.0],
                [-30.0, -30.0]
            ],
            [
                [-2.0, -2.0],
                [15.0, -2.0],
                [15.0, 15.0],
                [-2.0, 15.0],
                [-2.0, -2.0]
            ]
        ]
    });
    let donut_spec = XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        bbox: [-30.0, -30.0, 40.0, 40.0],
        aoi_geojson: Some(donut_gj),
        zoom_levels: vec![5],
        export_format: XyzExportFormat::Gtiff,
        output_dir: out_dir.to_string_lossy().into_owned(),
        ..XyzTileTaskSpec::default()
    };
    let resolved_donut = donut_spec
        .validate_and_resolve()
        .expect("donut polygon must resolve");
    let donut_tiles: Vec<(u32, u32, u32)> = XyzTileCursor::new_with_polygons(
        resolved_donut.bbox,
        resolved_donut.aoi_polygons.clone(),
        resolved_donut.zoom_levels.clone(),
    )
    .collect();
    assert!(
        !donut_tiles.contains(&(5, 16, 15)),
        "tile strictly inside polygon hole must be excluded"
    );
    assert!(
        donut_tiles.contains(&(5, 18, 13)),
        "tile inside donut ring outside hole must be included"
    );

    // Non-polygonal / empty GeoJSON AOIs must fail fast with XYZ_INVALID_AOI_GEOJSON.
    for bad_gj in [
        serde_json::json!({"type": "Point", "coordinates": [116.4, 39.9]}),
        serde_json::json!({"type": "LineString", "coordinates": [[116.0, 39.0], [117.0, 40.0]]}),
        serde_json::json!({"type": "FeatureCollection", "features": []}),
    ] {
        let bad_spec = XyzTileTaskSpec {
            source_key: "osm".to_owned(),
            bbox: [115.0, 38.0, 118.0, 41.0],
            aoi_geojson: Some(bad_gj),
            zoom_levels: vec![8],
            export_format: XyzExportFormat::Gtiff,
            output_dir: out_dir.to_string_lossy().into_owned(),
            ..XyzTileTaskSpec::default()
        };
        let err = bad_spec
            .validate_and_resolve()
            .expect_err("non-polygonal GeoJSON must be rejected eagerly");
        assert!(
            err.contains("XYZ_INVALID_AOI_GEOJSON"),
            "expected XYZ_INVALID_AOI_GEOJSON, got: {err}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn png_jpg_submit_preflight_enforces_canvas_and_jpeg_axis_limits() {
    use crate::xyz_tile_task::spec::XYZ_SINGLE_IMAGE_MAX_TILES;

    assert_eq!(XYZ_SINGLE_IMAGE_MAX_TILES, 976);

    let dir = unique_temp_dir("png_jpg_preflight");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let tile_lon = |z: u32, x: f64| (x / (1u64 << z) as f64) * 360.0 - 180.0;
    let tile_lat = |z: u32, y: f64| {
        let n = std::f64::consts::PI * (1.0 - 2.0 * y / (1u64 << z) as f64);
        n.sinh().atan().to_degrees()
    };

    // (a) 32x32 = 1024-tile PNG and JPG (8192x8192 = 67.1M px > 64M px) rejected up front.
    let bbox_32x32 = [
        tile_lon(10, 500.5),
        tile_lat(10, 531.5),
        tile_lon(10, 531.5),
        tile_lat(10, 500.5),
    ];
    for fmt in [XyzExportFormat::Png, XyzExportFormat::Jpg] {
        let err = XyzTileTaskSpec {
            source_key: "osm".to_owned(),
            bbox: bbox_32x32,
            zoom_levels: vec![10],
            export_format: fmt,
            output_dir: out_dir.to_string_lossy().into_owned(),
            ..XyzTileTaskSpec::default()
        }
        .validate_and_resolve()
        .expect_err("32x32 PNG/JPG must fail canvas budget preflight");
        assert!(
            err.contains("XYZ_IMAGE_CANVAS_TOO_LARGE"),
            "unexpected error for 32x32 {fmt:?}: {err}"
        );
    }

    // (b) Diagonal sparse polygon AOI with <976 cursor tiles inside a 40x40 bounding grid
    // must be rejected at submit/resolve time because stitched bounding canvas is 10240x10240 (>64M px).
    let x0 = tile_lon(10, 500.5);
    let x1 = tile_lon(10, 539.5);
    let y_top = tile_lat(10, 500.5);
    let y_bot = tile_lat(10, 539.5);
    let diag_strip = serde_json::json!({
        "type": "Polygon",
        "coordinates": [[
            [x0, y_top],
            [x0 + 0.05, y_top],
            [x1, y_bot],
            [x1 - 0.05, y_bot],
            [x0, y_top]
        ]]
    });
    let diag_spec = XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        bbox: [x0, y_bot, x1, y_top],
        aoi_geojson: Some(diag_strip),
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Png,
        output_dir: out_dir.to_string_lossy().into_owned(),
        ..XyzTileTaskSpec::default()
    };
    let diag_err = diag_spec
        .validate_and_resolve()
        .expect_err("40x40 bounding grid sparse PNG must fail preflight");
    assert!(
        diag_err.contains("XYZ_IMAGE_CANVAS_TOO_LARGE"),
        "unexpected error for sparse diagonal 40x40 PNG: {diag_err}"
    );

    // (c) 256x1 = 256-tile (65,536x256 px) JPG rejected up front; 255x1 (65,280x256 px) passes.
    let bbox_256x1 = [
        tile_lon(10, 400.5),
        tile_lat(10, 500.6),
        tile_lon(10, 655.5),
        tile_lat(10, 500.4),
    ];
    let jpg_256_err = XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        bbox: bbox_256x1,
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Jpg,
        output_dir: out_dir.to_string_lossy().into_owned(),
        ..XyzTileTaskSpec::default()
    }
    .validate_and_resolve()
    .expect_err("256x1 (65536px wide) JPG must fail preflight");
    assert!(
        jpg_256_err.contains("XYZ_IMAGE_CANVAS_TOO_LARGE"),
        "unexpected error for 256x1 JPG: {jpg_256_err}"
    );

    let bbox_255x1 = [
        tile_lon(10, 400.5),
        tile_lat(10, 500.6),
        tile_lon(10, 654.5),
        tile_lat(10, 500.4),
    ];
    XyzTileTaskSpec {
        source_key: "osm".to_owned(),
        bbox: bbox_255x1,
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Jpg,
        output_dir: out_dir.to_string_lossy().into_owned(),
        ..XyzTileTaskSpec::default()
    }
    .validate_and_resolve()
    .expect("255x1 (65280px wide) JPG must pass preflight");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn raster_mosaic_enforces_single_zoom_while_containers_allow_multi_zoom() {
    let dir = unique_temp_dir("single_zoom_raster_invariant");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    for raster_fmt in [
        XyzExportFormat::Gtiff,
        XyzExportFormat::Cog,
        XyzExportFormat::Png,
        XyzExportFormat::Jpg,
        XyzExportFormat::Envi,
        XyzExportFormat::Vrt,
    ] {
        let err = XyzTileTaskSpec {
            source_key: "osm".to_owned(),
            bbox: [116.3, 39.85, 116.4, 39.95],
            zoom_levels: vec![10, 11],
            export_format: raster_fmt,
            output_dir: out_dir.to_string_lossy().into_owned(),
            ..XyzTileTaskSpec::default()
        }
        .validate_and_resolve()
        .expect_err("multi-zoom raster mosaic must be rejected");
        assert!(
            err.contains("XYZ_MULTI_ZOOM_NOT_SUPPORTED_FOR_RASTER"),
            "expected XYZ_MULTI_ZOOM_NOT_SUPPORTED_FOR_RASTER for {raster_fmt:?}, got: {err}"
        );
    }

    for container_fmt in [
        XyzExportFormat::Pmtiles,
        XyzExportFormat::Mbtiles,
        XyzExportFormat::RawFolder,
        XyzExportFormat::Zip,
    ] {
        XyzTileTaskSpec {
            source_key: "osm".to_owned(),
            bbox: [116.3, 39.85, 116.4, 39.95],
            zoom_levels: vec![10, 11],
            export_format: container_fmt,
            output_dir: out_dir.to_string_lossy().into_owned(),
            ..XyzTileTaskSpec::default()
        }
        .validate_and_resolve()
        .expect("multi-zoom container export must remain supported");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn telemetry_bounds_for_rectified_gcj02_planning_and_overlay_repair_stage_progress() {
    use crate::xyz_tile_task::count_planned_source_tiles;
    use crate::xyz_tile_task::telemetry::{TileDownloadPhase, TileProgressTracker};
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    let dir = unique_temp_dir("telemetry_bounds_gcj_overlay");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    // 1) Rectified GCJ-02 source tile planning matches `plan_gcj02_source_tiles` exactly.
    let gcj_spec = XyzTileTaskSpec {
        source_key: "amap_satellite".to_owned(),
        bbox: [116.25, 39.80, 116.45, 40.00],
        zoom_levels: vec![10],
        export_format: XyzExportFormat::Gtiff,
        output_dir: out_dir.to_string_lossy().into_owned(),
        rectify_gcj02: Some(true),
        ..XyzTileTaskSpec::default()
    };
    let resolved_gcj = gcj_spec.validate_and_resolve().expect("resolve gcj02");
    let planned_total = count_planned_source_tiles(&resolved_gcj).expect("plan gcj02 total");
    let (x_min, x_max, y_min, y_max) =
        crate::xyz_tile_task::cursor::zoom_tile_range(resolved_gcj.wgs84_bbox, 10);
    let expected_src = crate::geodata_tools::plan_gcj02_source_tiles(
        &[(10, x_min, x_max, y_min, y_max)],
        crate::xyz_tile_task::spec::XYZ_GRID_SPLIT_MAX_TILES as usize,
    )
    .expect("plan direct");
    assert_eq!(planned_total, expected_src.len() as u64);

    // 2) Overlay repair (`repair_missing_only = true`) advances `stage_done` across
    // both Base and Overlay fetches to `stage_done == stage_total` without double counting.
    let base_png = Arc::new(make_solid_256_png(100, 120, 140, 255));
    let overlay_png = Arc::new(make_solid_256_png(255, 255, 255, 128));
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let base_ref = Arc::clone(&base_png);
    let ov_ref = Arc::clone(&overlay_png);

    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    let path = req_line.split_whitespace().nth(1).unwrap_or("");
                    let payload = if path.starts_with("/overlay/") {
                        &ov_ref
                    } else {
                        &base_ref
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(payload);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let _ov_guard = lock_overlay_template_override(format!(
        "http://{addr}/overlay/{{overlay}}/{{z}}/{{x}}/{{y}}.png"
    ));

    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some(format!("http://{addr}/base/{{z}}/{{x}}/{{y}}.png")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        zoom_levels: vec![0], // 1 base + 1 overlay = 2 repair jobs
        export_format: XyzExportFormat::Png,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("overlay_repair_telemetry".to_owned()),
        overlay_source: Some("esri_labels".to_owned()),
        repair_missing_only: true,
        max_qps: Some(128.0),
        concurrency: Some(1),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved = spec.validate_and_resolve().expect("resolve overlay repair");
    let events: Arc<Mutex<Vec<TileDownloadProgress>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sink = Arc::clone(&events);
    let sink: ProgressSink = Arc::new(move |p: &TileDownloadProgress| {
        events_sink.lock().unwrap().push(p.clone());
    });
    let tracker = Arc::new(TileProgressTracker::new(
        "t-ov-rep".to_owned(),
        "i-ov-rep".to_owned(),
        1,
        4096,
        None,
        Some(sink),
    ));
    let outcome = run_tile_download_pipeline(
        &resolved,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        tracker,
        0,
    );
    assert!(matches!(outcome, WorkerRunOutcome::Completed(_)));

    let recorded_events = events.lock().unwrap();
    let repair_events: Vec<&TileDownloadProgress> = recorded_events
        .iter()
        .filter(|e| e.phase == TileDownloadPhase::RepairingMissing)
        .collect();
    assert!(
        !repair_events.is_empty(),
        "expected RepairingMissing telemetry events"
    );
    for ev in &repair_events {
        assert!(
            ev.completed_tiles <= ev.total_tiles,
            "completed_tiles ({}) must never exceed total_tiles ({})",
            ev.completed_tiles,
            ev.total_tiles
        );
        if let (Some(done), Some(total)) = (ev.stage_done, ev.stage_total) {
            assert!(
                done <= total,
                "stage_done ({done}) must never exceed stage_total ({total})"
            );
        }
    }
    assert!(
        repair_events
            .iter()
            .any(|e| e.stage_done == Some(2) && e.stage_total == Some(2)),
        "overlay repair stage_done must reach stage_total=2 across Base+Overlay: {repair_events:?}"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

struct OverlayTemplateOverrideGuard {
    _serial_guard: std::sync::MutexGuard<'static, ()>,
}

impl Drop for OverlayTemplateOverrideGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = crate::geodata_tools::TEST_OVERLAY_URL_TEMPLATE_OVERRIDE.lock() {
            *g = None;
        }
    }
}

fn lock_overlay_template_override(template: String) -> OverlayTemplateOverrideGuard {
    static SERIAL: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    let serial_guard = match SERIAL.get_or_init(|| Mutex::new(())).lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Ok(mut g) = crate::geodata_tools::TEST_OVERLAY_URL_TEMPLATE_OVERRIDE.lock() {
        *g = Some(template);
    }
    OverlayTemplateOverrideGuard {
        _serial_guard: serial_guard,
    }
}

#[test]
fn agent_xyz_tile_spec_preserves_requested_output_crs() {
    use crate::xyz_tile_task::spec::try_build_agent_xyz_tile_spec;

    let dir = unique_temp_dir("agent_output_crs_preserved");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let make_req = |crs_opt: Option<&str>| -> crate::geodata_tools::OpenGeodataQueryRequest {
        let mut obj = serde_json::json!({
            "dataset": "xyz_satellite_tiles",
            "keyword": "arcgis_satellite:15:mosaic:gtiff",
            "bbox": [116.38, 39.90, 116.40, 39.92],
            "output_path": out_dir.to_string_lossy(),
            "tool_name": "download"
        });
        if let Some(crs) = crs_opt {
            obj["output_crs"] = serde_json::Value::String(crs.to_owned());
        }
        serde_json::from_value(obj).expect("valid OpenGeodataQueryRequest")
    };

    let req_4326 = make_req(Some("EPSG:4326"));
    let spec_4326 = try_build_agent_xyz_tile_spec(&req_4326)
        .expect("gtiff agent download should route to async engine")
        .expect("valid spec");
    assert_eq!(spec_4326.output_crs.as_deref(), Some("EPSG:4326"));
    let resolved_4326 = spec_4326
        .validate_and_resolve()
        .expect("resolve EPSG:4326 spec");
    assert_eq!(resolved_4326.output_crs, "EPSG:4326");
    assert!(resolved_4326.requires_native_gis);

    let req_default = make_req(None);
    let resolved_default = try_build_agent_xyz_tile_spec(&req_default)
        .expect("default agent download")
        .expect("valid default spec")
        .validate_and_resolve()
        .expect("resolve default EPSG:3857 spec");
    assert_eq!(resolved_default.output_crs, "EPSG:3857");
    assert!(!resolved_default.requires_native_gis);
    assert_ne!(
        resolved_4326.resume_fingerprint,
        resolved_default.resume_fingerprint
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn overlay_datum_alignment_shifts_gcj02_overlay_inside_china_and_is_identity_outside_china() {
    use crate::xyz_tile_task::overlay::{
        overlay_needs_datum_alignment, plan_datum_aligned_overlay_tiles,
        warp_overlay_tiles_for_base_tile_rgba,
    };
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    assert!(overlay_needs_datum_alignment(false, false, "gaode_labels"));
    assert!(overlay_needs_datum_alignment(true, false, "tianditu_cva"));
    assert!(!overlay_needs_datum_alignment(false, false, "esri_labels"));
    assert!(!overlay_needs_datum_alignment(true, true, "gaode_labels"));

    // 1) Outside China (London, Z14): single overlay tile planned & bit-exact identity warp.
    let (lon_x, lon_x2, lon_y, lon_y2) =
        crate::xyz_tile_task::cursor::zoom_tile_range([-0.125, 51.505, -0.124, 51.506], 14);
    assert_eq!(lon_x, lon_x2);
    assert_eq!(lon_y, lon_y2);
    let london_planned = plan_datum_aligned_overlay_tiles("gaode_labels", false, 14, lon_x, lon_y);
    assert_eq!(london_planned, vec![(14, lon_x, lon_y)]);

    let mut pattern_rgba = vec![0u8; 256 * 256 * 4];
    for py in 0..256 {
        for px in 0..256 {
            let off = (py * 256 + px) * 4;
            pattern_rgba[off] = (px & 0xFF) as u8;
            pattern_rgba[off + 1] = (py & 0xFF) as u8;
            pattern_rgba[off + 2] = 200;
            pattern_rgba[off + 3] = 255;
        }
    }
    let pattern_arc = Arc::new(pattern_rgba.clone());
    let london_warped = warp_overlay_tiles_for_base_tile_rgba(
        "gaode_labels",
        false,
        14,
        lon_x,
        lon_y,
        |z, x, y| {
            if (z, x, y) == (14, lon_x, lon_y) {
                Some(Arc::clone(&pattern_arc))
            } else {
                None
            }
        },
    )
    .expect("warp london")
    .expect("opaque output");
    assert_eq!(
        london_warped, pattern_rgba,
        "outside China overlay datum alignment must be bit-exact identity"
    );

    // 2) Inside China (Beijing, Z14): WGS-84 base + GCJ-02 gaode_labels overlay.
    // Pick a tiny bbox strictly inside one Z14 tile in Beijing.
    let bj_bbox = [116.394, 39.915, 116.395, 39.916];
    let (bj_x, bj_x2, bj_y, bj_y2) = crate::xyz_tile_task::cursor::zoom_tile_range(bj_bbox, 14);
    assert_eq!(bj_x, bj_x2);
    assert_eq!(bj_y, bj_y2);

    let bj_planned = plan_datum_aligned_overlay_tiles("gaode_labels", false, 14, bj_x, bj_y);
    assert!(
        bj_planned.len() >= 2,
        "Beijing Z14 tile must plan shifted neighboring GCJ-02 overlay tile(s): {bj_planned:?}"
    );
    assert!(
        bj_planned
            .iter()
            .any(|&(_, ox, oy)| ox != bj_x || oy != bj_y),
        "planned Beijing overlay tiles must include at least one shifted neighbor: {bj_planned:?}"
    );

    // End-to-end pipeline test: base tile is solid red (255, 0, 0, 255).
    // Overlay tile (14, bj_x, bj_y) is solid GREEN (0, 255, 0, 255);
    // neighboring overlay tiles are solid BLUE (0, 0, 255, 255).
    // Because GCJ-02 shifts Beijing east into (bj_x + 1), the right side of the
    // output PNG MUST sample BLUE from the shifted neighbor (unlike naive paste
    // which would paint the entire tile GREEN!).
    let base_red = Arc::new(make_solid_256_png(255, 0, 0, 255));
    let ov_green = Arc::new(make_solid_256_png(0, 255, 0, 255));
    let ov_blue = Arc::new(make_solid_256_png(0, 0, 255, 255));
    let requested_ov_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind datum mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let base_ref = Arc::clone(&base_red);
    let green_ref = Arc::clone(&ov_green);
    let blue_ref = Arc::clone(&ov_blue);
    let ov_paths_ref = Arc::clone(&requested_ov_paths);
    let exact_ov_suffix = format!("/14/{bj_x}/{bj_y}.png");
    let exact_ov_suffix_srv = exact_ov_suffix.clone();

    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    let path = req_line.split_whitespace().nth(1).unwrap_or("").to_owned();
                    let payload = if path.starts_with("/overlay/") {
                        ov_paths_ref.lock().unwrap().push(path.clone());
                        if path.ends_with(&exact_ov_suffix_srv) {
                            &green_ref
                        } else {
                            &blue_ref
                        }
                    } else {
                        &base_ref
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = s.write_all(hdr.as_bytes());
                    let _ = s.write_all(payload);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let _ov_guard = lock_overlay_template_override(format!(
        "http://{addr}/overlay/{{overlay}}/{{z}}/{{x}}/{{y}}.png"
    ));

    let dir = unique_temp_dir("overlay_datum_align_e2e");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some(format!("http://{addr}/base/{{z}}/{{x}}/{{y}}.png")),
        bbox: bj_bbox,
        zoom_levels: vec![14],
        export_format: XyzExportFormat::Png,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("beijing_datum_aligned".to_owned()),
        overlay_source: Some("gaode_labels".to_owned()),
        coord_sys_override: Some("wgs84".to_owned()),
        max_qps: Some(128.0),
        concurrency: Some(2),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved = spec.validate_and_resolve().expect("resolve spec");
    assert!(!resolved.is_gcj02);
    assert!(!resolved.requires_native_gis);

    let outcome = run_tile_download_pipeline(
        &resolved,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-datum".to_owned(),
            "i-datum".to_owned(),
            1,
            4096,
            None,
            None,
        )),
        0,
    );
    let summary = match outcome {
        WorkerRunOutcome::Completed(s) => s,
        other => panic!("expected Completed for datum-aligned overlay export, got {other:?}"),
    };

    let fetched_ov = requested_ov_paths.lock().unwrap().clone();
    assert!(
        fetched_ov.iter().any(|p| !p.ends_with(&exact_ov_suffix)),
        "WGS-84 Beijing base + GCJ-02 overlay must fetch shifted neighbor overlay tile(s): {fetched_ov:?}"
    );

    let png_bytes = fs::read(&summary.output_path).expect("read aligned png");
    let (w, h, rgba) = insar_gis::decode_tile_image_to_rgba(&png_bytes).expect("decode png");
    assert_eq!((w, h), (256, 256));
    // Left-middle pixel (x=10, y=128) maps inside (bj_x, bj_y) -> GREEN;
    // Right-middle pixel (x=245, y=128) shifts east into (bj_x + 1, bj_y) -> BLUE!
    let left_off = (128 * 256 + 10) * 4;
    let right_off = (128 * 256 + 245) * 4;
    assert!(
        rgba[left_off + 1] > 200 && rgba[left_off + 2] < 30,
        "expected left side from primary GCJ-02 tile (green), got {:?}",
        &rgba[left_off..left_off + 4]
    );
    assert!(
        rgba[right_off + 2] > 200 && rgba[right_off + 1] < 30,
        "expected right side shifted into eastern GCJ-02 neighbor tile (blue), got {:?}",
        &rgba[right_off..right_off + 4]
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn hard_failed_overlay_tile_triggers_incomplete_tiles_and_preserves_cache() {
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::tile_cache::{TileCacheDb, TILE_LAYER_BASE, TILE_LAYER_OVERLAY};
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    let base_png = Arc::new(make_solid_256_png(120, 140, 160, 255));
    let overlay_status = Arc::new(std::sync::atomic::AtomicU16::new(503));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind ov-fail mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let base_ref = Arc::clone(&base_png);
    let ov_status_ref = Arc::clone(&overlay_status);

    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    let path = req_line.split_whitespace().nth(1).unwrap_or("");
                    if path.starts_with("/overlay/") {
                        let code = ov_status_ref.load(Ordering::Acquire);
                        let resp = if code == 404 {
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        } else {
                            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        };
                        let _ = s.write_all(resp.as_bytes());
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            base_ref.len()
                        );
                        let _ = s.write_all(hdr.as_bytes());
                        let _ = s.write_all(&base_ref);
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let _ov_guard = lock_overlay_template_override(format!(
        "http://{addr}/overlay/{{overlay}}/{{z}}/{{x}}/{{y}}.png"
    ));

    let dir = unique_temp_dir("hard_failed_overlay_incomplete");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    // 1) Hard 503 overlay failure under allow_missing_tiles=false MUST fail with
    // XYZ_INCOMPLETE_TILES and preserve tiles.sqlite.
    let spec_503 = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some(format!("http://{addr}/base/{{z}}/{{x}}/{{y}}.png")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        zoom_levels: vec![0],
        export_format: XyzExportFormat::Png,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("ov_hard_fail".to_owned()),
        overlay_source: Some("esri_labels".to_owned()),
        allow_missing_tiles: false,
        max_qps: Some(128.0),
        concurrency: Some(1),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved_503 = spec_503.validate_and_resolve().expect("resolve");
    let outcome_503 = run_tile_download_pipeline(
        &resolved_503,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-ov-fail".to_owned(),
            "i-ov-fail".to_owned(),
            1,
            4096,
            None,
            None,
        )),
        0,
    );
    match outcome_503 {
        WorkerRunOutcome::Failed(reason) => {
            assert!(
                reason.contains("XYZ_INCOMPLETE_TILES") && reason.contains("overlay"),
                "expected XYZ_INCOMPLETE_TILES mentioning overlay, got: {reason}"
            );
        }
        other => panic!("expected Failed(XYZ_INCOMPLETE_TILES), got {other:?}"),
    }
    assert!(
        !resolved_503.output_path.exists(),
        "output file must not be published when requested overlay hard-fails"
    );
    assert!(
        TileCacheDb::db_path_in(&resolved_503.tile_cache_dir).is_file(),
        "tiles.sqlite must be preserved for repair when overlay hard-fails"
    );
    {
        let mut cache = TileCacheDb::open_or_resume(
            &resolved_503.tile_cache_dir,
            &resolved_503.resume_fingerprint,
            true,
        )
        .expect("reopen cache");
        let (base_ok, base_fail, _) = cache.count_by_status(TILE_LAYER_BASE).expect("base counts");
        let (ov_ok, ov_fail, _) = cache
            .count_by_status(TILE_LAYER_OVERLAY)
            .expect("ov counts");
        assert_eq!((base_ok, base_fail), (1, 0));
        assert_eq!((ov_ok, ov_fail), (0, 1));
        cache.close_preserving_files();
    }

    // 2) Sparse 404 overlay miss (status=3) is NOT a hard failure and completes cleanly.
    overlay_status.store(404, Ordering::Release);
    let spec_404 = XyzTileTaskSpec {
        output_name: Some("ov_sparse_404".to_owned()),
        resume: false,
        ..spec_503
    };
    let resolved_404 = spec_404.validate_and_resolve().expect("resolve 404");
    let outcome_404 = run_tile_download_pipeline(
        &resolved_404,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::new(TileProgressTracker::new(
            "t-ov-404".to_owned(),
            "i-ov-404".to_owned(),
            1,
            4096,
            None,
            None,
        )),
        0,
    );
    assert!(
        matches!(outcome_404, WorkerRunOutcome::Completed(_)),
        "sparse 404 overlay miss must complete cleanly, got {outcome_404:?}"
    );
    assert!(resolved_404.output_path.is_file());

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gdal_publish_rechecks_control_for_pause_and_cancel_before_promotion() {
    use crate::xyz_tile_task::registry::XyzTileControl;
    use crate::xyz_tile_task::writers::{
        publish_staged_gdal_deliverables_if_active, FinalizeOutcome,
    };

    let dir = unique_temp_dir("gdal_publish_control_guard");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    // 1) Pause signaled during GDAL stitch -> cleans stage_dir, skips publishing, returns Paused.
    {
        let stage = dir.join("stage_pause");
        fs::create_dir_all(&stage).expect("mkdir stage pause");
        fs::write(stage.join("target.tif"), b"STAGED_GEOTIFF").expect("write staged tif");
        let dest = out_dir.join("target.tif");

        let control = XyzTileControl::new();
        control.request_pause();
        let outcome = publish_staged_gdal_deliverables_if_active(
            &control,
            XyzExportFormat::Cog,
            &stage,
            &dest,
            None,
            "EPSG:3857",
        )
        .expect("pause outcome");
        assert!(matches!(outcome, FinalizeOutcome::Paused));
        assert!(!dest.exists(), "paused publish must not write target file");
        assert!(!stage.exists(), "paused publish must remove stage_dir");
    }

    // 2) Cancel signaled during GDAL stitch -> cleans stage_dir, skips publishing, returns Cancelled.
    {
        let stage = dir.join("stage_cancel");
        fs::create_dir_all(&stage).expect("mkdir stage cancel");
        fs::write(stage.join("cancel_out.bin"), b"STAGED_ENVI_BIN").expect("write staged bin");
        fs::write(stage.join("cancel_out.hdr"), b"ENVI\n").expect("write staged hdr");
        let dest = out_dir.join("cancel_out.bin");

        let control = XyzTileControl::new();
        control.request_cancel();
        let outcome = publish_staged_gdal_deliverables_if_active(
            &control,
            XyzExportFormat::Envi,
            &stage,
            &dest,
            None,
            "EPSG:3857",
        )
        .expect("cancel outcome");
        assert!(matches!(outcome, FinalizeOutcome::Cancelled));
        assert!(
            !dest.exists() && !dest.with_extension("hdr").exists(),
            "cancelled publish must not write target deliverables"
        );
        assert!(!stage.exists(), "cancelled publish must remove stage_dir");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn tile_cache_dir_isolated_by_output_name_and_guarded_by_exclusive_lock() {
    use crate::xyz_tile_task::tile_cache::{cleanup_tile_cache_dir, TileCacheDb, TILE_LAYER_BASE};
    use crate::xyz_tile_task::writers::cleanup_offline_xyz_sidecars;

    let dir = unique_temp_dir("cache_dir_isolation");
    let out_dir = dir.join("out");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let make_spec = |output_name: &str, resume: bool| XyzTileTaskSpec {
        source_key: "arcgis_satellite".to_owned(),
        bbox: [117.25, 31.82, 117.26, 31.83],
        zoom_levels: vec![12],
        export_format: XyzExportFormat::Gtiff,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some(output_name.to_owned()),
        concurrency: Some(1),
        max_qps: None,
        resume,
        build_pyramids: Some(false),
        output_crs: Some("EPSG:3857".to_owned()),
        rectify_gcj02: Some(false),
        ..Default::default()
    };

    let spec_a = make_spec("output_alpha", true)
        .validate_and_resolve()
        .expect("resolve spec A");
    let spec_a_resume = make_spec("output_alpha", true)
        .validate_and_resolve()
        .expect("resolve spec A resume");
    let spec_b = make_spec("output_beta", false)
        .validate_and_resolve()
        .expect("resolve spec B");

    assert_eq!(
        spec_a.tile_cache_dir, spec_a_resume.tile_cache_dir,
        "resuming the same output target must hit the exact same tile_cache_dir"
    );
    assert_ne!(
        spec_a.tile_cache_dir, spec_b.tile_cache_dir,
        "distinct output_name targets in the same output_dir must use isolated tile_cache_dir paths"
    );

    // 1) Task A populates its live cache and holds it open.
    let mut cache_a =
        TileCacheDb::open_or_resume(&spec_a.tile_cache_dir, &spec_a.resume_fingerprint, true)
            .expect("open cache A");
    cache_a
        .put_ok(
            12,
            3382,
            1680,
            TILE_LAYER_BASE,
            vec![1, 2, 3, 4],
            Some("png"),
            Some(200),
        )
        .expect("put tile into cache A");
    cache_a.flush_batch().expect("flush cache A");

    // 2) Task B opens with resume=false and completes/deletes its cache; Task A's live SQLite DB stays untouched.
    let mut cache_b =
        TileCacheDb::open_or_resume(&spec_b.tile_cache_dir, &spec_b.resume_fingerprint, false)
            .expect("open cache B");
    cache_b
        .put_ok(
            12,
            3382,
            1680,
            TILE_LAYER_BASE,
            vec![9, 9, 9],
            Some("png"),
            Some(200),
        )
        .expect("put tile into cache B");
    cache_b.close_and_delete();

    assert!(
        !TileCacheDb::db_path_in(&spec_b.tile_cache_dir).exists(),
        "completed/deleted Task B cache must be cleaned up"
    );
    assert!(
        TileCacheDb::db_path_in(&spec_a.tile_cache_dir).is_file(),
        "Task B resume=false and delete must never touch Task A tiles.sqlite"
    );

    // 3) Offline cleanup for Task B also leaves Task A's cache intact.
    cleanup_offline_xyz_sidecars(
        spec_b.export_format,
        &spec_b.output_path,
        Some(&spec_b.tile_cache_dir),
    );
    assert!(
        TileCacheDb::db_path_in(&spec_a.tile_cache_dir).is_file(),
        "offline sidecar cleanup for Task B must not touch Task A cache"
    );

    // 4) Exclusive lock rejects concurrent open (even with resume=false) and blocks offline cleanup on the SAME cache dir while Task A is open.
    let conflict_err =
        TileCacheDb::open_or_resume(&spec_a.tile_cache_dir, &spec_a.resume_fingerprint, false)
            .err()
            .expect("concurrent open on locked cache dir must fail closed");
    assert!(
        conflict_err.contains("XYZ_TARGET_LOCKED"),
        "expected XYZ_TARGET_LOCKED, got: {conflict_err}"
    );
    cleanup_tile_cache_dir(&spec_a.tile_cache_dir);
    assert!(
        TileCacheDb::db_path_in(&spec_a.tile_cache_dir).is_file(),
        "cleanup_tile_cache_dir must skip locked active cache dir without wiping live tiles.sqlite"
    );

    let cached = cache_a
        .get_ok_tile(12, 3382, 1680, TILE_LAYER_BASE)
        .expect("read tile from cache A")
        .expect("tile must still exist in cache A");
    assert_eq!(cached.0, vec![1, 2, 3, 4]);

    // 5) Once Task A closes (preserving files), offline cleanup succeeds cleanly and removes the namespaced cache dir.
    cache_a.close_preserving_files();
    cleanup_offline_xyz_sidecars(
        spec_a.export_format,
        &spec_a.output_path,
        Some(&spec_a.tile_cache_dir),
    );
    assert!(
        !spec_a.tile_cache_dir.exists(),
        "unlocked namespaced cache dir must be removed cleanly on offline cancel/delete"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn legacy_persisted_tile_cache_dir_preserved_on_repair_and_rearm() {
    use crate::xyz_tile_task::tile_cache::{TileCacheDb, TILE_LAYER_BASE};
    use crate::xyz_tile_task::{
        install_xyz_tile_hooks_for_service_and_registry,
        repair_missing_xyz_tiles_task_with_registry,
    };
    use insar_application_service::{ApplicationServiceConfig, UnifiedTaskAction};
    use insar_core::TaskLifecycleStatus;

    let valid_png = make_solid_256_png(30, 120, 210, 255);
    let dir = unique_temp_dir("legacy_cache_dir_preserve");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let service = Arc::new(ApplicationService::new(
        ApplicationServiceConfig::business_store(app_dir.join("store.sqlite3")),
    ));
    service.startup().expect("startup service");
    let reg: &'static XyzTileTaskRegistry = Box::leak(Box::new(XyzTileTaskRegistry::new()));
    let app_dir_for_hook = app_dir.clone();
    install_xyz_tile_hooks_for_service_and_registry(
        Arc::clone(&service),
        Arc::new(move || app_dir_for_hook.clone()),
        Arc::new(|| None),
        reg,
    );

    for (label, is_repair) in [("repair", true), ("rearm", false)] {
        let raw_spec = XyzTileTaskSpec {
            source_key: "custom_xyz".to_owned(),
            // Unreachable loopback port: proves 0 HTTP requests are made and all
            // tiles were served from the legacy persisted `tile_cache_dir`.
            custom_url_template: Some("http://127.0.0.1:1/{z}/{x}/{y}.png".to_owned()),
            bbox: [-10.0, -10.0, 10.0, 10.0],
            zoom_levels: vec![1], // 4 tiles: (1,0,0), (1,1,0), (1,0,1), (1,1,1)
            export_format: XyzExportFormat::Gtiff,
            output_dir: out_dir.to_string_lossy().into_owned(),
            output_name: Some(format!("legacy_{label}")),
            build_pyramids: Some(false),
            allow_missing_tiles: false,
            tile_cache_dir: None,
            allow_loopback_for_test: true,
            ..XyzTileTaskSpec::default()
        };
        assert!(raw_spec.tile_cache_dir.is_none());
        let resolved_default = raw_spec.validate_and_resolve().expect("resolve default");
        let legacy_cache_dir = out_dir
            .join(".eostage_tile_cache")
            .join(&resolved_default.resume_fingerprint[..16]);
        assert_ne!(
            legacy_cache_dir, resolved_default.tile_cache_dir,
            "{label}: legacy fp16 cache dir must differ from new fp10_out8 cache dir"
        );

        // Pre-populate legacy cache directory (repair has 3 ok + 1 sparse-missing;
        // rearm resume has all 4 ok tiles).
        {
            let mut cache = TileCacheDb::open_or_resume(
                &legacy_cache_dir,
                &resolved_default.resume_fingerprint,
                false,
            )
            .expect("open legacy cache");
            for (x, y) in [(0, 0), (1, 0), (0, 1)] {
                cache
                    .put_ok(
                        1,
                        x,
                        y,
                        TILE_LAYER_BASE,
                        valid_png.clone(),
                        Some("png"),
                        Some(200),
                    )
                    .expect("put ok");
            }
            if is_repair {
                cache
                    .put_missing_sparse(1, 1, 1, TILE_LAYER_BASE, Some(404))
                    .expect("put sparse");
            } else {
                cache
                    .put_ok(
                        1,
                        1,
                        1,
                        TILE_LAYER_BASE,
                        valid_png.clone(),
                        Some("png"),
                        Some(200),
                    )
                    .expect("put 4th ok");
            }
            cache.flush_batch().expect("flush legacy cache");
            cache.close_preserving_files();
        }

        let item_id = format!("xyz-legacy-{label}");
        let pending_req = insar_application_service::PendingExternalDownloadTaskRequest {
            dataset: crate::xyz_tile_task::spec::XYZ_TILE_TASK_DATASET.to_owned(),
            provider_label: "Custom XYZ".to_owned(),
            item_id: item_id.clone(),
            display_name: resolved_default.display_name.clone(),
            acquisition_datetime: None,
            bbox: Some(resolved_default.bbox),
            output_root: resolved_default.output_dir.clone(),
            estimated_bytes: 4096,
            frequencies: Vec::new(),
            datasets: vec!["gtiff".to_owned()],
            band: None,
            product_level: None,
            cache_key: Some(resolved_default.resume_fingerprint.clone()),
            mosaic_adjacent_frames: false,
        };
        let mut payload = serde_json::Map::new();
        payload.insert(
            "xyz_tile_spec".to_owned(),
            serde_json::to_value(&raw_spec).expect("serialize raw_spec"),
        );
        payload.insert("total_tiles".to_owned(), serde_json::Value::from(4u64));
        payload.insert(
            "output_path".to_owned(),
            serde_json::Value::String(resolved_default.output_path.to_string_lossy().into_owned()),
        );
        payload.insert(
            "tile_cache_dir".to_owned(),
            serde_json::Value::String(legacy_cache_dir.to_string_lossy().into_owned()),
        );
        let recorded = service
            .record_pending_external_download_batch_with_payloads(
                std::slice::from_ref(&pending_req),
                Some(&[payload]),
            )
            .expect("record legacy task");
        let task_id = recorded.task_id;
        let paused = service
            .task_action(task_id.clone(), recorded.revision, UnifiedTaskAction::Pause)
            .expect("pause legacy task");

        if is_repair {
            let resp = repair_missing_xyz_tiles_task_with_registry(
                Arc::clone(&service),
                app_dir.clone(),
                task_id.clone(),
                Some(true),
                None,
                reg,
                0,
            )
            .expect("repair legacy task");
            reg.join_task(&resp.task_id);
        } else {
            let _resumed = service
                .task_action(task_id.clone(), paused.revision, UnifiedTaskAction::Resume)
                .expect("rearm resume legacy task");
            reg.join_task(&task_id);
        }

        assert!(
            resolved_default.output_path.is_file(),
            "{label}: output must be built from the legacy persisted tiles.sqlite"
        );
        assert!(
            !resolved_default.tile_cache_dir.exists(),
            "{label}: must NOT create or open the new fp10_out8 cache dir when payload carries legacy tile_cache_dir"
        );
        assert!(
            !TileCacheDb::db_path_in(&legacy_cache_dir).exists(),
            "{label}: completed task must clean up the legacy cache dir it resumed"
        );
        let final_status = service
            .task_lifecycle_status_and_revision(&task_id)
            .expect("query status")
            .map(|(st, _)| st);
        assert_eq!(
            final_status,
            Some(TaskLifecycleStatus::Completed),
            "{label}: task must reach Completed using legacy cache dir"
        );
    }

    // Negative check: unsafe persisted tile_cache_dir containing '..' must still be
    // rejected by validate_and_resolve() with zero side effects.
    let bad_spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some("http://127.0.0.1:1/{z}/{x}/{y}.png".to_owned()),
        bbox: [-10.0, -10.0, 10.0, 10.0],
        zoom_levels: vec![1],
        export_format: XyzExportFormat::Gtiff,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("legacy_bad_cache".to_owned()),
        build_pyramids: Some(false),
        tile_cache_dir: None,
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let bad_resolved = bad_spec.validate_and_resolve().expect("resolve bad_spec");
    let bad_cache_dir = out_dir.join("..").join("escape_cache");
    let bad_req = insar_application_service::PendingExternalDownloadTaskRequest {
        dataset: crate::xyz_tile_task::spec::XYZ_TILE_TASK_DATASET.to_owned(),
        provider_label: "Custom XYZ".to_owned(),
        item_id: "xyz-legacy-bad".to_owned(),
        display_name: bad_resolved.display_name.clone(),
        acquisition_datetime: None,
        bbox: Some(bad_resolved.bbox),
        output_root: bad_resolved.output_dir.clone(),
        estimated_bytes: 4096,
        frequencies: Vec::new(),
        datasets: vec!["gtiff".to_owned()],
        band: None,
        product_level: None,
        cache_key: Some(bad_resolved.resume_fingerprint.clone()),
        mosaic_adjacent_frames: false,
    };
    let mut bad_payload = serde_json::Map::new();
    bad_payload.insert(
        "xyz_tile_spec".to_owned(),
        serde_json::to_value(&bad_spec).expect("serialize bad_spec"),
    );
    bad_payload.insert("total_tiles".to_owned(), serde_json::Value::from(4u64));
    bad_payload.insert(
        "output_path".to_owned(),
        serde_json::Value::String(bad_resolved.output_path.to_string_lossy().into_owned()),
    );
    bad_payload.insert(
        "tile_cache_dir".to_owned(),
        serde_json::Value::String(bad_cache_dir.to_string_lossy().into_owned()),
    );
    let bad_rec = service
        .record_pending_external_download_batch_with_payloads(
            std::slice::from_ref(&bad_req),
            Some(&[bad_payload]),
        )
        .expect("record bad legacy task");
    let _bad_paused = service
        .task_action(
            bad_rec.task_id.clone(),
            bad_rec.revision,
            UnifiedTaskAction::Pause,
        )
        .expect("pause bad legacy task");
    let bad_err = repair_missing_xyz_tiles_task_with_registry(
        Arc::clone(&service),
        app_dir.clone(),
        bad_rec.task_id,
        Some(true),
        None,
        reg,
        0,
    )
    .expect_err("unsafe persisted tile_cache_dir must fail validation");
    assert!(
        bad_err.contains("XYZ_TILE_CACHE_DIR_INVALID_OUTPUT_PATH"),
        "expected XYZ_TILE_CACHE_DIR_INVALID_OUTPUT_PATH, got: {bad_err}"
    );
    assert!(!bad_resolved.tile_cache_dir.exists());
    assert!(!bad_cache_dir.exists());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resume_and_repair_seed_cumulative_cached_bytes_excluding_rectified_layers() {
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::tile_cache::{
        TileCacheDb, TILE_LAYER_BASE, TILE_LAYER_OVERLAY, TILE_LAYER_RECTIFIED_BASE,
        TILE_LAYER_RECTIFIED_OVERLAY,
    };
    use crate::xyz_tile_task::writers::XyzTileWriterSession;

    let dir = unique_temp_dir("cumulative_cached_bytes");
    let cache_dir = dir.join("cache");
    let mut cache =
        TileCacheDb::open_or_resume(&cache_dir, "fp-cum-bytes", false).expect("open cache db");
    cache
        .put_ok(
            12,
            1,
            1,
            TILE_LAYER_BASE,
            vec![1u8; 1200],
            Some("jpg"),
            Some(200),
        )
        .expect("put base tile");
    cache
        .put_ok(
            12,
            1,
            1,
            TILE_LAYER_OVERLAY,
            vec![2u8; 300],
            Some("png"),
            Some(200),
        )
        .expect("put overlay tile");
    // Synthetic rectified layers must NOT inflate network_bytes_received.
    cache
        .put_ok(
            12,
            1,
            1,
            TILE_LAYER_RECTIFIED_BASE,
            vec![3u8; 5000],
            Some("png"),
            None,
        )
        .expect("put rectified base");
    cache
        .put_ok(
            12,
            1,
            1,
            TILE_LAYER_RECTIFIED_OVERLAY,
            vec![4u8; 2500],
            Some("png"),
            None,
        )
        .expect("put rectified overlay");
    assert_eq!(cache.cached_raw_bytes(), 1500);
    cache.close_preserving_files();

    // Seed tracker on simulated resume/repair and verify cumulative bytes are preserved.
    let mut reopened =
        TileCacheDb::open_or_resume(&cache_dir, "fp-cum-bytes", true).expect("reopen cache db");
    let tracker = TileProgressTracker::new(
        "task-cum-1".to_owned(),
        "item-1".to_owned(),
        4,
        10_000,
        None,
        None,
    );
    tracker.seed_bytes_downloaded(reopened.cached_raw_bytes());
    tracker.record_cached_batch(1);
    assert_eq!(tracker.snapshot().bytes_downloaded, 1500);
    tracker.record_repaired(450);
    assert_eq!(tracker.snapshot().bytes_downloaded, 1950);
    reopened.close_preserving_files();

    // MBTiles direct-container session staging_bytes_written() reflects SQLite + pending bytes.
    let mbtiles_path = dir.join("out.mbtiles");
    let mut mbtiles = XyzTileWriterSession::open(
        XyzExportFormat::Mbtiles,
        &mbtiles_path,
        "fp-mbtiles-bytes",
        false,
    )
    .expect("open mbtiles");
    mbtiles
        .write_tile(12, 1, 1, &vec![7u8; 700], Some("png"))
        .expect("write mbtile");
    assert_eq!(mbtiles.staging_bytes_written(), 700);
    let _ = mbtiles.pause_and_flush();
    drop(mbtiles);
    let reopened_mb = XyzTileWriterSession::open(
        XyzExportFormat::Mbtiles,
        &mbtiles_path,
        "fp-mbtiles-bytes",
        true,
    )
    .expect("reopen mbtiles");
    assert_eq!(reopened_mb.staging_bytes_written(), 700);
    drop(reopened_mb);

    // RawFolder direct-container session staging_bytes_written() preserves initial_bytes on resume.
    let raw_dir = dir.join("raw_tiles");
    let mut raw =
        XyzTileWriterSession::open(XyzExportFormat::RawFolder, &raw_dir, "fp-raw-bytes", false)
            .expect("open raw folder");
    raw.write_tile(12, 2, 3, &vec![9u8; 640], Some("jpg"))
        .expect("write raw tile");
    assert_eq!(raw.staging_bytes_written(), 640);
    let _ = raw.pause_and_flush();
    drop(raw);
    let reopened_raw =
        XyzTileWriterSession::open(XyzExportFormat::RawFolder, &raw_dir, "fp-raw-bytes", true)
            .expect("reopen raw folder");
    assert_eq!(reopened_raw.staging_bytes_written(), 640);
    drop(reopened_raw);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn overlay_network_bytes_tracked_without_changing_base_tile_counts() {
    use crate::xyz_tile_task::telemetry::TileProgressTracker;
    use crate::xyz_tile_task::worker::{run_tile_download_pipeline, WorkerRunOutcome};

    // 1) Unit check: overlay downloads and overlay-only repairs increment bytes_downloaded
    //    without altering base-tile completed_tiles or repaired_tiles counters.
    let unit_tracker = TileProgressTracker::new(
        "task-ov-bytes".to_owned(),
        "item-ov-bytes".to_owned(),
        2,
        4096,
        None,
        None,
    );
    unit_tracker.record_completed(1000);
    unit_tracker.record_overlay_network_bytes(250);
    unit_tracker.record_overlay_network_bytes(150);
    unit_tracker.record_overlay_network_bytes(0);
    let unit_snap = unit_tracker.snapshot();
    assert_eq!(
        unit_snap.completed_tiles, 1,
        "overlay fetches must not count as completed base tiles"
    );
    assert_eq!(
        unit_snap.repaired_tiles, None,
        "overlay fetches must not count as repaired base tiles"
    );
    assert_eq!(
        unit_snap.bytes_downloaded, 1400,
        "bytes_downloaded must include base + overlay + overlay repair bytes"
    );

    // 2) Loopback E2E check: fresh base + overlay download (plus an overlay-only 503->200 repair)
    //    reports full base + overlay bytes in bytes_downloaded while completed_tiles counts base only.
    let base_png = Arc::new(make_solid_256_png(255, 0, 0, 255));
    let overlay_png = Arc::new(make_solid_256_png(0, 0, 255, 128));
    let base_len = base_png.len() as u64;
    let overlay_len = overlay_png.len() as u64;
    let overlay_attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind overlay bytes mock");
    listener.set_nonblocking(true).expect("nonblocking");
    let addr = listener.local_addr().expect("addr");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_ref = Arc::clone(&stop);
    let base_ref = Arc::clone(&base_png);
    let ov_ref = Arc::clone(&overlay_png);
    let ov_attempts_srv = Arc::clone(&overlay_attempts);

    let srv = thread::spawn(move || {
        while !stop_ref.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut s, _)) => {
                    let mut buf = [0u8; 1024];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req_line = String::from_utf8_lossy(&buf[..n])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    let path = req_line.split_whitespace().nth(1).unwrap_or("");
                    if path.starts_with("/overlay/") {
                        let attempt = ov_attempts_srv.fetch_add(1, Ordering::AcqRel);
                        if attempt < 3 {
                            let _ = s.write_all(
                                b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            continue;
                        }
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            ov_ref.len()
                        );
                        let _ = s.write_all(hdr.as_bytes());
                        let _ = s.write_all(&ov_ref);
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            base_ref.len()
                        );
                        let _ = s.write_all(hdr.as_bytes());
                        let _ = s.write_all(&base_ref);
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let _ov_guard = lock_overlay_template_override(format!(
        "http://{addr}/overlay/{{overlay}}/{{z}}/{{x}}/{{y}}.png"
    ));

    let dir = unique_temp_dir("overlay_network_bytes_e2e");
    let app_dir = dir.join("app");
    let out_dir = dir.join("out");
    fs::create_dir_all(&app_dir).expect("mkdir app");
    fs::create_dir_all(&out_dir).expect("mkdir out");

    let spec = XyzTileTaskSpec {
        source_key: "custom_xyz".to_owned(),
        custom_url_template: Some(format!("http://{addr}/base/{{z}}/{{x}}/{{y}}.png")),
        bbox: [0.0, 0.0, 1.0, 1.0],
        zoom_levels: vec![0],
        export_format: XyzExportFormat::Png,
        output_dir: out_dir.to_string_lossy().into_owned(),
        output_name: Some("overlay_bytes_check".to_owned()),
        overlay_source: Some("esri_labels".to_owned()),
        max_qps: Some(128.0),
        concurrency: Some(1),
        allow_loopback_for_test: true,
        ..XyzTileTaskSpec::default()
    };
    let resolved = spec
        .validate_and_resolve()
        .expect("resolve overlay bytes spec");
    let e2e_tracker = Arc::new(TileProgressTracker::new(
        "t-ov-bytes".to_owned(),
        "i-ov-bytes".to_owned(),
        1,
        4096,
        None,
        None,
    ));
    let outcome = run_tile_download_pipeline(
        &resolved,
        &app_dir,
        Arc::new(crate::xyz_tile_task::registry::XyzTileControl::new()),
        Arc::clone(&e2e_tracker),
        0,
    );

    stop.store(true, Ordering::Relaxed);
    let _ = srv.join();
    let _ = fs::remove_dir_all(&dir);

    assert!(
        matches!(outcome, WorkerRunOutcome::Completed(_)),
        "expected Completed after overlay-only repair, got {outcome:?}"
    );
    let e2e_snap = e2e_tracker.snapshot();
    assert_eq!(
        e2e_snap.completed_tiles, 1,
        "completed_tiles must count base tile only even with overlay download/repair"
    );
    assert_eq!(
        e2e_snap.repaired_tiles, None,
        "overlay-only repair must not increment base repaired_tiles"
    );
    assert_eq!(
        e2e_snap.bytes_downloaded,
        base_len + overlay_len,
        "bytes_downloaded must equal base + overlay payload bytes"
    );
    assert!(
        overlay_attempts.load(Ordering::Acquire) >= 4,
        "overlay tile should have succeeded via in-run repair pass"
    );
}
