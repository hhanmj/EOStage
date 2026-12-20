use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::manifest::{
    crc16_ccitt_false, validate_posix_relative_href, xfdu_version_for_polarization_class,
    MAX_MISSION_DATA_TAKE_ID,
};
use crate::tiff_io::TiffReader;
use crate::types::{Polarization, PolarizationClass, UtcTimestamp};
use crate::xml_reconstruct::{encode_lower_hex, parse_xml_file, parse_xml_str, XmlElement};

/// Summary returned after an independent fail-closed `.SAFE` directory verification succeeds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeVerificationReport {
    pub safe_dir_name: String,
    pub manifest_crc16: u16,
    pub verified_file_count: usize,
    pub verified_stream_count: usize,
}

struct DataObjectInfo {
    href: String,
    mime_type: String,
    rep_id: Option<String>,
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

    // 1. Validate `.SAFE` directory name polarization class, hex missionDataTakeId & CRC-16/CCITT-FALSE suffix.
    let (dir_pol_class, dir_datatake_id, expected_crc) =
        parse_safe_dir_name_fields(expected_safe_dir_name)?;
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

    // Verify required KML extension namespace on <xfdu:XFDU>.
    if manifest_xml.attr("xmlns:gx") != Some("http://www.google.com/kml/ext/2.2") {
        return Err(S1SafeError::verify_failed(
            "manifest.safe <xfdu:XFDU> missing xmlns:gx='http://www.google.com/kml/ext/2.2'",
        ));
    }

    // Verify <xfdu:XFDU version="..."> matches the product's PolarizationClass (iwsp vs iwdp)
    // and that manifest <transmitterReceiverPolarisation> entries agree with the directory class.
    let manifest_pols: BTreeSet<Polarization> = manifest_xml
        .find_descendant("standAloneProductInformation")
        .map(|gpi| {
            gpi.children_named("transmitterReceiverPolarisation")
                .map(|el| Polarization::parse(&el.text_content()))
                .collect::<Result<BTreeSet<_>, _>>()
        })
        .transpose()
        .map_err(|e| {
            S1SafeError::verify_failed(format!(
                "manifest.safe invalid <transmitterReceiverPolarisation>: {e}"
            ))
        })?
        .unwrap_or_default();
    if manifest_pols.is_empty() {
        return Err(S1SafeError::verify_failed(
            "manifest.safe missing <s1sarl1:transmitterReceiverPolarisation>",
        ));
    }
    let manifest_pol_class =
        PolarizationClass::from_polarizations(manifest_pols.iter()).map_err(|e| {
            S1SafeError::verify_failed(format!(
                "manifest.safe polarizations do not form a valid PolarizationClass: {e}"
            ))
        })?;
    if manifest_pol_class != dir_pol_class {
        return Err(S1SafeError::verify_failed(format!(
            "polarization class mismatch: .SAFE directory declares {dir_pol_class}, manifest.safe polarizations decode to {manifest_pol_class}"
        )));
    }
    let expected_xfdu_version = xfdu_version_for_polarization_class(manifest_pol_class);
    if manifest_xml.attr("version") != Some(expected_xfdu_version) {
        return Err(S1SafeError::verify_failed(format!(
            "manifest.safe <xfdu:XFDU version={:?}> mismatches PolarizationClass {manifest_pol_class} (expected '{expected_xfdu_version}')",
            manifest_xml.attr("version")
        )));
    }

    // Cross-check decimal <s1sarl1:missionDataTakeID> against .SAFE directory 6-hex field.
    let manifest_dt_raw = manifest_xml
        .find_descendant("missionDataTakeID")
        .map(|el| el.text_content())
        .ok_or_else(|| {
            S1SafeError::verify_failed("manifest.safe missing <s1sarl1:missionDataTakeID>")
        })?;
    let manifest_dt: u32 = manifest_dt_raw.parse().map_err(|_| {
        S1SafeError::verify_failed(format!(
            "manifest.safe <missionDataTakeID> '{manifest_dt_raw}' is not valid decimal"
        ))
    })?;
    if manifest_dt > MAX_MISSION_DATA_TAKE_ID {
        return Err(S1SafeError::verify_failed(format!(
            "manifest.safe <missionDataTakeID> {manifest_dt} exceeds 24-bit ESA PSD limit"
        )));
    }
    if manifest_dt != dir_datatake_id {
        return Err(S1SafeError::verify_failed(format!(
            "missionDataTakeID mismatch: .SAFE directory hex decodes to {dir_datatake_id} (0x{dir_datatake_id:06X}), manifest.safe declares {manifest_dt}"
        )));
    }

