use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use insar_core::{
    DownloadItemResult, DownloadLayout, DownloadOutcome, FrozenSearchBatch, SearchWorkbenchState,
    SnapshotItem, StoreArchiveTaskRequest, StoreCreateTaskRequest, StoreSearchBatchRequest,
    StoreTaskCommand, StoreTaskPageRequest, StoreUpdateTaskRequest, TaskCardSummaryStitchMode,
    TaskCardSummaryStitchStatus, TaskLifecycleStatus, TaskStateCommandKind,
};
use insar_download::s1_burst_safe::maybe_synthesize_completed_burst_task;
use insar_s1_safe::{
    verify_safe_directory, MeasurementTiffSpec, MeasurementTiffWriter, Platform, Polarization,
    Subswath, UtcTimestamp,
};
use insar_store::{StoreTaskHistoryPageRequest, TaskStore};
use serde_json::{json, Map, Value};

static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "insar_download_s1_safe_{label}_{}_{seq}",
        std::process::id()
    ));
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn write_cint16_tiff(path: &Path, width: u32, height: u32, seed: i16) {
    let spec = MeasurementTiffSpec::new(width, height);
    let file = File::create(path).expect("create burst tiff");
    let mut writer = MeasurementTiffWriter::new(file, &spec).expect("init tiff writer");
    for r in 0..height {
        let mut row = Vec::with_capacity((width as usize) * 4);
        for c in 0..width {
            let re = seed.wrapping_add((r as i16) * 5 + (c as i16) * 3 + 7);
            let im = seed.wrapping_sub((r as i16) * 3 - (c as i16) * 2 - 5);
            row.extend_from_slice(&re.to_le_bytes());
            row.extend_from_slice(&im.to_le_bytes());
        }
        writer.write_row(&row).expect("write tiff row");
    }
    let _ = writer.finish().expect("finish tiff");
}

