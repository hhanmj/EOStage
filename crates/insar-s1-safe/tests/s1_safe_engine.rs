use std::collections::BTreeSet;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::write::ZlibEncoder;
use flate2::Compression;
use insar_s1_safe::{
    align_sbas_stacks, compute_measurement_tiff_layout, compute_stitched_grid,
    parse_asf_burst_xml_reader, parse_tiff_metadata, plan_burst_topology, stitch_bursts_to_tiff,
    suggest_esd_neighbor_bursts, validate_asset_pairs, BurstMetadata, DedupReason, GeoPoint,
    MeasurementTiffSpec, MeasurementTiffWriter, NeighborDirection, ParsedBurstId, PassDirection,
    PlannerOptions, Platform, Polarization, S1SafeError, SbasAlignmentOptions,
    SbasBurstObservation, SbasTrackKey, StitchOptions, Subswath, TiffByteOrder, TiffReader,
    TiffVersion, UtcTimestamp, XmlBurstSelector, MAX_CLASSIC_TIFF_BYTES,
};
use md5::{Digest, Md5};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "insar_s1_safe_test_{}_{}_{}",
        label,
        std::process::id(),
        seq
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn make_burst(
    rel_id: u32,
    az_iso: &str,
    anx_secs: f64,
    anx_node_iso: &str,
    pass: PassDirection,
    lat: f64,
    tiff_path: PathBuf,
) -> BurstMetadata {
    BurstMetadata {
        platform: Platform::S1A,
        absolute_orbit: 57_243,
        relative_orbit: Some(121),
        mission_data_take_id: 100_001,
        subswath: Subswath::IW1,
        polarization: Polarization::VV,
        pass_direction: pass,
        relative_burst_id: rel_id,
        absolute_burst_id: Some(12_000_000 + u64::from(rel_id)),
        full_burst_id: Some(format!("S1A_{rel_id:06}_IW1_20250101T000000_VV_ABCD-BURST")),
        azimuth_time: UtcTimestamp::parse(az_iso).expect("valid azimuth time"),
        azimuth_anx_time: anx_secs,
        ascending_node_time: UtcTimestamp::parse(anx_node_iso).expect("valid anx node time"),
        source_byte_offset: Some(1024 + u64::from(rel_id) * 100_000),
        slant_range_time: 5.33e-3,
        range_sampling_rate: 64_345_238.125_714_28,
        lines_per_burst: 4,
        samples_per_burst: 6,
        center_lon: Some(87.5),
        center_lat: Some(lat),
        xml_path: tiff_path.with_extension("xml"),
        tiff_path,
        source_frame_id: Some("frame_a".to_string()),
    }
}