    // Verify 4-corner footprint in manifest.safe.
    verify_manifest_footprint(&manifest_xml)?;

    // Collect metadataSection REP schemas and per-annotation DMD pointers.
    let meta_section = manifest_xml
        .child("metadataSection")
        .ok_or_else(|| S1SafeError::verify_failed("manifest.safe missing <metadataSection>"))?;
    let mut rep_ids: BTreeSet<String> = BTreeSet::new();
    let mut annotation_dmds: BTreeMap<String, String> = BTreeMap::new();
    for mobj in meta_section.children_named("metadataObject") {
        let Some(id) = mobj.attr("ID") else {
            continue;
        };
        match mobj.attr("category") {
            Some("REP") => {
                rep_ids.insert(id.to_string());
            }
            Some("DMD") if mobj.attr("classification") == Some("DESCRIPTION") => {
                if let Some(ptr) = mobj.child("dataObjectPointer") {
                    let target_id = ptr.attr("dataObjectID").ok_or_else(|| {
                        S1SafeError::verify_failed(format!(
                            "<metadataObject ID='{id}'> <dataObjectPointer> missing dataObjectID"
                        ))
                    })?;
                    if annotation_dmds
                        .insert(id.to_string(), target_id.to_string())
                        .is_some()
                    {
                        return Err(S1SafeError::verify_failed(format!(
                            "duplicate annotation DMD <metadataObject ID='{id}'> in manifest.safe"
                        )));
                    }
                }
            }
            _ => {}
        }
    }

    // 2. Verify dataObjectSection and every file's href/size/MD5.
    let data_section = manifest_xml
        .child("dataObjectSection")
        .ok_or_else(|| S1SafeError::verify_failed("manifest.safe missing <dataObjectSection>"))?;

    let mut data_objects: BTreeMap<String, DataObjectInfo> = BTreeMap::new();
    let mut href_set: BTreeSet<String> = BTreeSet::new();
    let mut measurement_hrefs: Vec<String> = Vec::new();