fn build_asf_burst_xml(
    platform: Platform,
    sw: Subswath,
    pol: Polarization,
    burst_specs: &[(u32, &str, f64)],
    lines_per_burst: u32,
    samples_per_burst: u32,
) -> String {
    let az_interval = 0.002_055_556f64;
    let slant_range_time = 0.005_331_467f64;
    let range_sampling_rate = 6.434_523_812_571_429e+07f64;
    let first_az = UtcTimestamp::parse(burst_specs[0].1).unwrap();
    let last_az = UtcTimestamp::parse(burst_specs.last().unwrap().1).unwrap();
    let stop_ts = last_az
        .add_seconds(f64::from(lines_per_burst - 1) * az_interval)
        .unwrap();
    let start_iso = first_az.format_iso_micros();
    let stop_iso = stop_ts.format_iso_micros();

    let mut orbit_xml = String::new();
    for off in [-55.0, 0.0, 55.0] {
        let t = first_az.add_seconds(off).unwrap().format_iso_micros();
        orbit_xml.push_str(&format!(
            "<orbit><time>{t}</time><frame>Earth Fixed</frame><position><x>1000.0</x><y>2000.0</y><z>3000.0</z></position><velocity><x>1.0</x><y>2.0</y><z>3.0</z></velocity></orbit>"
        ));
    }
    let mut att_xml = String::new();
    for off in [-40.0, 0.0, 40.0] {
        let t = first_az.add_seconds(off).unwrap().format_iso_micros();
        att_xml.push_str(&format!(
            "<attitude><time>{t}</time><frame>Earth Fixed</frame><q0>0.5</q0><q1>0.5</q1><q2>0.5</q2><q3>0.5</q3></attitude>"
        ));
    }
    let mut fm_xml = String::new();
    let mut dc_xml = String::new();
    let mut ap_xml = String::new();
    for off in [-4.0, 0.0, 4.0] {
        let t = first_az.add_seconds(off).unwrap().format_iso_micros();
        fm_xml.push_str(&format!(
            "<azimuthFmRate><azimuthTime>{t}</azimuthTime><t0>{slant_range_time:.10e}</t0><azimuthFmRatePolynomial count=\"3\">-2000.0 10.0 -0.1</azimuthFmRatePolynomial></azimuthFmRate>"
        ));
        dc_xml.push_str(&format!(
            "<dcEstimate><azimuthTime>{t}</azimuthTime><t0>{slant_range_time:.10e}</t0><geometryDcPolynomial count=\"3\">0.0 0.0 0.0</geometryDcPolynomial></dcEstimate>"
        ));
        ap_xml.push_str(&format!(
            "<antennaPattern><swath>{sw}</swath><azimuthTime>{t}</azimuthTime><slantRangeTime count=\"2\">{slant_range_time:.10e} 0.006</slantRangeTime><elevationAngle count=\"2\">30.0 35.0</elevationAngle><elevationPattern count=\"2\">1.0 1.0</elevationPattern></antennaPattern>"
        ));
    }

    let mut bursts_xml = String::new();
    for (bi, &(rel_id, az_s, anx)) in burst_specs.iter().enumerate() {
        let mut fvs = Vec::with_capacity(lines_per_burst as usize);
        let mut lvs = Vec::with_capacity(lines_per_burst as usize);
        for r in 0..lines_per_burst {
            if r == 0 || r + 1 == lines_per_burst {
                fvs.push("-1".to_string());
                lvs.push("-1".to_string());
            } else {
                fvs.push("1".to_string());
                lvs.push((samples_per_burst - 2).to_string());
            }
        }
        let byte_off = (bi as u64) * u64::from(lines_per_burst) * u64::from(samples_per_burst) * 4;
        bursts_xml.push_str(&format!(
            "<burst>\
             <azimuthTime>{az_s}</azimuthTime>\
             <azimuthAnxTime>{anx:.12e}</azimuthAnxTime>\
             <sensingTime>{az_s}</sensingTime>\
             <byteOffset>{byte_off}</byteOffset>\
             <firstValidSample count=\"{lines_per_burst}\">{}</firstValidSample>\
             <lastValidSample count=\"{lines_per_burst}\">{}</lastValidSample>\
             <burstId absolute=\"{}\">{rel_id}</burstId>\
             </burst>",
            fvs.join(" "),
            lvs.join(" "),
            100_000_000u64 + u64::from(rel_id),
        ));
    }

    let num_bursts = burst_specs.len();
    let total_lines = (num_bursts as u32) * lines_per_burst;
    let mut geo_xml = String::new();
    for edge in 0..=num_bursts {
        let line = (edge as u32) * lines_per_burst;
        let lat = 35.0 + (edge as f64) * 0.15;
        for &px in &[0u32, samples_per_burst - 1] {
            let lon = 120.0 + if px == 0 { 0.0 } else { 0.7 };
            geo_xml.push_str(&format!(
                "<geolocationGridPoint>\
                 <azimuthTime>{start_iso}</azimuthTime>\
                 <slantRangeTime>{slant_range_time:.10e}</slantRangeTime>\
                 <line>{line}</line><pixel>{px}</pixel>\
                 <latitude>{lat:.6}</latitude><longitude>{lon:.6}</longitude>\
                 <height>12.5</height><incidenceAngle>34.0</incidenceAngle><elevationAngle>30.0</elevationAngle>\
                 </geolocationGridPoint>"
            ));
        }
    }
    let mut cal_vecs = String::new();
    let mut nv = String::new();
    for edge in 0..=num_bursts {
        let line = (edge as u32) * lines_per_burst;
        let px_last = samples_per_burst - 1;
        cal_vecs.push_str(&format!(
            "<calibrationVector><azimuthTime>{start_iso}</azimuthTime><line>{line}</line>\
             <pixel count=\"2\">0 {px_last}</pixel>\
             <sigmaNought count=\"2\">1.0 1.1</sigmaNought><betaNought count=\"2\">1.0 1.1</betaNought>\
             <gamma count=\"2\">1.0 1.1</gamma><dn count=\"2\">1.0 1.1</dn></calibrationVector>"
        ));
        nv.push_str(&format!(
            "<noiseVector><azimuthTime>{start_iso}</azimuthTime><line>{line}</line>\
             <pixel count=\"2\">0 {px_last}</pixel><noiseLut count=\"2\">1.5e+02 1.6e+02</noiseLut></noiseVector>"
        ));
    }

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <burst><metadata>\
         <product>\
           <adsHeader>\
             <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
             <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
             <absoluteOrbitNumber>50000</absoluteOrbitNumber><missionDataTakeId>123456</missionDataTakeId><imageNumber>001</imageNumber>\
           </adsHeader>\
           <generalAnnotation>\
             <productInformation>\
               <pass>Ascending</pass><timelinessCategory>Fast-24h</timelinessCategory>\
               <platformHeading>-12.500000</platformHeading><projection>Slant Range</projection>\
               <rangeSamplingRate>{range_sampling_rate:.10e}</rangeSamplingRate>\
               <radarFrequency>5.405000454334350e+09</radarFrequency>\
               <azimuthSteeringRate>1.590368784000000e+00</azimuthSteeringRate>\
             </productInformation>\
             <orbitList count=\"3\">{orbit_xml}</orbitList>\
             <attitudeList count=\"3\">{att_xml}</attitudeList>\
             <azimuthFmRateList count=\"3\">{fm_xml}</azimuthFmRateList>\
           </generalAnnotation>\
           <imageAnnotation><imageInformation>\
             <productFirstLineUtcTime>{start_iso}</productFirstLineUtcTime>\
             <productLastLineUtcTime>{stop_iso}</productLastLineUtcTime>\
             <ascendingNodeTime>2025-05-01T00:00:00.000000</ascendingNodeTime>\
             <anchorTime>{start_iso}</anchorTime>\
             <productComposition>Slice</productComposition><sliceNumber>1</sliceNumber>\
             <sliceList count=\"0\"/><sliceProductFlag>true</sliceProductFlag>\
             <slantRangeTime>{slant_range_time:.10e}</slantRangeTime>\
             <pixelValue>Complex</pixelValue><outputPixels>16 bit Signed Integer</outputPixels>\
             <rangePixelSpacing>2.329562e+00</rangePixelSpacing><azimuthPixelSpacing>1.395125e+01</azimuthPixelSpacing>\
             <azimuthTimeInterval>{az_interval:.12e}</azimuthTimeInterval>\
             <azimuthFrequency>4.864863102995529e+02</azimuthFrequency>\
             <numberOfSamples>{samples_per_burst}</numberOfSamples><numberOfLines>{total_lines}</numberOfLines>\
             <imageStatistics><outputDataMean><re>0.0</re><im>0.0</im></outputDataMean><outputDataStdDev><re>0.0</re><im>0.0</im></outputDataStdDev></imageStatistics>\
           </imageInformation></imageAnnotation>\
           <dopplerCentroid><dcEstimateList count=\"3\">{dc_xml}</dcEstimateList></dopplerCentroid>\
           <antennaPattern><antennaPatternList count=\"3\">{ap_xml}</antennaPatternList></antennaPattern>\
           <swathTiming><linesPerBurst>{lines_per_burst}</linesPerBurst><samplesPerBurst>{samples_per_burst}</samplesPerBurst><burstList count=\"{num_bursts}\">{bursts_xml}</burstList></swathTiming>\
           <geolocationGrid><geolocationGridPointList count=\"{}\">{geo_xml}</geolocationGridPointList></geolocationGrid>\
         </product>\
         <calibration>\
           <adsHeader><missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation><mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime><absoluteOrbitNumber>50000</absoluteOrbitNumber><missionDataTakeId>123456</missionDataTakeId><imageNumber>001</imageNumber></adsHeader>\
           <calibrationInformation><absoluteCalibrationConstant>1.0</absoluteCalibrationConstant></calibrationInformation>\
           <calibrationVectorList count=\"{}\">{cal_vecs}</calibrationVectorList>\
         </calibration>\
         <noise>\
           <adsHeader><missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation><mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime><absoluteOrbitNumber>50000</absoluteOrbitNumber><missionDataTakeId>123456</missionDataTakeId><imageNumber>001</imageNumber></adsHeader>\
           <noiseVectorList count=\"{}\">{nv}</noiseVectorList>\
         </noise>\
         </metadata></burst>",
        (num_bursts + 1) * 2,
        num_bursts + 1,
        num_bursts + 1,
    )
}

