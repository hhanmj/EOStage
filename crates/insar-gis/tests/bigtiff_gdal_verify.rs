//! End-to-end verification tests for the pure-Rust streaming BigTIFF v43 writer,
//! MultiPolygon + inner-hole AOI clipping, two-pass disk-streamed pyramid overviews,
//! pure-Rust `.vrt` grid-split mosaic index, and 500,000-tile 64-bit scaling.
//!
//! Runs both pure-Rust binary structure assertions AND live `gdalinfo` / `gdallocationinfo`
//! / `gdal_translate` checks whenever GDAL CLI tools are available on the host.

use insar_gis::{
    encode_jpeg_ycbcr420_rgb, encode_rgba_png_bytes, epsg3857_resolution,
    inspect_bigtiff_structure, plan_grid_split, preflight_bigtiff_disk_space,
    write_vrt_mosaic_index, AoiClipMask, BigTiffCompression, BigTiffError, BigTiffSpec,
    BigTiffWriter, ProjectedPolygon, TileWriteOutcome, VrtMosaicSource, BIGTIFF_DEFAULT_MAX_TILES,
    BIGTIFF_TILE_PIXELS, BIGTIFF_TILE_SIZE, EPSG3857_ORIGIN_SHIFT,
};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_NONCE: AtomicU64 = AtomicU64::new(0);

fn fresh_temp_dir(label: &str) -> PathBuf {
    let n = TEST_NONCE.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "eostage_bigtiff_verify_{label}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test temp dir");
    dir
}

