use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use insar_s1_safe::{
    assemble_safe_product, crc16_ccitt_false, format_safe_dir_name, format_stream_stem,
    parse_asf_burst_xml_file, parse_xml_file, plan_burst_topology, verify_safe_directory,
    AssembleOptions, MeasurementTiffSpec, MeasurementTiffWriter, PlannerOptions, Platform,
    Polarization, PolarizationClass, S1SafeError, Subswath, TiffReader, UtcTimestamp,
    XmlBurstSelector, MAX_MISSION_DATA_TAKE_ID,
};
use md5::{Digest, Md5};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(label: &str) -> PathBuf {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "insar_s1_safe_slice3_{label}_{}_{seq}",
        std::process::id()
    ));
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
    fs::create_dir_all(&dir).expect("create temp test dir");
    dir
}

fn write_synthetic_cint16_tiff(path: &Path, width: u32, height: u32, seed: i16) {
    let spec = MeasurementTiffSpec::new(width, height);
    let file = File::create(path).expect("create burst tiff");
    let mut writer = MeasurementTiffWriter::new(file, &spec).expect("init tiff writer");
    for r in 0..height {
        let mut row = Vec::with_capacity((width as usize) * 4);
        for c in 0..width {
            let re: i16 = seed.wrapping_add((r as i16) * 7 + (c as i16) * 3 + 11);
            let im: i16 = seed.wrapping_sub((r as i16) * 5 - (c as i16) * 2 - 13);
            row.extend_from_slice(&re.to_le_bytes());
            row.extend_from_slice(&im.to_le_bytes());
        }
        writer.write_row(&row).expect("write tiff row");
    }
    let _ = writer.finish().expect("finish tiff");
}

#[derive(Clone, Copy)]
enum NoiseSchemaKind {
    PreIpf290Legacy,
    Ipf290PlusRangeAzimuth,
}

