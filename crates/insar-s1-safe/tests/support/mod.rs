//! Shared synthetic S1 SLC-BURST fixture builders for the `insar-s1-safe`
//! integration tests. Everything here writes into a private temp directory and
//! never touches real user data.
#![allow(dead_code)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use insar_s1_safe::{
    MeasurementTiffSpec, MeasurementTiffWriter, Platform, Polarization, Subswath, UtcTimestamp,
};
use md5::{Digest, Md5};

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn make_temp_dir(label: &str) -> PathBuf {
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

pub fn write_synthetic_cint16_tiff(path: &Path, width: u32, height: u32, seed: i16) {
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
pub enum NoiseSchemaKind {
    PreIpf290Legacy,
    Ipf290PlusRangeAzimuth,
}

#[allow(clippy::too_many_arguments)]
pub fn build_synthetic_asf_xml(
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

pub fn md5_hex_bytes(bytes: &[u8]) -> String {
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