    for dobj in data_section.children_named("dataObject") {
        let obj_id = dobj
            .attr("ID")
            .ok_or_else(|| S1SafeError::verify_failed("<dataObject> missing ID attribute"))?;
        let rep_id = dobj.attr("repID").map(str::to_string);
        if let Some(ref rid) = rep_id {
            if !rep_ids.contains(rid) {
                return Err(S1SafeError::verify_failed(format!(
                    "<dataObject ID='{obj_id}'> references undefined repID '{rid}'"
                )));
            }
        }
        let bs = dobj.child("byteStream").ok_or_else(|| {
            S1SafeError::verify_failed(format!("<dataObject ID='{obj_id}'> missing <byteStream>"))
        })?;
        let mime_type = bs
            .attr("mimeType")
            .ok_or_else(|| {
                S1SafeError::verify_failed(format!(
                    "<dataObject ID='{obj_id}'> missing <byteStream @mimeType>"
                ))
            })?
            .to_string();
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
            .insert(
                obj_id.to_string(),
                DataObjectInfo {
                    href: href.to_string(),
                    mime_type,
                    rep_id,
                },
            )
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

    // Verify all annotation DMD pointers resolve to real data objects.
    for (dmd_id, target_obj_id) in &annotation_dmds {
        if !data_objects.contains_key(target_obj_id) {
            return Err(S1SafeError::verify_failed(format!(
                "annotation DMD '{dmd_id}' points to unknown dataObjectID '{target_obj_id}'"
            )));
        }
    }

    // Verify informationPackageMap references match dataObjectSection 1-to-1,
    // enforce canonical unitType / repID / mimeType, and collect Measurement Data Unit dmdID linkage.
    let ipm = manifest_xml.child("informationPackageMap").ok_or_else(|| {
        S1SafeError::verify_failed("manifest.safe missing <informationPackageMap>")
    })?;
    let root_cu = ipm.child("contentUnit").ok_or_else(|| {
        S1SafeError::verify_failed("manifest.safe <informationPackageMap> missing root contentUnit")
    })?;

    let mut referenced_ids: BTreeSet<String> = BTreeSet::new();
    let mut measurement_dmd_hrefs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for cu in root_cu.children_named("contentUnit") {
        let ptr = cu.child("dataObjectPointer").ok_or_else(|| {
            S1SafeError::verify_failed("child <contentUnit> missing <dataObjectPointer>")
        })?;
        let obj_id = ptr.attr("dataObjectID").ok_or_else(|| {
            S1SafeError::verify_failed("<dataObjectPointer> missing dataObjectID")
        })?;
        let info = data_objects.get(obj_id).ok_or_else(|| {
            S1SafeError::verify_failed(format!(
                "dangling dataObjectPointer '{obj_id}' in informationPackageMap"
            ))
        })?;
        if !referenced_ids.insert(obj_id.to_string()) {
            return Err(S1SafeError::verify_failed(format!(
                "duplicate dataObjectPointer '{obj_id}' in informationPackageMap"
            )));
        }

        let unit_type = cu.attr("unitType").unwrap_or("");
        let cu_rep_id = cu.attr("repID");
        if cu_rep_id != info.rep_id.as_deref() {
            return Err(S1SafeError::verify_failed(format!(
                "repID mismatch for '{obj_id}': contentUnit has {:?}, dataObject has {:?}",
                cu_rep_id, info.rep_id
            )));
        }
        if let Some(rid) = cu_rep_id {
            if !rep_ids.contains(rid) {
                return Err(S1SafeError::verify_failed(format!(
                    "contentUnit for '{obj_id}' references undefined repID '{rid}'"
                )));
            }
        }

        let rel = &info.href[2..];
        let (expected_unit_type, expected_rep_id, expected_mime) =
            if rel.starts_with("measurement/") && rel.ends_with(".tiff") {
                (
                    "Measurement Data Unit",
                    "s1Level1MeasurementSchema",
                    Some("application/octet-stream"),
                )
            } else if rel.starts_with("annotation/calibration/calibration-") {
                (
                    "Metadata Unit",
                    "s1Level1CalibrationSchema",
                    Some("text/xml"),
                )
            } else if rel.starts_with("annotation/calibration/noise-") {
                ("Metadata Unit", "s1Level1NoiseSchema", Some("text/xml"))
            } else if rel.starts_with("annotation/rfi/rfi-") {
                ("Metadata Unit", "s1Level1RfiSchema", Some("text/xml"))
            } else if rel.starts_with("annotation/") && rel.ends_with(".xml") {
                ("Metadata Unit", "s1Level1ProductSchema", Some("text/xml"))
            } else if rel == "preview/map-overlay.kml" {
                (
                    "Metadata Unit",
                    "s1Level1MapOverlaySchema",
                    Some("text/xml"),
                )
            } else {
                return Err(S1SafeError::verify_failed(format!(
                    "unexpected file path '{}' in manifest.safe",
                    info.href
                )));
            };

        if unit_type != expected_unit_type {
            return Err(S1SafeError::verify_failed(format!(
                "contentUnit for '{}' has unitType '{unit_type}', expected '{expected_unit_type}'",
                info.href
            )));
        }
        if cu_rep_id != Some(expected_rep_id) {
            return Err(S1SafeError::verify_failed(format!(
                "contentUnit for '{}' has repID {:?}, expected '{expected_rep_id}'",
                info.href, cu_rep_id
            )));
        }
        if let Some(exp_mime) = expected_mime {
            if info.mime_type != exp_mime {
                return Err(S1SafeError::verify_failed(format!(
                    "dataObject for '{}' has mimeType '{}', expected '{exp_mime}'",
                    info.href, info.mime_type
                )));
            }
        }

        if expected_unit_type == "Measurement Data Unit" {
            let dmd_raw = cu.attr("dmdID").ok_or_else(|| {
                S1SafeError::verify_failed(format!(
                    "Measurement Data Unit '{}' missing required dmdID attribute",
                    info.href
                ))
            })?;
            let mut linked_hrefs = BTreeSet::new();
            for dmd_id in dmd_raw.split_whitespace() {
                let target_obj_id = annotation_dmds.get(dmd_id).ok_or_else(|| {
                    S1SafeError::verify_failed(format!(
                        "Measurement Data Unit '{}' references unknown annotation DMD '{dmd_id}'",
                        info.href
                    ))
                })?;
                let target_info = data_objects.get(target_obj_id).ok_or_else(|| {
                    S1SafeError::verify_failed(format!(
                        "annotation DMD '{dmd_id}' points to missing dataObject '{target_obj_id}'"
                    ))
                })?;
                linked_hrefs.insert(target_info.href.clone());
            }
            if linked_hrefs.is_empty() {
                return Err(S1SafeError::verify_failed(format!(
                    "Measurement Data Unit '{}' has empty dmdID attribute",
                    info.href
                )));
            }
            measurement_dmd_hrefs.insert(info.href.clone(), linked_hrefs);
        } else if cu.attr("dmdID").is_some() {
            return Err(S1SafeError::verify_failed(format!(
                "Metadata Unit '{}' must not carry a dmdID attribute",
                info.href
            )));
        }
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

        let (stem_datatake_id, expected_img_num) = parse_stream_stem_fields(stem)?;
        if stem_datatake_id != dir_datatake_id {
            return Err(S1SafeError::verify_failed(format!(
                "stream stem '{stem}' hex missionDataTakeId ({stem_datatake_id}) mismatches .SAFE directory ({dir_datatake_id})"
            )));
        }
        let expected_img_num_str = format!("{expected_img_num:03}");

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

        let has_rfi = href_set.contains(&rfi_href);
        let mut expected_linked =
            BTreeSet::from([prod_href.clone(), cal_href.clone(), noise_href.clone()]);
        if has_rfi {
            expected_linked.insert(rfi_href.clone());
        }
        let actual_linked = measurement_dmd_hrefs.get(meas_href).ok_or_else(|| {
            S1SafeError::verify_failed(format!(
                "Measurement Data Unit '{meas_href}' missing annotation DMD linkage"
            ))
        })?;
        if actual_linked != &expected_linked {
            return Err(S1SafeError::verify_failed(format!(
                "Measurement Data Unit '{meas_href}' dmdID linkage {:?} does not match sibling annotations {:?}",
                actual_linked, expected_linked
            )));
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

        let (prod_start, prod_stop, s_b) = verify_product_xml_and_tiff(
            &prod_xml,
            &prod_href,
            tiff_meta,
            dir_datatake_id,
            &expected_img_num_str,
        )?;
        verify_sibling_ads_header(
            &cal_xml,
            &cal_href,
            &prod_start,
            &prod_stop,
            dir_datatake_id,
            &expected_img_num_str,
        )?;
        verify_sibling_ads_header(
            &noise_xml,
            &noise_href,
            &prod_start,
            &prod_stop,
            dir_datatake_id,
            &expected_img_num_str,
        )?;
        verify_calibration_xml(&cal_xml, &cal_href, s_b)?;
        verify_noise_xml(&noise_xml, &noise_href, s_b)?;

        if has_rfi {
            let rfi_xml = parse_xml_file(&safe_dir.join(&rfi_href[2..])).map_err(|e| {
                S1SafeError::verify_failed(format!("failed to parse '{rfi_href}': {e}"))
            })?;
            verify_sibling_ads_header(
                &rfi_xml,
                &rfi_href,
                &prod_start,
                &prod_stop,
                dir_datatake_id,
                &expected_img_num_str,
            )?;
        }
    }

    Ok(SafeVerificationReport {
        safe_dir_name: expected_safe_dir_name.to_string(),
        manifest_crc16: actual_crc,
        verified_file_count: data_objects.len(),
        verified_stream_count: measurement_hrefs.len(),
    })
}

fn parse_safe_dir_name_fields(name: &str) -> Result<(PolarizationClass, u32, u16), S1SafeError> {
    let stem = name.strip_suffix(".SAFE").ok_or_else(|| {
        S1SafeError::verify_failed(format!("SAFE directory '{name}' must end with '.SAFE'"))
    })?;
    let pol_class = if stem.contains("_IW_SLC__1SSV_") {
        PolarizationClass::SsV
    } else if stem.contains("_IW_SLC__1SSH_") {
        PolarizationClass::SsH
    } else if stem.contains("_IW_SLC__1SDV_") {
        PolarizationClass::SdV
    } else if stem.contains("_IW_SLC__1SDH_") {
        PolarizationClass::SdH
    } else {
        return Err(S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' missing valid IW SLC polarization class (1SSV/1SSH/1SDV/1SDH)"
        )));
    };
    let (prefix, crc_hex) = stem.rsplit_once('_').ok_or_else(|| {
        S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' missing '_XXXX.SAFE' suffix"
        ))
    })?;
    if crc_hex.len() != 4 || !crc_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' has invalid 4-hex CRC16 suffix '{crc_hex}'"
        )));
    }
    let crc = u16::from_str_radix(crc_hex, 16).map_err(|_| {
        S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' CRC16 suffix '{crc_hex}' is not valid hex"
        ))
    })?;

    let (_, dt_hex) = prefix.rsplit_once('_').ok_or_else(|| {
        S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' missing '_XXXXXX' missionDataTakeId hex field"
        ))
    })?;
    if dt_hex.len() != 6
        || !dt_hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
    {
        return Err(S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' missionDataTakeId '{dt_hex}' must be 6 uppercase hex digits"
        )));
    }
    let datatake = u32::from_str_radix(dt_hex, 16).map_err(|_| {
        S1SafeError::verify_failed(format!(
            "SAFE directory '{name}' missionDataTakeId '{dt_hex}' is not valid hex"
        ))
    })?;
    Ok((pol_class, datatake, crc))
}