fn md5_hex(bytes: &[u8]) -> String {
    let digest = Md5::digest(bytes);
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn write_synthetic_tiff(
    width: u32,
    height: u32,
    rows_per_strip: u32,
    big_endian: bool,
    big_tiff: bool,
    compression: u16,
    predictor: u16,
    bits_per_sample: &[u16],
    samples_per_pixel: u16,
    sample_format: &[u16],
    pixels_i16: &[(i16, i16)],
) -> Vec<u8> {
    write_synthetic_tiff_with_planar(
        width,
        height,
        rows_per_strip,
        big_endian,
        big_tiff,
        compression,
        predictor,
        bits_per_sample,
        samples_per_pixel,
        sample_format,
        None,
        pixels_i16,
    )
}

#[allow(clippy::too_many_arguments)]
fn write_synthetic_tiff_with_planar(
    width: u32,
    height: u32,
    rows_per_strip: u32,
    big_endian: bool,
    big_tiff: bool,
    compression: u16,
    predictor: u16,
    bits_per_sample: &[u16],
    samples_per_pixel: u16,
    sample_format: &[u16],
    planar_configuration: Option<u16>,
    pixels_i16: &[(i16, i16)],
) -> Vec<u8> {
    assert_eq!(pixels_i16.len(), (width * height) as usize);

    // Encode strips.
    let effective_rps = rows_per_strip.min(height);
    let num_strips = height.div_ceil(effective_rps) as usize;
    let mut strip_payloads: Vec<Vec<u8>> = Vec::with_capacity(num_strips);
    for s in 0..num_strips {
        let row_start = (s as u32) * effective_rps;
        let row_end = (row_start + effective_rps).min(height);
        let mut raw_strip = Vec::new();

        for r in row_start..row_end {
            let mut prev_u32: u32 = 0;
            let mut prev_i: u16 = 0;
            let mut prev_q: u16 = 0;
            for c in 0..width {
                let (re, im) = pixels_i16[(r * width + c) as usize];
                if samples_per_pixel == 1 && bits_per_sample == [32] {
                    if predictor == 2 {
                        // Matches libtiff tif_predict.c swabHorDiff32 / horDiff32:
                        // native 32-bit word ((Q_u16 << 16) | I_u16), differenced as u32,
                        // and byte-swapped as a 32-bit word on Big-Endian files.
                        let word = (u32::from(im as u16) << 16) | u32::from(re as u16);
                        let emit = word.wrapping_sub(prev_u32);
                        prev_u32 = word;
                        if big_endian {
                            raw_strip.extend_from_slice(&emit.to_be_bytes());
                        } else {
                            raw_strip.extend_from_slice(&emit.to_le_bytes());
                        }
                    } else {
                        // Unpredicted CInt16 stores each 16-bit (I, Q) half in file byte order.
                        if big_endian {
                            raw_strip.extend_from_slice(&re.to_be_bytes());
                            raw_strip.extend_from_slice(&im.to_be_bytes());
                        } else {
                            raw_strip.extend_from_slice(&re.to_le_bytes());
                            raw_strip.extend_from_slice(&im.to_le_bytes());
                        }
                    }
                } else {
                    let u_i = re as u16;
                    let u_q = im as u16;
                    let (ei, eq) = if predictor == 2 {
                        let di = u_i.wrapping_sub(prev_i);
                        let dq = u_q.wrapping_sub(prev_q);
                        prev_i = u_i;
                        prev_q = u_q;
                        (di, dq)
                    } else {
                        (u_i, u_q)
                    };
                    if big_endian {
                        raw_strip.extend_from_slice(&ei.to_be_bytes());
                        raw_strip.extend_from_slice(&eq.to_be_bytes());
                    } else {
                        raw_strip.extend_from_slice(&ei.to_le_bytes());
                        raw_strip.extend_from_slice(&eq.to_le_bytes());
                    }
                }
            }
        }

        let payload = if compression == 8 || compression == 32_946 {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(&raw_strip).expect("deflate write");
            enc.finish().expect("deflate finish")
        } else {
            raw_strip
        };
        strip_payloads.push(payload);
    }

    let put_u16 = |buf: &mut Vec<u8>, v: u16| {
        if big_endian {
            buf.extend_from_slice(&v.to_be_bytes());
        } else {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    };
    let put_u32 = |buf: &mut Vec<u8>, v: u32| {
        if big_endian {
            buf.extend_from_slice(&v.to_be_bytes());
        } else {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    };
    let put_u64 = |buf: &mut Vec<u8>, v: u64| {
        if big_endian {
            buf.extend_from_slice(&v.to_be_bytes());
        } else {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    };

    struct Entry {
        tag: u16,
        typ: u16,
        count: u64,
        data: Vec<u8>,
    }

    let mut bps_data = Vec::new();
    for &b in bits_per_sample {
        put_u16(&mut bps_data, b);
    }
    let mut sf_data = Vec::new();
    for &f in sample_format {
        put_u16(&mut sf_data, f);
    }
    let mut w_data = Vec::new();
    put_u32(&mut w_data, width);
    let mut h_data = Vec::new();
    put_u32(&mut h_data, height);
    let mut comp_data = Vec::new();
    put_u16(&mut comp_data, compression);
    let mut spp_data = Vec::new();
    put_u16(&mut spp_data, samples_per_pixel);
    let mut rps_data = Vec::new();
    put_u32(&mut rps_data, rows_per_strip);
    let mut pred_data = Vec::new();
    put_u16(&mut pred_data, predictor);

    let mut header = Vec::new();
    if big_endian {
        header.extend_from_slice(b"MM");
    } else {
        header.extend_from_slice(b"II");
    }
    if big_tiff {
        put_u16(&mut header, 43);
        put_u16(&mut header, 8);
        put_u16(&mut header, 0);
        put_u64(&mut header, 16);
    } else {
        put_u16(&mut header, 42);
        put_u32(&mut header, 8);
    }

    let num_tags: u64 = if planar_configuration.is_some() {
        11
    } else {
        10
    };
    let ifd_offset = header.len() as u64;
    let ifd_size = if big_tiff {
        8 + num_tags * 20 + 8
    } else {
        2 + num_tags * 12 + 4
    };
    let mut ext_cursor = ifd_offset + ifd_size;

    // Place strip data after extended tags (generous alignment).
    let mut preliminary_entries = vec![
        Entry {
            tag: 256,
            typ: 4,
            count: 1,
            data: w_data,
        },
        Entry {
            tag: 257,
            typ: 4,
            count: 1,
            data: h_data,
        },
        Entry {
            tag: 258,
            typ: 3,
            count: bits_per_sample.len() as u64,
            data: bps_data,
        },
        Entry {
            tag: 259,
            typ: 3,
            count: 1,
            data: comp_data,
        },
        Entry {
            tag: 277,
            typ: 3,
            count: 1,
            data: spp_data,
        },
        Entry {
            tag: 278,
            typ: 4,
            count: 1,
            data: rps_data,
        },
        Entry {
            tag: 317,
            typ: 3,
            count: 1,
            data: pred_data,
        },
        Entry {
            tag: 339,
            typ: 3,
            count: sample_format.len() as u64,
            data: sf_data,
        },
    ];
    if let Some(pc) = planar_configuration {
        let mut pc_data = Vec::new();
        put_u16(&mut pc_data, pc);
        preliminary_entries.push(Entry {
            tag: 284,
            typ: 3,
            count: 1,
            data: pc_data,
        });
    }
    let inline_cap = if big_tiff { 8usize } else { 4usize };
    let strip_arr_typ = if big_tiff { 16u16 } else { 4u16 };
    let strip_arr_bytes = num_strips * if big_tiff { 8 } else { 4 };

    for e in &preliminary_entries {
        if e.data.len() > inline_cap {
            ext_cursor += e.data.len() as u64;
        }
    }
    if strip_arr_bytes > inline_cap {
        ext_cursor += (strip_arr_bytes * 2) as u64;
    }
    let pixel_start = ext_cursor;

    let mut strip_offsets = Vec::new();
    let mut strip_counts = Vec::new();
    let mut p_cursor = pixel_start;
    for sp in &strip_payloads {
        if big_tiff {
            put_u64(&mut strip_offsets, p_cursor);
            put_u64(&mut strip_counts, sp.len() as u64);
        } else {
            put_u32(&mut strip_offsets, p_cursor as u32);
            put_u32(&mut strip_counts, sp.len() as u32);
        }
        p_cursor += sp.len() as u64;
    }

    preliminary_entries.push(Entry {
        tag: 273,
        typ: strip_arr_typ,
        count: num_strips as u64,
        data: strip_offsets,
    });
    preliminary_entries.push(Entry {
        tag: 279,
        typ: strip_arr_typ,
        count: num_strips as u64,
        data: strip_counts,
    });
    preliminary_entries.sort_by_key(|e| e.tag);

    let mut out = header;
    let mut ext_data = Vec::new();
    let mut cur_ext = ifd_offset + ifd_size;

    if big_tiff {
        put_u64(&mut out, preliminary_entries.len() as u64);
    } else {
        put_u16(&mut out, preliminary_entries.len() as u16);
    }

    for e in &preliminary_entries {
        put_u16(&mut out, e.tag);
        put_u16(&mut out, e.typ);
        if big_tiff {
            put_u64(&mut out, e.count);
        } else {
            put_u32(&mut out, e.count as u32);
        }
        if e.data.len() <= inline_cap {
            out.extend_from_slice(&e.data);
            out.resize(out.len() + (inline_cap - e.data.len()), 0);
        } else {
            if big_tiff {
                put_u64(&mut out, cur_ext);
            } else {
                put_u32(&mut out, cur_ext as u32);
            }
            ext_data.extend_from_slice(&e.data);
            cur_ext += e.data.len() as u64;
        }
    }
    if big_tiff {
        put_u64(&mut out, 0);
    } else {
        put_u32(&mut out, 0);
    }
    out.extend_from_slice(&ext_data);
    assert_eq!(out.len() as u64, pixel_start);
    for sp in strip_payloads {
        out.extend_from_slice(&sp);
    }
    out
}

#[test]
fn parses_canonical_burst_ids_for_all_s1_platforms() {
    for (prefix, expected_platform) in [
        ("S1", None),
        ("S1A", Some(Platform::S1A)),
        ("S1B", Some(Platform::S1B)),
        ("S1C", Some(Platform::S1C)),
        ("S1D", Some(Platform::S1D)),
    ] {
        let raw = format!("{prefix}_053833_IW2_20261128T111436_VH_d20b-burst");
        let parsed = ParsedBurstId::parse(&raw).expect("valid burst ID");
        assert_eq!(parsed.platform_hint, expected_platform);
        assert_eq!(parsed.relative_burst_id, 53_833);
        assert_eq!(parsed.subswath, Subswath::IW2);
        assert_eq!(parsed.polarization, Polarization::VH);
        assert_eq!(parsed.burst_hash, "D20B");
        assert!(parsed.canonical_id.ends_with("-BURST"));
    }

    assert!(ParsedBurstId::parse("S2A_053833_IW1_20261128T111436_VV_D20B-BURST").is_err());
    assert!(ParsedBurstId::parse("S1A_053833_EW1_20261128T111436_VV_D20B-BURST").is_err());
    assert!(ParsedBurstId::parse("S1A_053833_IW1_20261128T111436_VV_D20B").is_err());
}

#[test]
fn validates_asset_pairs_fail_closed() {
    let base = std::env::temp_dir();
    let valid = vec![
        base.join("S1_053833_IW1_20261128T111436_VV_D20B-BURST")
            .join("0.tiff"),
        base.join("S1_053833_IW1_20261128T111436_VV_D20B-BURST")
            .join("0.xml"),
    ];
    let pairs = validate_asset_pairs(&valid).expect("valid pair");
    assert_eq!(pairs.len(), 1);
    assert_eq!(
        pairs[0].burst_id.as_deref(),
        Some("S1_053833_IW1_20261128T111436_VV_D20B-BURST")
    );

    let orphan_tiff = vec![base.join("a").join("0.tiff")];
    assert!(matches!(
        validate_asset_pairs(&orphan_tiff),
        Err(S1SafeError::InvalidAssetPair { .. })
    ));

    let orphan_xml = vec![base.join("a").join("0.xml")];
    assert!(matches!(
        validate_asset_pairs(&orphan_xml),
        Err(S1SafeError::InvalidAssetPair { .. })
    ));

    let dup_tiff = vec![
        base.join("a").join("0.tiff"),
        base.join("a").join("0.tif"),
        base.join("a").join("0.xml"),
    ];
    assert!(matches!(
        validate_asset_pairs(&dup_tiff),
        Err(S1SafeError::InvalidAssetPair { .. })
    ));
}

#[test]
fn sorts_strictly_by_azimuth_time_for_ascending_and_descending() {
    // Ascending: latitude increases with azimuth_time.
    let asc = vec![
        make_burst(
            12,
            "2025-01-01T10:00:05.517112",
            105.517112,
            "2025-01-01T09:58:20.000000",
            PassDirection::Ascending,
            29.8,
            PathBuf::from("b2.tiff"),
        ),
        make_burst(
            10,
            "2025-01-01T10:00:00.000000",
            100.0,
            "2025-01-01T09:58:20.000000",
            PassDirection::Ascending,
            29.2,
            PathBuf::from("b0.tiff"),
        ),
        make_burst(
            11,
            "2025-01-01T10:00:02.758556",
            102.758556,
            "2025-01-01T09:58:20.000000",
            PassDirection::Ascending,
            29.5,
            PathBuf::from("b1.tiff"),
        ),
    ];
    let asc_plan = plan_burst_topology(asc, &PlannerOptions::default()).expect("asc plan");
    let asc_ids: Vec<u32> = asc_plan.groups[0]
        .bursts
        .iter()
        .map(|b| b.metadata.relative_burst_id)
        .collect();
    assert_eq!(asc_ids, vec![10, 11, 12]);

    // Descending: latitude DECREASES as azimuth_time increases — must still sort by azimuth_time!
    let desc = vec![
        make_burst(
            20,
            "2025-01-01T12:00:00.000000",
            200.0,
            "2025-01-01T11:56:40.000000",
            PassDirection::Descending,
            29.0,
            PathBuf::from("d0.tiff"),
        ),
        make_burst(
            22,
            "2025-01-01T12:00:05.517112",
            205.517112,
            "2025-01-01T11:56:40.000000",
            PassDirection::Descending,
            28.4,
            PathBuf::from("d2.tiff"),
        ),
        make_burst(
            21,
            "2025-01-01T12:00:02.758556",
            202.758556,
            "2025-01-01T11:56:40.000000",
            PassDirection::Descending,
            28.7,
            PathBuf::from("d1.tiff"),
        ),
    ];
    let desc_plan = plan_burst_topology(desc, &PlannerOptions::default()).expect("desc plan");
    let desc_ids: Vec<u32> = desc_plan.groups[0]
        .bursts
        .iter()
        .map(|b| b.metadata.relative_burst_id)
        .collect();
    assert_eq!(desc_ids, vec![20, 21, 22]);
    assert!(
        desc_plan.groups[0].bursts[0].metadata.center_lat
            > desc_plan.groups[0].bursts[2].metadata.center_lat
    );
}

#[test]
fn deduplicates_cross_frame_overlaps_without_merging_distinct_bursts_sharing_byte_offset() {
    let mut b1 = make_burst(
        100,
        "2025-01-01T10:00:00.000000",
        100.0,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.0,
        PathBuf::from("frame_b/100.tiff"),
    );
    b1.source_frame_id = Some("frame_b".to_string());
    b1.source_byte_offset = Some(1024);

    // Same physical burst overlapping in adjacent frame within 0.02s.
    let mut b1_dup = make_burst(
        100,
        "2025-01-01T10:00:00.020000",
        100.02,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.0,
        PathBuf::from("frame_a/100.tiff"),
    );
    b1_dup.source_frame_id = Some("frame_a".to_string());
    b1_dup.source_byte_offset = Some(2048);

    // Different physical burst in frame_b that coincidentally has source_byte_offset == 1024!
    let mut b2 = make_burst(
        101,
        "2025-01-01T10:00:02.758000",
        102.758,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.2,
        PathBuf::from("frame_b/101.tiff"),
    );
    b2.source_frame_id = Some("frame_c".to_string());
    b2.source_byte_offset = Some(1024);

    let plan =
        plan_burst_topology(vec![b1, b1_dup, b2], &PlannerOptions::default()).expect("dedup plan");
    let group = &plan.groups[0];
    assert_eq!(group.bursts.len(), 2);
    assert_eq!(group.deduplicated.len(), 1);
    assert_eq!(
        group.deduplicated[0].reason,
        DedupReason::IdenticalAbsoluteBurstId
    );
    assert_eq!(
        group.bursts[0].metadata.tiff_path,
        PathBuf::from("frame_a/100.tiff")
    );
    assert_eq!(group.bursts[1].metadata.relative_burst_id, 101);
}

#[test]
fn rejects_burst_gap_exceeding_3s() {
    let bursts = vec![
        make_burst(
            10,
            "2025-01-01T10:00:00.000000",
            100.0,
            "2025-01-01T09:58:20.000000",
            PassDirection::Ascending,
            28.0,
            PathBuf::from("0.tiff"),
        ),
        make_burst(
            12,
            "2025-01-01T10:00:05.516000",
            105.516,
            "2025-01-01T09:58:20.000000",
            PassDirection::Ascending,
            28.4,
            PathBuf::from("2.tiff"),
        ),
    ];
    let err = plan_burst_topology(bursts, &PlannerOptions::default()).expect_err("gap must fail");
    match err {
        S1SafeError::BurstGapDetected {
            prev_burst_id,
            next_burst_id,
            delta_secs,
            max_allowed_secs,
            ..
        } => {
            assert_eq!(prev_burst_id, 10);
            assert_eq!(next_burst_id, 12);
            assert!((delta_secs - 5.516).abs() < 1e-6);
            assert!((max_allowed_secs - 3.0).abs() < 1e-6);
        }
        other => panic!("unexpected error: {other}"),
    }
}

#[test]
fn normalizes_cross_equator_anx_rollover_monotonically() {
    // Frame 1 right before ascending node crossing (orbit O); Frame 2 right after ANX (orbit O + 1).
    let b1 = make_burst(
        1,
        "2025-01-01T10:00:00.000000",
        5923.0,
        "2025-01-01T08:21:17.000000",
        PassDirection::Ascending,
        -0.05,
        PathBuf::from("f1.tiff"),
    );
    let mut b2 = make_burst(
        2,
        "2025-01-01T10:00:02.758000",
        1.186571,
        "2025-01-01T10:00:01.571429",
        PassDirection::Ascending,
        0.05,
        PathBuf::from("f2.tiff"),
    );
    b2.absolute_orbit = b1.absolute_orbit + 1;

    let plan = plan_burst_topology(vec![b1.clone(), b2.clone()], &PlannerOptions::default())
        .expect("rollover plan");
    assert_eq!(
        plan.groups.len(),
        1,
        "cross-equator O -> O+1 slices sharing missionDataTakeId must merge into ONE group"
    );
    let g = &plan.groups[0];
    assert_eq!(g.group_key.absolute_orbit, b1.absolute_orbit);
    assert!(g.anx_rollover_adjusted);
    assert!(
        g.bursts[1].normalized_anx_time > g.bursts[0].normalized_anx_time,
        "ANX time must be strictly monotonic across equator rollover: {} vs {}",
        g.bursts[0].normalized_anx_time,
        g.bursts[1].normalized_anx_time
    );

    // ESD neighbor suggestion must also work across the equator O <-> O + 1 rollover.
    let eq_suggestions = suggest_esd_neighbor_bursts(
        std::slice::from_ref(&b1),
        std::slice::from_ref(&b2),
        None,
        3.0,
    );
    assert_eq!(eq_suggestions.len(), 1);
    assert_eq!(eq_suggestions[0].candidate.relative_burst_id, 2);
    assert_eq!(eq_suggestions[0].direction, NeighborDirection::After);

    // Fail closed on orbit jumps > 1 within the same missionDataTakeId.
    let mut b_jump = b2.clone();
    b_jump.absolute_orbit = b1.absolute_orbit + 2;
    assert!(matches!(
        plan_burst_topology(vec![b1, b_jump], &PlannerOptions::default()),
        Err(S1SafeError::IncompatibleBurstGroup { field, .. }) if field == "absolute_orbit"
    ));

    // Also verify fallback wrap protection when upstream did NOT update ascending_node_time.
    let b1_wrap = make_burst(
        1,
        "2025-01-01T10:00:00.000000",
        5923.0,
        "2025-01-01T08:21:17.000000",
        PassDirection::Ascending,
        -0.05,
        PathBuf::from("w1.tiff"),
    );
    let b2_wrap = make_burst(
        2,
        "2025-01-01T10:00:02.758000",
        1.186571,
        "2025-01-01T08:21:17.000000",
        PassDirection::Ascending,
        0.05,
        PathBuf::from("w2.tiff"),
    );
    let plan_wrap = plan_burst_topology(vec![b1_wrap, b2_wrap], &PlannerOptions::default())
        .expect("fallback wrap plan");
    assert!(plan_wrap.groups[0].anx_rollover_adjusted);
    assert!(
        plan_wrap.groups[0].bursts[1].normalized_anx_time
            > plan_wrap.groups[0].bursts[0].normalized_anx_time
    );
}

#[test]
fn detects_single_burst_esd_guardrail_and_suggests_nearest_neighbor() {
    let selected = make_burst(
        50,
        "2025-01-01T10:00:02.758000",
        102.758,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        30.00,
        PathBuf::from("50.tiff"),
    );
    let before = make_burst(
        49,
        "2025-01-01T10:00:00.000000",
        100.0,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        29.80,
        PathBuf::from("49.tiff"),
    );
    let after = make_burst(
        51,
        "2025-01-01T10:00:05.516000",
        105.516,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        30.10,
        PathBuf::from("51.tiff"),
    );
    let far = make_burst(
        53,
        "2025-01-01T10:00:11.032000",
        111.032,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        30.40,
        PathBuf::from("53.tiff"),
    );

    let plan =
        plan_burst_topology(vec![selected.clone()], &PlannerOptions::default()).expect("warn plan");
    assert!(plan.groups[0].esd_warning.is_some());

    let strict_opts = PlannerOptions {
        strict_esd_error: true,
        ..PlannerOptions::default()
    };
    assert!(matches!(
        plan_burst_topology(vec![selected.clone()], &strict_opts),
        Err(S1SafeError::EsdInsufficientBursts { burst_count: 1, .. })
    ));

    let suggestions = suggest_esd_neighbor_bursts(
        &[selected],
        &[before, after, far],
        Some(GeoPoint {
            lon: 87.5,
            lat: 30.08,
        }),
        3.0,
    );
    assert_eq!(suggestions.len(), 2);
    assert_eq!(suggestions[0].candidate.relative_burst_id, 51);
    assert_eq!(suggestions[0].direction, NeighborDirection::After);
    assert_eq!(suggestions[1].candidate.relative_burst_id, 49);
    assert_eq!(suggestions[1].direction, NeighborDirection::Before);
}

#[test]
fn aligns_sbas_common_stack_and_reports_partial_dates_explicitly() {
    let track = SbasTrackKey {
        relative_orbit: 121,
        pass_direction: PassDirection::Descending,
        subswath: Subswath::IW1,
        polarization: Polarization::VV,
    };
    let obs_for = |date: &str, ids: &[u32]| -> Vec<SbasBurstObservation> {
        ids.iter()
            .map(|&id| SbasBurstObservation {
                acquisition_date: date.to_string(),
                track,
                relative_burst_id: id,
                azimuth_time: UtcTimestamp::parse("2025-01-01T00:00:00.000000").unwrap(),
                center_lon: Some(87.5),
                center_lat: Some(28.5 + f64::from(id) * 0.1),
                burst_id: None,
            })
            .collect()
    };

    // Case 1: full contiguous intersection exists -> all dates complete.
    let mut obs1 = Vec::new();
    obs1.extend(obs_for("2025-01-01", &[10, 11, 12, 13]));
    obs1.extend(obs_for("2025-01-13", &[11, 12, 13, 14]));
    obs1.extend(obs_for("2025-01-25", &[10, 11, 12, 13]));
    let rep1 = align_sbas_stacks(&obs1, &SbasAlignmentOptions::default()).expect("sbas align 1");
    assert_eq!(
        rep1.tracks[0].recommended_contiguous_burst_ids,
        vec![11, 12, 13]
    );
    assert!(rep1.tracks[0].incomplete_dates.is_empty());
    assert_eq!(rep1.tracks[0].complete_dates.len(), 3);

    // Case 2: one date missing interior burst 11 -> never silently drop; surface missing [11]!
    let mut obs2 = Vec::new();
    obs2.extend(obs_for("2025-01-01", &[10, 11, 12]));
    obs2.extend(obs_for("2025-01-13", &[10, 11, 12]));
    obs2.extend(obs_for("2025-01-25", &[10, 12]));
    let rep2 = align_sbas_stacks(&obs2, &SbasAlignmentOptions::default()).expect("sbas align 2");
    assert_eq!(
        rep2.tracks[0].recommended_contiguous_burst_ids,
        vec![10, 11, 12]
    );
    assert_eq!(
        rep2.tracks[0].complete_dates,
        vec!["2025-01-01", "2025-01-13"]
    );
    assert_eq!(rep2.tracks[0].incomplete_dates.len(), 1);
    assert_eq!(
        rep2.tracks[0].incomplete_dates[0].acquisition_date,
        "2025-01-25"
    );
    assert_eq!(
        rep2.tracks[0].incomplete_dates[0].missing_relative_burst_ids,
        vec![11]
    );
}

#[test]
fn decodes_classic_bigtiff_deflate_and_both_predictor2_variants() {
    let w = 5u32;
    let h = 4u32;
    let pixels: Vec<(i16, i16)> = (0..(w * h) as i32)
        .map(|k| ((k * 37 - 120) as i16, (k * -29 + 55) as i16))
        .collect();
    let expected_row = |r: u32| -> Vec<u8> {
        let mut v = Vec::with_capacity((w * 4) as usize);
        for c in 0..w {
            let (re, im) = pixels[(r * w + c) as usize];
            v.extend_from_slice(&re.to_le_bytes());
            v.extend_from_slice(&im.to_le_bytes());
        }
        v
    };

    let cases = [
        (
            "classic_le_uncomp_32x1",
            false,
            false,
            1u16,
            1u16,
            vec![32u16],
            1u16,
            vec![5u16],
        ),
        (
            "classic_be_uncomp_32x1",
            true,
            false,
            1u16,
            1u16,
            vec![32u16],
            1u16,
            vec![5u16],
        ),
        (
            "bigtiff_le_uncomp_32x1",
            false,
            true,
            1u16,
            1u16,
            vec![32u16],
            1u16,
            vec![5u16],
        ),
        (
            "classic_le_deflate_pred2_horacc32",
            false,
            false,
            8u16,
            2u16,
            vec![32u16],
            1u16,
            vec![5u16],
        ),
        (
            "classic_be_deflate_pred2_horacc32",
            true,
            false,
            8u16,
            2u16,
            vec![32u16],
            1u16,
            vec![5u16],
        ),
        (
            "classic_le_legacy_deflate_pred2_16x2",
            false,
            false,
            32_946u16,
            2u16,
            vec![16u16, 16u16],
            2u16,
            vec![5u16, 5u16],
        ),
        (
            "classic_be_deflate_pred2_16x2",
            true,
            false,
            8u16,
            2u16,
            vec![16u16, 16u16],
            2u16,
            vec![5u16, 5u16],
        ),
    ];

    for (name, be, big, comp, pred, bps, spp, sf) in cases {
        let bytes = write_synthetic_tiff(w, h, 2, be, big, comp, pred, &bps, spp, &sf, &pixels);
        let mut reader = TiffReader::from_reader(Cursor::new(bytes), 1024 * 1024).expect(name);
        assert_eq!(
            reader.metadata().byte_order,
            if be {
                TiffByteOrder::BigEndian
            } else {
                TiffByteOrder::LittleEndian
            },
            "{name}"
        );
        assert_eq!(
            reader.metadata().version,
            if big {
                TiffVersion::BigTiff
            } else {
                TiffVersion::Classic
            },
            "{name}"
        );
        let mut row_buf = vec![0u8; (w * 4) as usize];
        for r in 0..h {
            assert!(
                reader.read_next_row(&mut row_buf).expect(name),
                "{name} row {r}"
            );
            assert_eq!(row_buf, expected_row(r), "{name} mismatch at row {r}");
        }
        assert!(
            !reader.read_next_row(&mut row_buf).expect(name),
            "{name} expected eof"
        );
    }
}

#[test]
fn rejects_corrupted_unsupported_and_truncated_tiffs() {
    let pixels = vec![(1i16, 2i16); 4];

    // Unsupported LZW compression (5).
    let lzw = write_synthetic_tiff(2, 2, 1, false, false, 5, 1, &[32], 1, &[5], &pixels);
    assert!(matches!(
        TiffReader::from_reader(Cursor::new(lzw), 1024 * 1024),
        Err(S1SafeError::UnsupportedTiffCompression { compression: 5 })
    ));

    // Wrong SampleFormat (3 = IEEEFLOAT).
    let float32 = write_synthetic_tiff(2, 2, 1, false, false, 1, 1, &[32], 1, &[3], &pixels);
    assert!(matches!(
        TiffReader::from_reader(Cursor::new(float32), 1024 * 1024),
        Err(S1SafeError::UnsupportedComplexFormat { .. })
    ));

    // Truncated pixel data.
    let mut trunc = write_synthetic_tiff(2, 2, 1, false, false, 1, 1, &[32], 1, &[5], &pixels);
    trunc.truncate(trunc.len() - 4);
    assert!(matches!(
        TiffReader::from_reader(Cursor::new(trunc), 1024 * 1024),
        Err(S1SafeError::TiffTruncated { .. })
    ));

    // Reader buffer budget smaller than a single row (16 bytes) fails closed.
    let ok = write_synthetic_tiff(4, 2, 2, false, false, 1, 1, &[32], 1, &[5], &[(1, 1); 8]);
    assert!(matches!(
        TiffReader::from_reader(Cursor::new(ok), 15),
        Err(S1SafeError::TiffBufferLimitExceeded { .. })
    ));

    // Compressed strip exceeding buffer budget fails closed.
    let ok_deflate =
        write_synthetic_tiff(4, 2, 2, false, false, 8, 1, &[32], 1, &[5], &[(1, 1); 8]);
    assert!(matches!(
        TiffReader::from_reader(Cursor::new(ok_deflate), 16),
        Err(S1SafeError::TiffBufferLimitExceeded { .. })
    ));
}

#[test]
fn enforces_classic_tiff_3_8_gib_limit_with_zero_side_effects() {
    let spec = MeasurementTiffSpec::new(25_000, 42_000); // ~4.2 GB > 3.8 GiB
    let err = compute_measurement_tiff_layout(&spec).expect_err("must reject >= 3.8 GiB");
    match err {
        S1SafeError::BigTiffRequired {
            estimated_bytes,
            limit_bytes,
        } => {
            assert!(estimated_bytes >= MAX_CLASSIC_TIFF_BYTES);
            assert_eq!(limit_bytes, MAX_CLASSIC_TIFF_BYTES);
        }
        other => panic!("unexpected error: {other}"),
    }

    let tmp = make_temp_dir("bigtiff_guard");
    let tiff_in = tmp.join("tiny.tiff");
    let bytes = write_synthetic_tiff(4, 2, 1, false, false, 1, 1, &[32], 1, &[5], &[(1, 2); 8]);
    fs::write(&tiff_in, &bytes).unwrap();

    // Declare huge height in metadata so stitch refuses before creating any output/temp file.
    let mut burst = make_burst(
        1,
        "2025-01-01T10:00:00.000000",
        100.0,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.0,
        tiff_in,
    );
    burst.samples_per_burst = 25_000;
    burst.lines_per_burst = 42_000;
    let out_path = tmp.join("out.tiff");
    let res = stitch_bursts_to_tiff(&[burst], &out_path, &StitchOptions::default());
    assert!(matches!(res, Err(S1SafeError::BigTiffRequired { .. })));
    assert!(!out_path.exists());
    let leftovers: Vec<_> = fs::read_dir(&tmp)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(
        leftovers.len(),
        1,
        "expected only tiny.tiff, found {leftovers:?}"
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn stitches_heterogeneous_bursts_with_exact_padding_offsets_md5_and_stats() {
    let tmp = make_temp_dir("hetero_stitch");

    // Burst 0: t_r = 5.330000s, f_s = 1000 Hz -> delta_left = 0, width = 4, height = 2.
    let b0_pixels = vec![
        (10, 20),
        (30, -40),
        (0, 0),
        (50, 60),
        (1, -2),
        (3, 4),
        (5, -6),
        (7, 8),
    ];
    let b0_path = tmp.join("b0.tiff");
    fs::write(
        &b0_path,
        write_synthetic_tiff(4, 2, 1, false, false, 8, 2, &[32], 1, &[5], &b0_pixels),
    )
    .unwrap();
    let mut b0 = make_burst(
        10,
        "2025-01-01T10:00:00.000000",
        100.0,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.0,
        b0_path,
    );
    b0.slant_range_time = 5.330;
    b0.range_sampling_rate = 1_000.0;
    b0.samples_per_burst = 4;
    b0.lines_per_burst = 2;

    // Burst 1: t_r = 5.332s -> delta_left = 2, width = 5 -> right edge = 7; height = 3 -> S_b = 7, L_b = 3.
    let b1_pixels = vec![
        (100, -100),
        (200, 200),
        (0, 0),
        (-50, 50),
        (25, -25),
        (2, 3),
        (4, 5),
        (6, 7),
        (8, 9),
        (10, 11),
        (-1, -2),
        (-3, -4),
        (-5, -6),
        (-7, -8),
        (-9, -10),
    ];
    let b1_path = tmp.join("b1.tiff");
    fs::write(
        &b1_path,
        write_synthetic_tiff(5, 3, 2, false, false, 1, 1, &[32], 1, &[5], &b1_pixels),
    )
    .unwrap();
    let mut b1 = make_burst(
        11,
        "2025-01-01T10:00:02.758000",
        102.758,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.2,
        b1_path,
    );
    b1.slant_range_time = 5.332;
    b1.range_sampling_rate = 1_000.0;
    b1.samples_per_burst = 5;
    b1.lines_per_burst = 3;

    let out_path = tmp.join("stitched.tiff");
    let report = stitch_bursts_to_tiff(
        &[b0, b1],
        &out_path,
        &StitchOptions {
            model_tiepoints: Some(vec![0.0, 0.0, 0.0, 100.0, 28.0, 1000.0]),
            ..StitchOptions::default()
        },
    )
    .expect("stitch succeeded");

    assert_eq!(report.grid.samples_per_burst, 7);
    assert_eq!(report.grid.lines_per_burst, 3);
    assert_eq!(report.grid.total_lines, 6);
    assert_eq!(report.grid.slots[0].delta_samples_left, 0);
    assert_eq!(report.grid.slots[0].delta_samples_right, 3);
    assert_eq!(report.grid.slots[0].padded_trailing_lines, 1);
    assert_eq!(report.grid.slots[1].delta_samples_left, 2);
    assert_eq!(report.grid.slots[1].delta_samples_right, 0);
    assert_eq!(report.grid.slots[1].padded_trailing_lines, 0);

    // Exact byteOffset contract: pixel_data_offset + k * L_b * S_b * 4
    let expected_off0 = report.grid.pixel_data_offset;
    let expected_off1 = expected_off0 + 3 * 7 * 4;
    assert_eq!(report.grid.slots[0].byte_offset, expected_off0);
    assert_eq!(report.grid.slots[1].byte_offset, expected_off1);

    // Independent MD5 parity check.
    let raw_out = fs::read(&out_path).unwrap();
    assert_eq!(raw_out.len() as u64, report.file_size_bytes);
    assert_eq!(report.md5_hex, md5_hex(&raw_out));

    // Verify strictly sorted IFD tags and honest CInt16 metadata.
    let meta = parse_tiff_metadata(&mut Cursor::new(&raw_out)).expect("parse output metadata");
    let mut sorted_ids = meta.ifd_tag_ids.clone();
    sorted_ids.sort_unstable();
    assert_eq!(
        meta.ifd_tag_ids, sorted_ids,
        "IFD tags must be strictly sorted"
    );
    assert_eq!(
        meta.ifd_tag_ids
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len(),
        meta.ifd_tag_ids.len()
    );
    assert_eq!(meta.byte_order, TiffByteOrder::LittleEndian);
    assert_eq!(meta.version, TiffVersion::Classic);
    assert_eq!(meta.compression, 1);
    assert_eq!(meta.sample_format, vec![5]);
    assert_eq!(meta.bits_per_sample, vec![32]);
    assert_eq!(meta.samples_per_pixel, 1);
    assert_eq!(meta.rows_per_strip, 1);
    assert_eq!(meta.photometric_interpretation, Some(1));
    assert_eq!(meta.planar_configuration, Some(1));
    assert_eq!(meta.strip_offsets[0], expected_off0);
    assert_eq!(meta.strip_offsets[3], expected_off1);

    // Verify exact decoded pixel values including left/right/trailing zero padding.
    let mut reader = TiffReader::open(&out_path).expect("open stitched output");
    let mut decoded_rows = Vec::new();
    let mut row = vec![0u8; 7 * 4];
    while reader.read_next_row(&mut row).expect("read row") {
        let row_px: Vec<(i16, i16)> = row
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                (
                    i16::from_le_bytes([p[0], p[1]]),
                    i16::from_le_bytes([p[2], p[3]]),
                )
            })
            .collect();
        decoded_rows.push(row_px);
    }
    assert_eq!(decoded_rows.len(), 6);
    assert_eq!(
        decoded_rows[0],
        vec![
            (10, 20),
            (30, -40),
            (0, 0),
            (50, 60),
            (0, 0),
            (0, 0),
            (0, 0)
        ]
    );
    assert_eq!(
        decoded_rows[1],
        vec![(1, -2), (3, 4), (5, -6), (7, 8), (0, 0), (0, 0), (0, 0)]
    );
    assert_eq!(decoded_rows[2], vec![(0, 0); 7]);
    assert_eq!(
        decoded_rows[3],
        vec![
            (0, 0),
            (0, 0),
            (100, -100),
            (200, 200),
            (0, 0),
            (-50, 50),
            (25, -25)
        ]
    );
    assert_eq!(
        decoded_rows[4],
        vec![(0, 0), (0, 0), (2, 3), (4, 5), (6, 7), (8, 9), (10, 11)]
    );
    assert_eq!(
        decoded_rows[5],
        vec![
            (0, 0),
            (0, 0),
            (-1, -2),
            (-3, -4),
            (-5, -6),
            (-7, -8),
            (-9, -10)
        ]
    );

    // Verify Welford complex imageStatistics parity against reference over non-zero pixels.
    let valid: Vec<(f64, f64)> = b0_pixels
        .iter()
        .chain(b1_pixels.iter())
        .filter(|&&(r, i)| r != 0 || i != 0)
        .map(|&(r, i)| (f64::from(r), f64::from(i)))
        .collect();
    let n = valid.len() as f64;
    let ref_mean_re = valid.iter().map(|v| v.0).sum::<f64>() / n;
    let ref_mean_im = valid.iter().map(|v| v.1).sum::<f64>() / n;
    let ref_std_re = (valid
        .iter()
        .map(|v| (v.0 - ref_mean_re).powi(2))
        .sum::<f64>()
        / n)
        .sqrt();
    let ref_std_im = (valid
        .iter()
        .map(|v| (v.1 - ref_mean_im).powi(2))
        .sum::<f64>()
        / n)
        .sqrt();

    assert_eq!(
        report.image_statistics.valid_sample_count,
        valid.len() as u64
    );
    assert_eq!(report.image_statistics.total_sample_count, 6 * 7);
    assert!((report.image_statistics.mean_re - ref_mean_re).abs() < 1e-12);
    assert!((report.image_statistics.mean_im - ref_mean_im).abs() < 1e-12);
    assert!((report.image_statistics.std_re - ref_std_re).abs() < 1e-12);
    assert!((report.image_statistics.std_im - ref_std_im).abs() < 1e-12);

    // Zero-seek writer standalone round-trip sanity check.
    let mut mem = Vec::new();
    let spec = MeasurementTiffSpec::new(2, 1);
    let mut w = MeasurementTiffWriter::new(&mut mem, &spec).unwrap();
    w.write_row(&[1, 0, 2, 0, 3, 0, 4, 0]).unwrap();
    let (_, summary) = w.finish().unwrap();
    assert_eq!(summary.md5_hex, md5_hex(&mem));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn parses_asf_multi_swath_burst_xml() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<burst>
  <manifest>
    <XFDU>
      <metadataSection>
        <metadataObject>
          <metadataWrap>
            <xmlData>
              <orbitProperties>
                <relativeOrbitNumber type="start">98</relativeOrbitNumber>
                <ascendingNodeTime>2026-11-28T11:08:26.209765</ascendingNodeTime>
              </orbitProperties>
            </xmlData>
          </metadataWrap>
        </metadataObject>
      </metadataSection>
    </XFDU>
  </manifest>
  <metadata>
    <product source_filename="s1d-iw1-slc-vv-sample.xml">
      <swath>IW1</swath>
      <polarisation>VV</polarisation>
      <content>
        <adsHeader>
          <missionId>S1D</missionId>
          <polarisation>VV</polarisation>
          <swath>IW1</swath>
          <absoluteOrbitNumber>5667</absoluteOrbitNumber>
          <missionDataTakeId>44561</missionDataTakeId>
        </adsHeader>
        <generalAnnotation>
          <productInformation>
            <pass>Ascending</pass>
            <rangeSamplingRate>6.434523812571428e+07</rangeSamplingRate>
          </productInformation>
        </generalAnnotation>
        <imageAnnotation>
          <imageInformation>
            <ascendingNodeTime>2026-11-28T11:08:26.209765</ascendingNodeTime>
            <slantRangeTime>5.330219961179272e-03</slantRangeTime>
          </imageInformation>
        </imageAnnotation>
        <swathTiming>
          <linesPerBurst>1491</linesPerBurst>
          <samplesPerBurst>21402</samplesPerBurst>
          <burstList count="2">
            <burst>
              <azimuthTime>2026-11-28T11:14:36.447855</azimuthTime>
              <azimuthAnxTime>3.702380901109000e+02</azimuthAnxTime>
              <byteOffset>107667</byteOffset>
              <burstId absolute="12170294">53833</burstId>
            </burst>
            <burst>
              <azimuthTime>2026-11-28T11:14:39.206411</azimuthTime>
              <azimuthAnxTime>3.729966466655000e+02</azimuthAnxTime>
              <byteOffset>127771585</byteOffset>
              <burstId absolute="12170295">53834</burstId>
            </burst>
          </burstList>
        </swathTiming>
      </content>
    </product>
  </metadata>
</burst>"#;

    let selector =
        XmlBurstSelector::from_burst_id("S1_053834_IW1_20261128T111439_VV_D20B-BURST").unwrap();
    let meta = parse_asf_burst_xml_reader(
        Cursor::new(xml.as_bytes()),
        Path::new("1.xml"),
        Path::new("1.tiff"),
        &selector,
    )
    .expect("parse ASF burst xml");

    assert_eq!(meta.platform, Platform::S1D);
    assert_eq!(meta.absolute_orbit, 5667);
    assert_eq!(meta.relative_orbit, Some(98));
    assert_eq!(meta.mission_data_take_id, 44_561);
    assert_eq!(meta.subswath, Subswath::IW1);
    assert_eq!(meta.polarization, Polarization::VV);
    assert_eq!(meta.pass_direction, PassDirection::Ascending);
    assert_eq!(meta.relative_burst_id, 53_834);
    assert_eq!(meta.absolute_burst_id, Some(12_170_295));
    assert_eq!(meta.lines_per_burst, 1491);
    assert_eq!(meta.samples_per_burst, 21_402);
    assert_eq!(meta.source_byte_offset, Some(127_771_585));
}

#[test]
fn decodes_libtiff_big_endian_predictor2_horacc32_exact_vector() {
    // Exact libtiff BE swabHorDiff32 bytes for [(1000, -2000), (3000, 4000), (-500, 600)].
    let expected_pixels: [(i16, i16); 3] = [(1000, -2000), (3000, 4000), (-500, 600)];
    let expected_raw_be: [u8; 12] = [
        0xf8, 0x30, 0x03, 0xe8, 0x17, 0x70, 0x07, 0xd0, 0xf2, 0xb8, 0xf2, 0x54,
    ];

    let bytes = write_synthetic_tiff(3, 1, 1, true, false, 1, 2, &[32], 1, &[5], &expected_pixels);
    let meta = parse_tiff_metadata(&mut Cursor::new(&bytes)).expect("parse BE pred2 meta");
    let strip_start = meta.strip_offsets[0] as usize;
    let strip_len = meta.strip_byte_counts[0] as usize;
    assert_eq!(
        &bytes[strip_start..strip_start + strip_len],
        &expected_raw_be,
        "synthetic BE Predictor=2 bytes must match libtiff swabHorDiff32 verbatim"
    );

    let mut reader =
        TiffReader::from_reader(Cursor::new(bytes), 1024).expect("open BE pred2 reader");
    let mut row = vec![0u8; 12];
    assert!(reader.read_next_row(&mut row).expect("read row"));
    let decoded: Vec<(i16, i16)> = row
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            (
                i16::from_le_bytes([p[0], p[1]]),
                i16::from_le_bytes([p[2], p[3]]),
            )
        })
        .collect();
    assert_eq!(decoded, expected_pixels);
}

#[test]
fn parses_3_swath_xml_rejects_ambiguity_and_preserves_nested_product_source() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<burst>
  <metadata>
    <product source_filename="s1a-iw1-slc-vv-frame.xml">
      <content>
        <product>
          <adsHeader>
            <missionId>S1A</missionId>
            <polarisation>VV</polarisation>
            <swath>IW1</swath>
            <absoluteOrbitNumber>50001</absoluteOrbitNumber>
            <missionDataTakeId>22222</missionDataTakeId>
          </adsHeader>
          <generalAnnotation>
            <productInformation>
              <pass>Ascending</pass>
              <rangeSamplingRate>6.434523812571428e+07</rangeSamplingRate>
            </productInformation>
          </generalAnnotation>
          <imageAnnotation>
            <imageInformation>
              <ascendingNodeTime>2025-05-01T00:00:00.000000</ascendingNodeTime>
              <slantRangeTime>5.330e-03</slantRangeTime>
            </imageInformation>
          </imageAnnotation>
          <swathTiming>
            <linesPerBurst>1500</linesPerBurst>
            <samplesPerBurst>21000</samplesPerBurst>
            <burstList count="1">
              <burst>
                <azimuthTime>2025-05-01T00:10:00.000000</azimuthTime>
                <azimuthAnxTime>600.0</azimuthAnxTime>
                <byteOffset>100</byteOffset>
                <burstId absolute="1001">101</burstId>
              </burst>
            </burstList>
          </swathTiming>
        </product>
      </content>
    </product>
    <product source_filename="s1a-iw2-slc-vv-frame.xml">
      <content>
        <product>
          <adsHeader>
            <missionId>S1A</missionId>
            <polarisation>VV</polarisation>
            <swath>IW2</swath>
            <absoluteOrbitNumber>50001</absoluteOrbitNumber>
            <missionDataTakeId>22222</missionDataTakeId>
          </adsHeader>
          <generalAnnotation>
            <productInformation>
              <pass>Ascending</pass>
              <rangeSamplingRate>6.434523812571428e+07</rangeSamplingRate>
            </productInformation>
          </generalAnnotation>
          <imageAnnotation>
            <imageInformation>
              <ascendingNodeTime>2025-05-01T00:00:00.000000</ascendingNodeTime>
              <slantRangeTime>5.850e-03</slantRangeTime>
            </imageInformation>
          </imageAnnotation>
          <swathTiming>
            <linesPerBurst>1502</linesPerBurst>
            <samplesPerBurst>22000</samplesPerBurst>
            <burstList count="1">
              <burst>
                <azimuthTime>2025-05-01T00:10:01.000000</azimuthTime>
                <azimuthAnxTime>601.0</azimuthAnxTime>
                <byteOffset>200</byteOffset>
                <burstId absolute="2002">202</burstId>
              </burst>
            </burstList>
          </swathTiming>
        </product>
      </content>
    </product>
    <product source_filename="s1a-iw3-slc-vv-frame.xml">
      <content>
        <product>
          <adsHeader>
            <missionId>S1A</missionId>
            <polarisation>VV</polarisation>
            <swath>IW3</swath>
            <absoluteOrbitNumber>50001</absoluteOrbitNumber>
            <missionDataTakeId>22222</missionDataTakeId>
          </adsHeader>
          <generalAnnotation>
            <productInformation>
              <pass>Ascending</pass>
              <rangeSamplingRate>6.434523812571428e+07</rangeSamplingRate>
            </productInformation>
          </generalAnnotation>
          <imageAnnotation>
            <imageInformation>
              <ascendingNodeTime>2025-05-01T00:00:00.000000</ascendingNodeTime>
              <slantRangeTime>6.350e-03</slantRangeTime>
            </imageInformation>
          </imageAnnotation>
          <swathTiming>
            <linesPerBurst>1504</linesPerBurst>
            <samplesPerBurst>23000</samplesPerBurst>
            <burstList count="1">
              <burst>
                <azimuthTime>2025-05-01T00:10:02.000000</azimuthTime>
                <azimuthAnxTime>602.0</azimuthAnxTime>
                <byteOffset>300</byteOffset>
                <burstId absolute="3003">303</burstId>
              </burst>
            </burstList>
          </swathTiming>
        </product>
      </content>
    </product>
  </metadata>
</burst>"#;

    // Omitting subswath selector must fail closed instead of silently picking IW1.
    let err = parse_asf_burst_xml_reader(
        Cursor::new(xml.as_bytes()),
        Path::new("multi.xml"),
        Path::new("multi.tiff"),
        &XmlBurstSelector::default(),
    )
    .expect_err("multi-swath XML without selector must fail closed");
    assert!(matches!(err, S1SafeError::AmbiguousXmlSelection { .. }));

    // Selecting IW2 extracts IW2 accurately and preserves outer source_filename across nested <product>.
    let iw2 = parse_asf_burst_xml_reader(
        Cursor::new(xml.as_bytes()),
        Path::new("multi.xml"),
        Path::new("iw2.tiff"),
        &XmlBurstSelector {
            subswath: Some(Subswath::IW2),
            polarization: Some(Polarization::VV),
            ..XmlBurstSelector::default()
        },
    )
    .expect("extract IW2");
    assert_eq!(iw2.subswath, Subswath::IW2);
    assert_eq!(iw2.relative_burst_id, 202);
    assert_eq!(iw2.samples_per_burst, 22_000);
    assert_eq!(
        iw2.source_frame_id.as_deref(),
        Some("s1a-iw2-slc-vv-frame.xml")
    );

    // Selecting IW3 extracts IW3 accurately and preserves outer source_filename across nested <product>.
    let iw3 = parse_asf_burst_xml_reader(
        Cursor::new(xml.as_bytes()),
        Path::new("multi.xml"),
        Path::new("iw3.tiff"),
        &XmlBurstSelector {
            subswath: Some(Subswath::IW3),
            polarization: Some(Polarization::VV),
            ..XmlBurstSelector::default()
        },
    )
    .expect("extract IW3");
    assert_eq!(iw3.subswath, Subswath::IW3);
    assert_eq!(iw3.relative_burst_id, 303);
    assert_eq!(iw3.samples_per_burst, 23_000);
    assert_eq!(
        iw3.source_frame_id.as_deref(),
        Some("s1a-iw3-slc-vv-frame.xml")
    );
}

#[test]
fn parses_pre_ipf_340_xml_without_burst_id() {
    // Pre-IPF-3.40 (2014-Nov 2021) annotation XMLs omit <burstId> under <burst>.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<product source_filename="s1a-iw1-slc-vv-20190601.xml">
  <adsHeader>
    <missionId>S1A</missionId>
    <polarisation>VV</polarisation>
    <swath>IW1</swath>
    <absoluteOrbitNumber>27488</absoluteOrbitNumber>
    <missionDataTakeId>184512</missionDataTakeId>
  </adsHeader>
  <generalAnnotation>
    <productInformation>
      <pass>Descending</pass>
      <rangeSamplingRate>6.434523812571428e+07</rangeSamplingRate>
    </productInformation>
  </generalAnnotation>
  <imageAnnotation>
    <imageInformation>
      <ascendingNodeTime>2019-06-01T00:00:00.000000</ascendingNodeTime>
      <slantRangeTime>5.330e-03</slantRangeTime>
    </imageInformation>
  </imageAnnotation>
  <swathTiming>
    <linesPerBurst>1500</linesPerBurst>
    <samplesPerBurst>21000</samplesPerBurst>
    <burstList count="2">
      <burst>
        <azimuthTime>2019-06-01T00:15:00.120000</azimuthTime>
        <azimuthAnxTime>900.12</azimuthAnxTime>
        <byteOffset>1024</byteOffset>
      </burst>
      <burst>
        <azimuthTime>2019-06-01T00:15:02.878000</azimuthTime>
        <azimuthAnxTime>902.878</azimuthAnxTime>
        <byteOffset>126001024</byteOffset>
      </burst>
    </burstList>
  </swathTiming>
</product>"#;

    // Select by burst_index + relative_burst_id fallback.
    let by_index = parse_asf_burst_xml_reader(
        Cursor::new(xml.as_bytes()),
        Path::new("pre340.xml"),
        Path::new("b1.tiff"),
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(77_001),
            burst_index: Some(1),
            ..XmlBurstSelector::default()
        },
    )
    .expect("parse pre-IPF-3.40 by burst_index");
    assert_eq!(by_index.relative_burst_id, 77_001);
    assert_eq!(by_index.source_byte_offset, Some(126_001_024));

    // Select via ASF burst ID (azimuth_time + relative_burst_id fallback when <burstId> is absent).
    let by_asf_id = parse_asf_burst_xml_reader(
        Cursor::new(xml.as_bytes()),
        Path::new("pre340.xml"),
        Path::new("b0.tiff"),
        &XmlBurstSelector::from_burst_id("S1A_077000_IW1_20190601T001500_VV_ABCD-BURST").unwrap(),
    )
    .expect("parse pre-IPF-3.40 by ASF burst ID azimuth_time fallback");
    assert_eq!(by_asf_id.relative_burst_id, 77_000);
    assert_eq!(by_asf_id.source_byte_offset, Some(1024));

    // Multi-burst pre-IPF-3.40 without burst_index or azimuth_time fails closed.
    let ambig = parse_asf_burst_xml_reader(
        Cursor::new(xml.as_bytes()),
        Path::new("pre340.xml"),
        Path::new("b.tiff"),
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            ..XmlBurstSelector::default()
        },
    )
    .expect_err("ambiguous pre-IPF-3.40 multi-burst must fail closed");
    assert!(matches!(ambig, S1SafeError::AmbiguousXmlSelection { .. }));
}

