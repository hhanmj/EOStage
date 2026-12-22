use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::types::{
    PassDirection, Platform, Polarization, PolarizationClass, Subswath, UtcTimestamp,
};
use crate::xml_reconstruct::{RemappedGeoGridPoint, SourceIpfSoftware, XmlElement};

/// Computes exact **CRC-16/CCITT-FALSE** (`poly=0x1021, init=0xFFFF, refIn=false, refOut=false, xorOut=0x0000`).
///
/// Standard check vector: `crc16_ccitt_false(b"123456789") == 0x29B1`.
pub fn crc16_ccitt_false(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// ESA Sentinel-1 PSD 24-bit maximum `missionDataTakeId` (6-digit hex `FFFFFF`).
pub const MAX_MISSION_DATA_TAKE_ID: u32 = 0xFF_FFFF;

fn validate_mission_data_take_id(mission_data_take_id: u32) -> Result<(), S1SafeError> {
    if mission_data_take_id > MAX_MISSION_DATA_TAKE_ID {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "mission_data_take_id".to_string(),
            value: mission_data_take_id.to_string(),
            reason: format!(
                "exceeds ESA PSD 24-bit limit 0x{MAX_MISSION_DATA_TAKE_ID:06X} ({MAX_MISSION_DATA_TAKE_ID})"
            ),
        });
    }
    Ok(())
}

/// Formats the canonical ESA Sentinel-1 `.SAFE` directory name with 6-digit uppercase hex
/// `missionDataTakeId` and exact CRC-16/CCITT-FALSE suffix.
pub fn format_safe_dir_name(
    platform: Platform,
    polarization_class: PolarizationClass,
    start_time: UtcTimestamp,
    stop_time: UtcTimestamp,
    absolute_orbit: u32,
    mission_data_take_id: u32,
    crc16: u16,
) -> Result<String, S1SafeError> {
    validate_mission_data_take_id(mission_data_take_id)?;
    Ok(format!(
        "{}_IW_SLC__{}_{}_{}_{:06}_{:06X}_{:04X}.SAFE",
        platform.as_str(),
        polarization_class.as_str(),
        start_time.format_compact_utc(),
        stop_time.format_compact_utc(),
        absolute_orbit,
        mission_data_take_id,
        crc16
    ))
}

/// Formats the canonical lowercase stem shared by a stream's measurement TIFF and annotation XMLs,
/// using 6-digit lowercase hex `missionDataTakeId`.
#[allow(clippy::too_many_arguments)]
pub fn format_stream_stem(
    platform: Platform,
    subswath: Subswath,
    polarization: Polarization,
    start_time: UtcTimestamp,
    stop_time: UtcTimestamp,
    absolute_orbit: u32,
    mission_data_take_id: u32,
    image_number: u16,
) -> Result<String, S1SafeError> {
    validate_mission_data_take_id(mission_data_take_id)?;
    Ok(format!(
        "{}-{}-slc-{}-{}-{}-{:06}-{:06x}-{:03}",
        platform.lower_str(),
        subswath.lower_str(),
        polarization.lower_str(),
        start_time.format_compact_utc().to_ascii_lowercase(),
        stop_time.format_compact_utc().to_ascii_lowercase(),
        absolute_orbit,
        mission_data_take_id,
        image_number
    ))
}

/// True 4-corner geographic footprint ordered clockwise/counter-clockwise per ESA PSD:
/// `(top_left, top_right, bottom_right, bottom_left)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FootprintCorners {
    /// `(lat, lon)` of near-range first line.
    pub top_left: (f64, f64),
    /// `(lat, lon)` of far-range first line.
    pub top_right: (f64, f64),
    /// `(lat, lon)` of far-range last line.
    pub bottom_right: (f64, f64),
    /// `(lat, lon)` of near-range last line.
    pub bottom_left: (f64, f64),
}

impl FootprintCorners {
    /// Formats as ESA GML `<gml:coordinates>`: `lat1,lon1 lat2,lon2 lat3,lon3 lat4,lon4`.
    pub fn to_gml_coordinates(&self) -> String {
        format!(
            "{:.6},{:.6} {:.6},{:.6} {:.6},{:.6} {:.6},{:.6}",
            self.top_left.0,
            self.top_left.1,
            self.top_right.0,
            self.top_right.1,
            self.bottom_right.0,
            self.bottom_right.1,
            self.bottom_left.0,
            self.bottom_left.1
        )
    }