fn parse_stream_stem_fields(stem: &str) -> Result<(u32, u16), S1SafeError> {
    let (prefix, img_str) = stem.rsplit_once('-').ok_or_else(|| {
        S1SafeError::verify_failed(format!("stream stem '{stem}' missing '-nnn' imageNumber"))
    })?;
    if img_str.len() != 3 || !img_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(S1SafeError::verify_failed(format!(
            "stream stem '{stem}' imageNumber '{img_str}' must be 3 decimal digits"
        )));
    }
    let img_num: u16 = img_str.parse().map_err(|_| {
        S1SafeError::verify_failed(format!(
            "stream stem '{stem}' invalid imageNumber '{img_str}'"
        ))
    })?;

    let (_, dt_hex) = prefix.rsplit_once('-').ok_or_else(|| {
        S1SafeError::verify_failed(format!(
            "stream stem '{stem}' missing '-xxxxxx' missionDataTakeId hex field"
        ))
    })?;
    if dt_hex.len() != 6
        || !dt_hex
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(S1SafeError::verify_failed(format!(
            "stream stem '{stem}' missionDataTakeId '{dt_hex}' must be 6 lowercase hex digits"
        )));
    }
    let datatake = u32::from_str_radix(dt_hex, 16).map_err(|_| {
        S1SafeError::verify_failed(format!(
            "stream stem '{stem}' missionDataTakeId '{dt_hex}' is not valid hex"
        ))
    })?;
    Ok((datatake, img_num))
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