#[test]
fn supports_rows_per_strip_u32_max_uncompressed_chunk_streaming_and_int_sample_format() {
    let w = 4u32;
    let h = 4u32;
    let pixels: Vec<(i16, i16)> = (0..(w * h) as i32)
        .map(|k| ((k * 17 - 30) as i16, (k * -13 + 25) as i16))
        .collect();
    let expected_row = |r: u32| -> Vec<u8> {
        let mut v = Vec::with_capacity((w * 4) as usize);
        for c in 0..w {
            let (re, im) = pixels[(r * w + c) as usize];
            v.extend_from_slice(&re.to_le_bytes());
            v.extend_from_slice(&im.to_le_bytes());
        }
        v
    };

    // 1. RowsPerStrip = u32::MAX (TIFF 6.0 default) + bounded 1-row (16-byte) chunk streaming
    //    on a single-strip 64-byte uncompressed TIFF!
    let rps_max_bytes =
        write_synthetic_tiff(w, h, u32::MAX, false, false, 1, 1, &[32], 1, &[5], &pixels);
    let mut reader = TiffReader::from_reader(Cursor::new(rps_max_bytes), 16).expect(
        "single-strip uncompressed TIFF with RowsPerStrip=u32::MAX must stream under 16B cap",
    );
    assert_eq!(reader.metadata().rows_per_strip, u32::MAX);
    let mut row_buf = vec![0u8; 16];
    for r in 0..h {
        assert!(reader.read_next_row(&mut row_buf).expect("stream row"));
        assert_eq!(row_buf, expected_row(r));
        assert!(
            reader.buffer_bytes() <= 16,
            "uncompressed chunk buffer exceeded 16B cap: {}",
            reader.buffer_bytes()
        );
    }
    assert!(!reader.read_next_row(&mut row_buf).expect("eof"));

    // 2. PlanarConfiguration = 2 (separate planes) must fail closed.
    let planar2 = write_synthetic_tiff_with_planar(
        w,
        h,
        h,
        false,
        false,
        1,
        1,
        &[16, 16],
        2,
        &[5, 5],
        Some(2),
        &pixels,
    );
    assert!(matches!(
        TiffReader::from_reader(Cursor::new(planar2), 1024),
        Err(S1SafeError::TiffFormat { .. })
    ));

    // 3. SamplesPerPixel = 2, BitsPerSample = [16, 16], SampleFormat = [2, 2] (SAMPLEFORMAT_INT) accepted.
    let int_pair =
        write_synthetic_tiff(w, h, 2, false, false, 1, 1, &[16, 16], 2, &[2, 2], &pixels);
    let mut int_reader =
        TiffReader::from_reader(Cursor::new(int_pair), 1024).expect("accept SampleFormat=[2,2]");
    for r in 0..h {
        assert!(int_reader
            .read_next_row(&mut row_buf)
            .expect("read int row"));
        assert_eq!(row_buf, expected_row(r));
    }
    assert!(!int_reader.read_next_row(&mut row_buf).expect("eof"));
}