fn setup_completed_burst_task(
    store: &mut TaskStore,
    task_id: &str,
    output_root: &Path,
    burst_files: &[(String, PathBuf, PathBuf)],
) {
    let mut candidates = Vec::new();
    let mut item_ids = Vec::new();
    for (burst_id, tiff_path, xml_path) in burst_files {
        for (suffix, path) in [("primary", tiff_path), ("metadata", xml_path)] {
            let item_id = format!("{burst_id}::{suffix}");
            item_ids.push(item_id.clone());
            let mut metadata = Map::new();
            metadata.insert("dataset".to_owned(), json!("SLC-BURST"));
            metadata.insert("source_item_id".to_owned(), json!(burst_id));
            metadata.insert("s1_reconstruct_safe".to_owned(), json!(true));
            metadata.insert(
                "destination_path".to_owned(),
                json!(path.to_string_lossy().into_owned()),
            );
            candidates.push(SnapshotItem {
                item_id,
                provider_id: "asf.catalog".to_owned(),
                display_name: path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("asset")
                    .to_owned(),
                acquisition_datetime: Some("2025-05-01T10:09:31Z".to_owned()),
                footprint_geojson: None,
                metadata,
                payload: Map::new(),
                asset_access: None,
                execution_policy: None,
            });
        }
    }

    let mut query = Map::new();
    query.insert("dataset".to_owned(), json!("SLC-BURST"));
    query.insert("s1_reconstruct_safe".to_owned(), json!(true));

    let batch = FrozenSearchBatch {
        schema_version: 1,
        batch_id: format!("batch-{task_id}"),
        provider_id: "asf.catalog".to_owned(),
        created_at: "2026-12-20T00:00:00Z".to_owned(),
        aoi_name: "Test AOI".to_owned(),
        aoi_geojson: None,
        query,
        search_stats: None,
        candidates: candidates.clone(),
    };
    let workbench = SearchWorkbenchState {
        batch_id: batch.batch_id.clone(),
        checked_item_ids: item_ids.clone(),
        page_index: 0,
        page_size: 20,
        revision: 0,
    };
    store
        .save_search_batch(&StoreSearchBatchRequest {
            activate_workbench: true,
            batch: batch.clone(),
            workbench,
        })
        .expect("save search batch");

    let create_req = StoreCreateTaskRequest {
        task_id: task_id.to_owned(),
        batch_id: batch.batch_id.clone(),
        selected_item_ids: item_ids.clone(),
        checked_item_ids: item_ids.clone(),
        page_index: 0,
        page_size: 20,
        output_root: output_root.to_path_buf(),
        layout: DownloadLayout::Direct,
        concurrency: 2,
        created_at: "2026-12-20T00:00:01Z".to_owned(),
    };
    store.create_task(&create_req).expect("create burst task");

    for (idx, (burst_id, tiff_path, xml_path)) in burst_files.iter().enumerate() {
        for (sub_idx, (suffix, path)) in [("primary", tiff_path), ("metadata", xml_path)]
            .into_iter()
            .enumerate()
        {
            let item_id = format!("{burst_id}::{suffix}");
            let size = fs::metadata(path).map(|m| m.len()).unwrap_or(1);
            let seq = (idx * 2 + sub_idx) as u64;
            store
                .save_download_result(
                    &DownloadItemResult {
                        task_id: task_id.to_owned(),
                        item_id: item_id.clone(),
                        outcome: DownloadOutcome::Completed,
                        destination: path.clone(),
                        bytes_written: size,
                        finished_at: "2026-12-20T00:00:05Z".to_owned(),
                        attempt_count: 1,
                        failure: None,
                    },
                    seq,
                )
                .expect("save download result");
            let runtime = store.load_task(task_id).unwrap().unwrap().runtime;
            store
                .update_scheduler_runtime(&StoreUpdateTaskRequest {
                    task_id: task_id.to_owned(),
                    expected_revision: runtime.revision,
                    command: StoreTaskCommand {
                        kind: TaskStateCommandKind::MarkCompleted,
                        item_ids: vec![item_id.clone()],
                    },
                    event_id: format!("complete-{item_id}"),
                    occurred_at: "2026-12-20T00:00:05Z".to_owned(),
                })
                .expect("mark item completed");
        }
    }

    let task = store.load_task(task_id).unwrap().unwrap();
    assert_eq!(task.runtime.status, TaskLifecycleStatus::Completed);
}