fn verify_ads_header_identity(
    hdr: &XmlElement,
    href: &str,
    expected_datatake_id: u32,
    expected_img_num: &str,
) -> Result<(), S1SafeError> {
    let dt_raw = hdr.child_text("missionDataTakeId").ok_or_else(|| {
        S1SafeError::verify_failed(format!("{href}: missing adsHeader/missionDataTakeId"))
    })?;
    let dt: u32 = dt_raw.parse().map_err(|_| {
        S1SafeError::verify_failed(format!(
            "{href}: adsHeader/missionDataTakeId '{dt_raw}' is not valid decimal"
        ))
    })?;
    if dt != expected_datatake_id {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: adsHeader/missionDataTakeId {dt} mismatches .SAFE/stem ({expected_datatake_id})"
        )));
    }
    let img_num = hdr.child_text("imageNumber").ok_or_else(|| {
        S1SafeError::verify_failed(format!("{href}: missing adsHeader/imageNumber"))
    })?;
    if img_num != expected_img_num {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: adsHeader/imageNumber '{img_num}' mismatches filename stem '{expected_img_num}'"
        )));
    }
    Ok(())
}

fn verify_product_xml_and_tiff(
    prod: &XmlElement,
    href: &str,
    tiff_meta: &crate::tiff_io::TiffMetadata,
    expected_datatake_id: u32,
    expected_img_num: &str,
) -> Result<(String, String, u32), S1SafeError> {
    let hdr = prod
        .child("adsHeader")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing <adsHeader>")))?;
    let start_time = hdr.child_text("startTime").ok_or_else(|| {
        S1SafeError::verify_failed(format!("{href}: missing adsHeader/startTime"))
    })?;
    let stop_time = hdr
        .child_text("stopTime")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{href}: missing adsHeader/stopTime")))?;
    verify_ads_header_identity(hdr, href, expected_datatake_id, expected_img_num)?;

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
    if s_b < 2 {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: samplesPerBurst={s_b} must be >= 2"
        )));
    }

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

    // Verify geolocationGridPointList is strictly rectangular (N + 1) x M with pixel[0]==0,
    // pixel[M-1]==S_b-1, identical column vector across all rows, and exact line indices k*L_b.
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
    let mut rows: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    let mut prev_key: Option<(u64, u64)> = None;
    for pt in &geo_pts {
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
        let az_raw = pt.child_text("azimuthTime").ok_or_else(|| {
            S1SafeError::verify_failed(format!("{href}: geo point missing azimuthTime"))
        })?;
        UtcTimestamp::parse(&az_raw).map_err(|e| {
            S1SafeError::verify_failed(format!(
                "{href}: invalid geo point azimuthTime '{az_raw}': {e}"
            ))
        })?;
        let srt = pt
            .child_text("slantRangeTime")
            .and_then(|s| s.parse::<f64>().ok())
            .ok_or_else(|| {
                S1SafeError::verify_failed(format!("{href}: invalid geo point slantRangeTime"))
            })?;
        if !srt.is_finite() {
            return Err(S1SafeError::verify_failed(format!(
                "{href}: non-finite geo point slantRangeTime"
            )));
        }
        if let Some(prev) = prev_key {
            if (line, pixel) <= prev {
                return Err(S1SafeError::verify_failed(format!(
                    "{href}: geolocationGridPointList not strictly sorted/deduped: {:?} -> ({line}, {pixel})",
                    prev
                )));
            }
        }
        prev_key = Some((line, pixel));
        rows.entry(line).or_default().push(pixel);
    }

    let expected_geo_lines: Vec<u64> = (0..=bursts.len())
        .map(|k| (k as u64) * u64::from(l_b))
        .collect();
    let actual_geo_lines: Vec<u64> = rows.keys().copied().collect();
    if actual_geo_lines != expected_geo_lines {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: geolocationGrid lines {:?} != expected {:?}",
            actual_geo_lines, expected_geo_lines
        )));
    }

    let expected_last_px = u64::from(s_b - 1);
    let mut reference_cols: Option<&[u64]> = None;
    for (line, cols) in &rows {
        if cols.len() < 2 {
            return Err(S1SafeError::verify_failed(format!(
                "{href}: geolocationGrid row line={line} has fewer than 2 columns"
            )));
        }
        if cols[0] != 0 || cols[cols.len() - 1] != expected_last_px {
            return Err(S1SafeError::verify_failed(format!(
                "{href}: geolocationGrid row line={line} pixel span [{}..={}] must cover [0..={expected_last_px}]",
                cols[0],
                cols[cols.len() - 1]
            )));
        }
        if let Some(ref_cols) = reference_cols {
            if cols.as_slice() != ref_cols {
                return Err(S1SafeError::verify_failed(format!(
                    "{href}: non-rectangular geolocationGrid at line={line}: columns {:?} != {:?}",
                    cols, ref_cols
                )));
            }
        } else {
            reference_cols = Some(cols.as_slice());
        }
    }

    if let Some(tiepoints) = &tiff_meta.model_tiepoints {
        let expected_tp_len = geo_pts.len() * 6;
        if tiepoints.len() != expected_tp_len {
            return Err(S1SafeError::verify_failed(format!(
                "{href}: TIFF ModelTiepointTag has {} values, expected {} (6 * {} geolocationGrid points)",
                tiepoints.len(),
                expected_tp_len,
                geo_pts.len()
            )));
        }
    }

    Ok((start_time, stop_time, s_b))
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