    /// Formats as KML `<gx:LatLonQuad><coordinates>`: `lon1,lat1 lon2,lat2 lon3,lat3 lon4,lat4`.
    pub fn to_kml_coordinates(&self) -> String {
        format!(
            "{:.6},{:.6} {:.6},{:.6} {:.6},{:.6} {:.6},{:.6}",
            self.top_left.1,
            self.top_left.0,
            self.top_right.1,
            self.top_right.0,
            self.bottom_right.1,
            self.bottom_right.0,
            self.bottom_left.1,
            self.bottom_left.0
        )
    }
}

/// Computes the 4-corner product footprint from all emitted streams' remapped geolocation grids.
pub fn compute_product_footprint(
    streams: &[(Subswath, &[RemappedGeoGridPoint])],
) -> Result<FootprintCorners, S1SafeError> {
    if streams.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }

    let min_sw = streams
        .iter()
        .map(|(sw, _)| *sw)
        .min()
        .ok_or(S1SafeError::EmptyInput)?;
    let max_sw = streams
        .iter()
        .map(|(sw, _)| *sw)
        .max()
        .ok_or(S1SafeError::EmptyInput)?;

    let left_pts: Vec<&RemappedGeoGridPoint> = streams
        .iter()
        .filter(|(sw, _)| *sw == min_sw)
        .flat_map(|(_, pts)| pts.iter())
        .collect();
    let right_pts: Vec<&RemappedGeoGridPoint> = streams
        .iter()
        .filter(|(sw, _)| *sw == max_sw)
        .flat_map(|(_, pts)| pts.iter())
        .collect();

    if left_pts.is_empty() || right_pts.is_empty() {
        return Err(S1SafeError::MissingRequiredMetadata {
            field: "geolocationGridPointList".to_string(),
        });
    }

    let left_min_line = left_pts.iter().map(|p| p.line).min().unwrap();
    let left_max_line = left_pts.iter().map(|p| p.line).max().unwrap();
    let right_min_line = right_pts.iter().map(|p| p.line).min().unwrap();
    let right_max_line = right_pts.iter().map(|p| p.line).max().unwrap();

    let tl = left_pts
        .iter()
        .filter(|p| p.line == left_min_line)
        .min_by_key(|p| p.pixel)
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "footprint top_left".to_string(),
        })?;
    let tr = right_pts
        .iter()
        .filter(|p| p.line == right_min_line)
        .max_by_key(|p| p.pixel)
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "footprint top_right".to_string(),
        })?;
    let br = right_pts
        .iter()
        .filter(|p| p.line == right_max_line)
        .max_by_key(|p| p.pixel)
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "footprint bottom_right".to_string(),
        })?;
    let bl = left_pts
        .iter()
        .filter(|p| p.line == left_max_line)
        .min_by_key(|p| p.pixel)
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "footprint bottom_left".to_string(),
        })?;

    Ok(FootprintCorners {
        top_left: (tl.latitude, tl.longitude),
        top_right: (tr.latitude, tr.longitude),
        bottom_right: (br.latitude, br.longitude),
        bottom_left: (bl.latitude, bl.longitude),
    })
}

/// Generates `preview/map-overlay.kml` bytes (UTF-8, LF `\n`) from the exact 4-corner footprint.
pub fn build_map_overlay_kml_bytes(
    product_label: &str,
    corners: &FootprintCorners,
) -> Result<Vec<u8>, S1SafeError> {
    let mut kml = XmlElement::new("kml");
    kml.set_attr("xmlns", "http://www.opengis.net/kml/2.2");
    kml.set_attr("xmlns:gx", "http://www.google.com/kml/ext/2.2");

    let mut doc = XmlElement::new("Document");
    doc.set_child_text("name", product_label);

    let mut overlay = XmlElement::new("GroundOverlay");
    overlay.set_child_text("name", "Sentinel-1 Footprint Overlay");

    let mut quad = XmlElement::new("gx:LatLonQuad");
    quad.set_child_text("coordinates", corners.to_kml_coordinates());
    overlay.push_child(quad);

    doc.push_child(overlay);
    kml.push_child(doc);
    kml.to_xml_bytes()
}

/// Manifest file entry for one emitted file inside the `.SAFE` directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFileEntry {
    pub object_id: String,
    pub mime_type: String,
    pub href: String,
    pub size_bytes: u64,
    pub md5_hex: String,
    pub unit_type: String,
    pub text_info: String,
    pub rep_id: Option<String>,
    /// Per-unit `dmdID` references (carried on `Measurement Data Unit`s; empty on `Metadata Unit`s).
    pub dmd_ids: Vec<String>,
    /// Optional DMD `<metadataObject ID="...">` emitted in `<metadataSection>` pointing to `object_id`.
    pub annotation_dmd_id: Option<String>,
}