#[test]
fn completed_burst_task_synthesizes_verified_safe_and_persists_card_summary() {
    let dir = make_temp_dir("success");
    let db_path = dir.join("store.sqlite");
    let output_root = dir.join("out");
    fs::create_dir_all(&output_root).unwrap();

    let b1_id = "S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
    let b2_id = "S1A_135523_IW1_20250501T100931_VV_E764-BURST".to_owned();
    let specs = [
        (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
        (135523u32, "2025-05-01T10:09:30.758273", 102.758273f64),
    ];
    let xml = build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        &specs,
        8,
        16,
    );

    let b1_tiff = output_root.join(format!("{b1_id}.tiff"));
    let b1_xml = output_root.join(format!("{b1_id}.xml"));
    let b2_tiff = output_root.join(format!("{b2_id}.tiff"));
    let b2_xml = output_root.join(format!("{b2_id}.xml"));
    write_cint16_tiff(&b1_tiff, 16, 8, 10);
    write_cint16_tiff(&b2_tiff, 16, 8, 20);
    fs::write(&b1_xml, &xml).unwrap();
    fs::write(&b2_xml, &xml).unwrap();

    let mut store = TaskStore::open(&db_path).expect("open store");
    setup_completed_burst_task(
        &mut store,
        "task-s1-safe-ok",
        &output_root,
        &[
            (b1_id.clone(), b1_tiff.clone(), b1_xml.clone()),
            (b2_id.clone(), b2_tiff.clone(), b2_xml.clone()),
        ],
    );

    let outcome = maybe_synthesize_completed_burst_task(&mut store, "task-s1-safe-ok")
        .expect("synthesis call should succeed")
        .expect("synthesis should run");
    assert_eq!(outcome.deliverables.len(), 1);
    assert!(outcome.fallback_groups.is_empty());

    let safe_dir = PathBuf::from(&outcome.deliverables[0].path);
    assert!(
        safe_dir.is_dir(),
        "reconstructed .SAFE directory must exist"
    );
    verify_safe_directory(&safe_dir).expect("independent SAFE verifier must pass");

    // Raw bursts remain intact!
    assert!(b1_tiff.exists() && b1_xml.exists() && b2_tiff.exists() && b2_xml.exists());

    // Cold reopen: card_summary persists S1BurstSafe + Stitched, and task page projects s1_safe_deliverables.
    drop(store);
    let reopened = TaskStore::open(&db_path).expect("reopen store");
    let restore = reopened.core_restore(true).expect("core restore");
    let summary = restore
        .tasks
        .iter()
        .find(|t| t.task_id == "task-s1-safe-ok")
        .and_then(|t| t.card_summary.as_ref())
        .expect("materialized card_summary must exist");
    let stitch = summary
        .stitch_outcome
        .as_ref()
        .expect("stitch_outcome must exist");
    assert_eq!(stitch.mode, TaskCardSummaryStitchMode::S1BurstSafe);
    assert_eq!(stitch.status, TaskCardSummaryStitchStatus::Stitched);
    assert!(stitch.has_canonical_output);

    let task_rev = restore
        .tasks
        .iter()
        .find(|t| t.task_id == "task-s1-safe-ok")
        .map(|t| t.revision)
        .expect("task summary must exist");
    let page = reopened
        .load_task_page(&StoreTaskPageRequest {
            task_id: "task-s1-safe-ok".to_owned(),
            expected_revision: task_rev,
            page_index: 0,
            page_size: 10,
        })
        .expect("load task page");
    let projected = page.items[0]
        .item
        .metadata
        .get("s1_safe_deliverables")
        .and_then(Value::as_array)
        .expect("s1_safe_deliverables projected onto task page");
    assert_eq!(projected.len(), 1);
    assert_eq!(
        projected[0].get("path").and_then(Value::as_str),
        Some(outcome.deliverables[0].path.as_str())
    );
}

#[test]
fn burst_gap_falls_back_cleanly_and_preserves_raw_burst_pairs() {
    let dir = make_temp_dir("gap_fallback");
    let db_path = dir.join("store.sqlite");
    let output_root = dir.join("out");
    fs::create_dir_all(&output_root).unwrap();

    let b1_id = "S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
    let b3_id = "S1A_135525_IW1_20250501T100937_VV_E764-BURST".to_owned();
    let specs = [
        (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
        (135525u32, "2025-05-01T10:09:37.000000", 109.0f64),
    ];
    let xml = build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        &specs,
        8,
        16,
    );

    let b1_tiff = output_root.join(format!("{b1_id}.tiff"));
    let b1_xml = output_root.join(format!("{b1_id}.xml"));
    let b3_tiff = output_root.join(format!("{b3_id}.tiff"));
    let b3_xml = output_root.join(format!("{b3_id}.xml"));
    write_cint16_tiff(&b1_tiff, 16, 8, 10);
    write_cint16_tiff(&b3_tiff, 16, 8, 30);
    fs::write(&b1_xml, &xml).unwrap();
    fs::write(&b3_xml, &xml).unwrap();

    let mut store = TaskStore::open(&db_path).expect("open store");
    setup_completed_burst_task(
        &mut store,
        "task-s1-safe-gap",
        &output_root,
        &[
            (b1_id.clone(), b1_tiff.clone(), b1_xml.clone()),
            (b3_id.clone(), b3_tiff.clone(), b3_xml.clone()),
        ],
    );

    let outcome = maybe_synthesize_completed_burst_task(&mut store, "task-s1-safe-gap")
        .expect("fallback synthesis call should succeed")
        .expect("synthesis should run");
    assert!(outcome.deliverables.is_empty());
    assert_eq!(outcome.fallback_groups.len(), 1);
    assert_eq!(outcome.fallback_groups[0].1, "S1_BURST_SAFE_GAP");

    // No .SAFE directory created; raw bursts preserved intact!
    let safe_dirs: Vec<_> = fs::read_dir(&output_root)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("SAFE"))
        .collect();
    assert!(safe_dirs.is_empty(), "no partial .SAFE dir should remain");
    assert!(b1_tiff.exists() && b1_xml.exists() && b3_tiff.exists() && b3_xml.exists());

    // card_summary reflects FallbackSeparate cleanly.
    let restore = store.core_restore(true).expect("core restore");
    let stitch = restore
        .tasks
        .iter()
        .find(|t| t.task_id == "task-s1-safe-gap")
        .and_then(|t| t.card_summary.as_ref())
        .and_then(|cs| cs.stitch_outcome.as_ref())
        .expect("stitch_outcome must exist");
    assert_eq!(stitch.mode, TaskCardSummaryStitchMode::S1BurstSafe);
    assert_eq!(stitch.status, TaskCardSummaryStitchStatus::FallbackSeparate);
}

