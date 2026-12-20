use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::manifest::{crc16_ccitt_false, validate_posix_relative_href};
use crate::tiff_io::TiffReader;
use crate::types::UtcTimestamp;
use crate::xml_reconstruct::{encode_lower_hex, parse_xml_file, parse_xml_str, XmlElement};

/// Summary returned after an independent fail-closed `.SAFE` directory verification succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeVerificationReport {
    pub safe_dir_name: String,
    pub manifest_crc16: u16,
    pub verified_file_count: usize,
    pub verified_stream_count: usize,
}

/// Independently re-opens a `.SAFE` directory from disk and verifies CRC-16, manifest
/// integrity, file sizes/MD5s, TIFF headers & burst byte offsets, and ESA PSD XML invariants.
pub fn verify_safe_directory(safe_dir: &Path) -> Result<SafeVerificationReport, S1SafeError> {
    let dir_name = safe_dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            S1SafeError::verify_failed(format!(
                "SAFE directory '{}' has no valid UTF-8 directory name",
                safe_dir.display()
            ))
        })?;
    verify_safe_directory_with_expected_name(safe_dir, dir_name)
}

/// Verifies a staged or published `.SAFE` directory against an expected `.SAFE` directory name
/// (allowing fail-closed verification inside a staging directory BEFORE atomic publish).
pub fn verify_safe_directory_with_expected_name(
    safe_dir: &Path,
    expected_safe_dir_name: &str,
) -> Result<SafeVerificationReport, S1SafeError> {
    if !safe_dir.is_dir() {
        return Err(S1SafeError::verify_failed(format!(
            "SAFE path '{}' is not a directory",
            safe_dir.display()
        )));
    }

    // 1. Validate `.SAFE` directory name CRC-16/CCITT-FALSE suffix against manifest.safe bytes.
    let expected_crc = parse_safe_dir_crc16(expected_safe_dir_name)?;
    let manifest_path = safe_dir.join("manifest.safe");
    let manifest_bytes = std::fs::read(&manifest_path).map_err(|e| {
        S1SafeError::verify_failed(format!(
            "failed to read manifest.safe '{}': {e}",
            manifest_path.display()
        ))
    })?;
    let actual_crc = crc16_ccitt_false(&manifest_bytes);
    if actual_crc != expected_crc {
        return Err(S1SafeError::verify_failed(format!(
            "manifest.safe CRC-16 mismatch: directory name '{expected_safe_dir_name}' declares {expected_crc:04X}, computed {actual_crc:04X}"
        )));
    }

    let manifest_str = std::str::from_utf8(&manifest_bytes).map_err(|e| {
        S1SafeError::verify_failed(format!("manifest.safe is not valid UTF-8: {e}"))
    })?;
    let manifest_xml = parse_xml_str(manifest_str, "manifest.safe")
        .map_err(|e| S1SafeError::verify_failed(format!("invalid manifest.safe XML: {e}")))?;

    // Verify 4-corner footprint in manifest.safe.
    verify_manifest_footprint(&manifest_xml)?;

    // 2. Verify informationPackageMap <-> dataObjectSection 1-to-1 consistency and every file's href/size/MD5.
    let data_section = manifest_xml
        .child("dataObjectSection")
        .ok_or_else(|| S1SafeError::verify_failed("manifest.safe missing <dataObjectSection>"))?;

    let mut data_objects: BTreeMap<String, String> = BTreeMap::new();
    let mut href_set: BTreeSet<String> = BTreeSet::new();
    let mut measurement_hrefs: Vec<String> = Vec::new();

    for dobj in data_section.children_named("dataObject") {
        let obj_id = dobj
            .attr("ID")
            .ok_or_else(|| S1SafeError::verify_failed("<dataObject> missing ID attribute"))?;
        let bs = dobj.child("byteStream").ok_or_else(|| {
            S1SafeError::verify_failed(format!("<dataObject ID='{obj_id}'> missing <byteStream>"))
        })?;
        let declared_size = bs
            .attr("size")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| {
                S1SafeError::verify_failed(format!(
                    "<dataObject ID='{obj_id}'> missing/invalid @size"
                ))
            })?;
        let loc = bs.child("fileLocation").ok_or_else(|| {
            S1SafeError::verify_failed(format!("<dataObject ID='{obj_id}'> missing <fileLocation>"))
        })?;
        let href = loc.attr("href").ok_or_else(|| {
            S1SafeError::verify_failed(format!(
                "<dataObject ID='{obj_id}'> missing <fileLocation @href>"
            ))
        })?;
        validate_posix_relative_href(href)?;

        let csum = bs.child("checksum").ok_or_else(|| {
            S1SafeError::verify_failed(format!("<dataObject ID='{obj_id}'> missing <checksum>"))
        })?;
        if csum.attr("checksumName") != Some("MD5") {
            return Err(S1SafeError::verify_failed(format!(
                "<dataObject ID='{obj_id}'> checksumName must be 'MD5'"
            )));
        }
        let declared_md5 = csum.text_content();
        if declared_md5.len() != 32
            || !declared_md5
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(S1SafeError::verify_failed(format!(
                "<dataObject ID='{obj_id}'> invalid MD5 checksum '{declared_md5}'"
            )));
        }

        let rel_path = &href[2..];
        let full_path = safe_dir.join(rel_path);
        if !full_path.is_file() {
            return Err(S1SafeError::verify_failed(format!(
                "manifest href '{href}' does not exist on disk at '{}'",
                full_path.display()
            )));
        }

        let (actual_size, actual_md5) = compute_file_size_and_md5(&full_path)?;
        if actual_size != declared_size {
            return Err(S1SafeError::verify_failed(format!(
                "size mismatch for '{href}': manifest declares {declared_size} bytes, disk has {actual_size} bytes"
            )));
        }
        if actual_md5 != declared_md5 {
            return Err(S1SafeError::verify_failed(format!(
                "MD5 mismatch for '{href}': manifest declares {declared_md5}, disk has {actual_md5}"
            )));
        }

        if data_objects
            .insert(obj_id.to_string(), href.to_string())
            .is_some()
        {
            return Err(S1SafeError::verify_failed(format!(
                "duplicate <dataObject ID='{obj_id}'> in manifest.safe"
            )));
        }
        href_set.insert(href.to_string());
        if rel_path.starts_with("measurement/") && rel_path.ends_with(".tiff") {
            measurement_hrefs.push(href.to_string());
        }
    }

    if data_objects.is_empty() {
        return Err(S1SafeError::verify_failed(
            "manifest.safe <dataObjectSection> is empty",
        ));
    }

    // Verify informationPackageMap references match dataObjectSection 1-to-1.
    let ipm = manifest_xml.child("informationPackageMap").ok_or_else(|| {
        S1SafeError::verify_failed("manifest.safe missing <informationPackageMap>")
    })?;
    let mut ptr_nodes = Vec::new();
    ipm.collect_subtrees("dataObjectPointer", &mut ptr_nodes);
    let mut referenced_ids: BTreeSet<String> = BTreeSet::new();
    for ptr in ptr_nodes {
        let id = ptr.attr("dataObjectID").ok_or_else(|| {
            S1SafeError::verify_failed("<dataObjectPointer> missing dataObjectID")
        })?;
        if !data_objects.contains_key(id) {
            return Err(S1SafeError::verify_failed(format!(
                "dangling dataObjectPointer '{id}' in informationPackageMap"
            )));
        }
        referenced_ids.insert(id.to_string());
    }
    if referenced_ids.len() != data_objects.len() {
        return Err(S1SafeError::verify_failed(format!(
            "informationPackageMap references {} data objects, but dataObjectSection has {}",
            referenced_ids.len(),
            data_objects.len()
        )));
    }

    if measurement_hrefs.is_empty() {
        return Err(S1SafeError::verify_failed(
            "manifest.safe contains no measurement/*.tiff files",
        ));
    }

    // 3 & 4. Verify every measurement TIFF + sibling product/calibration/noise/rfi XMLs.
    for meas_href in &measurement_hrefs {
        let meas_rel = &meas_href[2..];
        let stem = meas_rel
            .strip_prefix("measurement/")
            .and_then(|s| s.strip_suffix(".tiff"))
            .ok_or_else(|| {
                S1SafeError::verify_failed(format!("invalid measurement href '{meas_href}'"))
            })?;

        let tiff_path = safe_dir.join(meas_rel);
        let reader = TiffReader::open(&tiff_path).map_err(|e| {
            S1SafeError::verify_failed(format!(
                "failed to open measurement TIFF '{meas_href}': {e}"
            ))
        })?;
        let tiff_meta = reader.metadata();
        if tiff_meta.compression != 1
            || tiff_meta.sample_format != [5]
            || tiff_meta.bits_per_sample != [32]
            || tiff_meta.samples_per_pixel != 1
            || tiff_meta.rows_per_strip != 1
        {
            return Err(S1SafeError::verify_failed(format!(
                "measurement TIFF '{meas_href}' violates ESA CInt16 uncompressed spec: compression={}, sample_format={:?}, bits_per_sample={:?}, samples_per_pixel={}, rows_per_strip={}",
                tiff_meta.compression,
                tiff_meta.sample_format,
                tiff_meta.bits_per_sample,
                tiff_meta.samples_per_pixel,
                tiff_meta.rows_per_strip
            )));
        }

        let prod_href = format!("./annotation/{stem}.xml");
        let cal_href = format!("./annotation/calibration/calibration-{stem}.xml");
        let noise_href = format!("./annotation/calibration/noise-{stem}.xml");
        let rfi_href = format!("./annotation/rfi/rfi-{stem}.xml");

        for req_href in [&prod_href, &cal_href, &noise_href] {
            if !href_set.contains(req_href) {
                return Err(S1SafeError::verify_failed(format!(
                    "missing required sibling annotation '{req_href}' in manifest.safe"
                )));
            }
        }

        let prod_xml = parse_xml_file(&safe_dir.join(&prod_href[2..])).map_err(|e| {
            S1SafeError::verify_failed(format!("failed to parse '{prod_href}': {e}"))
        })?;
        let cal_xml = parse_xml_file(&safe_dir.join(&cal_href[2..])).map_err(|e| {
            S1SafeError::verify_failed(format!("failed to parse '{cal_href}': {e}"))
        })?;
        let noise_xml = parse_xml_file(&safe_dir.join(&noise_href[2..])).map_err(|e| {
            S1SafeError::verify_failed(format!("failed to parse '{noise_href}': {e}"))
        })?;

        let (prod_start, prod_stop) =
            verify_product_xml_and_tiff(&prod_xml, &prod_href, tiff_meta)?;
        verify_sibling_ads_times(&cal_xml, &cal_href, &prod_start, &prod_stop)?;
        verify_sibling_ads_times(&noise_xml, &noise_href, &prod_start, &prod_stop)?;
        verify_calibration_xml(&cal_xml, &cal_href)?;

        if href_set.contains(&rfi_href) {
            let rfi_xml = parse_xml_file(&safe_dir.join(&rfi_href[2..])).map_err(|e| {
                S1SafeError::verify_failed(format!("failed to parse '{rfi_href}': {e}"))
            })?;
            verify_sibling_ads_times(&rfi_xml, &rfi_href, &prod_start, &prod_stop)?;
        }
    }

    Ok(SafeVerificationReport {
        safe_dir_name: expected_safe_dir_name.to_string(),
        manifest_crc16: actual_crc,
        verified_file_count: data_objects.len(),
        verified_stream_count: measurement_hrefs.len(),
    })
}