#[test]
fn aligns_sbas_fallback_subrun_for_ten_complete_and_one_shifted_date() {
    let track = SbasTrackKey {
        relative_orbit: 121,
        pass_direction: PassDirection::Ascending,
        subswath: Subswath::IW2,
        polarization: Polarization::VV,
    };
    let mut obs = Vec::new();
    for day in 1..=10u32 {
        let date = format!("2025-01-{day:02}");
        for id in [10u32, 11, 12] {
            obs.push(SbasBurstObservation {
                acquisition_date: date.clone(),
                track,
                relative_burst_id: id,
                azimuth_time: UtcTimestamp::parse("2025-01-01T00:00:00.000000").unwrap(),
                center_lon: Some(87.5),
                center_lat: Some(28.5 + f64::from(id) * 0.1),
                burst_id: None,
            });
        }
    }
    // 11th date is shifted/partial: only [9, 10].
    for id in [9u32, 10] {
        obs.push(SbasBurstObservation {
            acquisition_date: "2025-01-11".to_string(),
            track,
            relative_burst_id: id,
            azimuth_time: UtcTimestamp::parse("2025-01-11T00:00:00.000000").unwrap(),
            center_lon: Some(87.5),
            center_lat: Some(28.5 + f64::from(id) * 0.1),
            burst_id: None,
        });
    }

    let report = align_sbas_stacks(&obs, &SbasAlignmentOptions::default()).expect("sbas subrun");
    let tr = &report.tracks[0];
    assert_eq!(tr.recommended_contiguous_burst_ids, vec![10, 11, 12]);
    assert_eq!(tr.complete_dates.len(), 10);
    assert_eq!(tr.incomplete_dates.len(), 1);
    assert_eq!(tr.incomplete_dates[0].acquisition_date, "2025-01-11");
    assert_eq!(
        tr.incomplete_dates[0].missing_relative_burst_ids,
        vec![11, 12]
    );
}