#[test]
fn off_lock_synthesis_does_not_hold_store_lock_and_honors_stopping_flag() {
    use insar_download::s1_burst_safe::{
        prepare_s1_burst_safe_synthesis, run_prepared_synthesis_off_lock,
    };
    use std::collections::HashSet;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};

    let root = make_temp_dir("off_lock_and_stopping");
    let db_path = root.join("store.sqlite");
    let output_root = root.join("output");
    fs::create_dir_all(&output_root).unwrap();

    let b1_id = "S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
    let b2_id = "S1A_135523_IW1_20250501T100931_VV_E764-BURST".to_owned();
    let specs = [
        (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
        (135523u32, "2025-05-01T10:09:31.000000", 103.0f64),
    ];
    let xml = build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        &specs,
        8,
        16,
    );
    let b1_tiff = output_root.join(format!("{b1_id}.tiff"));
    let b1_xml = output_root.join(format!("{b1_id}.xml"));
    let b2_tiff = output_root.join(format!("{b2_id}.tiff"));
    let b2_xml = output_root.join(format!("{b2_id}.xml"));
    write_cint16_tiff(&b1_tiff, 16, 8, 10);
    write_cint16_tiff(&b2_tiff, 16, 8, 20);
    fs::write(&b1_xml, &xml).unwrap();
    fs::write(&b2_xml, &xml).unwrap();

    let mut store = TaskStore::open(&db_path).expect("open store");
    setup_completed_burst_task(
        &mut store,
        "task-s1-safe-off-lock",
        &output_root,
        &[
            (b1_id.clone(), b1_tiff.clone(), b1_xml.clone()),
            (b2_id.clone(), b2_tiff.clone(), b2_xml.clone()),
        ],
    );
    let prepared = prepare_s1_burst_safe_synthesis(&store, "task-s1-safe-off-lock")
        .expect("prepare should succeed")
        .expect("task should be eligible for synthesis");

    let shared_store = Arc::new(Mutex::new(store));
    let in_flight = Arc::new(Mutex::new(HashSet::new()));

    // (a) When `stopping == true`, synthesis is skipped cleanly with zero disk writes or events.
    let stopping_true = AtomicBool::new(true);
    in_flight
        .lock()
        .unwrap()
        .insert("task-s1-safe-off-lock".to_owned());
    let skipped = run_prepared_synthesis_off_lock(
        &shared_store,
        prepared.clone(),
        &stopping_true,
        &in_flight,
    )
    .expect("stopping synthesis should return Ok");
    assert!(skipped.is_none(), "stopping=true must skip synthesis");
    assert!(
        !in_flight.lock().unwrap().contains("task-s1-safe-off-lock"),
        "in-flight guard must release on early abort"
    );
    assert!(
        !shared_store
            .lock()
            .unwrap()
            .has_s1_burst_safe_synthesis_event("task-s1-safe-off-lock")
            .unwrap(),
        "stopping=true must not record synthesis event"
    );

    // (b) When `stopping == false`, synthesis runs off-lock so concurrent Store reads succeed without blocking.
    let stopping_false = Arc::new(AtomicBool::new(false));
    in_flight
        .lock()
        .unwrap()
        .insert("task-s1-safe-off-lock".to_owned());
    let store_for_worker = Arc::clone(&shared_store);
    let stopping_for_worker = Arc::clone(&stopping_false);
    let in_flight_for_worker = Arc::clone(&in_flight);
    let worker = std::thread::spawn(move || {
        run_prepared_synthesis_off_lock(
            &store_for_worker,
            prepared,
            &stopping_for_worker,
            &in_flight_for_worker,
        )
    });

    // Perform concurrent Store reads while the worker executes.
    for _ in 0..5 {
        let guard = shared_store.lock().expect("concurrent store read");
        let _ = guard.load_task("task-s1-safe-off-lock").unwrap();
    }

    let outcome = worker
        .join()
        .expect("worker thread")
        .expect("off-lock synthesis result")
        .expect("off-lock synthesis outcome");
    assert_eq!(outcome.deliverables.len(), 1);
    verify_safe_directory(Path::new(&outcome.deliverables[0].path))
        .expect("off-lock assembled .SAFE must pass verification");
}