fn find_gdal_tool(name: &str) -> Option<PathBuf> {
    if let Ok(out) = Command::new(name).arg("--version").output() {
        if out.status.success() {
            return Some(PathBuf::from(name));
        }
    }
    for prefix in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        let candidate = Path::new(prefix).join(name);
        if candidate.is_file() {
            if let Ok(out) = Command::new(&candidate).arg("--version").output() {
                if out.status.success() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn run_gdalinfo_json(gdalinfo: &Path, target: &Path) -> Value {
    let out = Command::new(gdalinfo)
        .arg("-json")
        .arg(target)
        .output()
        .expect("spawn gdalinfo");
    assert!(
        out.status.success(),
        "gdalinfo -json failed on {}: stderr={}",
        target.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("parse gdalinfo -json output")
}

fn run_gdallocationinfo_pixel(gdallocationinfo: &Path, target: &Path, x: u32, y: u32) -> Vec<i32> {
    let out = Command::new(gdallocationinfo)
        .arg("-valonly")
        .arg(target)
        .arg(x.to_string())
        .arg(y.to_string())
        .output()
        .expect("spawn gdallocationinfo");
    assert!(
        out.status.success(),
        "gdallocationinfo failed on {} at ({x}, {y}): stderr={}",
        target.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.trim().parse::<i32>().expect("numeric band sample"))
        .collect()
}

fn make_solid_rgba_tile(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    let mut buf = Vec::with_capacity(BIGTIFF_TILE_PIXELS * 4);
    for _ in 0..BIGTIFF_TILE_PIXELS {
        buf.extend_from_slice(&[r, g, b, a]);
    }
    buf
}

#[test]
fn bigtiff_all_compressions_multipolygon_hole_pyramids_and_gdal_verify() {
    let dir = fresh_temp_dir("all_compressions");
    let zoom = 12u32;
    let min_x = 3380u32;
    let max_x = 3383u32; // 4 tiles wide = 1024 px
    let min_y = 1656u32;
    let max_y = 1659u32; // 4 tiles tall = 1024 px

    let res = epsg3857_resolution(zoom);
    let tile_span = (BIGTIFF_TILE_SIZE as f64) * res;
    let origin_x = -EPSG3857_ORIGIN_SHIFT + f64::from(min_x) * tile_span;
    let origin_y = EPSG3857_ORIGIN_SHIFT - f64::from(min_y) * tile_span;

    let px_to_merc = |px: f64, py: f64| -> [f64; 2] { [origin_x + px * res, origin_y - py * res] };

    // Polygon 1: outer box [64..704, 64..704] with inner hole [200..480, 200..480].
    // Polygon 2: disjoint island [800..980, 800..980] in bottom-right tile (3, 3).
    let poly1 = ProjectedPolygon {
        exterior: vec![
            px_to_merc(64.0, 64.0),
            px_to_merc(704.0, 64.0),
            px_to_merc(704.0, 704.0),
            px_to_merc(64.0, 704.0),
            px_to_merc(64.0, 64.0),
        ],
        interiors: vec![vec![
            px_to_merc(200.0, 200.0),
            px_to_merc(480.0, 200.0),
            px_to_merc(480.0, 480.0),
            px_to_merc(200.0, 480.0),
            px_to_merc(200.0, 200.0),
        ]],
    };
    let poly2 = ProjectedPolygon {
        exterior: vec![
            px_to_merc(800.0, 800.0),
            px_to_merc(980.0, 800.0),
            px_to_merc(980.0, 980.0),
            px_to_merc(800.0, 980.0),
            px_to_merc(800.0, 800.0),
        ],
        interiors: vec![],
    };
    let clip_mask = AoiClipMask::from_epsg3857_polygons(&[poly1, poly2]).expect("clip mask");

    let gdalinfo = find_gdal_tool("gdalinfo");
    let gdallocationinfo = find_gdal_tool("gdallocationinfo");
    let gdal_translate = find_gdal_tool("gdal_translate");

    for (compression, expected_gdal_comp, expected_ifds) in [
        (BigTiffCompression::Deflate, "DEFLATE", 3usize), // base + ovr2 + ovr4
        (BigTiffCompression::Lzw, "LZW", 3usize),         // base + ovr2 + ovr4
        (BigTiffCompression::Jpeg75, "JPEG", 6usize),     // (base + mask) + 2 * (ovr + ovr_mask)
    ] {
        let out_path = dir.join(format!("clip_hole_{}.tif", compression.as_str()));
        let spec = BigTiffSpec::from_xyz_grid(zoom, min_x, max_x, min_y, max_y, compression, true)
            .expect("spec")
            .with_clip_mask(Some(clip_mask.clone()))
            .with_source_label(Some("synthetic_eostage_test".to_owned()));

        let mut writer = BigTiffWriter::create(&out_path, spec).expect("create writer");
        let tile_poly1 = make_solid_rgba_tile(190, 90, 50, 255);
        let tile_poly2 = make_solid_rgba_tile(40, 175, 210, 255);

        let mut skipped_sparse = 0u32;
        for ty in 0..4u32 {
            for tx in 0..4u32 {
                let pixels = if tx == 3 && ty == 3 {
                    &tile_poly2
                } else {
                    &tile_poly1
                };
                let outcome = writer.write_tile_rgba(tx, ty, pixels).expect("write tile");
                if outcome == TileWriteOutcome::SkippedSparse {
                    skipped_sparse += 1;
                }
            }
        }
        // Tiles (3,0), (3,1), (3,2), (0,3), (1,3), (2,3) are wholly outside AOI -> sparse!
        assert_eq!(skipped_sparse, 6, "expected 6 outside-AOI sparse tiles");

        let report = writer.finalize().expect("finalize BigTIFF");
        assert_eq!(report.width, 1024);
        assert_eq!(report.height, 1024);
        assert_eq!(report.overview_levels, vec![2, 4]);
        assert_eq!(
            report.has_transparency_mask,
            compression == BigTiffCompression::Jpeg75
        );

        // 1. Pure-Rust BigTIFF v43 binary structure check.
        let inspected = inspect_bigtiff_structure(&out_path).expect("inspect BigTIFF structure");
        assert_eq!(inspected.version, 43);
        assert_eq!(inspected.offset_size, 8);
        assert_eq!(inspected.ifds.len(), expected_ifds);
        assert!(inspected.ifds[0].has_epsg3857_geokeys);
        assert_eq!(inspected.ifds[0].tile_width, 256);
        assert_eq!(inspected.ifds[0].tile_length, 256);
        assert_eq!(inspected.ifds[0].tile_count, 16);
        assert_eq!(inspected.ifds[0].non_sparse_tiles, 10);
        if compression == BigTiffCompression::Jpeg75 {
            assert_eq!(inspected.ifds[1].new_subfile_type, 4);
            assert_eq!(inspected.ifds[1].photometric, 4);
            assert_eq!(inspected.ifds[3].new_subfile_type, 5);
            assert_eq!(inspected.ifds[5].new_subfile_type, 5);
        }

        // 2. Real GDAL verification when gdalinfo is present on the host.
        if let (Some(ref gi), Some(ref gl)) = (&gdalinfo, &gdallocationinfo) {
            let info = run_gdalinfo_json(gi, &out_path);
            assert_eq!(info["driverShortName"], "GTiff");
            let wkt = info["coordinateSystem"]["wkt"].as_str().unwrap_or_default();
            assert!(
                wkt.contains("3857") || wkt.contains("Pseudo-Mercator"),
                "expected EPSG:3857 WKT for {compression:?}, got: {wkt}"
            );
            let gt = info["geoTransform"].as_array().expect("geoTransform array");
            assert!((gt[0].as_f64().unwrap() - origin_x).abs() < 1e-6);
            assert!((gt[1].as_f64().unwrap() - res).abs() < 1e-6);
            assert!((gt[3].as_f64().unwrap() - origin_y).abs() < 1e-6);
            assert!((gt[5].as_f64().unwrap() + res).abs() < 1e-6);

            let bands = info["bands"].as_array().expect("bands array");
            assert_eq!(bands[0]["block"], serde_json::json!([256, 256]));
            let overviews = bands[0]["overviews"].as_array().expect("overviews array");
            assert_eq!(overviews.len(), 2, "expected 2 overview levels [512, 256]");
            assert_eq!(overviews[0]["size"], serde_json::json!([512, 512]));
            assert_eq!(overviews[1]["size"], serde_json::json!([256, 256]));

            let comp_meta = info["metadata"]["IMAGE_STRUCTURE"]["COMPRESSION"]
                .as_str()
                .unwrap_or_default();
            if compression == BigTiffCompression::Jpeg75 {
                assert!(
                    comp_meta == "JPEG" || comp_meta == "YCbCr JPEG",
                    "expected JPEG / YCbCr JPEG compression metadata, got: {comp_meta}"
                );
            } else {
                assert_eq!(comp_meta, expected_gdal_comp);
            }
            println!(
                "[gdalinfo OK] file={} driver={} comp={} size={} block={} overviews={} mask_flags={}",
                out_path.file_name().unwrap().to_string_lossy(),
                info["driverShortName"],
                comp_meta,
                info["size"],
                bands[0]["block"],
                overviews.len(),
                bands[0]["mask"]["flags"]
            );

            if compression == BigTiffCompression::Jpeg75 {
                let mask_flags = bands[0]["mask"]["flags"]
                    .as_array()
                    .expect("Jpeg75 mask flags");
                assert!(
                    mask_flags.iter().any(|v| v.as_str() == Some("PER_DATASET")),
                    "Jpeg75 BigTIFF must expose PER_DATASET mask in gdalinfo, got: {mask_flags:?}"
                );
                let mask_overviews = bands[0]["mask"]["overviews"]
                    .as_array()
                    .expect("Jpeg75 mask overviews");
                assert_eq!(
                    mask_overviews.len(),
                    2,
                    "Jpeg75 mask band must carry matching reduced-res mask overviews"
                );

                // Materialize RGB + PER_DATASET mask as 4-band RGBA via gdal_translate for exact pixel+mask probe.
                if let Some(ref gt_bin) = gdal_translate {
                    let rgba_probe = dir.join("jpeg75_rgba_probe.tif");
                    let tr_out = Command::new(gt_bin)
                        .args(["-b", "1", "-b", "2", "-b", "3", "-b", "mask"])
                        .arg(&out_path)
                        .arg(&rgba_probe)
                        .output()
                        .expect("spawn gdal_translate");
                    assert!(
                        tr_out.status.success(),
                        "gdal_translate mask probe failed: {}",
                        String::from_utf8_lossy(&tr_out.stderr)
                    );
                    let px_interior = run_gdallocationinfo_pixel(gl, &rgba_probe, 120, 120);
                    assert!((px_interior[0] - 190).abs() <= 8);
                    assert!((px_interior[1] - 90).abs() <= 8);
                    assert!((px_interior[2] - 50).abs() <= 8);
                    assert_eq!(px_interior[3], 255, "Jpeg75 interior must be mask=255");

                    let px_exterior = run_gdallocationinfo_pixel(gl, &rgba_probe, 16, 16);
                    assert_eq!(px_exterior[3], 0, "Jpeg75 exterior must be mask=0");

                    let px_hole = run_gdallocationinfo_pixel(gl, &rgba_probe, 340, 340);
                    assert_eq!(
                        px_hole[3], 0,
                        "Jpeg75 inner hole must be transparent mask=0"
                    );

                    let px_island = run_gdallocationinfo_pixel(gl, &rgba_probe, 890, 890);
                    assert!((px_island[0] - 40).abs() <= 8);
                    assert!((px_island[1] - 175).abs() <= 8);
                    assert!((px_island[2] - 210).abs() <= 8);
                    assert_eq!(px_island[3], 255, "Jpeg75 island must be mask=255");
                }
            } else {
                // Exact lossless pixel & alpha verification for Deflate and LZW.
                assert_eq!(bands.len(), 4);
                let px_interior = run_gdallocationinfo_pixel(gl, &out_path, 120, 120);
                assert_eq!(px_interior, vec![190, 90, 50, 255]);

                let px_exterior = run_gdallocationinfo_pixel(gl, &out_path, 16, 16);
                assert_eq!(px_exterior[3], 0, "{compression:?} exterior must have A=0");

                let px_hole = run_gdallocationinfo_pixel(gl, &out_path, 340, 340);
                assert_eq!(px_hole[3], 0, "{compression:?} inner hole must have A=0");

                let px_island = run_gdallocationinfo_pixel(gl, &out_path, 890, 890);
                assert_eq!(px_island, vec![40, 175, 210, 255]);
            }
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn pure_rust_vrt_grid_split_opens_cleanly_in_gdalinfo() {
    let dir = fresh_temp_dir("vrt_split");
    let zoom = 10u32;
    let min_x = 840u32;
    let max_x = 843u32; // 4 tiles = 1024 px wide
    let min_y = 410u32;
    let max_y = 411u32; // 2 tiles = 512 px tall

    let parts = plan_grid_split(min_x, max_x, min_y, max_y, 512).expect("plan split");
    assert_eq!(parts.len(), 2);

    let mut vrt_sources = Vec::new();
    let colors = [(220u8, 60u8, 40u8), (35u8, 160u8, 225u8)];

    for (idx, part) in parts.iter().enumerate() {
        let filename = part.file_name("split_mosaic");
        let part_path = dir.join(&filename);
        let spec = BigTiffSpec::from_xyz_grid(
            zoom,
            part.min_x,
            part.max_x,
            part.min_y,
            part.max_y,
            BigTiffCompression::Deflate,
            true,
        )
        .expect("part spec");
        let mut writer = BigTiffWriter::create(&part_path, spec).expect("part writer");
        let (r, g, b) = colors[idx];
        let tile = make_solid_rgba_tile(r, g, b, 255);
        for ty in 0..2 {
            for tx in 0..2 {
                writer.write_tile_rgba(tx, ty, &tile).expect("write tile");
            }
        }
        writer.finalize().expect("finalize part");
        vrt_sources.push(VrtMosaicSource {
            relative_filename: filename,
            src_width: part.width,
            src_height: part.height,
            dst_x_off: part.dst_pixel_x,
            dst_y_off: part.dst_pixel_y,
        });
    }

    let res = epsg3857_resolution(zoom);
    let tile_span = (BIGTIFF_TILE_SIZE as f64) * res;
    let origin_x = -EPSG3857_ORIGIN_SHIFT + f64::from(min_x) * tile_span;
    let origin_y = EPSG3857_ORIGIN_SHIFT - f64::from(min_y) * tile_span;
    let vrt_path = dir.join("split_mosaic.vrt");
    write_vrt_mosaic_index(
        &vrt_path,
        1024,
        512,
        [origin_x, res, 0.0, origin_y, 0.0, -res],
        4,
        false,
        &vrt_sources,
    )
    .expect("write VRT");

    let vrt_text = fs::read_to_string(&vrt_path).expect("read VRT");
    assert!(vrt_text.contains("EPSG:3857"));
    assert!(vrt_text.contains("split_mosaic_r0_c0.tif"));
    assert!(vrt_text.contains("split_mosaic_r0_c1.tif"));

    if let (Some(gi), Some(gl)) = (
        find_gdal_tool("gdalinfo"),
        find_gdal_tool("gdallocationinfo"),
    ) {
        let info = run_gdalinfo_json(&gi, &vrt_path);
        assert_eq!(info["driverShortName"], "VRT");
        assert_eq!(info["size"], serde_json::json!([1024, 512]));
        let wkt = info["coordinateSystem"]["wkt"].as_str().unwrap_or_default();
        assert!(wkt.contains("3857") || wkt.contains("Pseudo-Mercator"));

        let left_px = run_gdallocationinfo_pixel(&gl, &vrt_path, 100, 100);
        assert_eq!(left_px, vec![220, 60, 40, 255]);
        let right_px = run_gdallocationinfo_pixel(&gl, &vrt_path, 700, 300);
        assert_eq!(right_px, vec![35, 160, 225, 255]);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bigtiff_500k_tile_scale_and_memory_budget_test() {
    let dir = fresh_temp_dir("scale_500k");
    let out_path = dir.join("scale_500k_tiles.tif");

    // 1000 x 500 = 500,000 tiles -> 256,000 x 128,000 pixels (full BigTIFF v43 64-bit tile tables).
    let tiles_x = 1000u32;
    let tiles_y = 500u32;
    let spec = BigTiffSpec::from_xyz_grid(
        18,
        10_000,
        10_000 + tiles_x - 1,
        20_000,
        20_000 + tiles_y - 1,
        BigTiffCompression::Deflate,
        false,
    )
    .expect("500k-tile spec must be accepted");
    assert_eq!(spec.tile_count(), BIGTIFF_DEFAULT_MAX_TILES);

    let rss_before = current_rss_bytes();
    let mut writer = BigTiffWriter::create(&out_path, spec).expect("create 500k writer");

    // Write real compressed tiles at all 4 corners + center; remaining 499,995 tiles are sparse (0,0).
    let corner_tile = make_solid_rgba_tile(11, 222, 133, 255);
    for (tx, ty) in [
        (0, 0),
        (tiles_x - 1, 0),
        (0, tiles_y - 1),
        (tiles_x - 1, tiles_y - 1),
        (tiles_x / 2, tiles_y / 2),
    ] {
        writer
            .write_tile_rgba(tx, ty, &corner_tile)
            .expect("write corner tile");
    }

    let report = writer.finalize().expect("finalize 500k-tile BigTIFF");
    let rss_after = current_rss_bytes();
    if let (Some(before), Some(after)) = (rss_before, rss_after) {
        let rss_delta = after.saturating_sub(before);
        assert!(
            rss_delta < 128 * 1024 * 1024,
            "500k-tile BigTIFF RAM delta {} MiB must stay strictly < 128 MiB",
            rss_delta / (1024 * 1024)
        );
    }

    assert_eq!(report.width, 256_000);
    assert_eq!(report.height, 128_000);
    assert_eq!(report.written_tiles, 5);
    assert_eq!(report.sparse_tiles, 499_995);

    // Pure-Rust BigTIFF v43 64-bit structural verification across all 500,000 entries.
    let inspected = inspect_bigtiff_structure(&out_path).expect("inspect 500k BigTIFF");
    assert_eq!(inspected.version, 43);
    assert_eq!(inspected.offset_size, 8);
    assert_eq!(inspected.ifds.len(), 1);
    assert_eq!(inspected.ifds[0].tile_count, 500_000);
    assert_eq!(inspected.ifds[0].non_sparse_tiles, 5);
    assert!(inspected.ifds[0].has_epsg3857_geokeys);

    // Live GDAL verification on the 256,000 x 128,000 BigTIFF!
    if let (Some(gi), Some(gl)) = (
        find_gdal_tool("gdalinfo"),
        find_gdal_tool("gdallocationinfo"),
    ) {
        let info = run_gdalinfo_json(&gi, &out_path);
        assert_eq!(info["driverShortName"], "GTiff");
        assert_eq!(info["size"], serde_json::json!([256_000, 128_000]));
        let px_center = run_gdallocationinfo_pixel(&gl, &out_path, 500 * 256 + 10, 250 * 256 + 10);
        assert_eq!(px_center, vec![11, 222, 133, 255]);
        let px_sparse = run_gdallocationinfo_pixel(&gl, &out_path, 256 + 10, 10);
        assert_eq!(px_sparse[3], 0, "sparse tile in 500k BigTIFF must read A=0");
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bigtiff_pure_rust_encoded_tile_and_overlay_composite_roundtrip() {
    let dir = fresh_temp_dir("overlay_composite");
    let out_path = dir.join("overlay_composite.tif");

    let mut base_rgb = vec![0u8; BIGTIFF_TILE_PIXELS * 3];
    for p in base_rgb.as_chunks_mut::<3>().0 {
        p[0] = 20;
        p[1] = 40;
        p[2] = 200;
    }
    let base_jpg =
        encode_jpeg_ycbcr420_rgb(&base_rgb, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE, 90).unwrap();

    // Semi-transparent red label overlay on top half, transparent bottom half.
    let mut ov_rgba = vec![0u8; BIGTIFF_TILE_PIXELS * 4];
    for y in 0..128usize {
        for x in 0..BIGTIFF_TILE_SIZE {
            let i = (y * BIGTIFF_TILE_SIZE + x) * 4;
            ov_rgba[i] = 240;
            ov_rgba[i + 1] = 20;
            ov_rgba[i + 2] = 20;
            ov_rgba[i + 3] = 128;
        }
    }
    let ov_png = encode_rgba_png_bytes(
        BIGTIFF_TILE_SIZE as u32,
        BIGTIFF_TILE_SIZE as u32,
        &ov_rgba,
        true,
    )
    .expect("encode overlay PNG");

    let spec =
        BigTiffSpec::from_xyz_grid(8, 100, 100, 100, 100, BigTiffCompression::Deflate, false)
            .expect("spec");
    let mut writer = BigTiffWriter::create(&out_path, spec).expect("writer");
    writer
        .write_tile_encoded(0, 0, &base_jpg, Some((&ov_png, 0, 0, 0)))
        .expect("write encoded+overlay tile");
    writer.finalize().expect("finalize");

    if let Some(gl) = find_gdal_tool("gdallocationinfo") {
        let top_px = run_gdallocationinfo_pixel(&gl, &out_path, 128, 64);
        assert!(top_px[0] > 110 && top_px[2] > 80 && top_px[3] == 255);
        let bot_px = run_gdallocationinfo_pixel(&gl, &out_path, 128, 200);
        assert!(bot_px[0] < 35 && bot_px[2] > 185 && bot_px[3] == 255);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bigtiff_adversarial_rejection_and_zero_side_effects() {
    let dir = fresh_temp_dir("adversarial");

    // 1. Tile ceiling exceeded rejects before creating nested directory or file.
    let never_dir = dir.join("never_created_limit");
    let err = BigTiffSpec::from_xyz_grid(18, 0, 999, 0, 500, BigTiffCompression::Deflate, false)
        .expect_err("501,000 tiles must exceed 500,000 ceiling");
    assert!(matches!(err, BigTiffError::TileLimitExceeded { .. }));
    assert!(!never_dir.exists());

    // 2. Truncated BigTIFF file is rejected by structural validator.
    let trunc = dir.join("truncated.tif");
    fs::write(
        &trunc,
        b"II\x2B\x00\x08\x00\x00\x00\x10\x00\x00\x00\x00\x00\x00\x00",
    )
    .unwrap();
    assert!(inspect_bigtiff_structure(&trunc).is_err());

    // 3. Impossible disk space requirement (~18 TiB) triggers XYZ_INSUFFICIENT_DISK_SPACE.
    let disk_err = preflight_bigtiff_disk_space(
        &dir,
        None,
        100_000_000,
        BigTiffCompression::Deflate,
        true,
        0,
    )
    .expect_err("exabyte tile count must fail disk preflight");
    assert!(
        disk_err.to_string().contains("XYZ_INSUFFICIENT_DISK_SPACE"),
        "unexpected error: {disk_err}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bigtiff_lzw_eoi_next_code_2047_tile_with_pyramids_verifies_in_gdal() {
    use insar_gis::bigtiff_codec::apply_horizontal_differencing;

    // Construct a 256x256 RGBA tile whose horizontal-differenced LZW stream finishes with
    // encoder next_code == 2047 (the P0-1 early-change EOI boundary that previously aborted Pass-2
    // overview decoding).
    fn encoder_final_next_code(input: &[u8]) -> u16 {
        let mut keys = vec![0u32; 8192];
        let mut vals = vec![0u16; 8192];
        let mut gens = vec![0u32; 8192];
        let mut cur_gen = 1u32;
        let mut next_code = 258u16;
        let mut omega = u16::from(input[0]);
        for &k in &input[1..] {
            let key = (u32::from(omega) << 8) | u32::from(k);
            let mut idx = ((key.wrapping_mul(2654435761)) >> 19) as usize & 8191;
            let mut found = None;
            loop {
                if gens[idx] != cur_gen {
                    break;
                }
                if keys[idx] == key {
                    found = Some(vals[idx]);
                    break;
                }
                idx = (idx + 1) & 8191;
            }
            if let Some(code) = found {
                omega = code;
            } else {
                gens[idx] = cur_gen;
                keys[idx] = key;
                vals[idx] = next_code;
                next_code += 1;
                if next_code == 4094 {
                    cur_gen = cur_gen.wrapping_add(1);
                    next_code = 258;
                }
                omega = u16::from(k);
            }
        }
        next_code
    }

    // Fill the top `active_rows` with pseudo-random RGBA and the remaining rows with uniform solid
    // color so tuning the tail prefix hits next_code == 2047 deterministically.
    let mut tile_2047 = vec![0u8; BIGTIFF_TILE_PIXELS * 4];
    let mut hit_2047 = false;
    'search: for seed in 1u32..=200 {
        let mut state = seed.wrapping_mul(0x9E37_79B9);
        let mut noise = vec![0u8; 4096 * 4];
        for px in noise.as_chunks_mut::<4>().0 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            px[0] = (state >> 24) as u8;
            px[1] = (state >> 16) as u8;
            px[2] = (state >> 8) as u8;
            px[3] = 255;
        }
        for active_px in (900usize..=2200).step_by(1) {
            tile_2047.fill(0);
            tile_2047[..active_px * 4].copy_from_slice(&noise[..active_px * 4]);
            for px in tile_2047[active_px * 4..].as_chunks_mut::<4>().0 {
                px[0] = 64;
                px[1] = 128;
                px[2] = 192;
                px[3] = 255;
            }
            let pred =
                apply_horizontal_differencing(&tile_2047, BIGTIFF_TILE_SIZE, BIGTIFF_TILE_SIZE, 4)
                    .unwrap();
            if encoder_final_next_code(&pred) == 2047 {
                hit_2047 = true;
                break 'search;
            }
        }
    }
    assert!(
        hit_2047,
        "failed to synthesize a 256x256 RGBA tile ending at LZW next_code == 2047"
    );

    let dir = fresh_temp_dir("lzw_eoi_2047");
    let out_path = dir.join("lzw_eoi_2047_pyramids.tif");
    let spec = BigTiffSpec::from_xyz_grid(12, 100, 101, 200, 201, BigTiffCompression::Lzw, true)
        .expect("spec");
    let mut writer = BigTiffWriter::create(&out_path, spec).expect("writer");
    writer
        .write_tile_rgba(0, 0, &tile_2047)
        .expect("write 2047 tile");
    // Leave (1,0), (0,1), (1,1) implicitly sparse to also verify P2-2 exact sparse accounting.
    let report = writer
        .finalize()
        .expect("LZW tile ending at next_code==2047 must succeed Pass-2 overview generation");
    assert_eq!(report.written_tiles, 1);
    assert_eq!(report.sparse_tiles, 3);
    assert_eq!(report.overview_levels, vec![2]);

    let inspected = inspect_bigtiff_structure(&out_path).expect("inspect LZW 2047 BigTIFF");
    assert_eq!(inspected.ifds.len(), 2);

    if let (Some(gi), Some(gl)) = (
        find_gdal_tool("gdalinfo"),
        find_gdal_tool("gdallocationinfo"),
    ) {
        let info = run_gdalinfo_json(&gi, &out_path);
        assert_eq!(info["metadata"]["IMAGE_STRUCTURE"]["COMPRESSION"], "LZW");
        assert_eq!(info["bands"][0]["overviews"].as_array().unwrap().len(), 1);
        let px_solid = run_gdallocationinfo_pixel(&gl, &out_path, 200, 200);
        assert_eq!(px_solid, vec![64, 128, 192, 255]);
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bigtiff_rgba_overview_preserves_single_opaque_pixel_with_alpha_64() {
    let dir = fresh_temp_dir("single_px_overview");
    let gdal_translate = find_gdal_tool("gdal_translate");
    let gdallocationinfo = find_gdal_tool("gdallocationinfo");

    for compression in [BigTiffCompression::Deflate, BigTiffCompression::Lzw] {
        let out_path = dir.join(format!("single_px_{}.tif", compression.as_str()));
        let spec = BigTiffSpec::from_xyz_grid(12, 100, 101, 200, 201, compression, true)
            .expect("512x512 spec");
        let mut writer = BigTiffWriter::create(&out_path, spec).expect("writer");

        // Single opaque pixel [200, 100, 50, 255] at (10, 10) inside tile (0, 0); all other pixels A=0.
        // 2x2 box filter yields overview pixel (5, 5) with RGB=[200, 100, 50] and alpha=(255+2)/4=64.
        let mut tile = vec![0u8; BIGTIFF_TILE_PIXELS * 4];
        let idx = (10 * BIGTIFF_TILE_SIZE + 10) * 4;
        tile[idx..idx + 4].copy_from_slice(&[200, 100, 50, 255]);

        writer
            .write_tile_rgba(0, 0, &tile)
            .expect("write single-pixel tile");
        let report = writer.finalize().expect("finalize single-pixel BigTIFF");
        assert_eq!(report.overview_levels, vec![2]);

        let inspected = inspect_bigtiff_structure(&out_path).expect("inspect single-pixel BigTIFF");
        assert_eq!(inspected.ifds.len(), 2);
        assert_eq!(
            inspected.ifds[1].non_sparse_tiles, 1,
            "{compression:?} overview tile with single A=64 pixel must NOT be omitted as sparse"
        );

        // Live GDAL overview pixel readback via `gdal_translate -ovr 0` + `gdallocationinfo`.
        if let (Some(ref gt_bin), Some(ref gl)) = (&gdal_translate, &gdallocationinfo) {
            let ovr_tif = dir.join(format!("single_px_{}_ovr0.tif", compression.as_str()));
            let tr = Command::new(gt_bin)
                .args(["-ovr", "0"])
                .arg(&out_path)
                .arg(&ovr_tif)
                .output()
                .expect("spawn gdal_translate -ovr 0");
            assert!(
                tr.status.success(),
                "gdal_translate -ovr 0 failed: {}",
                String::from_utf8_lossy(&tr.stderr)
            );
            let ovr_px = run_gdallocationinfo_pixel(gl, &ovr_tif, 5, 5);
            assert_eq!(
                ovr_px,
                vec![200, 100, 50, 64],
                "{compression:?} overview pixel (5,5) must retain RGB=[200,100,50] and alpha=64"
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
fn current_rss_bytes() -> Option<u64> {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    if rc != 0 {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        Some(usage.ru_maxrss as u64)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some((usage.ru_maxrss as u64).saturating_mul(1024))
    }
}

#[cfg(not(unix))]
fn current_rss_bytes() -> Option<u64> {
    None
}