#[test]
fn rejects_duplicate_burst_conflicts_and_grid_group_or_order_violations() {
    // 1. Matching absolute_burst_id diverging by >= overlap_threshold_secs fails closed.
    let b1 = make_burst(
        10,
        "2025-01-01T10:00:00.000000",
        100.0,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.0,
        PathBuf::from("a.tiff"),
    );
    let mut b1_conflict = make_burst(
        10,
        "2025-01-01T10:00:02.758000",
        102.758,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.1,
        PathBuf::from("b.tiff"),
    );
    b1_conflict.absolute_burst_id = b1.absolute_burst_id;
    assert!(matches!(
        plan_burst_topology(vec![b1.clone(), b1_conflict], &PlannerOptions::default()),
        Err(S1SafeError::DuplicateBurstConflict { .. })
    ));

    // 2. Remaining duplicate relative_burst_id after dedup (distinct abs IDs, diverging azimuth_time) fails closed.
    let mut b1_dup_rel = make_burst(
        10,
        "2025-01-01T10:00:02.758000",
        102.758,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.1,
        PathBuf::from("c.tiff"),
    );
    b1_dup_rel.absolute_burst_id = Some(99_999_999);
    b1_dup_rel.full_burst_id = None;
    b1_dup_rel.source_byte_offset = Some(999_999);
    assert!(matches!(
        plan_burst_topology(vec![b1.clone(), b1_dup_rel], &PlannerOptions::default()),
        Err(S1SafeError::DuplicateBurstConflict { .. })
    ));

    // 3. compute_stitched_grid validates group consistency and strictly increasing azimuth_time.
    let spec = MeasurementTiffSpec::new(6, 8);
    let mut b2_subswath = make_burst(
        11,
        "2025-01-01T10:00:02.758000",
        102.758,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        28.2,
        PathBuf::from("d.tiff"),
    );
    b2_subswath.subswath = Subswath::IW2;
    assert!(matches!(
        compute_stitched_grid(&[b1.clone(), b2_subswath], &spec),
        Err(S1SafeError::IncompatibleBurstGroup { field, .. }) if field == "subswath"
    ));

    let mut b2_pass = make_burst(
        11,
        "2025-01-01T10:00:02.758000",
        102.758,
        "2025-01-01T09:58:20.000000",
        PassDirection::Descending,
        28.2,
        PathBuf::from("e.tiff"),
    );
    b2_pass.subswath = Subswath::IW1;
    assert!(matches!(
        compute_stitched_grid(&[b1.clone(), b2_pass], &spec),
        Err(S1SafeError::IncompatibleBurstGroup { field, .. }) if field == "pass_direction"
    ));

    let b_earlier = make_burst(
        9,
        "2025-01-01T09:59:57.242000",
        97.242,
        "2025-01-01T09:58:20.000000",
        PassDirection::Ascending,
        27.8,
        PathBuf::from("f.tiff"),
    );
    assert!(matches!(
        compute_stitched_grid(&[b1, b_earlier], &spec),
        Err(S1SafeError::NonMonotonicAzimuthTime { .. })
    ));
}