#[test]
fn scheduler_startup_recovery_synthesizes_stranded_completed_task() {
    use insar_download::{DownloadScheduler, DownloadWork, DownloadWorker, WorkerControl};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    struct NoopWorker;
    impl DownloadWorker for NoopWorker {
        fn execute(
            &self,
            _work: DownloadWork,
            _control: WorkerControl,
            _progress: &mut dyn FnMut(insar_core::DownloadItemProgress),
        ) -> DownloadItemResult {
            unreachable!("startup recovery test must not invoke download worker")
        }
    }

    let root = make_temp_dir("startup_recovery");
    let db_path = root.join("store.sqlite");
    let output_root = root.join("output");
    fs::create_dir_all(&output_root).unwrap();

    let b1_id = "S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
    let b2_id = "S1A_135523_IW1_20250501T100931_VV_E764-BURST".to_owned();
    let specs = [
        (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
        (135523u32, "2025-05-01T10:09:31.000000", 103.0f64),
    ];
    let xml = build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        &specs,
        8,
        16,
    );
    let b1_tiff = output_root.join(format!("{b1_id}.tiff"));
    let b1_xml = output_root.join(format!("{b1_id}.xml"));
    let b2_tiff = output_root.join(format!("{b2_id}.tiff"));
    let b2_xml = output_root.join(format!("{b2_id}.xml"));
    write_cint16_tiff(&b1_tiff, 16, 8, 10);
    write_cint16_tiff(&b2_tiff, 16, 8, 20);
    fs::write(&b1_xml, &xml).unwrap();
    fs::write(&b2_xml, &xml).unwrap();

    let mut store = TaskStore::open(&db_path).expect("open store");
    setup_completed_burst_task(
        &mut store,
        "task-s1-safe-stranded",
        &output_root,
        &[
            (b1_id.clone(), b1_tiff.clone(), b1_xml.clone()),
            (b2_id.clone(), b2_tiff.clone(), b2_xml.clone()),
        ],
    );
    // Confirm the task starts stranded (Completed, no synthesis event yet, Planned card summary).
    assert!(!store
        .has_s1_burst_safe_synthesis_event("task-s1-safe-stranded")
        .unwrap());
    drop(store);

    let scheduler =
        DownloadScheduler::start(&db_path, Arc::new(NoopWorker), Duration::from_millis(25))
            .expect("start scheduler");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut recovered = false;
    while Instant::now() < deadline {
        if TaskStore::open(&db_path)
            .unwrap()
            .has_s1_burst_safe_synthesis_event("task-s1-safe-stranded")
            .unwrap()
        {
            recovered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    scheduler.shutdown();

    assert!(
        recovered,
        "scheduler startup recovery must synthesize stranded Completed s1_reconstruct_safe task"
    );
    let restore = TaskStore::open(&db_path)
        .unwrap()
        .core_restore(true)
        .unwrap();
    let stitch = restore
        .tasks
        .iter()
        .find(|t| t.task_id == "task-s1-safe-stranded")
        .and_then(|t| t.card_summary.as_ref())
        .and_then(|cs| cs.stitch_outcome.as_ref())
        .expect("stitch_outcome must exist after startup recovery");
    assert_eq!(stitch.mode, TaskCardSummaryStitchMode::S1BurstSafe);
    assert_eq!(stitch.status, TaskCardSummaryStitchStatus::Stitched);
    assert!(stitch.has_canonical_output);
}

#[test]
fn production_asf_slc_burst_prefix_and_numeric_stem_multi_product_xml_synthesizes_safe() {
    let root = make_temp_dir("production_layout");
    let db_path = root.join("store.sqlite");
    let output_root = root.join("output");
    fs::create_dir_all(&output_root).unwrap();

    let native_b1 = "S1A_135522_IW2_20250501T100928_VV_E764-BURST";
    let native_b2 = "S1A_135523_IW2_20250501T100931_VV_E764-BURST";

    // Build a real multi-<product> (IW1 + IW2 + IW3) multi-<burst> ASF <content> XML.
    let strip_decl = |xml: &str| -> String {
        let start = xml.find("<metadata>").expect("metadata start");
        let end = xml.rfind("</metadata>").expect("metadata end") + "</metadata>".len();
        xml[start..end].to_owned()
    };
    let iw1_prod = strip_decl(&build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        &[
            (135520u32, "2025-05-01T10:09:22.000000", 94.0f64),
            (135521u32, "2025-05-01T10:09:25.000000", 97.0f64),
        ],
        8,
        16,
    ));
    let iw2_prod = strip_decl(&build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW2,
        Polarization::VV,
        &[
            (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
            (135523u32, "2025-05-01T10:09:31.000000", 103.0f64),
        ],
        8,
        16,
    ));
    let iw3_prod = strip_decl(&build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW3,
        Polarization::VV,
        &[
            (135524u32, "2025-05-01T10:09:34.000000", 106.0f64),
            (135525u32, "2025-05-01T10:09:37.000000", 109.0f64),
        ],
        8,
        16,
    ));
    let multi_product_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><content>{iw1_prod}{iw2_prod}{iw3_prod}</content>"
    );

    // Exact production disk layout: <output_root>/<native_burst_id>/0.tiff + 0.xml
    let b1_dir = output_root.join(native_b1);
    let b2_dir = output_root.join(native_b2);
    fs::create_dir_all(&b1_dir).unwrap();
    fs::create_dir_all(&b2_dir).unwrap();
    let b1_tiff = b1_dir.join("0.tiff");
    let b1_xml = b1_dir.join("0.xml");
    let b2_tiff = b2_dir.join("1.tiff");
    let b2_xml = b2_dir.join("1.xml");
    write_cint16_tiff(&b1_tiff, 16, 8, 11);
    write_cint16_tiff(&b2_tiff, 16, 8, 22);
    fs::write(&b1_xml, &multi_product_xml).unwrap();
    fs::write(&b2_xml, &multi_product_xml).unwrap();

    // Exact production source_item_id with "ASF::SLC-BURST::" prefix.
    let mut store = TaskStore::open(&db_path).expect("open store");
    setup_completed_burst_task(
        &mut store,
        "task-s1-safe-prod-shape",
        &output_root,
        &[
            (format!("ASF::SLC-BURST::{native_b1}"), b1_tiff, b1_xml),
            (format!("ASF::SLC-BURST::{native_b2}"), b2_tiff, b2_xml),
        ],
    );

    let outcome = maybe_synthesize_completed_burst_task(&mut store, "task-s1-safe-prod-shape")
        .expect("production shape synthesis must succeed")
        .expect("synthesis outcome");
    assert!(
        outcome.fallback_groups.is_empty(),
        "unexpected fallbacks: {:?}",
        outcome.fallback_groups
    );
    assert_eq!(outcome.deliverables.len(), 1);
    assert_eq!(outcome.deliverables[0].burst_count, 2);
    assert_eq!(outcome.deliverables[0].subswaths, vec!["IW2"]);
    assert_eq!(outcome.deliverables[0].polarizations, vec!["VV"]);
    verify_safe_directory(Path::new(&outcome.deliverables[0].path))
        .expect("production-shape .SAFE must pass verification");
}