fn parse_safe_dir_crc16(name: &str) -> Result<u16, S1SafeError> {
    let stem = name.strip_suffix(".SAFE").ok_or_else(|| {
        S1SafeError::verify_failed(format!("SAFE directory '{name}' must end with '.SAFE'"))
    })?;
    let (_, crc_hex) = stem.rsplit_once('_').ok_or_else(|| {
        S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' missing '_XXXX.SAFE' suffix"
        ))
    })?;
    if crc_hex.len() != 4 || !crc_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' has invalid 4-hex CRC16 suffix '{crc_hex}'"
        )));
    }
    u16::from_str_radix(crc_hex, 16).map_err(|_| {
        S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' CRC16 suffix '{crc_hex}' is not valid hex"
        ))
    })
}

fn compute_file_size_and_md5(path: &Path) -> Result<(u64, String), S1SafeError> {
    let mut file = File::open(path).map_err(|e| {
        S1SafeError::verify_failed(format!("open '{}' for checksum: {e}", path.display()))
    })?;
    let mut hasher = Md5::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(|e| {
            S1SafeError::verify_failed(format!("read '{}' for checksum: {e}", path.display()))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((total, encode_lower_hex(&hasher.finalize())))
}

fn verify_manifest_footprint(manifest_xml: &XmlElement) -> Result<(), S1SafeError> {
    let coords = manifest_xml
        .find_descendant("footPrint")
        .and_then(|fp| fp.child_text("coordinates"))
        .ok_or_else(|| {
            S1SafeError::verify_failed("manifest.safe missing <footPrint>/<gml:coordinates>")
        })?;
    let tokens: Vec<&str> = coords.split_whitespace().collect();
    if tokens.len() != 4 {
        return Err(S1SafeError::verify_failed(format!(
            "manifest.safe footprint must have 4 corner coordinates, got {}",
            tokens.len()
        )));
    }
    for tok in tokens {
        let (lat_s, lon_s) = tok.split_once(',').ok_or_else(|| {
            S1SafeError::verify_failed(format!("invalid footprint coordinate pair '{tok}'"))
        })?;
        let lat: f64 = lat_s.parse().map_err(|_| {
            S1SafeError::verify_failed(format!("invalid footprint latitude '{lat_s}'"))
        })?;
        let lon: f64 = lon_s.parse().map_err(|_| {
            S1SafeError::verify_failed(format!("invalid footprint longitude '{lon_s}'"))
        })?;
        if !lat.is_finite() || !lon.is_finite() {
            return Err(S1SafeError::verify_failed(format!(
                "non-finite footprint coordinate '{tok}'"
            )));
        }
    }
    Ok(())
}

fn verify_product_xml_and_tiff(
    prod: &XmlElement,
    href: &str,
    tiff_meta: &crate::tiff_io::TiffMetadata,
) -> Result<(String, String), S1SafeError> {
    let hdr = prod
        .child("adsHeader")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing <adsHeader>")))?;
    let start_time = hdr.child_text("startTime").ok_or_else(|| {
        S1SafeError::verify_failed(format!("{href}: missing adsHeader/startTime"))
    })?;
    let stop_time = hdr
        .child_text("stopTime")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing adsHeader/stopTime")))?;

    let img_info = prod
        .child("imageAnnotation")
        .and_then(|ia| ia.child("imageInformation"))
        .ok_or_else(|| {
            S1SafeError::verify_failed(format!("{href}: missing imageAnnotation/imageInformation"))
        })?;
    let num_lines = img_info
        .child_text("numberOfLines")
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: invalid numberOfLines")))?;
    let num_samples = img_info
        .child_text("numberOfSamples")
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: invalid numberOfSamples")))?;

    let st = prod
        .child("swathTiming")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing <swathTiming>")))?;
    let l_b = st
        .child_text("linesPerBurst")
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: invalid linesPerBurst")))?;
    let s_b = st
        .child_text("samplesPerBurst")
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: invalid samplesPerBurst")))?;

    let burst_list = st
        .child("burstList")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing <burstList>")))?;
    let bursts: Vec<&XmlElement> = burst_list.children_named("burst").collect();
    let declared_burst_count = burst_list
        .attr("count")
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: invalid burstList/@count")))?;
    if bursts.is_empty() || bursts.len() != declared_burst_count {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: burstList count mismatch (attr={declared_burst_count}, actual={})",
            bursts.len()
        )));
    }

    let n_u32 = u32::try_from(bursts.len())
        .map_err(|_| S1SafeError::verify_failed(format!("{href}: burst count overflow")))?;
    let expected_lines = n_u32
        .checked_mul(l_b)
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: N * L_b overflow")))?;
    if num_lines != expected_lines || num_samples != s_b {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: imageInformation ({num_samples}x{num_lines}) != N*L_b ({s_b}x{expected_lines})"
        )));
    }
    if tiff_meta.width != s_b || tiff_meta.height != expected_lines {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: TIFF dimensions ({}x{}) != XML ({s_b}x{expected_lines})",
            tiff_meta.width, tiff_meta.height
        )));
    }

    let burst_bytes = u64::from(l_b) * u64::from(s_b) * 4;
    let first_strip_off = *tiff_meta.strip_offsets.first().unwrap_or(&0);
    for (k, b) in bursts.iter().enumerate() {
        let byte_offset = b
            .child_text("byteOffset")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| {
                S1SafeError::verify_failed(format!("{href}: burst[{k}] missing/invalid byteOffset"))
            })?;
        let end = byte_offset.checked_add(burst_bytes).ok_or_else(|| {
            S1SafeError::verify_failed(format!("{href}: burst[{k}] offset overflow"))
        })?;
        if byte_offset < first_strip_off || end > tiff_meta.file_size_bytes {
            return Err(S1SafeError::verify_failed(format!(
                "{href}: burst[{k}] byteOffset={byte_offset} + {burst_bytes} exceeds TIFF size {}",
                tiff_meta.file_size_bytes
            )));
        }
    }

    // Verify orbitList strictly monotonic & duplicate-free.
    let ga = prod.child("generalAnnotation").ok_or_else(|| {
        S1SafeError::verify_failed(format!("{href}: missing <generalAnnotation>"))
    })?;
    let orbit_list = ga
        .child("orbitList")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing <orbitList>")))?;
    verify_strictly_monotonic_timestamps(
        orbit_list,
        "orbit",
        "time",
        &format!("{href}/orbitList"),
        true,
    )?;

    if let Some(att_list) = ga.child("attitudeList") {
        verify_strictly_monotonic_timestamps(
            att_list,
            "attitude",
            "time",
            &format!("{href}/attitudeList"),
            false,
        )?;
    }

    // Verify geolocationGridPointList has strictly (N + 1) lines and sorted (line ASC, pixel ASC).
    let geo_list = prod
        .child("geolocationGrid")
        .and_then(|gg| gg.child("geolocationGridPointList"))
        .ok_or_else(|| {
            S1SafeError::verify_failed(format!(
                "{href}: missing geolocationGrid/geolocationGridPointList"
            ))
        })?;
    let geo_pts: Vec<&XmlElement> = geo_list.children_named("geolocationGridPoint").collect();
    let declared_geo_cnt = geo_list
        .attr("count")
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or_else(|| {
            S1SafeError::verify_failed(format!("{href}: invalid geolocationGridPointList/@count"))
        })?;
    if geo_pts.len() != declared_geo_cnt {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: geolocationGridPointList count mismatch (attr={declared_geo_cnt}, actual={})",
            geo_pts.len()
        )));
    }
    let mut distinct_lines: BTreeSet<u64> = BTreeSet::new();
    let mut prev_key: Option<(u64, u64)> = None;
    for pt in geo_pts {
        let line = pt
            .child_text("line")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: invalid geo point line")))?;
        let pixel = pt
            .child_text("pixel")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| {
                S1SafeError::verify_failed(format!("{href}: invalid geo point pixel"))
            })?;
        if let Some(prev) = prev_key {
            if (line, pixel) <= prev {
                return Err(S1SafeError::verify_failed(format!(
                    "{href}: geolocationGridPointList not strictly sorted/deduped: {:?} -> ({line}, {pixel})",
                    prev
                )));
            }
        }
        prev_key = Some((line, pixel));
        distinct_lines.insert(line);
    }
    let expected_geo_lines = bursts.len() + 1;
    if distinct_lines.len() != expected_geo_lines {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: geolocationGrid has {} distinct lines, expected N+1={expected_geo_lines}",
            distinct_lines.len()
        )));
    }

    Ok((start_time, stop_time))
}