#[test]
fn extracts_xml_geolocation_grid_center_for_esd_aoi_ranking() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<product source_filename="s1a-iw1-slc-vv-geo.xml">
  <adsHeader>
    <missionId>S1A</missionId>
    <polarisation>VV</polarisation>
    <swath>IW1</swath>
    <absoluteOrbitNumber>55000</absoluteOrbitNumber>
    <missionDataTakeId>33333</missionDataTakeId>
  </adsHeader>
  <generalAnnotation>
    <productInformation>
      <pass>Ascending</pass>
      <rangeSamplingRate>6.434523812571428e+07</rangeSamplingRate>
    </productInformation>
  </generalAnnotation>
  <imageAnnotation>
    <imageInformation>
      <ascendingNodeTime>2025-06-01T00:00:00.000000</ascendingNodeTime>
      <slantRangeTime>5.330e-03</slantRangeTime>
    </imageInformation>
  </imageAnnotation>
  <geolocationGrid>
    <geolocationGridPointList count="8">
      <geolocationGridPoint><line>0</line><pixel>0</pixel><latitude>28.0</latitude><longitude>87.0</longitude></geolocationGridPoint>
      <geolocationGridPoint><line>0</line><pixel>1000</pixel><latitude>28.0</latitude><longitude>88.0</longitude></geolocationGridPoint>
      <geolocationGridPoint><line>1500</line><pixel>0</pixel><latitude>28.2</latitude><longitude>87.0</longitude></geolocationGridPoint>
      <geolocationGridPoint><line>1500</line><pixel>1000</pixel><latitude>28.2</latitude><longitude>88.0</longitude></geolocationGridPoint>
      <geolocationGridPoint><line>3000</line><pixel>0</pixel><latitude>28.4</latitude><longitude>87.0</longitude></geolocationGridPoint>
      <geolocationGridPoint><line>3000</line><pixel>1000</pixel><latitude>28.4</latitude><longitude>88.0</longitude></geolocationGridPoint>
      <geolocationGridPoint><line>4500</line><pixel>0</pixel><latitude>28.6</latitude><longitude>87.0</longitude></geolocationGridPoint>
      <geolocationGridPoint><line>4500</line><pixel>1000</pixel><latitude>28.6</latitude><longitude>88.0</longitude></geolocationGridPoint>
    </geolocationGridPointList>
  </geolocationGrid>
  <swathTiming>
    <linesPerBurst>1500</linesPerBurst>
    <samplesPerBurst>21000</samplesPerBurst>
    <burstList count="3">
      <burst>
        <azimuthTime>2025-06-01T00:10:00.000000</azimuthTime>
        <azimuthAnxTime>600.0</azimuthAnxTime>
        <byteOffset>100</byteOffset>
        <burstId absolute="5001">501</burstId>
      </burst>
      <burst>
        <azimuthTime>2025-06-01T00:10:02.758000</azimuthTime>
        <azimuthAnxTime>602.758</azimuthAnxTime>
        <byteOffset>200</byteOffset>
        <burstId absolute="5002">502</burstId>
      </burst>
      <burst>
        <azimuthTime>2025-06-01T00:10:05.516000</azimuthTime>
        <azimuthAnxTime>605.516</azimuthAnxTime>
        <byteOffset>300</byteOffset>
        <burstId absolute="5003">503</burstId>
      </burst>
    </burstList>
  </swathTiming>