#[test]
fn archived_completed_burst_task_persists_safe_deliverables_and_keeps_history_revision_in_sync() {
    let root = make_temp_dir("archived_race");
    let db_path = root.join("store.sqlite");
    let output_root = root.join("output");
    fs::create_dir_all(&output_root).unwrap();

    let native_b1 = "S1A_135522_IW2_20250501T100928_VV_E764-BURST";
    let native_b2 = "S1A_135523_IW2_20250501T100931_VV_E764-BURST";
    let xml = build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW2,
        Polarization::VV,
        &[
            (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
            (135523u32, "2025-05-01T10:09:31.000000", 103.0f64),
        ],
        8,
        16,
    );

    let b1_dir = output_root.join(native_b1);
    let b2_dir = output_root.join(native_b2);
    fs::create_dir_all(&b1_dir).unwrap();
    fs::create_dir_all(&b2_dir).unwrap();
    let b1_tiff = b1_dir.join("0.tiff");
    let b1_xml = b1_dir.join("0.xml");
    let b2_tiff = b2_dir.join("1.tiff");
    let b2_xml = b2_dir.join("1.xml");
    write_cint16_tiff(&b1_tiff, 16, 8, 17);
    write_cint16_tiff(&b2_tiff, 16, 8, 29);
    fs::write(&b1_xml, &xml).unwrap();
    fs::write(&b2_xml, &xml).unwrap();

    let mut store = TaskStore::open(&db_path).expect("open store");
    let task_id = "task-s1-safe-archived-race";
    setup_completed_burst_task(
        &mut store,
        task_id,
        &output_root,
        &[
            (format!("ASF::SLC-BURST::{native_b1}"), b1_tiff, b1_xml),
            (format!("ASF::SLC-BURST::{native_b2}"), b2_tiff, b2_xml),
        ],
    );

    // Simulate application_task_overview auto-archiving the Completed task while
    // off-lock .SAFE synthesis is still running.
    let pre_rev = store
        .core_restore(true)
        .unwrap()
        .tasks
        .into_iter()
        .find(|t| t.task_id == task_id)
        .expect("task exists before archive")
        .revision;
    store
        .archive_task(&StoreArchiveTaskRequest {
            task_id: task_id.to_string(),
            expected_revision: pre_rev,
            archived_at: "2026-12-20T01:02:03Z".to_string(),
        })
        .expect("archive completed task before off-lock synthesis commits");

    let outcome = maybe_synthesize_completed_burst_task(&mut store, task_id)
        .expect("synthesis commit must succeed on auto-archived task")
        .expect("synthesis outcome");
    assert!(outcome.fallback_groups.is_empty());
    assert_eq!(outcome.deliverables.len(), 1);
    let safe_path = outcome.deliverables[0].path.clone();

    // History summary must reflect both the updated card_summary AND the new revision
    // so live taskOverviewSource polling updates immediately and load_task_page matches.
    let history_page = store
        .load_task_history_page(&StoreTaskHistoryPageRequest {
            page_size: 20,
            after_archived_at_epoch_ms: None,
            after_task_id: None,
        })
        .expect("load task history page");
    let history_entry = history_page
        .items
        .iter()
        .find(|entry| entry.task.task_id == task_id)
        .expect("archived task must exist in history summary");
    assert!(
        history_entry.task.revision > pre_rev,
        "task_history_summary.revision must advance after off-lock synthesis commit"
    );
    let stitch = history_entry
        .task
        .card_summary
        .as_ref()
        .and_then(|cs| cs.stitch_outcome.as_ref())
        .expect("archived history card_summary must expose stitch_outcome");
    assert_eq!(stitch.mode, TaskCardSummaryStitchMode::S1BurstSafe);
    assert_eq!(stitch.status, TaskCardSummaryStitchStatus::Stitched);
    assert!(stitch.has_canonical_output);

    // load_task_page with the history summary revision must succeed with matching revision
    // and return persisted s1_safe_deliverables in item metadata.
    let page = store
        .load_task_page(&StoreTaskPageRequest {
            task_id: task_id.to_string(),
            expected_revision: history_entry.task.revision,
            page_index: 0,
            page_size: 50,
        })
        .expect("load_task_page must succeed with history_entry.task.revision");
    assert_eq!(page.revision, history_entry.task.revision);
    assert!(!page.items.is_empty());
    let deliverables = page.items[0]
        .item
        .metadata
        .get("s1_safe_deliverables")
        .and_then(|v| v.as_array())
        .expect("s1_safe_deliverables must be persisted even on auto-archived tasks");
    assert_eq!(deliverables.len(), 1);
    assert_eq!(
        deliverables[0].get("path").and_then(|v| v.as_str()),
        Some(safe_path.as_str())
    );
}

#[test]
fn recovery_after_shutdown_accepts_preexisting_verified_safe_directory() {
    use insar_download::s1_burst_safe::{
        execute_s1_burst_safe_synthesis, prepare_s1_burst_safe_synthesis,
    };

    let dir = make_temp_dir("shutdown_recovery_valid");
    let db_path = dir.join("store.sqlite");
    let output_root = dir.join("out");
    fs::create_dir_all(&output_root).unwrap();

    let b1_id = "S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
    let b2_id = "S1A_135523_IW1_20250501T100931_VV_E764-BURST".to_owned();
    let specs = [
        (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
        (135523u32, "2025-05-01T10:09:30.758273", 102.758273f64),
    ];
    let xml = build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        &specs,
        8,
        16,
    );

    let b1_tiff = output_root.join(format!("{b1_id}.tiff"));
    let b1_xml = output_root.join(format!("{b1_id}.xml"));
    let b2_tiff = output_root.join(format!("{b2_id}.tiff"));
    let b2_xml = output_root.join(format!("{b2_id}.xml"));
    write_cint16_tiff(&b1_tiff, 16, 8, 10);
    write_cint16_tiff(&b2_tiff, 16, 8, 20);
    fs::write(&b1_xml, &xml).unwrap();
    fs::write(&b2_xml, &xml).unwrap();

    let mut store = TaskStore::open(&db_path).expect("open store");
    setup_completed_burst_task(
        &mut store,
        "task-s1-safe-shutdown-race",
        &output_root,
        &[
            (b1_id.clone(), b1_tiff, b1_xml),
            (b2_id.clone(), b2_tiff, b2_xml),
        ],
    );

    // Simulate shutdown occurring right after `execute_s1_burst_safe_synthesis`
    // publishes the verified `.SAFE` directory to disk, discarding the in-memory
    // result before `commit_s1_burst_safe_synthesis` runs.
    let prepared = prepare_s1_burst_safe_synthesis(&store, "task-s1-safe-shutdown-race")
        .expect("prepare should succeed")
        .expect("task should be eligible");
    let unpublished_commit = execute_s1_burst_safe_synthesis(&prepared, || false)
        .expect("initial off-lock synthesis should publish .SAFE on disk");
    assert_eq!(unpublished_commit.outcome.deliverables.len(), 1);
    let published_safe_path = unpublished_commit.outcome.deliverables[0].path.clone();
    assert!(Path::new(&published_safe_path).is_dir());
    assert!(
        !store
            .has_s1_burst_safe_synthesis_event("task-s1-safe-shutdown-race")
            .unwrap(),
        "no synthesis event should be committed before simulated shutdown"
    );

    // Restart recovery reruns synthesis against the same output_root where the
    // deterministic `.SAFE` directory already exists; it must verify and adopt
    // the valid directory instead of failing with OutputAlreadyExists.
    let recovered = maybe_synthesize_completed_burst_task(&mut store, "task-s1-safe-shutdown-race")
        .expect("recovery synthesis should succeed")
        .expect("recovery synthesis should produce outcome");
    assert!(
        recovered.fallback_groups.is_empty(),
        "valid pre-existing .SAFE must not fall back: {:?}",
        recovered.fallback_groups
    );
    assert_eq!(recovered.deliverables.len(), 1);
    assert_eq!(recovered.deliverables[0].path, published_safe_path);
    assert_eq!(recovered.deliverables[0].burst_count, 2);

    let restore = store.core_restore(true).expect("core restore");
    let stitch = restore
        .tasks
        .iter()
        .find(|t| t.task_id == "task-s1-safe-shutdown-race")
        .and_then(|t| t.card_summary.as_ref())
        .and_then(|cs| cs.stitch_outcome.as_ref())
        .expect("stitch_outcome must exist after recovery");
    assert_eq!(stitch.mode, TaskCardSummaryStitchMode::S1BurstSafe);
    assert_eq!(stitch.status, TaskCardSummaryStitchStatus::Stitched);
    assert!(stitch.has_canonical_output);
}