/// Complete specification for generating `manifest.safe`.
#[derive(Debug, Clone, PartialEq)]
pub struct ManifestSpec {
    pub platform: Platform,
    pub nssdc_identifier: Option<String>,
    pub polarization_class: PolarizationClass,
    pub emitted_subswaths: BTreeSet<Subswath>,
    pub emitted_polarizations: BTreeSet<Polarization>,
    pub pass_direction: PassDirection,
    pub start_time: UtcTimestamp,
    pub stop_time: UtcTimestamp,
    pub ascending_node_time: Option<UtcTimestamp>,
    pub absolute_orbit_start: u32,
    pub absolute_orbit_stop: u32,
    pub relative_orbit_start: Option<u32>,
    pub relative_orbit_stop: Option<u32>,
    pub cycle_number: Option<u32>,
    pub mission_data_take_id: u32,
    pub ipf_software: SourceIpfSoftware,
    pub footprint: FootprintCorners,
    pub files: Vec<ManifestFileEntry>,
}

/// Validates that a manifest `href` is a strict POSIX relative path (`./...`, no `\`, no `..`).
pub fn validate_posix_relative_href(href: &str) -> Result<(), S1SafeError> {
    if !href.starts_with("./") {
        return Err(S1SafeError::verify_failed(format!(
            "manifest href '{href}' must be a POSIX relative path starting with './'"
        )));
    }
    if href.contains('\\') {
        return Err(S1SafeError::verify_failed(format!(
            "manifest href '{href}' contains forbidden backslash '\\'"
        )));
    }
    let rel = &href[2..];
    if rel.is_empty() || rel.starts_with('/') {
        return Err(S1SafeError::verify_failed(format!(
            "manifest href '{href}' must not be empty or absolute"
        )));
    }
    for segment in rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(S1SafeError::verify_failed(format!(
                "manifest href '{href}' contains invalid path segment '{segment}'"
            )));
        }
    }
    Ok(())
}

/// Returns the ESA PSD `<xfdu:XFDU version="...">` profile matching the product's polarization class:
/// `.../iwsp` for single-polarization (`1SSV`/`1SSH`) and `.../iwdp` for dual-polarization (`1SDV`/`1SDH`).
pub fn xfdu_version_for_polarization_class(class: PolarizationClass) -> &'static str {
    match class {
        PolarizationClass::SsV | PolarizationClass::SsH => {
            "esa/safe/sentinel-1.0/sentinel-1/sar/level-1/slc/standard/iwsp"
        }
        PolarizationClass::SdV | PolarizationClass::SdH => {
            "esa/safe/sentinel-1.0/sentinel-1/sar/level-1/slc/standard/iwdp"
        }
    }
}