#[allow(clippy::too_many_arguments)]
fn build_synthetic_asf_xml(
    wrapped_in_burst: bool,
    platform: Platform,
    ipf_version: &str,
    subswaths_and_pols: &[(Subswath, Polarization)],
    orbit: u32,
    datatake: u32,
    lines_per_burst: u32,
    samples_per_burst: u32,
    slant_range_time: f64,
    range_sampling_rate: f64,
    platform_heading_deg: f64,
    burst_specs: &[(u32, &str, f64)], // (relative_burst_id, azimuth_time_iso, azimuth_anx_time)
    noise_kind: NoiseSchemaKind,
    include_rfi: bool,
    include_rfi_noise_detection: bool,
    source_frame_name: &str,
) -> String {
    let mut metadata_inner = String::new();
    let az_interval = 0.002_055_556f64;

    for &(sw, pol) in subswaths_and_pols {
        let first_az = UtcTimestamp::parse(burst_specs[0].1).unwrap();
        let last_az = UtcTimestamp::parse(burst_specs.last().unwrap().1).unwrap();
        let stop_ts = last_az
            .add_seconds(f64::from(lines_per_burst - 1) * az_interval)
            .unwrap();
        let start_iso = first_az.format_iso_micros();
        let stop_iso = stop_ts.format_iso_micros();

        // Build orbitList with points at -120s, -55s, 0s, +55s, +120s around first_az
        // so tests can verify ±60s retention (keeping -55s, 0s, +55s and pruning ±120s).
        let orbit_offsets = [-120.0, -55.0, 0.0, 55.0, 120.0];
        let mut orbit_xml = String::new();
        for off in orbit_offsets {
            let t = first_az.add_seconds(off).unwrap().format_iso_micros();
            orbit_xml.push_str(&format!(
                "<orbit><time>{t}</time><frame>Earth Fixed</frame><position><x>1000.0</x><y>2000.0</y><z>3000.0</z></position><velocity><x>1.0</x><y>2.0</y><z>3.0</z></velocity></orbit>"
            ));
        }

        let att_offsets = [-100.0, -40.0, 0.0, 40.0, 100.0];
        let mut att_xml = String::new();
        for off in att_offsets {
            let t = first_az.add_seconds(off).unwrap().format_iso_micros();
            att_xml.push_str(&format!(
                "<attitude><time>{t}</time><frame>Earth Fixed</frame><q0>0.5</q0><q1>0.5</q1><q2>0.5</q2><q3>0.5</q3></attitude>"
            ));
        }

        // Auxiliary polynomials at -20s, -4s, 0s, +4s, +20s to test ±5s retention.
        let aux_offsets = [-20.0, -4.0, 0.0, 4.0, 20.0];
        let mut fm_xml = String::new();
        let mut dc_xml = String::new();
        let mut ap_xml = String::new();
        for off in aux_offsets {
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
            let byte_off =
                (bi as u64) * u64::from(lines_per_burst) * u64::from(samples_per_burst) * 4;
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

        // Geolocation grid: (M + 1) lines (0, L, 2*L, ...) x 2 pixels (0, S-1)
        let sw_lon_offset = match sw {
            Subswath::IW1 => 0.0,
            Subswath::IW2 => 0.8,
            Subswath::IW3 => 1.6,
        };
        let mut geo_xml = String::new();
        let num_bursts = burst_specs.len();
        for edge in 0..=num_bursts {
            let line = (edge as u32) * lines_per_burst;
            let lat = 35.0 + (edge as f64) * 0.15;
            for &px in &[0u32, samples_per_burst - 1] {
                let lon = 120.0 + sw_lon_offset + if px == 0 { 0.0 } else { 0.7 };
                geo_xml.push_str(&format!(
                    "<geolocationGridPoint>\
                     <azimuthTime>{start_iso}</azimuthTime>\
                     <slantRangeTime>{slant_range_time:.10e}</slantRangeTime>\
                     <line>{line}</line>\
                     <pixel>{px}</pixel>\
                     <latitude>{lat:.6}</latitude>\
                     <longitude>{lon:.6}</longitude>\
                     <height>12.5</height>\
                     <incidenceAngle>34.0</incidenceAngle>\
                     <elevationAngle>30.0</elevationAngle>\
                     </geolocationGridPoint>"
                ));
            }
        }
        let geo_count = (num_bursts + 1) * 2;
        let total_lines = (num_bursts as u32) * lines_per_burst;

        metadata_inner.push_str(&format!(
            "<product source_filename=\"{source_frame_name}\">\
             <adsHeader>\
               <missionId>{platform}</missionId>\
               <productType>SLC</productType>\
               <polarisation>{pol}</polarisation>\
               <mode>IW</mode>\
               <swath>{sw}</swath>\
               <startTime>{start_iso}</startTime>\
               <stopTime>{stop_iso}</stopTime>\
               <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber>\
               <missionDataTakeId>{datatake}</missionDataTakeId>\
               <imageNumber>001</imageNumber>\
             </adsHeader>\
             <generalAnnotation>\
               <productInformation>\
                 <pass>Ascending</pass>\
                 <timelinessCategory>Fast-24h</timelinessCategory>\
                 <platformHeading>{platform_heading_deg:.6}</platformHeading>\
                 <projection>Slant Range</projection>\
                 <rangeSamplingRate>{range_sampling_rate:.10e}</rangeSamplingRate>\
                 <radarFrequency>5.405000454334350e+09</radarFrequency>\
                 <azimuthSteeringRate>1.590368784000000e+00</azimuthSteeringRate>\
               </productInformation>\
               <orbitList count=\"{}\">{orbit_xml}</orbitList>\
               <attitudeList count=\"{}\">{att_xml}</attitudeList>\
               <azimuthFmRateList count=\"{}\">{fm_xml}</azimuthFmRateList>\
             </generalAnnotation>\
             <imageAnnotation>\
               <imageInformation>\
                 <productFirstLineUtcTime>{start_iso}</productFirstLineUtcTime>\
                 <productLastLineUtcTime>{stop_iso}</productLastLineUtcTime>\
                 <ascendingNodeTime>2025-05-01T00:00:00.000000</ascendingNodeTime>\
                 <anchorTime>{start_iso}</anchorTime>\
                 <productComposition>Slice</productComposition>\
                 <sliceNumber>1</sliceNumber>\
                 <sliceList count=\"0\"/>\
                 <sliceProductFlag>true</sliceProductFlag>\
                 <slantRangeTime>{slant_range_time:.10e}</slantRangeTime>\
                 <pixelValue>Complex</pixelValue>\
                 <outputPixels>16 bit Signed Integer</outputPixels>\
                 <rangePixelSpacing>2.329562e+00</rangePixelSpacing>\
                 <azimuthPixelSpacing>1.395125e+01</azimuthPixelSpacing>\
                 <azimuthTimeInterval>{az_interval:.12e}</azimuthTimeInterval>\
                 <azimuthFrequency>4.864863102995529e+02</azimuthFrequency>\
                 <numberOfSamples>{samples_per_burst}</numberOfSamples>\
                 <numberOfLines>{total_lines}</numberOfLines>\
                 <imageStatistics>\
                   <outputDataMean><re>0.0</re><im>0.0</im></outputDataMean>\
                   <outputDataStdDev><re>0.0</re><im>0.0</im></outputDataStdDev>\
                 </imageStatistics>\
               </imageInformation>\
             </imageAnnotation>\
             <dopplerCentroid><dcEstimateList count=\"{}\">{dc_xml}</dcEstimateList></dopplerCentroid>\
             <antennaPattern><antennaPatternList count=\"{}\">{ap_xml}</antennaPatternList></antennaPattern>\
             <swathTiming>\
               <linesPerBurst>{lines_per_burst}</linesPerBurst>\
               <samplesPerBurst>{samples_per_burst}</samplesPerBurst>\
               <burstList count=\"{num_bursts}\">{bursts_xml}</burstList>\
             </swathTiming>\
             <geolocationGrid><geolocationGridPointList count=\"{geo_count}\">{geo_xml}</geolocationGridPointList></geolocationGrid>\
             </product>",
            orbit_offsets.len(),
            att_offsets.len(),
            aux_offsets.len(),
            aux_offsets.len(),
            aux_offsets.len(),
        ));

        // Calibration XML subtree
        let mut cal_vecs = String::new();
        for edge in 0..=num_bursts {
            let line = (edge as u32) * lines_per_burst;
            let px_last = samples_per_burst - 1;
            cal_vecs.push_str(&format!(
                "<calibrationVector>\
                 <azimuthTime>{start_iso}</azimuthTime>\
                 <line>{line}</line>\
                 <pixel count=\"2\">0 {px_last}</pixel>\
                 <sigmaNought count=\"2\">1.0 1.1</sigmaNought>\
                 <betaNought count=\"2\">1.0 1.1</betaNought>\
                 <gamma count=\"2\">1.0 1.1</gamma>\
                 <dn count=\"2\">1.0 1.1</dn>\
                 </calibrationVector>"
            ));
        }
        metadata_inner.push_str(&format!(
            "<calibration>\
             <adsHeader>\
               <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
               <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
               <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>001</imageNumber>\
             </adsHeader>\
             <calibrationInformation><absoluteCalibrationConstant>1.0</absoluteCalibrationConstant></calibrationInformation>\
             <calibrationVectorList count=\"{}\">{cal_vecs}</calibrationVectorList>\
             </calibration>",
            num_bursts + 1
        ));

        // Noise XML subtree (pre-IPF-2.90 vs IPF >= 2.90)
        match noise_kind {
            NoiseSchemaKind::PreIpf290Legacy => {
                let mut nv = String::new();
                for edge in 0..=num_bursts {
                    let line = (edge as u32) * lines_per_burst;
                    let px_last = samples_per_burst - 1;
                    nv.push_str(&format!(
                        "<noiseVector>\
                         <azimuthTime>{start_iso}</azimuthTime>\
                         <line>{line}</line>\
                         <pixel count=\"2\">0 {px_last}</pixel>\
                         <noiseLut count=\"2\">1.5e+02 1.6e+02</noiseLut>\
                         </noiseVector>"
                    ));
                }
                metadata_inner.push_str(&format!(
                    "<noise>\
                     <adsHeader>\
                       <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
                       <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
                       <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>001</imageNumber>\
                     </adsHeader>\
                     <noiseVectorList count=\"{}\">{nv}</noiseVectorList>\
                     </noise>",
                    num_bursts + 1
                ));
            }
            NoiseSchemaKind::Ipf290PlusRangeAzimuth => {
                let mut nrv = String::new();
                let mut az_lines = Vec::new();
                let mut az_luts = Vec::new();
                for edge in 0..=num_bursts {
                    let line = (edge as u32) * lines_per_burst;
                    let px_last = samples_per_burst - 1;
                    nrv.push_str(&format!(
                        "<noiseRangeVector>\
                         <azimuthTime>{start_iso}</azimuthTime>\
                         <line>{line}</line>\
                         <pixel count=\"2\">0 {px_last}</pixel>\
                         <noiseRangeLut count=\"2\">2.0e+02 2.2e+02</noiseRangeLut>\
                         </noiseRangeVector>"
                    ));
                    az_lines.push(line.to_string());
                    az_luts.push(format!("{:.3}", 1.0 + (edge as f64) * 0.05));
                }
                metadata_inner.push_str(&format!(
                    "<noise>\
                     <adsHeader>\
                       <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
                       <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
                       <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>001</imageNumber>\
                     </adsHeader>\
                     <noiseRangeVectorList count=\"{}\">{nrv}</noiseRangeVectorList>\
                     <noiseAzimuthVectorList count=\"1\">\
                       <noiseAzimuthVector>\
                         <swath>{sw}</swath>\
                         <firstAzimuthLine>0</firstAzimuthLine>\
                         <firstRangeSample>0</firstRangeSample>\
                         <lastAzimuthLine>{}</lastAzimuthLine>\
                         <lastRangeSample>{}</lastRangeSample>\
                         <line count=\"{}\">{}</line>\
                         <noiseAzimuthLut count=\"{}\">{}</noiseAzimuthLut>\
                       </noiseAzimuthVector>\
                     </noiseAzimuthVectorList>\
                     </noise>",
                    num_bursts + 1,
                    total_lines - 1,
                    samples_per_burst - 1,
                    az_lines.len(),
                    az_lines.join(" "),
                    az_luts.len(),
                    az_luts.join(" "),
                ));
            }
        }

        // Optional RFI subtree (IPF >= 3.40)
        if include_rfi {
            let mut rfi_reports = String::new();
            for &(_, az_s, _) in burst_specs {
                rfi_reports.push_str(&format!(
                    "<rfiBurstReport>\
                     <swath>{sw}</swath>\
                     <azimuthTime>{az_s}</azimuthTime>\
                     <inBandOutBandPowerRatio>0.01</inBandOutBandPowerRatio>\
                     </rfiBurstReport>"
                ));
            }
            let det_section = if include_rfi_noise_detection {
                format!(
                    "<rfiDetectionFromNoiseReportList count=\"1\">\
                     <rfiDetectionFromNoiseReport><azimuthTime>{start_iso}</azimuthTime><rfiDetected>false</rfiDetected></rfiDetectionFromNoiseReport>\
                     </rfiDetectionFromNoiseReportList>"
                )
            } else {
                String::new()
            };
            metadata_inner.push_str(&format!(
                "<rfi>\
                 <adsHeader>\
                   <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
                   <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
                   <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>001</imageNumber>\
                 </adsHeader>\
                 <rfiMitigationApplied>Never</rfiMitigationApplied>\
                 {det_section}\
                 <rfiBurstReportList count=\"{num_bursts}\">{rfi_reports}</rfiBurstReportList>\
                 </rfi>"
            ));
        }
    }

    if wrapped_in_burst {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <burst>\
               <manifest>\
                 <metadataSection>\
                   <metadataObject ID=\"processing\">\
                     <metadataWrap><xmlData>\
                       <safe:processing name=\"SLC Post Processing\">\
                         <safe:facility name=\"ASF\">\
                           <safe:software name=\"Sentinel-1 IPF\" version=\"{ipf_version}\"/>\
                         </safe:facility>\
                       </safe:processing>\
                     </xmlData></metadataWrap>\
                   </metadataObject>\
                   <metadataObject ID=\"measurementOrbitReference\">\
                     <metadataWrap><xmlData>\
                       <safe:orbitReference>\
                         <safe:relativeOrbitNumber type=\"start\">123</safe:relativeOrbitNumber>\
                         <safe:relativeOrbitNumber type=\"stop\">123</safe:relativeOrbitNumber>\
                         <safe:cycleNumber>210</safe:cycleNumber>\
                       </safe:orbitReference>\
                     </xmlData></metadataWrap>\
                   </metadataObject>\
                 </metadataSection>\
               </manifest>\
               <metadata>{metadata_inner}</metadata>\
             </burst>"
        )
    } else {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <metadata>{metadata_inner}</metadata>"
        )
    }
}