</product>"#;

    let parse_id = |id: u32| {
        parse_asf_burst_xml_reader(
            Cursor::new(xml.as_bytes()),
            Path::new("geo.xml"),
            Path::new(&format!("{id}.tiff")),
            &XmlBurstSelector {
                subswath: Some(Subswath::IW1),
                polarization: Some(Polarization::VV),
                relative_burst_id: Some(id),
                ..XmlBurstSelector::default()
            },
        )
        .expect("parse geo burst")
    };

    let b501 = parse_id(501);
    let b502 = parse_id(502);
    let b503 = parse_id(503);

    assert!((b501.center_lon.unwrap() - 87.5).abs() < 1e-9);
    assert!((b501.center_lat.unwrap() - 28.1).abs() < 1e-9);
    assert!((b502.center_lon.unwrap() - 87.5).abs() < 1e-9);
    assert!((b502.center_lat.unwrap() - 28.3).abs() < 1e-9);
    assert!((b503.center_lon.unwrap() - 87.5).abs() < 1e-9);
    assert!((b503.center_lat.unwrap() - 28.5).abs() < 1e-9);

    // AOI is closer to b503 (lat 28.5) than b501 (lat 28.1), so b503 must rank first!
    let suggestions = suggest_esd_neighbor_bursts(
        &[b502],
        &[b501, b503],
        Some(GeoPoint {
            lon: 87.5,
            lat: 28.48,
        }),
        3.0,
    );
    assert_eq!(suggestions.len(), 2);
    assert_eq!(suggestions[0].candidate.relative_burst_id, 503);
    assert!(
        suggestions[0].distance_to_aoi_km.unwrap() < suggestions[1].distance_to_aoi_km.unwrap()
    );
}