/// Builds complete ESA PSD `manifest.safe` bytes (UTF-8, LF `\n`) with zero dangling references.
pub fn build_manifest_safe_bytes(spec: &ManifestSpec) -> Result<Vec<u8>, S1SafeError> {
    if spec.emitted_subswaths.is_empty()
        || spec.emitted_polarizations.is_empty()
        || spec.files.is_empty()
    {
        return Err(S1SafeError::EmptyInput);
    }

    validate_mission_data_take_id(spec.mission_data_take_id)?;

    // Validate polarization class synchronization before emitting XML.
    let expected_class = PolarizationClass::from_polarizations(spec.emitted_polarizations.iter())?;
    if expected_class != spec.polarization_class {
        return Err(S1SafeError::IncompatibleBurstGroup {
            field: "polarization_class".to_string(),
            expected: expected_class.to_string(),
            actual: spec.polarization_class.to_string(),
        });
    }

    for entry in &spec.files {
        validate_posix_relative_href(&entry.href)?;
        if entry.md5_hex.len() != 32
            || !entry
                .md5_hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "md5_hex".to_string(),
                value: entry.md5_hex.clone(),
                reason: "expected 32-char lowercase hex MD5".to_string(),
            });
        }
    }

    let mut xfdu = XmlElement::new("xfdu:XFDU");
    xfdu.set_attr(
        "version",
        xfdu_version_for_polarization_class(spec.polarization_class),
    );
    xfdu.set_attr("xmlns:xfdu", "urn:ccsds:schema:xfdu:1");
    xfdu.set_attr("xmlns:safe", "http://www.esa.int/safe/sentinel-1.0");
    xfdu.set_attr(
        "xmlns:s1",
        "http://www.esa.int/safe/sentinel-1.0/sentinel-1",
    );
    xfdu.set_attr(
        "xmlns:s1sarl1",
        "http://www.esa.int/safe/sentinel-1.0/sentinel-1/sar/level-1",
    );
    xfdu.set_attr("xmlns:gml", "http://www.opengis.net/gml");
    xfdu.set_attr("xmlns:gx", "http://www.google.com/kml/ext/2.2");

    let common_dmd = "acquisitionPeriod platform measurementOrbitReference measurementFrameSet generalProductInformation";

    // 1. informationPackageMap (1-to-1 with dataObjectSection)
    let mut ipm = XmlElement::new("informationPackageMap");
    let mut root_unit = XmlElement::new("xfdu:contentUnit");
    root_unit.set_attr("unitType", "SAFE Archive Information Package");
    root_unit.set_attr("textInfo", "SENTINEL-1 IW Level-1 SLC Product");
    root_unit.set_attr("dmdID", common_dmd);
    root_unit.set_attr("pdiID", "processing");

    for entry in &spec.files {
        let mut cu = XmlElement::new("xfdu:contentUnit");
        cu.set_attr("unitType", &entry.unit_type);
        cu.set_attr("textInfo", &entry.text_info);
        if !entry.dmd_ids.is_empty() {
            cu.set_attr("dmdID", entry.dmd_ids.join(" "));
        }
        if let Some(rep_id) = &entry.rep_id {
            cu.set_attr("repID", rep_id);
        }
        let mut ptr = XmlElement::new("dataObjectPointer");
        ptr.set_attr("dataObjectID", &entry.object_id);
        cu.push_child(ptr);
        root_unit.push_child(cu);
    }
    ipm.push_child(root_unit);
    xfdu.push_child(ipm);

    // 2. metadataSection
    let mut meta_section = XmlElement::new("metadataSection");

    // 2a. processing (preserving real Sentinel-1 IPF software version)
    meta_section.push_child(build_processing_metadata_object(
        &spec.ipf_software,
        spec.start_time,
        spec.stop_time,
    ));

    // 2b. acquisitionPeriod
    meta_section.push_child(build_acquisition_period_metadata_object(
        spec.start_time,
        spec.stop_time,
    ));

    // 2c. platform (swaths pruned to ONLY emitted subswaths)
    meta_section.push_child(build_platform_metadata_object(
        spec.platform,
        spec.nssdc_identifier.as_deref(),
        &spec.emitted_subswaths,
    ));

    // 2d. generalProductInformation (polarizations synced with polarization_class)
    meta_section.push_child(build_general_product_info_metadata_object(
        &spec.emitted_polarizations,
        spec.mission_data_take_id,
    ));

    // 2e. measurementOrbitReference
    meta_section.push_child(build_orbit_reference_metadata_object(spec));

    // 2f. measurementFrameSet (4-corner GML footprint)
    meta_section.push_child(build_frame_set_metadata_object(&spec.footprint));

    // 2g. Per-annotation DMD entries linking Measurement Data Units to their sibling XMLs
    for entry in &spec.files {
        if let Some(dmd_id) = &entry.annotation_dmd_id {
            let mut dmd_obj = XmlElement::new("metadataObject");
            dmd_obj.set_attr("ID", dmd_id);
            dmd_obj.set_attr("classification", "DESCRIPTION");
            dmd_obj.set_attr("category", "DMD");
            let mut ptr = XmlElement::new("dataObjectPointer");
            ptr.set_attr("dataObjectID", &entry.object_id);
            dmd_obj.push_child(ptr);
            meta_section.push_child(dmd_obj);
        }
    }

    // 2h. Representation metadata objects referenced by repID (zero dangling IDs)
    let mut emitted_rep_ids: BTreeSet<&str> = BTreeSet::new();
    for entry in &spec.files {
        if let Some(rep_id) = entry.rep_id.as_deref() {
            if emitted_rep_ids.insert(rep_id) {
                let mut rep_obj = XmlElement::new("metadataObject");
                rep_obj.set_attr("ID", rep_id);
                rep_obj.set_attr("classification", "SYNTAX");
                rep_obj.set_attr("category", "REP");
                let mut wrap = XmlElement::new("metadataWrap");
                wrap.set_attr("mimeType", &entry.mime_type);
                wrap.set_attr("vocabularyName", "SAFE");
                wrap.set_attr("textInfo", &entry.text_info);
                let mut xml_data = XmlElement::new("xmlData");
                let mut desc = XmlElement::with_text("safe:representation", &entry.mime_type);
                desc.set_attr("id", rep_id);
                xml_data.push_child(desc);
                wrap.push_child(xml_data);
                rep_obj.push_child(wrap);
                meta_section.push_child(rep_obj);
            }
        }
    }

    xfdu.push_child(meta_section);

    // 3. dataObjectSection
    let mut data_section = XmlElement::new("dataObjectSection");
    for entry in &spec.files {
        let mut dobj = XmlElement::new("dataObject");
        dobj.set_attr("ID", &entry.object_id);
        if let Some(rep_id) = &entry.rep_id {
            dobj.set_attr("repID", rep_id);
        }

        let mut bs = XmlElement::new("byteStream");
        bs.set_attr("mimeType", &entry.mime_type);
        bs.set_attr("size", entry.size_bytes.to_string());

        let mut loc = XmlElement::new("fileLocation");
        loc.set_attr("locatorType", "URL");
        loc.set_attr("href", &entry.href);
        bs.push_child(loc);

        let mut csum = XmlElement::with_text("checksum", &entry.md5_hex);
        csum.set_attr("checksumName", "MD5");
        bs.push_child(csum);

        dobj.push_child(bs);
        data_section.push_child(dobj);
    }
    xfdu.push_child(data_section);

    xfdu.to_xml_bytes()
}