fn verify_strictly_monotonic_timestamps(
    list: &XmlElement,
    item_tag: &str,
    time_tag: &str,
    context: &str,
    require_non_empty: bool,
) -> Result<(), S1SafeError> {
    let items: Vec<&XmlElement> = list.children_named(item_tag).collect();
    if let Some(cnt_s) = list.attr("count") {
        let cnt = cnt_s.parse::<usize>().map_err(|_| {
            S1SafeError::verify_failed(format!("{context}: invalid @count '{cnt_s}'"))
        })?;
        if cnt != items.len() {
            return Err(S1SafeError::verify_failed(format!(
                "{context}: @count={cnt} != actual {}",
                items.len()
            )));
        }
    }
    if require_non_empty && items.is_empty() {
        return Err(S1SafeError::verify_failed(format!(
            "{context}: list is empty"
        )));
    }
    let mut prev_micros: Option<i64> = None;
    for item in items {
        let raw = item.child_text(time_tag).ok_or_else(|| {
            S1SafeError::verify_failed(format!("{context}: <{item_tag}> missing <{time_tag}>"))
        })?;
        let ts = UtcTimestamp::parse(&raw).map_err(|e| {
            S1SafeError::verify_failed(format!("{context}: invalid timestamp '{raw}': {e}"))
        })?;
        let micros = ts.epoch_micros();
        if let Some(prev) = prev_micros {
            if micros <= prev {
                return Err(S1SafeError::verify_failed(format!(
                    "{context}: non-monotonic or duplicate timestamp '{raw}'"
                )));
            }
        }
        prev_micros = Some(micros);
    }
    Ok(())
}