#[test]
fn recovery_after_shutdown_fails_closed_on_corrupted_preexisting_safe_directory() {
    use insar_download::s1_burst_safe::{
        execute_s1_burst_safe_synthesis, prepare_s1_burst_safe_synthesis,
    };

    let dir = make_temp_dir("shutdown_recovery_corrupt");
    let db_path = dir.join("store.sqlite");
    let output_root = dir.join("out");
    fs::create_dir_all(&output_root).unwrap();

    let b1_id = "S1A_135522_IW1_20250501T100928_VV_E764-BURST".to_owned();
    let b2_id = "S1A_135523_IW1_20250501T100931_VV_E764-BURST".to_owned();
    let specs = [
        (135522u32, "2025-05-01T10:09:28.000000", 100.0f64),
        (135523u32, "2025-05-01T10:09:30.758273", 102.758273f64),
    ];
    let xml = build_asf_burst_xml(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        &specs,
        8,
        16,
    );

    let b1_tiff = output_root.join(format!("{b1_id}.tiff"));
    let b1_xml = output_root.join(format!("{b1_id}.xml"));
    let b2_tiff = output_root.join(format!("{b2_id}.tiff"));
    let b2_xml = output_root.join(format!("{b2_id}.xml"));
    write_cint16_tiff(&b1_tiff, 16, 8, 10);
    write_cint16_tiff(&b2_tiff, 16, 8, 20);
    fs::write(&b1_xml, &xml).unwrap();
    fs::write(&b2_xml, &xml).unwrap();

    let mut store = TaskStore::open(&db_path).expect("open store");
    setup_completed_burst_task(
        &mut store,
        "task-s1-safe-corrupt-existing",
        &output_root,
        &[
            (b1_id.clone(), b1_tiff, b1_xml),
            (b2_id.clone(), b2_tiff, b2_xml),
        ],
    );

    let prepared = prepare_s1_burst_safe_synthesis(&store, "task-s1-safe-corrupt-existing")
        .expect("prepare should succeed")
        .expect("task should be eligible");
    let unpublished_commit = execute_s1_burst_safe_synthesis(&prepared, || false)
        .expect("initial off-lock synthesis should publish .SAFE on disk");
    let safe_dir = PathBuf::from(&unpublished_commit.outcome.deliverables[0].path);

    // Corrupt a measurement TIFF byte inside the pre-existing `.SAFE` directory.
    let measurement_tiff = fs::read_dir(safe_dir.join("measurement"))
        .expect("read measurement dir")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("tiff"))
        .expect("measurement tiff must exist");
    let mut bytes = fs::read(&measurement_tiff).expect("read measurement tiff");
    assert!(!bytes.is_empty());
    let last_idx = bytes.len() - 1;
    bytes[last_idx] ^= 0xFF;
    fs::write(&measurement_tiff, &bytes).expect("write corrupted measurement tiff");

    // Recovery must fail closed (never adopt a corrupted `.SAFE` directory).
    let recovered =
        maybe_synthesize_completed_burst_task(&mut store, "task-s1-safe-corrupt-existing")
            .expect("recovery synthesis call should succeed")
            .expect("recovery synthesis should produce fallback outcome");
    assert!(
        recovered.deliverables.is_empty(),
        "corrupted pre-existing .SAFE must never be recorded as a deliverable"
    );
    assert_eq!(recovered.fallback_groups.len(), 1);
    assert_eq!(
        recovered.fallback_groups[0].1,
        "S1_BURST_SAFE_VERIFY_FAILED"
    );

    let restore = store.core_restore(true).expect("core restore");
    let stitch = restore
        .tasks
        .iter()
        .find(|t| t.task_id == "task-s1-safe-corrupt-existing")
        .and_then(|t| t.card_summary.as_ref())
        .and_then(|cs| cs.stitch_outcome.as_ref())
        .expect("stitch_outcome must exist");
    assert_eq!(stitch.mode, TaskCardSummaryStitchMode::S1BurstSafe);
    assert_eq!(stitch.status, TaskCardSummaryStitchStatus::FallbackSeparate);
    assert!(!stitch.has_canonical_output);
}
