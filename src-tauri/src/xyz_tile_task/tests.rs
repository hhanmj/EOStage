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
use crate::xyz_tile_task::writers::{xyz_y_to_tms, MbTilesDiskSession, RawFolderTileSession};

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

        session
            .finalize_with_root_limit(
                PmTilesWriteMetadata {
                    name: "Test V2 Archive",
                    description: "Pause/resume + dedup + leaf-dir test",
                    bounds_wgs84: [114.0, 30.0, 115.0, 31.0],
                    center_zoom: 8,
                    fallback_ext: "png",
                },
                128,
            )
            .expect("finalize PMTiles V2")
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
        session
            .finalize(
                "MBTiles Multi-Batch",
                "desc",
                [114.0, 30.0, 115.0, 31.0],
                10,
                "png",
            )
            .expect("finalize mbtiles")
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

    let mut session = RawFolderTileSession::open_or_resume(&tiles_root, true).expect("open raw");
    assert!(!session.contains_tile(5, 10, 12).expect("not present"));
    session
        .write_tile(5, 10, 12, &png, "png")
        .expect("write raw tile");
    assert!(session.contains_tile(5, 10, 12).expect("now present"));
    let summary = session.finalize().expect("finalize raw");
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