fn wrap_dmd_metadata_object(
    id: &str,
    classification: &str,
    category: &str,
    text_info: &str,
    inner: XmlElement,
) -> XmlElement {
    let mut obj = XmlElement::new("metadataObject");
    obj.set_attr("ID", id);
    obj.set_attr("classification", classification);
    obj.set_attr("category", category);

    let mut wrap = XmlElement::new("metadataWrap");
    wrap.set_attr("mimeType", "text/xml");
    wrap.set_attr("vocabularyName", "SAFE");
    wrap.set_attr("textInfo", text_info);

    let mut xml_data = XmlElement::new("xmlData");
    xml_data.push_child(inner);
    wrap.push_child(xml_data);
    obj.push_child(wrap);
    obj
}

fn build_processing_metadata_object(
    ipf: &SourceIpfSoftware,
    start_time: UtcTimestamp,
    stop_time: UtcTimestamp,
) -> XmlElement {
    let mut proc_el = XmlElement::new("safe:processing");
    proc_el.set_attr("name", "SLC Post Processing");
    proc_el.set_attr("start", start_time.format_iso_micros());
    proc_el.set_attr("stop", stop_time.format_iso_micros());

    let mut facility = XmlElement::new("safe:facility");
    facility.set_attr("country", "ESA");
    facility.set_attr("name", "EOStage");
    facility.set_attr("organisation", "ESA");
    facility.set_attr("site", "Local");

    let mut sw = XmlElement::new("safe:software");
    sw.set_attr("name", &ipf.name);
    sw.set_attr("version", &ipf.version);
    facility.push_child(sw);

    proc_el.push_child(facility);
    wrap_dmd_metadata_object("processing", "PROVENANCE", "PDI", "Processing", proc_el)
}

fn build_acquisition_period_metadata_object(
    start_time: UtcTimestamp,
    stop_time: UtcTimestamp,
) -> XmlElement {
    let mut ap = XmlElement::new("safe:acquisitionPeriod");
    ap.set_child_text("safe:startTime", start_time.format_iso_micros());
    ap.set_child_text("safe:stopTime", stop_time.format_iso_micros());
    wrap_dmd_metadata_object(
        "acquisitionPeriod",
        "DESCRIPTION",
        "DMD",
        "Acquisition Period",
        ap,
    )
}