fn verify_sibling_ads_times(
    xml: &XmlElement,
    href: &str,
    expected_start: &str,
    expected_stop: &str,
) -> Result<(), S1SafeError> {
    let hdr = xml
        .child("adsHeader")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing <adsHeader>")))?;
    let start = hdr.child_text("startTime").unwrap_or_default();
    let stop = hdr.child_text("stopTime").unwrap_or_default();
    if start != expected_start || stop != expected_stop {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: adsHeader startTime/stopTime ({start}..{stop}) mismatches product ({expected_start}..{expected_stop})"
        )));
    }
    Ok(())
}

fn verify_calibration_xml(cal: &XmlElement, href: &str) -> Result<(), S1SafeError> {
    let list = cal.child("calibrationVectorList").ok_or_else(|| {
        S1SafeError::verify_failed(format!("{href}: missing <calibrationVectorList>"))
    })?;
    let items: Vec<&XmlElement> = list.children_named("calibrationVector").collect();
    if let Some(cnt_s) = list.attr("count") {
        let cnt = cnt_s.parse::<usize>().map_err(|_| {
            S1SafeError::verify_failed(format!("{href}: invalid calibrationVectorList/@count"))
        })?;
        if cnt != items.len() {
            return Err(S1SafeError::verify_failed(format!(
                "{href}: calibrationVectorList @count={cnt} != actual {}",
                items.len()
            )));
        }
    }
    let mut prev_line: Option<u64> = None;
    for item in items {
        let line = item
            .child_text("line")
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(|| {
                S1SafeError::verify_failed(format!("{href}: calibrationVector missing <line>"))
            })?;
        if let Some(prev) = prev_line {
            if line <= prev {
                return Err(S1SafeError::verify_failed(format!(
                    "{href}: calibrationVectorList non-monotonic or duplicate line {prev} -> {line}"
                )));
            }
        }
        prev_line = Some(line);
    }
    Ok(())
}