fn md5_hex_bytes(bytes: &[u8]) -> String {
    let mut h = Md5::new();
    h.update(bytes);
    let d = h.finalize();
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &b in d.as_slice() {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[test]
fn crc16_ccitt_false_matches_standard_vector() {
    assert_eq!(crc16_ccitt_false(b"123456789"), 0x29B1);
    assert_eq!(crc16_ccitt_false(b""), 0xFFFF);
}

#[test]
fn cross_frame_ipf_284_single_pol_downgrade_remapping_and_no_rfi() {
    let work = make_temp_dir("ipf284_cross_frame");
    let out_parent = work.join("out");
    let rsr = 64_345_238.125_714_29_f64;

    // Frame A (IPF 2.84, pre-2.90 legacy <noiseVectorList>, no <rfi>, heading 359.0 deg, L=8, S=6)
    let xml_a_path = work.join("frame_a.xml");
    let xml_a = build_synthetic_asf_xml(
        true,
        Platform::S1B,
        "002.84",
        &[
            (Subswath::IW1, Polarization::VV),
            (Subswath::IW2, Polarization::VH),
        ],
        24500,
        55123,
        8,
        6,
        0.005,
        rsr,
        359.0,
        &[
            (100, "2025-05-01T00:05:00.000000", 300.0),
            (101, "2025-05-01T00:05:02.758000", 302.758),
        ],
        NoiseSchemaKind::PreIpf290Legacy,
        false,
        false,
        "S1B_FRAME_A",
    );
    fs::write(&xml_a_path, xml_a).unwrap();
    let tiff_a_path = work.join("burst_101.tiff");
    write_synthetic_cint16_tiff(&tiff_a_path, 6, 8, 100);

    // Frame B (heterogeneous L=10, S=8, shifted slantRangeTime by +2 samples, heading 1.0 deg)
    let xml_b_path = work.join("frame_b.xml");
    let xml_b = build_synthetic_asf_xml(
        true,
        Platform::S1B,
        "002.84",
        &[
            (Subswath::IW1, Polarization::VV),
            (Subswath::IW2, Polarization::VH),
        ],
        24500,
        55123,
        10,
        8,
        0.005 + 2.0 / rsr,
        rsr,
        1.0,
        &[
            (102, "2025-05-01T00:05:05.516000", 305.516),
            (103, "2025-05-01T00:05:08.274000", 308.274),
        ],
        NoiseSchemaKind::PreIpf290Legacy,
        false,
        false,
        "S1B_FRAME_B",
    );
    fs::write(&xml_b_path, xml_b).unwrap();
    let tiff_b_path = work.join("burst_102.tiff");
    write_synthetic_cint16_tiff(&tiff_b_path, 8, 10, 200);

    // Select ONLY IW1/VV bursts (101 from Frame A, 102 from Frame B) -> must downgrade to 1SSV & prune IW2!
    let b1 = parse_asf_burst_xml_file(
        &xml_a_path,
        &tiff_a_path,
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(101),
            ..Default::default()
        },
    )
    .unwrap();
    let b2 = parse_asf_burst_xml_file(
        &xml_b_path,
        &tiff_b_path,
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(102),
            ..Default::default()
        },
    )
    .unwrap();

    let plan = plan_burst_topology(vec![b2, b1], &PlannerOptions::default()).unwrap();
    let report = assemble_safe_product(&plan, &out_parent, &AssembleOptions::default()).unwrap();

    // 1SSV downgrade + true S1B platform + CRC16 suffix
    assert_eq!(report.polarization_class, PolarizationClass::SsV);
    assert!(report.safe_dir_name.starts_with("S1B_IW_SLC__1SSV_"));
    assert!(report
        .safe_dir_name
        .ends_with(&format!("_{:04X}.SAFE", report.crc16)));
    assert!(report.safe_dir.is_dir());

    // No RFI directory or RFI entries when source lacks <rfi>
    assert!(!report.safe_dir.join("annotation/rfi").exists());
    assert!(report.streams[0].rfi_xml_href.is_none());

    // Verify manifest.safe contents
    let manifest_str = fs::read_to_string(report.safe_dir.join("manifest.safe")).unwrap();
    assert!(
        !manifest_str.contains('\r'),
        "manifest.safe must use LF line endings"
    );
    assert!(manifest_str.contains("version=\"002.84\""));
    assert!(manifest_str.contains("<safe:number>B</safe:number>"));
    assert!(manifest_str.contains("<s1sarl1:swath>IW1</s1sarl1:swath>"));
    assert!(!manifest_str.contains("<s1sarl1:swath>IW2</s1sarl1:swath>"));
    assert!(manifest_str.contains(
        "<s1sarl1:transmitterReceiverPolarisation>VV</s1sarl1:transmitterReceiverPolarisation>"
    ));
    assert!(!manifest_str.contains(
        "<s1sarl1:transmitterReceiverPolarisation>VH</s1sarl1:transmitterReceiverPolarisation>"
    ));
    assert!(!manifest_str.contains("rfi-"));
    assert!(report.safe_dir.join("preview/map-overlay.kml").is_file());

    // Inspect reconstructed product.xml
    let prod_path = report
        .safe_dir
        .join(&report.streams[0].product_xml_href[2..]);
    let prod_xml = parse_xml_file(&prod_path).unwrap();

    // Remap 1: swathTiming/burstList (L_b=10, S_b=10, burst 0 has 2 trailing -1 padded lines, burst 1 shifted +2)
    let st = prod_xml.child("swathTiming").unwrap();
    assert_eq!(st.child_text("linesPerBurst").as_deref(), Some("10"));
    assert_eq!(st.child_text("samplesPerBurst").as_deref(), Some("10"));
    let bursts: Vec<_> = st
        .child("burstList")
        .unwrap()
        .children_named("burst")
        .collect();
    assert_eq!(bursts.len(), 2);
    // Burst 0: L_orig=8, delta_s=0 -> last 2 lines padded with -1
    let fvs0: Vec<i64> = bursts[0]
        .child_text("firstValidSample")
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(fvs0.len(), 10);
    assert_eq!(fvs0, vec![-1, 1, 1, 1, 1, 1, 1, -1, -1, -1]);
    // Burst 1: L_orig=10, delta_s=2 -> valid 1 shifted to 3, -1 stays -1
    let fvs1: Vec<i64> = bursts[1]
        .child_text("firstValidSample")
        .unwrap()
        .split_whitespace()
        .map(|s| s.parse().unwrap())
        .collect();
    assert_eq!(fvs1, vec![-1, 3, 3, 3, 3, 3, 3, 3, 3, -1]);

    // Remap 2: geolocationGridPointList (N+1 = 3 lines: 0, 10, 20) synced with TIFF ModelTiepointTag
    let geo_pts: Vec<_> = prod_xml
        .child("geolocationGrid")
        .unwrap()
        .child("geolocationGridPointList")
        .unwrap()
        .children_named("geolocationGridPoint")
        .collect();
    assert_eq!(geo_pts.len(), 6); // 3 lines x 2 pixels
    let tiff_reader = TiffReader::open(
        &report
            .safe_dir
            .join(&report.streams[0].measurement_href[2..]),
    )
    .unwrap();
    let tiepoints = tiff_reader.metadata().model_tiepoints.as_ref().unwrap();
    assert_eq!(tiepoints.len(), 6 * 6);

    // Remap 3: sliceProductFlag = false, non-zero Welford stats, circular-mean heading ~0/360 deg
    let img_info = prod_xml
        .child("imageAnnotation")
        .unwrap()
        .child("imageInformation")
        .unwrap();
    assert_eq!(
        img_info.child_text("sliceProductFlag").as_deref(),
        Some("false")
    );
    assert_eq!(img_info.child_text("numberOfLines").as_deref(), Some("20"));
    assert_eq!(
        img_info.child_text("numberOfSamples").as_deref(),
        Some("10")
    );
    let std_re: f64 = img_info
        .child("imageStatistics")
        .unwrap()
        .child("outputDataStdDev")
        .unwrap()
        .child_text("re")
        .unwrap()
        .parse()
        .unwrap();
    assert!(std_re > 0.0);

    let heading: f64 = prod_xml
        .child("generalAnnotation")
        .unwrap()
        .child("productInformation")
        .unwrap()
        .child_text("platformHeading")
        .unwrap()
        .parse()
        .unwrap();
    assert!(heading < 1e-6 || (360.0 - heading).abs() < 1e-6);

    // Remap 4: pre-IPF-2.90 <noiseVectorList> remapped by old_line - b_orig * L_orig + k * L_b
    // Burst 0 (L_orig=8, k=0, L_b=10) -> lines 0, 8; Burst 1 (L_orig=10, k=1, L_b=10) -> lines 10, 20.
    let noise_path = report.safe_dir.join(&report.streams[0].noise_xml_href[2..]);
    let noise_xml = parse_xml_file(&noise_path).unwrap();
    let nv_list = noise_xml.child("noiseVectorList").unwrap();
    let nv_lines: Vec<u64> = nv_list
        .children_named("noiseVector")
        .map(|v| v.child_text("line").unwrap().parse().unwrap())
        .collect();
    assert_eq!(nv_lines, vec![0, 8, 10, 20]);

    // Remap 5: ±60s orbit retention (keeps -55s..+55s across both frames, drops ±120s)
    let orbits: Vec<_> = prod_xml
        .child("generalAnnotation")
        .unwrap()
        .child("orbitList")
        .unwrap()
        .children_named("orbit")
        .collect();
    assert!(orbits.len() >= 4, "expected deduplicated ±60s orbit points");
    let first_orb_ts = UtcTimestamp::parse(&orbits[0].child_text("time").unwrap()).unwrap();
    let b1_az = UtcTimestamp::parse("2025-05-01T00:05:02.758000").unwrap();
    assert!(
        b1_az.seconds_since(first_orb_ts) <= 60.0,
        "orbit points beyond -60s must be trimmed"
    );

    // Independent verifier passes on published .SAFE directory
    let verified = verify_safe_directory(&report.safe_dir).unwrap();
    assert_eq!(verified.manifest_crc16, report.crc16);
    assert_eq!(verified.verified_stream_count, 1);

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn multi_swath_dual_pol_ipf_371_s1c_with_rfi_and_direct_metadata_wrapper() {
    let work = make_temp_dir("ipf371_s1c_rfi");
    let out_parent = work.join("out");
    let rsr = 64_345_238.125_714_29_f64;

    // IPF 3.71, S1C platform (NEVER spoofed as S1A!), IW1+IW2, VV+VH -> 1SDV, with <rfi> (absent rfiDetectionFromNoiseReportList)
    // Frame 1 uses <burst><manifest>...<metadata>, Frame 2 uses direct <metadata> wrapper.
    let pairs = [
        (Subswath::IW1, Polarization::VV),
        (Subswath::IW1, Polarization::VH),
        (Subswath::IW2, Polarization::VV),
        (Subswath::IW2, Polarization::VH),
    ];

    let xml1_path = work.join("s1c_f1.xml");
    let xml1 = build_synthetic_asf_xml(
        true,
        Platform::S1C,
        "003.71",
        &pairs,
        1200,
        77889,
        8,
        8,
        0.005,
        rsr,
        192.5,
        &[
            (201, "2025-06-10T10:00:00.000000", 600.0),
            (202, "2025-06-10T10:00:02.758000", 602.758),
        ],
        NoiseSchemaKind::Ipf290PlusRangeAzimuth,
        true,
        false, // absent <rfiDetectionFromNoiseReportList> must be safely handled!
        "S1C_FRAME_1",
    );
    fs::write(&xml1_path, xml1).unwrap();

    let xml2_path = work.join("s1c_f2.xml");
    let xml2 = build_synthetic_asf_xml(
        false, // direct <metadata><product>... wrapper
        Platform::S1C,
        "003.71",
        &pairs,
        1200,
        77889,
        8,
        8,
        0.005,
        rsr,
        192.5,
        &[(203, "2025-06-10T10:00:05.516000", 605.516)],
        NoiseSchemaKind::Ipf290PlusRangeAzimuth,
        true,
        false,
        "S1C_FRAME_2",
    );
    fs::write(&xml2_path, xml2).unwrap();

    let mut all_bursts = Vec::new();
    for (idx, &(sw, pol)) in pairs.iter().enumerate() {
        let t1 = work.join(format!("b202_{sw}_{pol}.tiff"));
        let t2 = work.join(format!("b203_{sw}_{pol}.tiff"));
        write_synthetic_cint16_tiff(&t1, 8, 8, 30 + (idx as i16) * 10);
        write_synthetic_cint16_tiff(&t2, 8, 8, 50 + (idx as i16) * 10);

        all_bursts.push(
            parse_asf_burst_xml_file(
                &xml1_path,
                &t1,
                &XmlBurstSelector {
                    subswath: Some(sw),
                    polarization: Some(pol),
                    relative_burst_id: Some(202),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        all_bursts.push(
            parse_asf_burst_xml_file(
                &xml2_path,
                &t2,
                &XmlBurstSelector {
                    subswath: Some(sw),
                    polarization: Some(pol),
                    relative_burst_id: Some(203),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
    }

    let plan = plan_burst_topology(all_bursts, &PlannerOptions::default()).unwrap();
    let report = assemble_safe_product(&plan, &out_parent, &AssembleOptions::default()).unwrap();

    assert_eq!(report.polarization_class, PolarizationClass::SdV);
    assert!(report.safe_dir_name.starts_with("S1C_IW_SLC__1SDV_"));
    assert_eq!(report.streams.len(), 4);
    assert!(report.safe_dir.join("annotation/rfi").is_dir());

    // Check IPF 3.71 noiseAzimuthVectorList & filtered rfiBurstReportList
    for stream in &report.streams {
        let noise_xml = parse_xml_file(&report.safe_dir.join(&stream.noise_xml_href[2..])).unwrap();
        let az_vec = noise_xml
            .child("noiseAzimuthVectorList")
            .unwrap()
            .child("noiseAzimuthVector")
            .unwrap();
        assert_eq!(az_vec.child_text("firstAzimuthLine").as_deref(), Some("0"));
        assert_eq!(az_vec.child_text("lastAzimuthLine").as_deref(), Some("15"));
        assert_eq!(az_vec.child_text("lastRangeSample").as_deref(), Some("7"));

        // Verify cross-frame boundary line 8 is strictly deduplicated to [0, 8, 16]
        let nrv_lines: Vec<u64> = noise_xml
            .child("noiseRangeVectorList")
            .unwrap()
            .children_named("noiseRangeVector")
            .map(|v| v.child_text("line").unwrap().parse().unwrap())
            .collect();
        assert_eq!(nrv_lines, vec![0, 8, 16]);

        let cal_xml =
            parse_xml_file(&report.safe_dir.join(&stream.calibration_xml_href[2..])).unwrap();
        let cal_lines: Vec<u64> = cal_xml
            .child("calibrationVectorList")
            .unwrap()
            .children_named("calibrationVector")
            .map(|v| v.child_text("line").unwrap().parse().unwrap())
            .collect();
        assert_eq!(cal_lines, vec![0, 8, 16]);

        let rfi_href = stream
            .rfi_xml_href
            .as_ref()
            .expect("RFI XML must be emitted");
        let rfi_xml = parse_xml_file(&report.safe_dir.join(&rfi_href[2..])).unwrap();
        let rfi_list = rfi_xml.child("rfiBurstReportList").unwrap();
        // Frame 1 had bursts 201 and 202, Frame 2 had 203 -> only selected 202 & 203 should remain!
        assert_eq!(rfi_list.attr("count"), Some("2"));
        assert_eq!(rfi_list.children_named("rfiBurstReport").count(), 2);
        assert!(rfi_xml.child("rfiDetectionFromNoiseReportList").is_none());
    }

    // Verify manifest preserves true S1C & IPF 003.71 and prunes IW3
    let manifest_str = fs::read_to_string(report.safe_dir.join("manifest.safe")).unwrap();
    assert!(manifest_str.contains("version=\"003.71\""));
    assert!(manifest_str.contains("<safe:number>C</safe:number>"));
    assert!(manifest_str.contains("<s1sarl1:swath>IW1</s1sarl1:swath>"));
    assert!(manifest_str.contains("<s1sarl1:swath>IW2</s1sarl1:swath>"));
    assert!(!manifest_str.contains("<s1sarl1:swath>IW3</s1sarl1:swath>"));

    // No-overwrite protection: running assemble_safe_product again must fail closed & leave no .tmp-safe-*
    let dup_err = assemble_safe_product(&plan, &out_parent, &AssembleOptions::default())
        .expect_err("must refuse to overwrite existing .SAFE directory");
    assert!(matches!(dup_err, S1SafeError::OutputAlreadyExists { .. }));
    let leftover_temps: Vec<_> = fs::read_dir(&out_parent)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".tmp-safe-"))
        .collect();
    assert!(
        leftover_temps.is_empty(),
        "staging dir must be cleaned up on error"
    );

    let verified = verify_safe_directory(&report.safe_dir).unwrap();
    assert_eq!(verified.verified_stream_count, 4);

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn fail_closed_verifier_detects_all_tamper_scenarios() {
    let work = make_temp_dir("verifier_tamper");
    let out_parent = work.join("out");
    let rsr = 64_345_238.125_714_29_f64;

    let xml_path = work.join("src.xml");
    let xml = build_synthetic_asf_xml(
        true,
        Platform::S1A,
        "003.61",
        &[(Subswath::IW1, Polarization::VV)],
        48000,
        91234,
        8,
        8,
        0.005,
        rsr,
        15.0,
        &[
            (301, "2025-07-01T00:00:00.000000", 100.0),
            (302, "2025-07-01T00:00:02.758000", 102.758),
        ],
        NoiseSchemaKind::Ipf290PlusRangeAzimuth,
        false,
        false,
        "S1A_FRAME",
    );
    fs::write(&xml_path, xml).unwrap();
    let t1 = work.join("b301.tiff");
    let t2 = work.join("b302.tiff");
    write_synthetic_cint16_tiff(&t1, 8, 8, 10);
    write_synthetic_cint16_tiff(&t2, 8, 8, 20);

    let b1 = parse_asf_burst_xml_file(
        &xml_path,
        &t1,
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(301),
            ..Default::default()
        },
    )
    .unwrap();
    let b2 = parse_asf_burst_xml_file(
        &xml_path,
        &t2,
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(302),
            ..Default::default()
        },
    )
    .unwrap();

    let plan = plan_burst_topology(vec![b1, b2], &PlannerOptions::default()).unwrap();
    let report = assemble_safe_product(&plan, &out_parent, &AssembleOptions::default()).unwrap();
    assert!(verify_safe_directory(&report.safe_dir).is_ok());

    // Helper to copy the valid .SAFE directory into a fresh tamper sandbox.
    let copy_safe = |suffix: &str| -> PathBuf {
        let dst = work.join(suffix).join(&report.safe_dir_name);
        copy_dir_recursive(&report.safe_dir, &dst);
        dst
    };

    // Helper to re-sync .SAFE dir CRC16 suffix after editing manifest.safe so downstream checks run.
    let resync_crc_dir = |safe_dir: &Path| -> PathBuf {
        let bytes = fs::read(safe_dir.join("manifest.safe")).unwrap();
        let new_crc = crc16_ccitt_false(&bytes);
        let old_name = safe_dir.file_name().unwrap().to_str().unwrap();
        let prefix = &old_name[..old_name.len() - 9]; // strip XXXX.SAFE
        let new_name = format!("{prefix}{new_crc:04X}.SAFE");
        let new_dir = safe_dir.parent().unwrap().join(new_name);
        if new_dir != safe_dir {
            fs::rename(safe_dir, &new_dir).unwrap();
        }
        new_dir
    };

    // Tamper 1: Flip 1 byte in measurement TIFF
    {
        let dir = copy_safe("t1_tiff_byte");
        let tiff_path = dir.join(&report.streams[0].measurement_href[2..]);
        let mut bytes = fs::read(&tiff_path).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xFF;
        fs::write(&tiff_path, bytes).unwrap();
        let err = verify_safe_directory(&dir).expect_err("must detect tampered TIFF byte");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 2: Tamper MD5 in manifest.safe (with resynced CRC16)
    {
        let dir = copy_safe("t2_md5");
        let mpath = dir.join("manifest.safe");
        let orig = fs::read_to_string(&mpath).unwrap();
        let mutated = orig.replacen(
            &report.streams[0].measurement_md5_hex,
            "00000000000000000000000000000000",
            1,
        );
        fs::write(&mpath, mutated).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must detect tampered MD5");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 3: Inject backslash `\` in fileLocation/@href (with resynced CRC16)
    {
        let dir = copy_safe("t3_backslash_href");
        let mpath = dir.join("manifest.safe");
        let orig = fs::read_to_string(&mpath).unwrap();
        let mutated = orig.replacen("./measurement/", "./measurement\\", 1);
        fs::write(&mpath, mutated).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must reject backslash in href");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 4: Wrong CRC16 suffix on .SAFE directory name
    {
        let dir = copy_safe("t4_bad_crc");
        let bad_crc = report.crc16 ^ 0x00FF;
        let old_name = dir.file_name().unwrap().to_str().unwrap();
        let prefix = &old_name[..old_name.len() - 9];
        let bad_dir = dir
            .parent()
            .unwrap()
            .join(format!("{prefix}{bad_crc:04X}.SAFE"));
        fs::rename(&dir, &bad_dir).unwrap();
        let err = verify_safe_directory(&bad_dir).expect_err("must reject wrong CRC16 suffix");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 5: Duplicate orbit timestamp in product XML (with updated size/MD5 and CRC16)
    {
        let dir = copy_safe("t5_dup_orbit");
        let prod_path = dir.join(&report.streams[0].product_xml_href[2..]);
        let old_prod_bytes = fs::read(&prod_path).unwrap();
        let old_size = old_prod_bytes.len();
        let old_md5 = md5_hex_bytes(&old_prod_bytes);

        let prod_str = String::from_utf8(old_prod_bytes).unwrap();
        // Duplicate the first <orbit>...</orbit> block and bump orbitList count.
        let orb_start = prod_str.find("<orbit>").unwrap();
        let orb_end =
            prod_str[orb_start..].find("</orbit>").unwrap() + orb_start + "</orbit>".len();
        let first_orbit = &prod_str[orb_start..orb_end];
        let mut mutated_prod = String::with_capacity(prod_str.len() + first_orbit.len() + 2);
        mutated_prod.push_str(&prod_str[..orb_end]);
        mutated_prod.push('\n');
        mutated_prod.push_str(first_orbit);
        mutated_prod.push_str(&prod_str[orb_end..]);
        // Update orbitList count attribute by +1 so monotonicity check (not count check) triggers.
        let ol_idx = mutated_prod.find("<orbitList count=\"").unwrap();
        let val_start = ol_idx + "<orbitList count=\"".len();
        let val_end = mutated_prod[val_start..].find('"').unwrap() + val_start;
        let old_cnt: usize = mutated_prod[val_start..val_end].parse().unwrap();
        mutated_prod.replace_range(val_start..val_end, &(old_cnt + 1).to_string());

        fs::write(&prod_path, mutated_prod.as_bytes()).unwrap();
        let new_size = mutated_prod.len();
        let new_md5 = md5_hex_bytes(mutated_prod.as_bytes());

        let mpath = dir.join("manifest.safe");
        let m_str = fs::read_to_string(&mpath)
            .unwrap()
            .replace(
                &format!("size=\"{old_size}\""),
                &format!("size=\"{new_size}\""),
            )
            .replace(&old_md5, &new_md5);
        fs::write(&mpath, m_str).unwrap();
        let dir = resync_crc_dir(&dir);

        let err = verify_safe_directory(&dir).expect_err("must reject duplicate orbit timestamp");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
        assert!(
            err.to_string()
                .contains("non-monotonic or duplicate timestamp"),
            "unexpected error: {err}"
        );
    }

    // Tamper 6: Break Measurement Data Unit dmdID linkage in manifest.safe
    {
        let dir = copy_safe("t6_bad_dmd");
        let mpath = dir.join("manifest.safe");
        let orig = fs::read_to_string(&mpath).unwrap();
        let mutated = orig.replacen(
            "s1Level1Product_iw1_vv_001Annotation",
            "missingAnnotation",
            1,
        );
        fs::write(&mpath, mutated).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must reject broken Measurement dmdID");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 7: Wrong unitType on mapOverlay
    {
        let dir = copy_safe("t7_bad_mapoverlay");
        let mpath = dir.join("manifest.safe");
        let orig = fs::read_to_string(&mpath).unwrap();
        let mutated = orig.replacen(
            "unitType=\"Metadata Unit\" textInfo=\"Map Overlay KML\"",
            "unitType=\"Measurement Data Unit\" textInfo=\"Map Overlay KML\"",
            1,
        );
        fs::write(&mpath, mutated).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must reject mapOverlay unitType tamper");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 8: Mismatch adsHeader/imageNumber in calibration XML
    {
        let dir = copy_safe("t8_bad_img_num");
        let cal_path = dir.join(&report.streams[0].calibration_xml_href[2..]);
        let old_bytes = fs::read(&cal_path).unwrap();
        let old_size = old_bytes.len();
        let old_md5 = md5_hex_bytes(&old_bytes);
        let mutated = String::from_utf8(old_bytes).unwrap().replacen(
            "<imageNumber>001</imageNumber>",
            "<imageNumber>009</imageNumber>",
            1,
        );
        fs::write(&cal_path, mutated.as_bytes()).unwrap();
        let new_md5 = md5_hex_bytes(mutated.as_bytes());
        let mpath = dir.join("manifest.safe");
        let m_str = fs::read_to_string(&mpath)
            .unwrap()
            .replace(
                &format!("size=\"{old_size}\""),
                &format!("size=\"{}\"", mutated.len()),
            )
            .replace(&old_md5, &new_md5);
        fs::write(&mpath, m_str).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must reject imageNumber mismatch");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 9: Non-rectangular geolocationGrid (pixel 0 -> 1 on first point)
    {
        let dir = copy_safe("t9_nonrect_geo");
        let prod_path = dir.join(&report.streams[0].product_xml_href[2..]);
        let old_bytes = fs::read(&prod_path).unwrap();
        let old_size = old_bytes.len();
        let old_md5 = md5_hex_bytes(&old_bytes);
        let mutated = String::from_utf8(old_bytes).unwrap().replacen(
            "<pixel>0</pixel>",
            "<pixel>1</pixel>",
            1,
        );
        fs::write(&prod_path, mutated.as_bytes()).unwrap();
        let new_md5 = md5_hex_bytes(mutated.as_bytes());
        let mpath = dir.join("manifest.safe");
        let m_str = fs::read_to_string(&mpath)
            .unwrap()
            .replace(
                &format!("size=\"{old_size}\""),
                &format!("size=\"{}\"", mutated.len()),
            )
            .replace(&old_md5, &new_md5);
        fs::write(&mpath, m_str).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must reject non-rectangular geogrid");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 10: Hex/decimal missionDataTakeId mismatch between .SAFE dir and manifest.safe
    {
        let dir = copy_safe("t10_dt_mismatch");
        let mpath = dir.join("manifest.safe");
        let orig = fs::read_to_string(&mpath).unwrap();
        let mutated = orig.replacen(
            "<s1sarl1:missionDataTakeID>91234</s1sarl1:missionDataTakeID>",
            "<s1sarl1:missionDataTakeID>91235</s1sarl1:missionDataTakeID>",
            1,
        );
        fs::write(&mpath, mutated).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must reject missionDataTakeId mismatch");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    // Tamper 11: XFDU version profile mismatch (single-pol 1SSV tampered from iwsp to iwdp)
    {
        let dir = copy_safe("t11_xfdu_profile_mismatch");
        let mpath = dir.join("manifest.safe");
        let orig = fs::read_to_string(&mpath).unwrap();
        assert!(
            orig.contains("esa/safe/sentinel-1.0/sentinel-1/sar/level-1/slc/standard/iwsp"),
            "single-pol manifest must emit iwsp profile"
        );
        let mutated = orig.replacen(
            "esa/safe/sentinel-1.0/sentinel-1/sar/level-1/slc/standard/iwsp",
            "esa/safe/sentinel-1.0/sentinel-1/sar/level-1/slc/standard/iwdp",
            1,
        );
        fs::write(&mpath, mutated).unwrap();
        let dir = resync_crc_dir(&dir);
        let err = verify_safe_directory(&dir).expect_err("must reject iwsp/iwdp profile mismatch");
        assert!(matches!(err, S1SafeError::VerificationFailed { .. }));
    }

    let _ = fs::remove_dir_all(&work);
}

#[derive(Clone, Copy)]
enum AsfContentWrapperMode {
    /// `<tag source_filename="..."><swath>..</swath><polarisation>..</polarisation><content><adsHeader>..</content></tag>`
    ContentDirectPayload,
    /// `<tag source_filename="..."><swath>..</swath><polarisation>..</polarisation><content><tag><adsHeader>..</tag></content></tag>`
    ContentNestedTag,
}

#[allow(clippy::too_many_arguments)]
fn build_real_asf_content_wrapped_xml(
    wrapper_mode: AsfContentWrapperMode,
    platform: Platform,
    ipf_version: &str,
    nssdc_override: Option<&str>,
    subswaths_and_pols: &[(Subswath, Polarization)],
    orbit: u32,
    datatake: u32,
    lines_per_burst: u32,
    samples_per_burst: u32,
    slant_range_time: f64,
    range_sampling_rate: f64,
    burst_specs: &[(u32, &str, f64)],
    terrain_height_times: &[(&str, f64)],
    include_rfi: bool,
    source_frame_name: &str,
) -> String {
    let mut metadata_inner = String::new();
    let az_interval = 0.002_055_556f64;

    let wrap_section = |tag: &str, sw: Subswath, pol: Polarization, payload: &str| -> String {
        let content_body = match wrapper_mode {
            AsfContentWrapperMode::ContentDirectPayload => payload.to_string(),
            AsfContentWrapperMode::ContentNestedTag => format!("<{tag}>{payload}</{tag}>"),
        };
        format!(
            "<{tag} source_filename=\"{source_frame_name}\">\
             <swath>{sw}</swath>\
             <polarisation>{pol}</polarisation>\
             <content>{content_body}</content>\
             </{tag}>"
        )
    };

    for &(sw, pol) in subswaths_and_pols {
        let first_az = UtcTimestamp::parse(burst_specs[0].1).unwrap();
        let last_az = UtcTimestamp::parse(burst_specs.last().unwrap().1).unwrap();
        let stop_ts = last_az
            .add_seconds(f64::from(lines_per_burst - 1) * az_interval)
            .unwrap();
        let start_iso = first_az.format_iso_micros();
        let stop_iso = stop_ts.format_iso_micros();

        let mut orbit_xml = String::new();
        for off in [-30.0, 0.0, 30.0] {
            let t = first_az.add_seconds(off).unwrap().format_iso_micros();
            orbit_xml.push_str(&format!(
                "<orbit><time>{t}</time><frame>Earth Fixed</frame><position><x>1000.0</x><y>2000.0</y><z>3000.0</z></position><velocity><x>1.0</x><y>2.0</y><z>3.0</z></velocity></orbit>"
            ));
        }
        let mut th_xml = String::new();
        for &(th_t, th_val) in terrain_height_times {
            th_xml.push_str(&format!(
                "<terrainHeight><azimuthTime>{th_t}</azimuthTime><value>{th_val:.3}</value></terrainHeight>"
            ));
        }

        let mut bursts_xml = String::new();
        for (bi, &(rel_id, az_s, anx)) in burst_specs.iter().enumerate() {
            let fvs = vec!["1"; lines_per_burst as usize].join(" ");
            let lvs = vec![(samples_per_burst - 2).to_string(); lines_per_burst as usize].join(" ");
            let byte_off =
                (bi as u64) * u64::from(lines_per_burst) * u64::from(samples_per_burst) * 4;
            bursts_xml.push_str(&format!(
                "<burst>\
                 <azimuthTime>{az_s}</azimuthTime>\
                 <azimuthAnxTime>{anx:.12e}</azimuthAnxTime>\
                 <sensingTime>{az_s}</sensingTime>\
                 <byteOffset>{byte_off}</byteOffset>\
                 <firstValidSample count=\"{lines_per_burst}\">{fvs}</firstValidSample>\
                 <lastValidSample count=\"{lines_per_burst}\">{lvs}</lastValidSample>\
                 <burstId absolute=\"{}\">{rel_id}</burstId>\
                 </burst>",
                200_000_000u64 + u64::from(rel_id)
            ));
        }

        let sw_lon_offset = match sw {
            Subswath::IW1 => 0.0,
            Subswath::IW2 => 0.8,
            Subswath::IW3 => 1.6,
        };
        let mut geo_xml = String::new();
        let num_bursts = burst_specs.len();
        for edge in 0..=num_bursts {
            let line = (edge as u32) * lines_per_burst;
            let edge_az = first_az
                .add_seconds(f64::from(line) * az_interval)
                .unwrap()
                .format_iso_micros();
            let lat = 35.0 + (edge as f64) * 0.10;
            for &px in &[0u32, samples_per_burst - 1] {
                let lon = 120.0
                    + sw_lon_offset
                    + (f64::from(px) / f64::from(samples_per_burst - 1)) * 0.7;
                let srt = slant_range_time + f64::from(px) / range_sampling_rate;
                geo_xml.push_str(&format!(
                    "<geolocationGridPoint>\
                     <azimuthTime>{edge_az}</azimuthTime>\
                     <slantRangeTime>{srt:.10e}</slantRangeTime>\
                     <line>{line}</line>\
                     <pixel>{px}</pixel>\
                     <latitude>{lat:.6}</latitude>\
                     <longitude>{lon:.6}</longitude>\
                     <height>15.0</height>\
                     <incidenceAngle>33.0</incidenceAngle>\
                     <elevationAngle>29.0</elevationAngle>\
                     </geolocationGridPoint>"
                ));
            }
        }
        let total_lines = (num_bursts as u32) * lines_per_burst;
        let prod_payload = format!(
            "<adsHeader>\
               <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
               <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
               <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>009</imageNumber>\
             </adsHeader>\
             <generalAnnotation>\
               <productInformation>\
                 <pass>Ascending</pass><timelinessCategory>Fast-24h</timelinessCategory><platformHeading>12.0</platformHeading>\
                 <projection>Slant Range</projection><rangeSamplingRate>{range_sampling_rate:.10e}</rangeSamplingRate>\
                 <radarFrequency>5.405000454334350e+09</radarFrequency><azimuthSteeringRate>1.590368784000000e+00</azimuthSteeringRate>\
               </productInformation>\
               <orbitList count=\"3\">{orbit_xml}</orbitList>\
               <terrainHeightList count=\"{}\">{th_xml}</terrainHeightList>\
             </generalAnnotation>\
             <imageAnnotation>\
               <imageInformation>\
                 <productFirstLineUtcTime>{start_iso}</productFirstLineUtcTime>\
                 <productLastLineUtcTime>{stop_iso}</productLastLineUtcTime>\
                 <ascendingNodeTime>2025-08-01T00:00:00.000000</ascendingNodeTime>\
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
               </imageInformation>\
             </imageAnnotation>\
             <swathTiming>\
               <linesPerBurst>{lines_per_burst}</linesPerBurst>\
               <samplesPerBurst>{samples_per_burst}</samplesPerBurst>\
               <burstList count=\"{num_bursts}\">{bursts_xml}</burstList>\
             </swathTiming>\
             <geolocationGrid><geolocationGridPointList count=\"{}\">{geo_xml}</geolocationGridPointList></geolocationGrid>",
            terrain_height_times.len(),
            (num_bursts + 1) * 2
        );
        metadata_inner.push_str(&wrap_section("product", sw, pol, &prod_payload));

        let mut cal_vecs = String::new();
        let mut nrv = String::new();
        let mut az_lines = Vec::new();
        let mut az_luts = Vec::new();
        for edge in 0..=num_bursts {
            let line = (edge as u32) * lines_per_burst;
            let px_last = samples_per_burst - 1;
            cal_vecs.push_str(&format!(
                "<calibrationVector><azimuthTime>{start_iso}</azimuthTime><line>{line}</line>\
                 <pixel count=\"2\">0 {px_last}</pixel>\
                 <sigmaNought count=\"2\">1.2 1.8</sigmaNought>\
                 <betaNought count=\"2\">2.2 2.8</betaNought>\
                 <gamma count=\"2\">3.2 3.8</gamma>\
                 <dn count=\"2\">4.2 4.8</dn></calibrationVector>"
            ));
            nrv.push_str(&format!(
                "<noiseRangeVector><azimuthTime>{start_iso}</azimuthTime><line>{line}</line>\
                 <pixel count=\"2\">0 {px_last}</pixel>\
                 <noiseRangeLut count=\"2\">1.5e+02 2.5e+02</noiseRangeLut></noiseRangeVector>"
            ));
            az_lines.push(line.to_string());
            az_luts.push("1.000".to_string());
        }
        let cal_payload = format!(
            "<adsHeader>\
               <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
               <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
               <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>009</imageNumber>\
             </adsHeader>\
             <calibrationInformation><absoluteCalibrationConstant>1.0</absoluteCalibrationConstant></calibrationInformation>\
             <calibrationVectorList count=\"{}\">{cal_vecs}</calibrationVectorList>",
            num_bursts + 1
        );
        metadata_inner.push_str(&wrap_section("calibration", sw, pol, &cal_payload));

        let noise_payload = format!(
            "<adsHeader>\
               <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
               <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
               <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>009</imageNumber>\
             </adsHeader>\
             <noiseRangeVectorList count=\"{}\">{nrv}</noiseRangeVectorList>\
             <noiseAzimuthVectorList count=\"1\"><noiseAzimuthVector><swath>{sw}</swath>\
               <firstAzimuthLine>0</firstAzimuthLine><firstRangeSample>0</firstRangeSample>\
               <lastAzimuthLine>{}</lastAzimuthLine><lastRangeSample>{}</lastRangeSample>\
               <line count=\"{}\">{}</line><noiseAzimuthLut count=\"{}\">{}</noiseAzimuthLut>\
             </noiseAzimuthVector></noiseAzimuthVectorList>",
            num_bursts + 1,
            total_lines - 1,
            samples_per_burst - 1,
            az_lines.len(),
            az_lines.join(" "),
            az_luts.len(),
            az_luts.join(" "),
        );
        metadata_inner.push_str(&wrap_section("noise", sw, pol, &noise_payload));

        if include_rfi {
            let mut rfi_reports = String::new();
            for &(_, az_s, _) in burst_specs {
                rfi_reports.push_str(&format!(
                    "<rfiBurstReport><swath>{sw}</swath><azimuthTime>{az_s}</azimuthTime><inBandOutBandPowerRatio>0.01</inBandOutBandPowerRatio></rfiBurstReport>"
                ));
            }
            let rfi_payload = format!(
                "<adsHeader>\
                   <missionId>{platform}</missionId><productType>SLC</productType><polarisation>{pol}</polarisation>\
                   <mode>IW</mode><swath>{sw}</swath><startTime>{start_iso}</startTime><stopTime>{stop_iso}</stopTime>\
                   <absoluteOrbitNumber>{orbit}</absoluteOrbitNumber><missionDataTakeId>{datatake}</missionDataTakeId><imageNumber>009</imageNumber>\
                 </adsHeader>\
                 <rfiMitigationApplied>Never</rfiMitigationApplied>\
                 <rfiBurstReportList count=\"{num_bursts}\">{rfi_reports}</rfiBurstReportList>"
            );
            metadata_inner.push_str(&wrap_section("rfi", sw, pol, &rfi_payload));
        }
    }

    let platform_meta = if let Some(nssdc) = nssdc_override {
        format!(
            "<metadataObject ID=\"platform\"><metadataWrap><xmlData>\
             <safe:platform><safe:nssdcIdentifier>{nssdc}</safe:nssdcIdentifier></safe:platform>\
             </xmlData></metadataWrap></metadataObject>"
        )
    } else {
        String::new()
    };

    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <burst>\
           <manifest>\
             <metadataSection>\
               <metadataObject ID=\"processing\"><metadataWrap><xmlData>\
                 <safe:processing name=\"SLC Post Processing\"><safe:facility name=\"ASF\">\
                   <safe:software name=\"Sentinel-1 IPF\" version=\"{ipf_version}\"/>\
                 </safe:facility></safe:processing>\
               </xmlData></metadataWrap></metadataObject>\
               {platform_meta}\
             </metadataSection>\
           </manifest>\
           <metadata>{metadata_inner}</metadata>\
         </burst>"
    )
}

#[test]
fn real_asf_content_wrappers_hex_datatake_canonical_manifest_and_image_numbers() {
    let work = make_temp_dir("real_asf_content_wrappers");
    let out_parent = work.join("out");
    let rsr = 64_345_238.125_714_29_f64;
    let datatake: u32 = 447_139; // 0x06D2A3

    // Fail-closed 24-bit missionDataTakeId boundary check.
    let ts = UtcTimestamp::parse("2025-08-01T00:05:00.000000").unwrap();
    assert!(format_safe_dir_name(
        Platform::S1A,
        PolarizationClass::SdV,
        ts,
        ts,
        50000,
        MAX_MISSION_DATA_TAKE_ID + 1,
        0x1234,
    )
    .is_err());
    assert!(format_stream_stem(
        Platform::S1A,
        Subswath::IW1,
        Polarization::VV,
        ts,
        ts,
        50000,
        MAX_MISSION_DATA_TAKE_ID + 1,
        1,
    )
    .is_err());

    let pairs = [
        (Subswath::IW1, Polarization::VV),
        (Subswath::IW1, Polarization::VH),
        (Subswath::IW2, Polarization::VV),
        (Subswath::IW2, Polarization::VH),
    ];

    // Frame 1: real ASF `<tag><swath>..<polarisation>..<content><adsHeader>..</content></tag>`
    let xml1_path = work.join("asf_frame1.xml");
    let xml1 = build_real_asf_content_wrapped_xml(
        AsfContentWrapperMode::ContentDirectPayload,
        Platform::S1A,
        "003.71",
        None,
        &pairs,
        52000,
        datatake,
        8,
        8,
        0.005,
        rsr,
        &[(501, "2025-08-01T00:05:00.000000", 300.0)],
        &[
            ("2025-08-01T00:04:58.000000", 100.0),
            ("2025-08-01T00:05:01.000000", 110.0),
        ],
        true,
        "ASF_SRC_FRAME_1",
    );
    fs::write(&xml1_path, xml1).unwrap();

    // Frame 2: `<tag><swath>..<polarisation>..<content><tag><adsHeader>..</tag></content></tag>`
    let xml2_path = work.join("asf_frame2.xml");
    let xml2 = build_real_asf_content_wrapped_xml(
        AsfContentWrapperMode::ContentNestedTag,
        Platform::S1A,
        "003.71",
        None,
        &pairs,
        52000,
        datatake,
        8,
        8,
        0.005,
        rsr,
        &[(502, "2025-08-01T00:05:02.758000", 302.758)],
        &[
            ("2025-08-01T00:05:01.000000", 110.0), // duplicate across frame boundary
            ("2025-08-01T00:05:04.000000", 125.0),
        ],
        true,
        "ASF_SRC_FRAME_2",
    );
    fs::write(&xml2_path, xml2).unwrap();

    let mut all_bursts = Vec::new();
    for (idx, &(sw, pol)) in pairs.iter().enumerate() {
        let t1 = work.join(format!("b501_{sw}_{pol}.tiff"));
        let t2 = work.join(format!("b502_{sw}_{pol}.tiff"));
        write_synthetic_cint16_tiff(&t1, 8, 8, 10 + (idx as i16) * 5);
        write_synthetic_cint16_tiff(&t2, 8, 8, 30 + (idx as i16) * 5);

        all_bursts.push(
            parse_asf_burst_xml_file(
                &xml1_path,
                &t1,
                &XmlBurstSelector {
                    subswath: Some(sw),
                    polarization: Some(pol),
                    relative_burst_id: Some(501),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        all_bursts.push(
            parse_asf_burst_xml_file(
                &xml2_path,
                &t2,
                &XmlBurstSelector {
                    subswath: Some(sw),
                    polarization: Some(pol),
                    relative_burst_id: Some(502),
                    ..Default::default()
                },
            )
            .unwrap(),
        );
    }

    let plan = plan_burst_topology(all_bursts, &PlannerOptions::default()).unwrap();
    let report = assemble_safe_product(&plan, &out_parent, &AssembleOptions::default()).unwrap();

    // Hex missionDataTakeId in .SAFE dir (`_06D2A3_`) and lowercase in stream stems (`-06d2a3-`).
    assert!(
        report.safe_dir_name.contains("_06D2A3_"),
        "unexpected SAFE dir name: {}",
        report.safe_dir_name
    );
    assert_eq!(report.streams.len(), 4);

    let manifest_str = fs::read_to_string(report.safe_dir.join("manifest.safe")).unwrap();
    assert!(manifest_str.contains("xmlns:gx=\"http://www.google.com/kml/ext/2.2\""));
    assert!(manifest_str.contains("<s1sarl1:missionDataTakeID>447139</s1sarl1:missionDataTakeID>"));
    assert!(manifest_str
        .contains("<s1:ascendingNodeTime>2025-08-01T00:00:00.000000</s1:ascendingNodeTime>"));
    for canonical_rep in [
        "s1Level1MeasurementSchema",
        "s1Level1ProductSchema",
        "s1Level1CalibrationSchema",
        "s1Level1NoiseSchema",
        "s1Level1RfiSchema",
        "s1Level1MapOverlaySchema",
    ] {
        assert!(
            manifest_str.contains(canonical_rep),
            "missing canonical repID {canonical_rep}"
        );
    }
    assert!(manifest_str.contains(
        "unitType=\"Metadata Unit\" textInfo=\"Map Overlay KML\" repID=\"s1Level1MapOverlaySchema\""
    ));

    for (idx, stream) in report.streams.iter().enumerate() {
        let expected_img = format!("{:03}", idx + 1);
        assert!(stream.measurement_href.contains("-06d2a3-"));
        assert!(stream
            .measurement_href
            .ends_with(&format!("-{expected_img}.tiff")));

        for href in [
            stream.product_xml_href.as_str(),
            stream.calibration_xml_href.as_str(),
            stream.noise_xml_href.as_str(),
            stream.rfi_xml_href.as_deref().unwrap(),
        ] {
            let xml_raw = fs::read_to_string(report.safe_dir.join(&href[2..])).unwrap();
            assert!(
                !xml_raw.contains("<content>"),
                "{href} leaked ASF <content> wrapper"
            );
            assert!(
                !xml_raw.contains("source_filename"),
                "{href} leaked ASF source_filename"
            );
            let parsed = parse_xml_file(&report.safe_dir.join(&href[2..])).unwrap();
            assert!(
                parsed.child("swath").is_none(),
                "{href} leaked ASF <swath> sibling"
            );
            assert!(
                parsed.child("polarisation").is_none(),
                "{href} leaked ASF <polarisation> sibling"
            );
            let hdr = parsed.child("adsHeader").unwrap();
            assert_eq!(
                hdr.child_text("missionDataTakeId").as_deref(),
                Some("447139")
            );
            assert_eq!(
                hdr.child_text("imageNumber").as_deref(),
                Some(expected_img.as_str())
            );
        }

        // Verify cross-frame merged & deduplicated terrainHeightList (3 distinct timestamps)
        let prod = parse_xml_file(&report.safe_dir.join(&stream.product_xml_href[2..])).unwrap();
        let th_list = prod
            .child("generalAnnotation")
            .unwrap()
            .child("terrainHeightList")
            .unwrap();
        assert_eq!(th_list.attr("count"), Some("3"));
        assert_eq!(th_list.children_named("terrainHeight").count(), 3);
    }

    let verified = verify_safe_directory(&report.safe_dir).unwrap();
    assert_eq!(verified.verified_stream_count, 4);

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn rectangular_geogrid_bottom_extrapolation_range_lut_extension_and_s1d_nssdc() {
    let work = make_temp_dir("rect_geo_lut_s1d");
    let rsr = 64_345_238.125_714_29_f64;

    // Burst 0: L_orig=10, S_orig=8, shifted +2 samples (left-padded by 2 -> S_b=10, L_b=10)
    // Burst 1 (FINAL burst): L_orig=8 (< L_b=10!), S_orig=6, delta_s=0 (right-padded by 4 & bottom-padded by 2!)
    let xml0_path = work.join("s1d_b0.xml");
    let xml0 = build_real_asf_content_wrapped_xml(
        AsfContentWrapperMode::ContentDirectPayload,
        Platform::S1D,
        "003.90",
        None, // test default S1D NSSDC "2025-251A"
        &[(Subswath::IW1, Polarization::VV)],
        1500,
        0x01_2345,
        10,
        8,
        0.005 + 2.0 / rsr,
        rsr,
        &[(601, "2025-11-10T06:00:00.000000", 500.0)],
        &[("2025-11-10T06:00:00.000000", 50.0)],
        false,
        "S1D_F0",
    );
    fs::write(&xml0_path, xml0).unwrap();

    let xml1_path = work.join("s1d_b1.xml");
    let xml1 = build_real_asf_content_wrapped_xml(
        AsfContentWrapperMode::ContentDirectPayload,
        Platform::S1D,
        "003.90",
        None,
        &[(Subswath::IW1, Polarization::VV)],
        1500,
        0x01_2345,
        8,
        6,
        0.005,
        rsr,
        &[(602, "2025-11-10T06:00:02.758000", 502.758)],
        &[("2025-11-10T06:00:02.758000", 55.0)],
        false,
        "S1D_F1",
    );
    fs::write(&xml1_path, xml1).unwrap();

    let t0 = work.join("b601.tiff");
    let t1 = work.join("b602.tiff");
    write_synthetic_cint16_tiff(&t0, 8, 10, 15);
    write_synthetic_cint16_tiff(&t1, 6, 8, 25);

    let b0 = parse_asf_burst_xml_file(
        &xml0_path,
        &t0,
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(601),
            ..Default::default()
        },
    )
    .unwrap();
    let b1 = parse_asf_burst_xml_file(
        &xml1_path,
        &t1,
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(602),
            ..Default::default()
        },
    )
    .unwrap();

    let plan = plan_burst_topology(vec![b0, b1], &PlannerOptions::default()).unwrap();
    let report = assemble_safe_product(
        &plan,
        &work.join("out_default"),
        &AssembleOptions::default(),
    )
    .unwrap();

    // Sentinel-1D default NSSDC/COSPAR ID must be "2025-251A"
    let manifest_default = fs::read_to_string(report.safe_dir.join("manifest.safe")).unwrap();
    assert!(manifest_default.contains("<safe:nssdcIdentifier>2025-251A</safe:nssdcIdentifier>"));

    // Inspect rectangular (N+1) x M geolocationGrid (lines 0, 10, 20; pixels 0..=9; identical columns)
    let prod_xml = parse_xml_file(
        &report
            .safe_dir
            .join(&report.streams[0].product_xml_href[2..]),
    )
    .unwrap();
    let geo_pts: Vec<_> = prod_xml
        .child("geolocationGrid")
        .unwrap()
        .child("geolocationGridPointList")
        .unwrap()
        .children_named("geolocationGridPoint")
        .collect();
    let mut row0_px = Vec::new();
    let mut row10_px = Vec::new();
    let mut row20_px = Vec::new();
    let mut row10_lat0 = None;
    let mut row20_lat0 = None;
    let mut row20_az = None;
    let mut row10_az = None;
    let mut row20_srts = Vec::new();
    for pt in &geo_pts {
        let line: u64 = pt.child_text("line").unwrap().parse().unwrap();
        let px: u64 = pt.child_text("pixel").unwrap().parse().unwrap();
        let lat: f64 = pt.child_text("latitude").unwrap().parse().unwrap();
        let srt: f64 = pt.child_text("slantRangeTime").unwrap().parse().unwrap();
        let az = UtcTimestamp::parse(&pt.child_text("azimuthTime").unwrap()).unwrap();
        match line {
            0 => row0_px.push(px),
            10 => {
                row10_px.push(px);
                if px == 0 {
                    row10_lat0 = Some(lat);
                    row10_az = Some(az);
                }
            }
            20 => {
                row20_px.push(px);
                row20_srts.push(srt);
                if px == 0 {
                    row20_lat0 = Some(lat);
                    row20_az = Some(az);
                }
            }
            other => panic!("unexpected geolocationGrid line {other}"),
        }
    }
    assert_eq!(row0_px, row10_px);
    assert_eq!(row10_px, row20_px);
    assert_eq!(*row0_px.first().unwrap(), 0);
    assert_eq!(*row0_px.last().unwrap(), 9);
    // Bottom row extrapolated from L_orig=8 to L_b=10: lat(20) = 35.0 + 0.10 * (10/8) = 35.125 > 35.10
    assert!(row20_lat0.unwrap() > row10_lat0.unwrap() + 0.12);
    assert!(row20_az.unwrap() > row10_az.unwrap());
    assert!(row20_srts.last().unwrap() > row20_srts.first().unwrap());

    // Calibration & noise range <pixel> vectors must cover 0..=9 (clamped on left/right padded bursts)
    let cal_xml = parse_xml_file(
        &report
            .safe_dir
            .join(&report.streams[0].calibration_xml_href[2..]),
    )
    .unwrap();
    for cv in cal_xml
        .child("calibrationVectorList")
        .unwrap()
        .children_named("calibrationVector")
    {
        let px: Vec<u64> = cv
            .child_text("pixel")
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(*px.first().unwrap(), 0);
        assert_eq!(*px.last().unwrap(), 9);
        let sig_len = cv
            .child_text("sigmaNought")
            .unwrap()
            .split_whitespace()
            .count();
        assert_eq!(sig_len, px.len());
        assert_eq!(
            cv.child("pixel").unwrap().attr("count"),
            Some(px.len().to_string().as_str())
        );
    }
    let noise_xml =
        parse_xml_file(&report.safe_dir.join(&report.streams[0].noise_xml_href[2..])).unwrap();
    for nv in noise_xml
        .child("noiseRangeVectorList")
        .unwrap()
        .children_named("noiseRangeVector")
    {
        let px: Vec<u64> = nv
            .child_text("pixel")
            .unwrap()
            .split_whitespace()
            .map(|s| s.parse().unwrap())
            .collect();
        assert_eq!(*px.first().unwrap(), 0);
        assert_eq!(*px.last().unwrap(), 9);
        let lut_len = nv
            .child_text("noiseRangeLut")
            .unwrap()
            .split_whitespace()
            .count();
        assert_eq!(lut_len, px.len());
    }

    // Now verify source <safe:nssdcIdentifier> preservation when present in source <manifest>
    let xml_src_nssdc_path = work.join("s1d_src_nssdc.xml");
    let xml_src_nssdc = build_real_asf_content_wrapped_xml(
        AsfContentWrapperMode::ContentDirectPayload,
        Platform::S1D,
        "003.90",
        Some("2025-251A-SRC"),
        &[(Subswath::IW1, Polarization::VV)],
        1500,
        0x01_2345,
        8,
        8,
        0.005,
        rsr,
        &[(610, "2025-11-10T06:00:00.000000", 500.0)],
        &[("2025-11-10T06:00:00.000000", 50.0)],
        false,
        "S1D_SRC_NSSDC",
    );
    fs::write(&xml_src_nssdc_path, xml_src_nssdc).unwrap();
    let t_nssdc = work.join("b610.tiff");
    write_synthetic_cint16_tiff(&t_nssdc, 8, 8, 35);
    let b_nssdc = parse_asf_burst_xml_file(
        &xml_src_nssdc_path,
        &t_nssdc,
        &XmlBurstSelector {
            subswath: Some(Subswath::IW1),
            polarization: Some(Polarization::VV),
            relative_burst_id: Some(610),
            ..Default::default()
        },
    )
    .unwrap();
    let plan_nssdc = plan_burst_topology(vec![b_nssdc], &PlannerOptions::default()).unwrap();
    let report_nssdc = assemble_safe_product(
        &plan_nssdc,
        &work.join("out_src_nssdc"),
        &AssembleOptions::default(),
    )
    .unwrap();
    let manifest_nssdc = fs::read_to_string(report_nssdc.safe_dir.join("manifest.safe")).unwrap();
    assert!(manifest_nssdc.contains("<safe:nssdcIdentifier>2025-251A-SRC</safe:nssdcIdentifier>"));

    let _ = fs::remove_dir_all(&work);
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let ty = entry.file_type().unwrap();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &to);
        } else {
            fs::copy(entry.path(), to).unwrap();
        }
    }
}