fn verify_sibling_ads_header(
    xml: &XmlElement,
    href: &str,
    expected_start: &str,
    expected_stop: &str,
    expected_datatake_id: u32,
    expected_img_num: &str,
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
    verify_ads_header_identity(hdr, href, expected_datatake_id, expected_img_num)?;
    Ok(())
}

fn verify_pixel_vector_coverage(
    item: &XmlElement,
    context: &str,
    samples_per_burst: u32,
    lut_tags: &[&str],
) -> Result<(), S1SafeError> {
    let px_el = item
        .child("pixel")
        .ok_or_else(|| S1SafeError::verify_failed(format!("{context}: missing <pixel>")))?;
    let pixels: Vec<u64> = px_el
        .text_content()
        .split_whitespace()
        .map(|tok| {
            tok.parse::<u64>().map_err(|_| {
                S1SafeError::verify_failed(format!("{context}: invalid pixel value '{tok}'"))
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if pixels.is_empty() {
        return Err(S1SafeError::verify_failed(format!(
            "{context}: empty <pixel> vector"
        )));
    }
    if let Some(cnt_s) = px_el.attr("count") {
        let cnt = cnt_s.parse::<usize>().map_err(|_| {
            S1SafeError::verify_failed(format!("{context}: invalid pixel/@count '{cnt_s}'"))
        })?;
        if cnt != pixels.len() {
            return Err(S1SafeError::verify_failed(format!(
                "{context}: pixel/@count={cnt} != actual {}",
                pixels.len()
            )));
        }
    }
    let expected_last = u64::from(samples_per_burst.saturating_sub(1));
    if pixels[0] != 0 || pixels[pixels.len() - 1] != expected_last {
        return Err(S1SafeError::verify_failed(format!(
            "{context}: <pixel> span [{}..={}] must cover [0..={expected_last}]",
            pixels[0],
            pixels[pixels.len() - 1]
        )));
    }
    for win in pixels.windows(2) {
        if win[1] <= win[0] {
            return Err(S1SafeError::verify_failed(format!(
                "{context}: <pixel> vector is not strictly increasing ({} -> {})",
                win[0], win[1]
            )));
        }
    }
    for &lut_tag in lut_tags {
        if let Some(lut_el) = item.child(lut_tag) {
            let vals_len = lut_el.text_content().split_whitespace().count();
            if vals_len != pixels.len() {
                return Err(S1SafeError::verify_failed(format!(
                    "{context}: <{lut_tag}> length {vals_len} != <pixel> length {}",
                    pixels.len()
                )));
            }
            if let Some(cnt_s) = lut_el.attr("count") {
                let cnt = cnt_s.parse::<usize>().map_err(|_| {
                    S1SafeError::verify_failed(format!(
                        "{context}: invalid {lut_tag}/@count '{cnt_s}'"
                    ))
                })?;
                if cnt != vals_len {
                    return Err(S1SafeError::verify_failed(format!(
                        "{context}: {lut_tag}/@count={cnt} != actual {vals_len}"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn verify_calibration_xml(
    cal: &XmlElement,
    href: &str,
    samples_per_burst: u32,
) -> Result<(), S1SafeError> {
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
    for (idx, item) in items.iter().enumerate() {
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
        verify_pixel_vector_coverage(
            item,
            &format!("{href}/calibrationVector[{idx}]"),
            samples_per_burst,
            &["sigmaNought", "betaNought", "gamma", "dn"],
        )?;
    }
    Ok(())
}

fn verify_noise_xml(
    noise: &XmlElement,
    href: &str,
    samples_per_burst: u32,
) -> Result<(), S1SafeError> {
    let mut found_range_list = false;
    for (list_tag, item_tag, lut_tag) in [
        ("noiseVectorList", "noiseVector", "noiseLut"),
        ("noiseRangeVectorList", "noiseRangeVector", "noiseRangeLut"),
    ] {
        if let Some(list) = noise.child(list_tag) {
            found_range_list = true;
            let items: Vec<&XmlElement> = list.children_named(item_tag).collect();
            if let Some(cnt_s) = list.attr("count") {
                let cnt = cnt_s.parse::<usize>().map_err(|_| {
                    S1SafeError::verify_failed(format!("{href}: invalid {list_tag}/@count"))
                })?;
                if cnt != items.len() {
                    return Err(S1SafeError::verify_failed(format!(
                        "{href}: {list_tag} @count={cnt} != actual {}",
                        items.len()
                    )));
                }
            }
            let mut prev_line: Option<u64> = None;
            for (idx, item) in items.iter().enumerate() {
                let line = item
                    .child_text("line")
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or_else(|| {
                        S1SafeError::verify_failed(format!("{href}: {item_tag} missing <line>"))
                    })?;
                if let Some(prev) = prev_line {
                    if line <= prev {
                        return Err(S1SafeError::verify_failed(format!(
                            "{href}: {list_tag} non-monotonic or duplicate line {prev} -> {line}"
                        )));
                    }
                }
                prev_line = Some(line);
                verify_pixel_vector_coverage(
                    item,
                    &format!("{href}/{item_tag}[{idx}]"),
                    samples_per_burst,
                    &[lut_tag],
                )?;
            }
        }
    }
    if !found_range_list {
        return Err(S1SafeError::verify_failed(format!(
            "{href}: missing <noiseVectorList> or <noiseRangeVectorList>"
        )));
    }
    Ok(())
}