fn build_platform_metadata_object(
    platform: Platform,
    nssdc_identifier: Option<&str>,
    emitted_subswaths: &BTreeSet<Subswath>,
) -> XmlElement {
    let mut plat = XmlElement::new("safe:platform");
    plat.set_child_text(
        "safe:nssdcIdentifier",
        nssdc_identifier.unwrap_or_else(|| platform.nssdc_id()),
    );
    plat.set_child_text("safe:familyName", "SENTINEL-1");
    plat.set_child_text("safe:number", platform.platform_number());

    let mut inst = XmlElement::new("safe:instrument");
    inst.set_child_text("safe:familyName", "Synthetic Aperture Radar");
    let mut ext = XmlElement::new("safe:extension");
    let mut inst_mode = XmlElement::new("s1sarl1:instrumentMode");
    inst_mode.set_child_text("s1sarl1:mode", "IW");
    for sw in emitted_subswaths {
        inst_mode.push_child(XmlElement::with_text("s1sarl1:swath", sw.as_str()));
    }
    ext.push_child(inst_mode);
    inst.push_child(ext);
    plat.push_child(inst);

    wrap_dmd_metadata_object(
        "platform",
        "DESCRIPTION",
        "DMD",
        "Platform Description",
        plat,
    )
}

fn build_general_product_info_metadata_object(
    emitted_polarizations: &BTreeSet<Polarization>,
    mission_data_take_id: u32,
) -> XmlElement {
    let mut gpi = XmlElement::new("s1sarl1:standAloneProductInformation");
    gpi.set_child_text("s1sarl1:productClass", "S");
    gpi.set_child_text("s1sarl1:productClassDescription", "SAR Standard L1 Product");
    gpi.set_child_text("s1sarl1:productComposition", "Slice");
    gpi.set_child_text("s1sarl1:productType", "SLC");
    gpi.set_child_text("s1sarl1:productTimelinessCategory", "Fast-24h");
    gpi.set_child_text("s1sarl1:sliceProductFlag", "false");
    for pol in emitted_polarizations {
        gpi.push_child(XmlElement::with_text(
            "s1sarl1:transmitterReceiverPolarisation",
            pol.as_str(),
        ));
    }
    gpi.set_child_text(
        "s1sarl1:missionDataTakeID",
        mission_data_take_id.to_string(),
    );

    wrap_dmd_metadata_object(
        "generalProductInformation",
        "DESCRIPTION",
        "DMD",
        "General Product Information",
        gpi,
    )
}

fn build_orbit_reference_metadata_object(spec: &ManifestSpec) -> XmlElement {
    let mut orb = XmlElement::new("safe:orbitReference");

    let mut abs_start =
        XmlElement::with_text("safe:orbitNumber", spec.absolute_orbit_start.to_string());
    abs_start.set_attr("type", "start");
    orb.push_child(abs_start);

    let mut abs_stop =
        XmlElement::with_text("safe:orbitNumber", spec.absolute_orbit_stop.to_string());
    abs_stop.set_attr("type", "stop");
    orb.push_child(abs_stop);

    if let Some(rel_start) = spec.relative_orbit_start {
        let mut r_start = XmlElement::with_text("safe:relativeOrbitNumber", rel_start.to_string());
        r_start.set_attr("type", "start");
        orb.push_child(r_start);
    }
    if let Some(rel_stop) = spec.relative_orbit_stop.or(spec.relative_orbit_start) {
        let mut r_stop = XmlElement::with_text("safe:relativeOrbitNumber", rel_stop.to_string());
        r_stop.set_attr("type", "stop");
        orb.push_child(r_stop);
    }
    if let Some(cyc) = spec.cycle_number {
        orb.set_child_text("safe:cycleNumber", cyc.to_string());
    }

    let mut ext = XmlElement::new("safe:extension");
    let mut props = XmlElement::new("s1:orbitProperties");
    props.set_child_text("s1:pass", spec.pass_direction.as_str().to_ascii_uppercase());
    if let Some(anx_time) = spec.ascending_node_time {
        props.set_child_text("s1:ascendingNodeTime", anx_time.format_iso_micros());
    }
    ext.push_child(props);
    orb.push_child(ext);

    wrap_dmd_metadata_object(
        "measurementOrbitReference",
        "DESCRIPTION",
        "DMD",
        "Orbit Reference",
        orb,
    )
}

fn build_frame_set_metadata_object(corners: &FootprintCorners) -> XmlElement {
    let mut fs_el = XmlElement::new("safe:frameSet");
    let mut frame = XmlElement::new("safe:frame");
    let mut fp = XmlElement::new("safe:footPrint");
    fp.set_attr("srsName", "http://www.opengis.net/gml/srs/epsg.xml#4326");
    fp.set_child_text("gml:coordinates", corners.to_gml_coordinates());
    frame.push_child(fp);
    fs_el.push_child(frame);

    wrap_dmd_metadata_object(
        "measurementFrameSet",
        "DESCRIPTION",
        "DMD",
        "Frame Set",
        fs_el,
    )
}
