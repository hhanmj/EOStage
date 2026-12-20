use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};

use md5::{Digest, Md5};
use quick_xml::events::{BytesDecl, BytesEnd, BytesStart, BytesText, Event};
use quick_xml::{Reader, Writer};
use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::planner::{BurstMetadata, PlannedSwathGroup};
use crate::stitch::StitchedGridLayout;
use crate::tiff_io::ImageStatistics;
use crate::types::{Polarization, Subswath, UtcTimestamp};

/// Orbit/attitude retention half-window around `[startTime, stopTime]` (microseconds = 60s).
const ORBIT_WINDOW_MICROS: i64 = 60_000_000;

/// DC/FM-rate/antenna-pattern retention half-window around `[startTime, stopTime]` (microseconds = 5s).
const AUX_POLY_WINDOW_MICROS: i64 = 5_000_000;

/// Lightweight XML DOM element built strictly on `quick-xml` (zero extra crates).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlElement {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<XmlChild>,
}

/// Child node inside an [`XmlElement`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XmlChild {
    Element(XmlElement),
    Text(String),
}

impl XmlElement {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            attrs: Vec::new(),
            children: Vec::new(),
        }
    }

    pub fn with_text(name: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            attrs: Vec::new(),
            children: vec![XmlChild::Text(text.into())],
        }
    }

    pub fn local_name(&self) -> &str {
        match self.name.rsplit_once(':') {
            Some((_, local)) => local,
            None => self.name.as_str(),
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name || k.rsplit_once(':').map(|(_, local)| local) == Some(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn set_attr(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name_s = name.into();
        let value_s = value.into();
        if let Some((_, existing)) = self.attrs.iter_mut().find(|(k, _)| k == &name_s) {
            *existing = value_s;
        } else {
            self.attrs.push((name_s, value_s));
        }
    }

    pub fn child(&self, local_name: &str) -> Option<&XmlElement> {
        self.children.iter().find_map(|c| match c {
            XmlChild::Element(el) if el.local_name() == local_name => Some(el),
            _ => None,
        })
    }

    pub fn child_mut(&mut self, local_name: &str) -> Option<&mut XmlElement> {
        self.children.iter_mut().find_map(|c| match c {
            XmlChild::Element(el) if el.local_name() == local_name => Some(el),
            _ => None,
        })
    }

    pub fn children_named<'a>(
        &'a self,
        local_name: &'a str,
    ) -> impl Iterator<Item = &'a XmlElement> {
        self.children.iter().filter_map(move |c| match c {
            XmlChild::Element(el) if el.local_name() == local_name => Some(el),
            _ => None,
        })
    }

    pub fn push_child(&mut self, child: XmlElement) {
        self.children.push(XmlChild::Element(child));
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        for c in &self.children {
            if let XmlChild::Text(t) = c {
                out.push_str(t);
            }
        }
        out.trim().to_string()
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.children.clear();
        self.children.push(XmlChild::Text(text.into()));
    }

    pub fn child_text(&self, local_name: &str) -> Option<String> {
        self.child(local_name).map(XmlElement::text_content)
    }

    pub fn set_child_text(&mut self, local_name: &str, text: impl Into<String>) {
        let val = text.into();
        if let Some(child) = self.child_mut(local_name) {
            child.set_text(val);
        } else {
            self.push_child(XmlElement::with_text(local_name, val));
        }
    }

    /// Recursively searches for the first descendant matching `local_name`.
    pub fn find_descendant(&self, local_name: &str) -> Option<&XmlElement> {
        for c in &self.children {
            if let XmlChild::Element(el) = c {
                if el.local_name() == local_name {
                    return Some(el);
                }
                if let Some(found) = el.find_descendant(local_name) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// Collects all direct/nested elements matching `local_name` without descending into matches.
    pub fn collect_subtrees<'a>(&'a self, local_name: &str, out: &mut Vec<&'a XmlElement>) {
        if self.local_name() == local_name {
            out.push(self);
            return;
        }
        for c in &self.children {
            if let XmlChild::Element(el) = c {
                el.collect_subtrees(local_name, out);
            }
        }
    }

    /// Serializes this element as a UTF-8 XML document with strict LF (`\n`) line endings.
    pub fn to_xml_bytes(&self) -> Result<Vec<u8>, S1SafeError> {
        let mut writer = Writer::new_with_indent(Vec::new(), b' ', 2);
        writer
            .write_event(Event::Decl(BytesDecl::new("1.0", Some("UTF-8"), None)))
            .map_err(|e| S1SafeError::Xml {
                context: self.name.clone(),
                message: e.to_string(),
            })?;
        writer.get_mut().push(b'\n');
        write_element(&mut writer, self)?;
        let mut bytes = writer.into_inner();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        Ok(bytes)
    }
}

fn write_element(writer: &mut Writer<Vec<u8>>, el: &XmlElement) -> Result<(), S1SafeError> {
    let mut start = BytesStart::new(el.name.as_str());
    for (k, v) in &el.attrs {
        start.push_attribute((k.as_str(), v.as_str()));
    }
    if el.children.is_empty() {
        writer
            .write_event(Event::Empty(start))
            .map_err(|e| S1SafeError::Xml {
                context: el.name.clone(),
                message: e.to_string(),
            })?;
        return Ok(());
    }
    writer
        .write_event(Event::Start(start))
        .map_err(|e| S1SafeError::Xml {
            context: el.name.clone(),
            message: e.to_string(),
        })?;
    for child in &el.children {
        match child {
            XmlChild::Element(sub) => write_element(writer, sub)?,
            XmlChild::Text(txt) => {
                writer
                    .write_event(Event::Text(BytesText::new(txt)))
                    .map_err(|e| S1SafeError::Xml {
                        context: el.name.clone(),
                        message: e.to_string(),
                    })?;
            }
        }
    }
    writer
        .write_event(Event::End(BytesEnd::new(el.name.as_str())))
        .map_err(|e| S1SafeError::Xml {
            context: el.name.clone(),
            message: e.to_string(),
        })?;
    Ok(())
}

/// Parses an XML file from disk into an [`XmlElement`] tree.
pub fn parse_xml_file(path: &Path) -> Result<XmlElement, S1SafeError> {
    let file = File::open(path)
        .map_err(|e| S1SafeError::io(format!("open XML '{}'", path.display()), e))?;
    parse_xml_reader(BufReader::new(file), &path.display().to_string())
}

/// Parses an XML string into an [`XmlElement`] tree.
pub fn parse_xml_str(xml_str: &str, context: &str) -> Result<XmlElement, S1SafeError> {
    parse_xml_reader(xml_str.as_bytes(), context)
}

fn parse_xml_reader<R: std::io::BufRead>(
    reader: R,
    context: &str,
) -> Result<XmlElement, S1SafeError> {
    let mut xml = Reader::from_reader(reader);
    xml.config_mut().trim_text(true);
    let mut buf = Vec::new();
    let mut stack: Vec<XmlElement> = Vec::new();
    let mut root: Option<XmlElement> = None;

    loop {
        match xml.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let mut el = XmlElement::new(name);
                for attr in e.attributes() {
                    let attr = attr.map_err(|err| S1SafeError::Xml {
                        context: context.to_string(),
                        message: err.to_string(),
                    })?;
                    let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                    let val = attr
                        .normalized_value(quick_xml::XmlVersion::Explicit1_0)
                        .map_err(|err| S1SafeError::Xml {
                            context: context.to_string(),
                            message: err.to_string(),
                        })?
                        .into_owned();
                    el.attrs.push((key, val));
                }
                stack.push(el);
            }
            Ok(Event::Empty(e)) => {
                let name = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                let mut el = XmlElement::new(name);
                for attr in e.attributes() {
                    let attr = attr.map_err(|err| S1SafeError::Xml {
                        context: context.to_string(),
                        message: err.to_string(),
                    })?;
                    let key = String::from_utf8_lossy(attr.key.as_ref()).into_owned();
                    let val = attr
                        .normalized_value(quick_xml::XmlVersion::Explicit1_0)
                        .map_err(|err| S1SafeError::Xml {
                            context: context.to_string(),
                            message: err.to_string(),
                        })?
                        .into_owned();
                    el.attrs.push((key, val));
                }
                if let Some(parent) = stack.last_mut() {
                    parent.push_child(el);
                } else {
                    root = Some(el);
                }
            }
            Ok(Event::Text(e)) => {
                let text = e
                    .xml_content(quick_xml::XmlVersion::Explicit1_0)
                    .map_err(|err| S1SafeError::Xml {
                        context: context.to_string(),
                        message: err.to_string(),
                    })?;
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if let Some(parent) = stack.last_mut() {
                        parent.children.push(XmlChild::Text(trimmed.to_string()));
                    }
                }
            }
            Ok(Event::End(_)) => {
                let finished = stack.pop().ok_or_else(|| S1SafeError::Xml {
                    context: context.to_string(),
                    message: "unexpected closing XML tag".to_string(),
                })?;
                if let Some(parent) = stack.last_mut() {
                    parent.push_child(finished);
                } else {
                    root = Some(finished);
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                return Err(S1SafeError::Xml {
                    context: context.to_string(),
                    message: err.to_string(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    root.ok_or_else(|| S1SafeError::Xml {
        context: context.to_string(),
        message: "empty XML document".to_string(),
    })
}

/// File size and lowercase hex MD5 computed in a single write pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrittenFileDigest {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub md5_hex: String,
}

/// Writes raw UTF-8 bytes to `path`, returning exact byte size and lowercase hex MD5 in one pass.
pub fn write_bytes_with_md5(path: &Path, bytes: &[u8]) -> Result<WrittenFileDigest, S1SafeError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| {
                S1SafeError::io(format!("create directory '{}'", parent.display()), e)
            })?;
        }
    }
    let mut file = File::create(path)
        .map_err(|e| S1SafeError::io(format!("create file '{}'", path.display()), e))?;
    file.write_all(bytes)
        .map_err(|e| S1SafeError::io(format!("write file '{}'", path.display()), e))?;
    file.sync_all()
        .map_err(|e| S1SafeError::io(format!("fsync file '{}'", path.display()), e))?;

    let mut hasher = Md5::new();
    hasher.update(bytes);
    let md5_hex = encode_lower_hex(&hasher.finalize());

    Ok(WrittenFileDigest {
        path: path.to_path_buf(),
        size_bytes: bytes.len() as u64,
        md5_hex,
    })
}

/// Writes an [`XmlElement`] with LF (`\n`) line endings and returns its single-pass size + MD5.
pub fn write_xml_file_with_md5(
    path: &Path,
    root: &XmlElement,
) -> Result<WrittenFileDigest, S1SafeError> {
    let bytes = root.to_xml_bytes()?;
    write_bytes_with_md5(path, &bytes)
}

pub(crate) fn encode_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Real Sentinel-1 IPF software identity preserved from source XML `<manifest>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceIpfSoftware {
    pub name: String,
    pub version: String,
}

/// Metadata extracted from a source ASF burst XML's `<manifest>` block (if present).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceManifestHints {
    pub ipf_software: Option<SourceIpfSoftware>,
    pub nssdc_identifier: Option<String>,
    pub relative_orbit_start: Option<u32>,
    pub relative_orbit_stop: Option<u32>,
    pub cycle_number: Option<u32>,
}

/// Remapped geolocation grid point synchronized between `product.xml` and TIFF `ModelTiepointTag`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemappedGeoGridPoint {
    pub line: u64,
    pub pixel: u64,
    pub latitude: f64,
    pub longitude: f64,
    pub height: f64,
}

/// Reconstructed ESA PSD XML outputs for one `(subswath, polarization)` stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconstructedStreamXmls {
    pub start_time: UtcTimestamp,
    pub stop_time: UtcTimestamp,
    pub product: WrittenFileDigest,
    pub calibration: WrittenFileDigest,
    pub noise: WrittenFileDigest,
    pub rfi: Option<WrittenFileDigest>,
    pub geo_grid_points: Vec<RemappedGeoGridPoint>,
    pub manifest_hints: SourceManifestHints,
}

/// Destination paths for a single stream's reconstructed XML files.
#[derive(Debug, Clone)]
pub struct StreamXmlPaths {
    pub product_xml: PathBuf,
    pub calibration_xml: PathBuf,
    pub noise_xml: PathBuf,
    /// Path used ONLY if `<rfi>` exists in source XML.
    pub rfi_xml: PathBuf,
}

/// Parsed source XML components for one burst's `(subswath, polarization)` stream.
struct ResolvedBurstSource {
    product: XmlElement,
    calibration: Option<XmlElement>,
    noise: Option<XmlElement>,
    rfi: Option<XmlElement>,
    manifest_hints: SourceManifestHints,
    orig_burst_index: usize,
    orig_lines_per_burst: u32,
}

/// Pre-computes stream timing (`start_time`, `stop_time`), remapped rectangular `(N + 1) x M`
/// `geolocationGrid` points, and TIFF `ModelTiepointTag (33922)` values before stitching.
pub fn precompute_stream_geogrid_and_timing(
    group: &PlannedSwathGroup,
    grid: &StitchedGridLayout,
) -> Result<
    (
        UtcTimestamp,
        UtcTimestamp,
        Vec<RemappedGeoGridPoint>,
        Vec<f64>,
    ),
    S1SafeError,
> {
    let sources = load_stream_sources(group)?;
    let az_interval = extract_azimuth_time_interval(&sources[0].product)?;
    let start_time = group.bursts[0].metadata.azimuth_time;
    let last_burst = group.bursts.last().ok_or(S1SafeError::EmptyInput)?;
    let stop_time = last_burst
        .metadata
        .azimuth_time
        .add_seconds(f64::from(grid.lines_per_burst.saturating_sub(1)) * az_interval)?;

    let (_, geo_points) = remap_geolocation_grid(group, &sources, grid, az_interval)?;
    let mut tiepoints = Vec::with_capacity(geo_points.len() * 6);
    for pt in &geo_points {
        tiepoints.push(pt.pixel as f64);
        tiepoints.push(pt.line as f64);
        tiepoints.push(0.0);
        tiepoints.push(pt.longitude);
        tiepoints.push(pt.latitude);
        tiepoints.push(pt.height);
    }

    Ok((start_time, stop_time, geo_points, tiepoints))
}

/// Reconstructs and writes `product`, `calibration`, `noise`, and conditional `rfi` XML files
/// for one stitched `(subswath, polarization)` stream with all 6 mandatory ESA PSD remappings.
pub fn reconstruct_stream_xmls(
    group: &PlannedSwathGroup,
    grid: &StitchedGridLayout,
    image_statistics: ImageStatistics,
    image_number: u16,
    paths: &StreamXmlPaths,
) -> Result<ReconstructedStreamXmls, S1SafeError> {
    if group.bursts.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }
    if group.bursts.len() != grid.slots.len() {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "grid.slots".to_string(),
            value: grid.slots.len().to_string(),
            reason: format!("expected {} slots to match bursts", group.bursts.len()),
        });
    }

    let sources = load_stream_sources(group)?;
    let az_interval = extract_azimuth_time_interval(&sources[0].product)?;
    let start_time = group.bursts[0].metadata.azimuth_time;
    let last_burst = group.bursts.last().ok_or(S1SafeError::EmptyInput)?;
    let stop_time = last_burst
        .metadata
        .azimuth_time
        .add_seconds(f64::from(grid.lines_per_burst.saturating_sub(1)) * az_interval)?;

    let start_iso = start_time.format_iso_micros();
    let stop_iso = stop_time.format_iso_micros();

    // 1. Reconstruct <product> XML
    let mut product_el = sources[0].product.clone();
    // Strip ASF wrapper attributes like source_filename on root <product>.
    product_el.attrs.retain(|(k, _)| k != "source_filename");

    sync_ads_header(&mut product_el, group, &start_iso, &stop_iso, image_number);

    // Remap 1: swathTiming/burstList
    remap_swath_timing(&mut product_el, group, &sources, grid)?;

    // Remap 2: geolocationGrid/geolocationGridPointList
    let (geo_list_el, geo_points) = remap_geolocation_grid(group, &sources, grid, az_interval)?;
    if let Some(geo_grid) = product_el.child_mut("geolocationGrid") {
        replace_or_insert_child(geo_grid, "geolocationGridPointList", geo_list_el);
    } else {
        let mut geo_grid = XmlElement::new("geolocationGrid");
        geo_grid.push_child(geo_list_el);
        product_el.push_child(geo_grid);
    }

    // Remap 3: imageInformation & burst-weighted platformHeading
    remap_image_information(
        &mut product_el,
        group,
        grid,
        &start_iso,
        &stop_iso,
        image_statistics,
    )?;
    update_burst_weighted_platform_heading(&mut product_el, &sources);

    // Remap 5: orbitList, attitudeList, terrainHeightList, dcEstimateList, azimuthFmRateList, antennaPatternList
    merge_general_annotation_lists(&mut product_el, &sources, start_time, stop_time)?;
    merge_doppler_and_antenna_lists(&mut product_el, &sources, start_time, stop_time)?;

    let product_digest = write_xml_file_with_md5(&paths.product_xml, &product_el)?;

    // 2. Reconstruct <calibration> XML (Remap 4)
    let cal_el =
        reconstruct_calibration_xml(group, &sources, grid, &start_iso, &stop_iso, image_number)?;
    let calibration_digest = write_xml_file_with_md5(&paths.calibration_xml, &cal_el)?;

    // 3. Reconstruct <noise> XML (Remap 4: both pre-IPF-2.90 and IPF >= 2.90)
    let noise_el =
        reconstruct_noise_xml(group, &sources, grid, &start_iso, &stop_iso, image_number)?;
    let noise_digest = write_xml_file_with_md5(&paths.noise_xml, &noise_el)?;

    // 4. Reconstruct conditional <rfi> XML (ONLY when <rfi> exists in source XML!)
    let has_rfi = sources.iter().any(|s| s.rfi.is_some());
    let rfi_digest = if has_rfi {
        let rfi_el = reconstruct_rfi_xml(
            group,
            &sources,
            &start_iso,
            &stop_iso,
            image_number,
            start_time,
            stop_time,
        )?;
        Some(write_xml_file_with_md5(&paths.rfi_xml, &rfi_el)?)
    } else {
        None
    };

    let manifest_hints = merge_manifest_hints(&sources);

    Ok(ReconstructedStreamXmls {
        start_time,
        stop_time,
        product: product_digest,
        calibration: calibration_digest,
        noise: noise_digest,
        rfi: rfi_digest,
        geo_grid_points: geo_points,
        manifest_hints,
    })
}

fn load_stream_sources(group: &PlannedSwathGroup) -> Result<Vec<ResolvedBurstSource>, S1SafeError> {
    let mut xml_cache: HashMap<PathBuf, XmlElement> = HashMap::new();
    let mut resolved = Vec::with_capacity(group.bursts.len());

    for pb in &group.bursts {
        let xml_path = &pb.metadata.xml_path;
        let doc = if let Some(cached) = xml_cache.get(xml_path) {
            cached
        } else {
            let parsed = parse_xml_file(xml_path)?;
            xml_cache.insert(xml_path.clone(), parsed);
            xml_cache.get(xml_path).unwrap()
        };

        let manifest_hints = extract_manifest_hints(doc);
        let sw = group.group_key.subswath;
        let pol = group.group_key.polarization;

        let product =
            select_matching_subtree(doc, "product", sw, pol, xml_path)?.ok_or_else(|| {
                S1SafeError::MissingRequiredMetadata {
                    field: format!("product[{sw}/{pol}] in '{}'", xml_path.display()),
                }
            })?;
        let calibration = select_matching_subtree(doc, "calibration", sw, pol, xml_path)?;
        let noise = select_matching_subtree(doc, "noise", sw, pol, xml_path)?;
        let rfi = select_matching_subtree(doc, "rfi", sw, pol, xml_path)?;

        let (orig_burst_index, orig_lines_per_burst) =
            locate_burst_in_product(&product, &pb.metadata, xml_path)?;

        resolved.push(ResolvedBurstSource {
            product,
            calibration,
            noise,
            rfi,
            manifest_hints,
            orig_burst_index,
            orig_lines_per_burst,
        });
    }

    Ok(resolved)
}

/// Unwraps real ASF `<content>` wrappers on `<product>`, `<calibration>`, `<noise>`, `<rfi>`.
///
/// Supports all three layouts:
/// - `<tag><adsHeader>...</adsHeader>...</tag>`
/// - `<tag><swath>...</swath><polarisation>...</polarisation><content><adsHeader>...</adsHeader>...</content></tag>`
/// - `<tag><content><tag><adsHeader>...</adsHeader>...</tag></content></tag>`
fn unwrap_esa_payload<'a>(el: &'a XmlElement, tag_name: &str) -> Option<&'a XmlElement> {
    if el.child("adsHeader").is_some() {
        return Some(el);
    }
    if let Some(content) = el.child("content") {
        if content.child("adsHeader").is_some() {
            return Some(content);
        }
        if let Some(inner) = content.child(tag_name) {
            if inner.child("adsHeader").is_some() {
                return Some(inner);
            }
        }
    }
    None
}

fn select_matching_subtree(
    doc: &XmlElement,
    tag_name: &str,
    want_sw: Subswath,
    want_pol: Polarization,
    xml_path: &Path,
) -> Result<Option<XmlElement>, S1SafeError> {
    let mut candidates = Vec::new();
    doc.collect_subtrees(tag_name, &mut candidates);
    if candidates.is_empty() {
        return Ok(None);
    }

    let mut matched: Vec<&XmlElement> = candidates
        .into_iter()
        .filter_map(|el| unwrap_esa_payload(el, tag_name))
        .filter(|payload| {
            let Some(hdr) = payload.child("adsHeader") else {
                return false;
            };
            let sw_ok = hdr
                .child_text("swath")
                .and_then(|s| Subswath::parse(&s).ok())
                == Some(want_sw);
            let pol_ok = hdr
                .child_text("polarisation")
                .and_then(|s| Polarization::parse(&s).ok())
                == Some(want_pol);
            sw_ok && pol_ok
        })
        .collect();

    if matched.is_empty() {
        return Ok(None);
    }
    if matched.len() > 1 {
        return Err(S1SafeError::AmbiguousXmlSelection {
            context: xml_path.display().to_string(),
            reason: format!(
                "found {} <{tag_name}> subtrees matching {want_sw}/{want_pol}",
                matched.len()
            ),
        });
    }

    let payload = matched.pop().unwrap();
    // Construct a clean ESA root containing ONLY inner ESA payload children
    // (stripping ASF <swath>, <polarisation>, <content>, and attributes like source_filename).
    let mut clean = XmlElement::new(tag_name);
    for child in &payload.children {
        if let XmlChild::Element(sub) = child {
            let ln = sub.local_name();
            if ln == "swath" || ln == "polarisation" || ln == "content" {
                continue;
            }
        }
        clean.children.push(child.clone());
    }
    Ok(Some(clean))
}

fn locate_burst_in_product(
    product: &XmlElement,
    meta: &BurstMetadata,
    xml_path: &Path,
) -> Result<(usize, u32), S1SafeError> {
    let swath_timing =
        product
            .child("swathTiming")
            .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
                field: format!("swathTiming in '{}'", xml_path.display()),
            })?;
    let orig_lines = swath_timing
        .child_text("linesPerBurst")
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "swathTiming/linesPerBurst".to_string(),
        })?;
    let burst_list =
        swath_timing
            .child("burstList")
            .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
                field: "swathTiming/burstList".to_string(),
            })?;
    let bursts: Vec<&XmlElement> = burst_list.children_named("burst").collect();
    if bursts.is_empty() {
        return Err(S1SafeError::MissingRequiredMetadata {
            field: "swathTiming/burstList/burst".to_string(),
        });
    }

    // 1. Match by <burstId> if present
    let id_hits: Vec<usize> = bursts
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| {
            (b.child_text("burstId").and_then(|s| s.parse::<u32>().ok())
                == Some(meta.relative_burst_id))
            .then_some(idx)
        })
        .collect();
    if id_hits.len() == 1 {
        return Ok((id_hits[0], orig_lines));
    }

    // 2. Match by <azimuthTime> within 1.0s
    let az_hits: Vec<usize> = bursts
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| {
            let az = b
                .child_text("azimuthTime")
                .and_then(|s| UtcTimestamp::parse(&s).ok())?;
            (az.seconds_since(meta.azimuth_time).abs() < 1.0).then_some(idx)
        })
        .collect();
    if az_hits.len() == 1 {
        return Ok((az_hits[0], orig_lines));
    }

    // 3. Single-burst product fallback
    if bursts.len() == 1 {
        return Ok((0, orig_lines));
    }

    Err(S1SafeError::AmbiguousXmlSelection {
        context: xml_path.display().to_string(),
        reason: format!(
            "could not uniquely locate burst rel={} az={} in product burstList of length {}",
            meta.relative_burst_id,
            meta.azimuth_time,
            bursts.len()
        ),
    })
}

fn extract_manifest_hints(doc: &XmlElement) -> SourceManifestHints {
    let mut hints = SourceManifestHints::default();
    let Some(manifest) = doc.find_descendant("manifest") else {
        return hints;
    };

    // Preserve real <safe:software name="Sentinel-1 IPF" version="..."/>
    let mut sw_nodes = Vec::new();
    manifest.collect_subtrees("software", &mut sw_nodes);
    for sw in sw_nodes {
        let name = sw.attr("name").unwrap_or("");
        let version = sw.attr("version").unwrap_or("");
        if name.to_ascii_lowercase().contains("sentinel-1 ipf") && !version.is_empty() {
            hints.ipf_software = Some(SourceIpfSoftware {
                name: name.to_string(),
                version: version.to_string(),
            });
            break;
        }
    }

    if let Some(nssdc) = manifest.find_descendant("nssdcIdentifier") {
        let val = nssdc.text_content();
        if !val.is_empty() {
            hints.nssdc_identifier = Some(val);
        }
    }

    let mut rel_nodes = Vec::new();
    manifest.collect_subtrees("relativeOrbitNumber", &mut rel_nodes);
    for rn in rel_nodes {
        if let Ok(v) = rn.text_content().parse::<u32>() {
            match rn.attr("type") {
                Some("start") => hints.relative_orbit_start = Some(v),
                Some("stop") => hints.relative_orbit_stop = Some(v),
                _ => {}
            }
        }
    }

    if let Some(cyc) = manifest.find_descendant("cycleNumber") {
        if let Ok(v) = cyc.text_content().parse::<u32>() {
            hints.cycle_number = Some(v);
        }
    }

    hints
}

fn merge_manifest_hints(sources: &[ResolvedBurstSource]) -> SourceManifestHints {
    let mut out = SourceManifestHints::default();
    for src in sources {
        if out.ipf_software.is_none() {
            out.ipf_software = src.manifest_hints.ipf_software.clone();
        }
        if out.nssdc_identifier.is_none() {
            out.nssdc_identifier = src.manifest_hints.nssdc_identifier.clone();
        }
        if out.relative_orbit_start.is_none() {
            out.relative_orbit_start = src.manifest_hints.relative_orbit_start;
        }
        if let Some(stop) = src.manifest_hints.relative_orbit_stop {
            out.relative_orbit_stop = Some(stop);
        }
        if out.cycle_number.is_none() {
            out.cycle_number = src.manifest_hints.cycle_number;
        }
    }
    out
}

fn extract_azimuth_time_interval(product: &XmlElement) -> Result<f64, S1SafeError> {
    let raw = product
        .child("imageAnnotation")
        .and_then(|ia| ia.child("imageInformation"))
        .and_then(|ii| ii.child_text("azimuthTimeInterval"))
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "imageAnnotation/imageInformation/azimuthTimeInterval".to_string(),
        })?;
    let val = raw
        .parse::<f64>()
        .map_err(|_| S1SafeError::InvalidBurstParameter {
            field: "azimuthTimeInterval".to_string(),
            value: raw.clone(),
            reason: "expected finite positive f64".to_string(),
        })?;
    if !val.is_finite() || val <= 0.0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "azimuthTimeInterval".to_string(),
            value: raw,
            reason: "must be finite and > 0".to_string(),
        });
    }
    Ok(val)
}

fn sync_ads_header(
    root: &mut XmlElement,
    group: &PlannedSwathGroup,
    start_iso: &str,
    stop_iso: &str,
    image_number: u16,
) {
    let hdr = if let Some(h) = root.child_mut("adsHeader") {
        h
    } else {
        root.children
            .insert(0, XmlChild::Element(XmlElement::new("adsHeader")));
        root.child_mut("adsHeader").unwrap()
    };
    hdr.set_child_text("missionId", group.group_key.platform.as_str());
    hdr.set_child_text("productType", "SLC");
    hdr.set_child_text("polarisation", group.group_key.polarization.as_str());
    hdr.set_child_text("mode", "IW");
    hdr.set_child_text("swath", group.group_key.subswath.as_str());
    hdr.set_child_text("startTime", start_iso);
    hdr.set_child_text("stopTime", stop_iso);
    hdr.set_child_text(
        "absoluteOrbitNumber",
        group.group_key.absolute_orbit.to_string(),
    );
    hdr.set_child_text(
        "missionDataTakeId",
        group.group_key.mission_data_take_id.to_string(),
    );
    hdr.set_child_text("imageNumber", format!("{image_number:03}"));
}

/// Mandatory Remapping 1: `swathTiming/burstList`.
fn remap_swath_timing(
    product: &mut XmlElement,
    group: &PlannedSwathGroup,
    sources: &[ResolvedBurstSource],
    grid: &StitchedGridLayout,
) -> Result<(), S1SafeError> {
    let swath_timing =
        product
            .child_mut("swathTiming")
            .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
                field: "swathTiming".to_string(),
            })?;
    swath_timing.set_child_text("linesPerBurst", grid.lines_per_burst.to_string());
    swath_timing.set_child_text("samplesPerBurst", grid.samples_per_burst.to_string());

    let mut new_burst_list = XmlElement::new("burstList");
    new_burst_list.set_attr("count", group.bursts.len().to_string());

    for (k, ((pb, src), slot)) in group
        .bursts
        .iter()
        .zip(sources.iter())
        .zip(grid.slots.iter())
        .enumerate()
    {
        let src_burst = src
            .product
            .child("swathTiming")
            .and_then(|st| st.child("burstList"))
            .and_then(|bl| bl.children_named("burst").nth(src.orig_burst_index))
            .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
                field: format!("swathTiming/burstList/burst[{k}]"),
            })?
            .clone();

        let mut burst_el = src_burst;
        burst_el.set_child_text("azimuthTime", pb.metadata.azimuth_time.format_iso_micros());
        burst_el.set_child_text("azimuthAnxTime", format!("{:.15e}", pb.normalized_anx_time));
        burst_el.set_child_text("byteOffset", slot.byte_offset.to_string());

        for tag in ["firstValidSample", "lastValidSample"] {
            let shifted = if let Some(el) = burst_el.child(tag) {
                remap_valid_sample_array(
                    &el.text_content(),
                    slot.delta_samples_left,
                    grid.lines_per_burst as usize,
                )?
            } else {
                vec![-1i64; grid.lines_per_burst as usize]
            };
            let text = shifted
                .iter()
                .map(i64::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            let mut new_el = XmlElement::with_text(tag, text);
            new_el.set_attr("count", grid.lines_per_burst.to_string());
            replace_or_insert_child(&mut burst_el, tag, new_el);
        }

        new_burst_list.push_child(burst_el);
    }

    replace_or_insert_child(swath_timing, "burstList", new_burst_list);
    Ok(())
}

fn remap_valid_sample_array(
    raw: &str,
    delta_samples_left: u32,
    target_lines: usize,
) -> Result<Vec<i64>, S1SafeError> {
    let shift = i64::from(delta_samples_left);
    let mut vals: Vec<i64> = Vec::with_capacity(target_lines);
    for token in raw.split_whitespace() {
        let v = token
            .parse::<i64>()
            .map_err(|_| S1SafeError::InvalidBurstParameter {
                field: "firstValidSample/lastValidSample".to_string(),
                value: token.to_string(),
                reason: "expected signed integer".to_string(),
            })?;
        if v < 0 {
            vals.push(-1);
        } else {
            vals.push(v + shift);
        }
    }
    vals.truncate(target_lines);
    while vals.len() < target_lines {
        vals.push(-1);
    }
    Ok(vals)
}

#[derive(Debug, Clone)]
struct GeoGridSample {
    pixel: u64,
    az_time: UtcTimestamp,
    sr_time: f64,
    latitude: f64,
    longitude: f64,
    height: f64,
    incidence_angle: Option<f64>,
    elevation_angle: Option<f64>,
}

fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + t * (b - a)
}

fn lerp_longitude_deg(lon0: f64, lon1: f64, t: f64) -> f64 {
    let dlon = (lon1 - lon0 + 540.0).rem_euclid(360.0) - 180.0;
    let raw = lon0 + t * dlon;
    if (-180.0..=180.0).contains(&raw) {
        raw
    } else {
        (raw + 180.0).rem_euclid(360.0) - 180.0
    }
}

fn lerp_opt_f64(a: Option<f64>, b: Option<f64>, t: f64) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(lerp_f64(x, y, t)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

fn parse_geo_row_samples(
    points: &[&XmlElement],
    want_line: u64,
    delta_samples_left: u64,
    fallback_az_time: UtcTimestamp,
    t_r_min: f64,
    range_sampling_rate: f64,
) -> Result<Vec<GeoGridSample>, S1SafeError> {
    let mut row_map: BTreeMap<u64, GeoGridSample> = BTreeMap::new();
    for &pt in points {
        let Some(line) = pt.child_text("line").and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        if line != want_line {
            continue;
        }
        let Some(old_px) = pt.child_text("pixel").and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        let new_px = old_px + delta_samples_left;
        let lat = pt
            .child_text("latitude")
            .and_then(|s| s.parse::<f64>().ok())
            .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
                field: "geolocationGridPoint/latitude".to_string(),
            })?;
        let lon = pt
            .child_text("longitude")
            .and_then(|s| s.parse::<f64>().ok())
            .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
                field: "geolocationGridPoint/longitude".to_string(),
            })?;
        let height = pt
            .child_text("height")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);
        let az_time = pt
            .child_text("azimuthTime")
            .and_then(|s| UtcTimestamp::parse(&s).ok())
            .unwrap_or(fallback_az_time);
        let sr_time = pt
            .child_text("slantRangeTime")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or_else(|| t_r_min + (new_px as f64) / range_sampling_rate);
        let incidence_angle = pt
            .child_text("incidenceAngle")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite());
        let elevation_angle = pt
            .child_text("elevationAngle")
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite());

        row_map.insert(
            new_px,
            GeoGridSample {
                pixel: new_px,
                az_time,
                sr_time,
                latitude: lat,
                longitude: lon,
                height,
                incidence_angle,
                elevation_angle,
            },
        );
    }
    Ok(row_map.into_values().collect())
}

fn resample_geo_row_onto_pixels(
    src_row: &[GeoGridSample],
    target_pixels: &[u64],
    t_r_min: f64,
    range_sampling_rate: f64,
) -> Result<Vec<GeoGridSample>, S1SafeError> {
    if src_row.is_empty() {
        return Err(S1SafeError::MissingRequiredMetadata {
            field: "geolocationGrid/geolocationGridPointList".to_string(),
        });
    }
    let mut out = Vec::with_capacity(target_pixels.len());
    for &target_px in target_pixels {
        if src_row.len() == 1 {
            let p0 = &src_row[0];
            out.push(GeoGridSample {
                pixel: target_px,
                az_time: p0.az_time,
                sr_time: t_r_min + (target_px as f64) / range_sampling_rate,
                latitude: p0.latitude,
                longitude: p0.longitude,
                height: p0.height,
                incidence_angle: p0.incidence_angle,
                elevation_angle: p0.elevation_angle,
            });
            continue;
        }

        let (i0, i1) = if target_px <= src_row[0].pixel {
            (0, 1)
        } else if target_px >= src_row[src_row.len() - 1].pixel {
            (src_row.len() - 2, src_row.len() - 1)
        } else {
            let mut idx = 0usize;
            while idx + 2 < src_row.len() && src_row[idx + 1].pixel < target_px {
                idx += 1;
            }
            (idx, idx + 1)
        };

        let p0 = &src_row[i0];
        let p1 = &src_row[i1];
        let dx = (p1.pixel as f64) - (p0.pixel as f64);
        let t = if dx.abs() > 0.0 {
            ((target_px as f64) - (p0.pixel as f64)) / dx
        } else {
            0.0
        };

        let az_dt = p1.az_time.seconds_since(p0.az_time);
        let az_time = if az_dt.abs() > 1e-12 {
            p0.az_time.add_seconds(t * az_dt)?
        } else {
            p0.az_time
        };

        // Update slantRangeTime cleanly: linearly interpolate/extrapolate when source has a real
        // range gradient; otherwise compute exact stitched grid slantRangeTime from t_r_min + px/fs.
        let sr_time = if (p1.sr_time - p0.sr_time).abs() > 1e-15 {
            lerp_f64(p0.sr_time, p1.sr_time, t)
        } else {
            t_r_min + (target_px as f64) / range_sampling_rate
        };

        out.push(GeoGridSample {
            pixel: target_px,
            az_time,
            sr_time,
            latitude: lerp_f64(p0.latitude, p1.latitude, t),
            longitude: lerp_longitude_deg(p0.longitude, p1.longitude, t),
            height: lerp_f64(p0.height, p1.height, t),
            incidence_angle: lerp_opt_f64(p0.incidence_angle, p1.incidence_angle, t),
            elevation_angle: lerp_opt_f64(p0.elevation_angle, p1.elevation_angle, t),
        });
    }
    Ok(out)
}

fn build_shared_target_pixels(raw_rows: &[Vec<GeoGridSample>], samples_per_burst: u32) -> Vec<u64> {
    let max_px = u64::from(samples_per_burst.saturating_sub(1));
    if max_px == 0 {
        return vec![0];
    }

    // Preserve exact original pixel columns when every row already shares an identical
    // zero-origin column vector ending at samples_per_burst - 1.
    if let Some(first) = raw_rows.first() {
        let first_cols: Vec<u64> = first.iter().map(|p| p.pixel).collect();
        if first_cols.first() == Some(&0)
            && first_cols.last() == Some(&max_px)
            && raw_rows.iter().all(|row| {
                row.len() == first_cols.len()
                    && row
                        .iter()
                        .zip(first_cols.iter())
                        .all(|(p, &c)| p.pixel == c)
            })
        {
            return first_cols;
        }
    }

    let max_cols = raw_rows.iter().map(Vec::len).max().unwrap_or(2);
    let m = max_cols.clamp(2, (max_px as usize).saturating_add(1));
    let denom = (m - 1) as u64;
    let mut cols = Vec::with_capacity(m);
    for j in 0..m {
        let px = if j + 1 == m {
            max_px
        } else {
            ((j as u64) * max_px + denom / 2) / denom
        };
        if cols.last() != Some(&px) {
            cols.push(px);
        }
    }
    if cols.first() != Some(&0) {
        cols.insert(0, 0);
    }
    if cols.last() != Some(&max_px) {
        cols.push(max_px);
    }
    cols
}

fn geo_sample_to_xml(line: u64, sample: &GeoGridSample) -> XmlElement {
    let mut el = XmlElement::new("geolocationGridPoint");
    el.set_child_text("azimuthTime", sample.az_time.format_iso_micros());
    el.set_child_text("slantRangeTime", format!("{:.15e}", sample.sr_time));
    el.set_child_text("line", line.to_string());
    el.set_child_text("pixel", sample.pixel.to_string());
    el.set_child_text("latitude", format!("{:.15e}", sample.latitude));
    el.set_child_text("longitude", format!("{:.15e}", sample.longitude));
    el.set_child_text("height", format!("{:.15e}", sample.height));
    if let Some(inc) = sample.incidence_angle {
        el.set_child_text("incidenceAngle", format!("{inc:.15e}"));
    }
    if let Some(elev) = sample.elevation_angle {
        el.set_child_text("elevationAngle", format!("{elev:.15e}"));
    }
    el
}

/// Mandatory Remapping 2: rectangular zero-origin `(N + 1) x M` `geolocationGrid/geolocationGridPointList`.
fn remap_geolocation_grid(
    group: &PlannedSwathGroup,
    sources: &[ResolvedBurstSource],
    grid: &StitchedGridLayout,
    az_interval: f64,
) -> Result<(XmlElement, Vec<RemappedGeoGridPoint>), S1SafeError> {
    let n = group.bursts.len();
    let l_b = u64::from(grid.lines_per_burst);
    let t_r_min = group
        .bursts
        .iter()
        .map(|b| b.metadata.slant_range_time)
        .fold(f64::INFINITY, f64::min);
    let range_sampling_rate = group.bursts[0].metadata.range_sampling_rate;

    // Collect raw source rows: top edge for every burst k = 0..N, plus bottom edge for k = N - 1.
    let mut raw_rows: Vec<(u64, Vec<GeoGridSample>)> = Vec::with_capacity(n + 1);
    for (k, ((pb, src), slot)) in group
        .bursts
        .iter()
        .zip(sources.iter())
        .zip(grid.slots.iter())
        .enumerate()
    {
        let l_orig = u64::from(src.orig_lines_per_burst);
        let src_top = (src.orig_burst_index as u64) * l_orig;
        let src_bot = ((src.orig_burst_index as u64) + 1) * l_orig;
        let new_top = (k as u64) * l_b;
        let new_bot = ((k as u64) + 1) * l_b;
        let delta_s = u64::from(slot.delta_samples_left);

        let points: Vec<&XmlElement> = src
            .product
            .child("geolocationGrid")
            .and_then(|gg| gg.child("geolocationGridPointList"))
            .map(|list| list.children_named("geolocationGridPoint").collect())
            .unwrap_or_default();

        let top_samples = parse_geo_row_samples(
            &points,
            src_top,
            delta_s,
            pb.metadata.azimuth_time,
            t_r_min,
            range_sampling_rate,
        )?;
        if top_samples.is_empty() {
            return Err(S1SafeError::MissingRequiredMetadata {
                field: format!("geolocationGridPointList row for burst {k} top line {src_top}"),
            });
        }
        raw_rows.push((new_top, top_samples));

        if k + 1 == n {
            let fallback_bot_az = pb
                .metadata
                .azimuth_time
                .add_seconds(f64::from(src.orig_lines_per_burst) * az_interval)?;
            let bot_samples = parse_geo_row_samples(
                &points,
                src_bot,
                delta_s,
                fallback_bot_az,
                t_r_min,
                range_sampling_rate,
            )?;
            if bot_samples.is_empty() {
                return Err(S1SafeError::MissingRequiredMetadata {
                    field: format!(
                        "geolocationGridPointList row for final burst bottom line {src_bot}"
                    ),
                });
            }
            raw_rows.push((new_bot, bot_samples));
        }
    }

    let raw_only: Vec<Vec<GeoGridSample>> = raw_rows.iter().map(|(_, r)| r.clone()).collect();
    let target_pixels = build_shared_target_pixels(&raw_only, grid.samples_per_burst);

    // Resample every row onto the shared rectangular zero-origin pixel vector `0..=S_b-1`.
    let mut resampled_rows: Vec<(u64, Vec<GeoGridSample>)> = Vec::with_capacity(raw_rows.len());
    for (dst_line, src_row) in &raw_rows {
        let resampled =
            resample_geo_row_onto_pixels(src_row, &target_pixels, t_r_min, range_sampling_rate)?;
        resampled_rows.push((*dst_line, resampled));
    }

    // When the final burst has orig_lines_per_burst < lines_per_burst (or !=), linearly
    // extrapolate the bottom row (N * L_b) along azimuth from the final burst's top/bottom edges.
    let last_src = sources.last().ok_or(S1SafeError::EmptyInput)?;
    if last_src.orig_lines_per_burst != grid.lines_per_burst && resampled_rows.len() >= 2 {
        let top_idx = resampled_rows.len() - 2;
        let bot_idx = resampled_rows.len() - 1;
        let t_az = f64::from(grid.lines_per_burst) / f64::from(last_src.orig_lines_per_burst);
        let top_row = resampled_rows[top_idx].1.clone();
        let bot_orig_row = resampled_rows[bot_idx].1.clone();

        let mut extrap_row = Vec::with_capacity(target_pixels.len());
        for (p_top, p_bot) in top_row.iter().zip(bot_orig_row.iter()) {
            let dt = p_bot.az_time.seconds_since(p_top.az_time);
            let az_time = if dt.abs() > 1e-9 {
                p_top.az_time.add_seconds(t_az * dt)?
            } else {
                p_top
                    .az_time
                    .add_seconds(f64::from(grid.lines_per_burst) * az_interval)?
            };
            extrap_row.push(GeoGridSample {
                pixel: p_top.pixel,
                az_time,
                sr_time: lerp_f64(p_top.sr_time, p_bot.sr_time, t_az),
                latitude: lerp_f64(p_top.latitude, p_bot.latitude, t_az),
                longitude: lerp_longitude_deg(p_top.longitude, p_bot.longitude, t_az),
                height: lerp_f64(p_top.height, p_bot.height, t_az),
                incidence_angle: lerp_opt_f64(p_top.incidence_angle, p_bot.incidence_angle, t_az),
                elevation_angle: lerp_opt_f64(p_top.elevation_angle, p_bot.elevation_angle, t_az),
            });
        }
        resampled_rows[bot_idx].1 = extrap_row;
    }

    let total_points = resampled_rows.len() * target_pixels.len();
    let mut list_el = XmlElement::new("geolocationGridPointList");
    list_el.set_attr("count", total_points.to_string());
    let mut out_points = Vec::with_capacity(total_points);

    for (dst_line, row) in resampled_rows {
        for sample in row {
            list_el.push_child(geo_sample_to_xml(dst_line, &sample));
            out_points.push(RemappedGeoGridPoint {
                line: dst_line,
                pixel: sample.pixel,
                latitude: sample.latitude,
                longitude: sample.longitude,
                height: sample.height,
            });
        }
    }

    Ok((list_el, out_points))
}

/// Mandatory Remapping 3: `imageInformation` + Welford `imageStatistics` + `sliceProductFlag = false`.
fn remap_image_information(
    product: &mut XmlElement,
    group: &PlannedSwathGroup,
    grid: &StitchedGridLayout,
    start_iso: &str,
    stop_iso: &str,
    stats: ImageStatistics,
) -> Result<(), S1SafeError> {
    let img_ann = product.child_mut("imageAnnotation").ok_or_else(|| {
        S1SafeError::MissingRequiredMetadata {
            field: "imageAnnotation".to_string(),
        }
    })?;
    let img_info = img_ann.child_mut("imageInformation").ok_or_else(|| {
        S1SafeError::MissingRequiredMetadata {
            field: "imageAnnotation/imageInformation".to_string(),
        }
    })?;

    let t_r_min = group
        .bursts
        .iter()
        .map(|b| b.metadata.slant_range_time)
        .fold(f64::INFINITY, f64::min);

    img_info.set_child_text("productFirstLineUtcTime", start_iso);
    img_info.set_child_text("productLastLineUtcTime", stop_iso);
    img_info.set_child_text(
        "ascendingNodeTime",
        group.anchor_ascending_node_time.format_iso_micros(),
    );
    img_info.set_child_text("numberOfSamples", grid.samples_per_burst.to_string());
    img_info.set_child_text("numberOfLines", grid.total_lines.to_string());
    img_info.set_child_text("slantRangeTime", format!("{t_r_min:.15e}"));
    img_info.set_child_text("sliceProductFlag", "false");

    let mut mean_el = XmlElement::new("outputDataMean");
    mean_el.set_child_text("re", format!("{:.6e}", stats.mean_re));
    mean_el.set_child_text("im", format!("{:.6e}", stats.mean_im));

    let mut std_el = XmlElement::new("outputDataStdDev");
    std_el.set_child_text("re", format!("{:.6e}", stats.std_re));
    std_el.set_child_text("im", format!("{:.6e}", stats.std_im));

    let mut stats_el = XmlElement::new("imageStatistics");
    stats_el.push_child(mean_el);
    stats_el.push_child(std_el);
    replace_or_insert_child(img_info, "imageStatistics", stats_el);

    Ok(())
}

/// Computes burst-weighted circular mean `platformHeading` in degrees `[0, 360)`.
fn update_burst_weighted_platform_heading(
    product: &mut XmlElement,
    sources: &[ResolvedBurstSource],
) {
    let mut sum_sin = 0.0f64;
    let mut sum_cos = 0.0f64;
    let mut count = 0usize;

    for src in sources {
        if let Some(deg) = src
            .product
            .child("generalAnnotation")
            .and_then(|ga| ga.child("productInformation"))
            .and_then(|pi| pi.child_text("platformHeading"))
            .and_then(|s| s.parse::<f64>().ok())
        {
            if deg.is_finite() {
                let rad = deg.to_radians();
                sum_sin += rad.sin();
                sum_cos += rad.cos();
                count += 1;
            }
        }
    }

    if count > 0 {
        let mean_deg = sum_sin.atan2(sum_cos).to_degrees().rem_euclid(360.0);
        if let Some(pi) = product
            .child_mut("generalAnnotation")
            .and_then(|ga| ga.child_mut("productInformation"))
        {
            pi.set_child_text("platformHeading", format!("{mean_deg:.15e}"));
        }
    }
}

/// Mandatory Remapping 5a: `orbitList` and `attitudeList` (`±60s` retention, deduped & monotonic).
fn merge_general_annotation_lists(
    product: &mut XmlElement,
    sources: &[ResolvedBurstSource],
    start_time: UtcTimestamp,
    stop_time: UtcTimestamp,
) -> Result<(), S1SafeError> {
    let Some(ga) = product.child_mut("generalAnnotation") else {
        return Ok(());
    };

    let win_start = start_time
        .epoch_micros()
        .saturating_sub(ORBIT_WINDOW_MICROS);
    let win_stop = stop_time.epoch_micros().saturating_add(ORBIT_WINDOW_MICROS);

    // orbitList
    let orbit_list = merge_timestamped_list(
        sources
            .iter()
            .filter_map(|s| s.product.child("generalAnnotation"))
            .filter_map(|g| g.child("orbitList")),
        "orbitList",
        "orbit",
        "time",
        win_start,
        win_stop,
    )?;
    if let Some(list) = orbit_list {
        replace_or_insert_child(ga, "orbitList", list);
    }

    // attitudeList
    let attitude_list = merge_timestamped_list(
        sources
            .iter()
            .filter_map(|s| s.product.child("generalAnnotation"))
            .filter_map(|g| g.child("attitudeList")),
        "attitudeList",
        "attitude",
        "time",
        win_start,
        win_stop,
    )?;
    if let Some(list) = attitude_list {
        replace_or_insert_child(ga, "attitudeList", list);
    }

    // terrainHeightList (under generalAnnotation)
    let terrain_list = merge_timestamped_list(
        sources
            .iter()
            .filter_map(|s| s.product.child("generalAnnotation"))
            .filter_map(|g| g.child("terrainHeightList")),
        "terrainHeightList",
        "terrainHeight",
        "azimuthTime",
        win_start,
        win_stop,
    )?;
    if let Some(list) = terrain_list {
        replace_or_insert_child(ga, "terrainHeightList", list);
    }

    // azimuthFmRateList (under generalAnnotation)
    let aux_start = start_time
        .epoch_micros()
        .saturating_sub(AUX_POLY_WINDOW_MICROS);
    let aux_stop = stop_time
        .epoch_micros()
        .saturating_add(AUX_POLY_WINDOW_MICROS);
    let fm_list = merge_timestamped_list(
        sources
            .iter()
            .filter_map(|s| s.product.child("generalAnnotation"))
            .filter_map(|g| g.child("azimuthFmRateList")),
        "azimuthFmRateList",
        "azimuthFmRate",
        "azimuthTime",
        aux_start,
        aux_stop,
    )?;
    if let Some(list) = fm_list {
        replace_or_insert_child(ga, "azimuthFmRateList", list);
    }

    Ok(())
}

/// Mandatory Remapping 5b: `dcEstimateList` and `antennaPatternList` (`±5s` retention, deduped & monotonic).
fn merge_doppler_and_antenna_lists(
    product: &mut XmlElement,
    sources: &[ResolvedBurstSource],
    start_time: UtcTimestamp,
    stop_time: UtcTimestamp,
) -> Result<(), S1SafeError> {
    let aux_start = start_time
        .epoch_micros()
        .saturating_sub(AUX_POLY_WINDOW_MICROS);
    let aux_stop = stop_time
        .epoch_micros()
        .saturating_add(AUX_POLY_WINDOW_MICROS);

    if let Some(dc) = product.child_mut("dopplerCentroid") {
        let dc_list = merge_timestamped_list(
            sources
                .iter()
                .filter_map(|s| s.product.child("dopplerCentroid"))
                .filter_map(|d| d.child("dcEstimateList")),
            "dcEstimateList",
            "dcEstimate",
            "azimuthTime",
            aux_start,
            aux_stop,
        )?;
        if let Some(list) = dc_list {
            replace_or_insert_child(dc, "dcEstimateList", list);
        }
    }

    if let Some(ap) = product.child_mut("antennaPattern") {
        let ap_list = merge_timestamped_list(
            sources
                .iter()
                .filter_map(|s| s.product.child("antennaPattern"))
                .filter_map(|a| a.child("antennaPatternList")),
            "antennaPatternList",
            "antennaPattern",
            "azimuthTime",
            aux_start,
            aux_stop,
        )?;
        if let Some(list) = ap_list {
            replace_or_insert_child(ap, "antennaPatternList", list);
        }
    }

    Ok(())
}

fn merge_timestamped_list<'a>(
    lists: impl Iterator<Item = &'a XmlElement>,
    list_tag: &str,
    item_tag: &str,
    time_tag: &str,
    win_start_micros: i64,
    win_stop_micros: i64,
) -> Result<Option<XmlElement>, S1SafeError> {
    let mut all_items: BTreeMap<i64, XmlElement> = BTreeMap::new();
    let mut saw_list = false;

    for list in lists {
        saw_list = true;
        for item in list.children_named(item_tag) {
            if let Some(raw_ts) = item.child_text(time_tag) {
                let ts = UtcTimestamp::parse(&raw_ts)?;
                all_items
                    .entry(ts.epoch_micros())
                    .or_insert_with(|| item.clone());
            }
        }
    }

    if !saw_list {
        return Ok(None);
    }

    let windowed: BTreeMap<i64, XmlElement> = all_items
        .iter()
        .filter(|(&t, _)| t >= win_start_micros && t <= win_stop_micros)
        .map(|(&t, el)| (t, el.clone()))
        .collect();

    // Never drop all points if source coverage is narrower than or shifted from the window.
    let chosen = if windowed.is_empty() {
        all_items
    } else {
        windowed
    };

    let mut out = XmlElement::new(list_tag);
    out.set_attr("count", chosen.len().to_string());
    for (_, el) in chosen {
        out.push_child(el);
    }
    Ok(Some(out))
}

/// Mandatory Remapping 4a: `calibration-s1....xml` (`calibrationVectorList`).
fn reconstruct_calibration_xml(
    group: &PlannedSwathGroup,
    sources: &[ResolvedBurstSource],
    grid: &StitchedGridLayout,
    start_iso: &str,
    stop_iso: &str,
    image_number: u16,
) -> Result<XmlElement, S1SafeError> {
    let base = sources
        .iter()
        .find_map(|s| s.calibration.as_ref())
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "calibration".to_string(),
        })?;

    let mut cal_el = base.clone();
    cal_el.attrs.retain(|(k, _)| k != "source_filename");
    sync_ads_header(&mut cal_el, group, start_iso, stop_iso, image_number);

    let vec_list = remap_line_indexed_vector_list(
        sources.iter().zip(grid.slots.iter()).map(|(s, slot)| {
            (
                s,
                slot,
                s.calibration
                    .as_ref()
                    .and_then(|c| c.child("calibrationVectorList")),
            )
        }),
        "calibrationVectorList",
        "calibrationVector",
        &["sigmaNought", "betaNought", "gamma", "dn"],
        grid.lines_per_burst,
        grid.samples_per_burst,
        grid.total_lines,
    )?;

    replace_or_insert_child(&mut cal_el, "calibrationVectorList", vec_list);
    Ok(cal_el)
}

/// Mandatory Remapping 4b: `noise-s1....xml` (handles BOTH pre-IPF-2.90 `<noiseVectorList>`
/// AND IPF `>= 2.90` `<noiseRangeVectorList>` + `<noiseAzimuthVectorList>`).
fn reconstruct_noise_xml(
    group: &PlannedSwathGroup,
    sources: &[ResolvedBurstSource],
    grid: &StitchedGridLayout,
    start_iso: &str,
    stop_iso: &str,
    image_number: u16,
) -> Result<XmlElement, S1SafeError> {
    let base = sources
        .iter()
        .find_map(|s| s.noise.as_ref())
        .ok_or_else(|| S1SafeError::MissingRequiredMetadata {
            field: "noise".to_string(),
        })?;

    let mut noise_el = base.clone();
    noise_el.attrs.retain(|(k, _)| k != "source_filename");
    sync_ads_header(&mut noise_el, group, start_iso, stop_iso, image_number);

    let has_legacy = sources.iter().any(|s| {
        s.noise
            .as_ref()
            .and_then(|n| n.child("noiseVectorList"))
            .is_some()
    });
    let has_range = sources.iter().any(|s| {
        s.noise
            .as_ref()
            .and_then(|n| n.child("noiseRangeVectorList"))
            .is_some()
    });
    let has_azimuth = sources.iter().any(|s| {
        s.noise
            .as_ref()
            .and_then(|n| n.child("noiseAzimuthVectorList"))
            .is_some()
    });

    if has_legacy {
        let legacy_list = remap_line_indexed_vector_list(
            sources.iter().zip(grid.slots.iter()).map(|(s, slot)| {
                (
                    s,
                    slot,
                    s.noise.as_ref().and_then(|n| n.child("noiseVectorList")),
                )
            }),
            "noiseVectorList",
            "noiseVector",
            &["noiseLut"],
            grid.lines_per_burst,
            grid.samples_per_burst,
            grid.total_lines,
        )?;
        replace_or_insert_child(&mut noise_el, "noiseVectorList", legacy_list);
    }

    if has_range {
        let range_list = remap_line_indexed_vector_list(
            sources.iter().zip(grid.slots.iter()).map(|(s, slot)| {
                (
                    s,
                    slot,
                    s.noise
                        .as_ref()
                        .and_then(|n| n.child("noiseRangeVectorList")),
                )
            }),
            "noiseRangeVectorList",
            "noiseRangeVector",
            &["noiseRangeLut"],
            grid.lines_per_burst,
            grid.samples_per_burst,
            grid.total_lines,
        )?;
        replace_or_insert_child(&mut noise_el, "noiseRangeVectorList", range_list);
    }

    if has_azimuth {
        let az_list = remap_noise_azimuth_vector_list(group, sources, grid)?;
        replace_or_insert_child(&mut noise_el, "noiseAzimuthVectorList", az_list);
    }

    if !has_legacy && !has_range && !has_azimuth {
        return Err(S1SafeError::MissingRequiredMetadata {
            field: "noise/noiseVectorList or noiseRangeVectorList".to_string(),
        });
    }

    Ok(noise_el)
}

#[allow(clippy::too_many_arguments)]
fn remap_line_indexed_vector_list<'a>(
    entries: impl Iterator<
        Item = (
            &'a ResolvedBurstSource,
            &'a crate::stitch::BurstGridSlot,
            Option<&'a XmlElement>,
        ),
    >,
    list_tag: &str,
    item_tag: &str,
    lut_tags: &[&str],
    lines_per_burst: u32,
    samples_per_burst: u32,
    total_lines: u32,
) -> Result<XmlElement, S1SafeError> {
    let l_b = i64::from(lines_per_burst);
    let max_line = i64::from(total_lines);
    let max_px = u64::from(samples_per_burst.saturating_sub(1));
    let mut deduped: BTreeMap<u64, XmlElement> = BTreeMap::new();

    for (k, (src, slot, maybe_list)) in entries.enumerate() {
        let Some(list) = maybe_list else {
            continue;
        };
        let l_orig = i64::from(src.orig_lines_per_burst);
        let burst_start = (src.orig_burst_index as i64) * l_orig;
        let burst_end = ((src.orig_burst_index as i64) + 1) * l_orig;
        let dst_base = (k as i64) * l_b;

        for vec_el in list.children_named(item_tag) {
            let Some(old_line) = vec_el
                .child_text("line")
                .and_then(|s| s.parse::<i64>().ok())
            else {
                continue;
            };
            if old_line < burst_start || old_line > burst_end {
                continue;
            }
            let new_line = old_line - burst_start + dst_base;
            if new_line < 0 || new_line > max_line {
                continue;
            }
            let new_line_u64 = new_line as u64;

            let mut cloned = vec_el.clone();
            cloned.set_child_text("line", new_line_u64.to_string());
            if let Some(px_el) = cloned.child_mut("pixel") {
                let mut shifted_px =
                    shift_pixel_list(&px_el.text_content(), slot.delta_samples_left)?;
                let mut prepended = false;
                let mut appended = false;
                if !shifted_px.is_empty() && samples_per_burst > 0 {
                    if shifted_px[0] > 0 {
                        shifted_px.insert(0, 0);
                        prepended = true;
                    }
                    if *shifted_px.last().unwrap() < max_px {
                        shifted_px.push(max_px);
                        appended = true;
                    }
                }
                px_el.set_attr("count", shifted_px.len().to_string());
                px_el.set_text(
                    shifted_px
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(" "),
                );

                if prepended || appended {
                    for &lut_tag in lut_tags {
                        if let Some(lut_el) = cloned.child_mut(lut_tag) {
                            let mut vals: Vec<String> = lut_el
                                .text_content()
                                .split_whitespace()
                                .map(str::to_string)
                                .collect();
                            if !vals.is_empty() {
                                if prepended {
                                    let first = vals[0].clone();
                                    vals.insert(0, first);
                                }
                                if appended {
                                    let last = vals.last().unwrap().clone();
                                    vals.push(last);
                                }
                                lut_el.set_attr("count", vals.len().to_string());
                                lut_el.set_text(vals.join(" "));
                            }
                        }
                    }
                }
            }

            // Later burst takes canonical ownership of exact seam line, strictly deduplicated.
            deduped.insert(new_line_u64, cloned);
        }
    }

    let mut out = XmlElement::new(list_tag);
    out.set_attr("count", deduped.len().to_string());
    for (_, el) in deduped {
        out.push_child(el);
    }
    Ok(out)
}

fn remap_noise_azimuth_vector_list(
    group: &PlannedSwathGroup,
    sources: &[ResolvedBurstSource],
    grid: &StitchedGridLayout,
) -> Result<XmlElement, S1SafeError> {
    let l_b = i64::from(grid.lines_per_burst);
    let last_line = i64::from(grid.total_lines.saturating_sub(1));
    let mut deduped: BTreeMap<u64, String> = BTreeMap::new();

    for (k, src) in sources.iter().enumerate() {
        let Some(az_list) = src
            .noise
            .as_ref()
            .and_then(|n| n.child("noiseAzimuthVectorList"))
        else {
            continue;
        };

        let l_orig = i64::from(src.orig_lines_per_burst);
        let burst_start = (src.orig_burst_index as i64) * l_orig;
        let burst_end = ((src.orig_burst_index as i64) + 1) * l_orig;
        let dst_base = (k as i64) * l_b;

        let target_sw = group.group_key.subswath;
        let mut matched_vec = az_list.children_named("noiseAzimuthVector").find(|v| {
            v.child_text("swath").and_then(|s| Subswath::parse(&s).ok()) == Some(target_sw)
        });
        if matched_vec.is_none() {
            matched_vec = az_list.children_named("noiseAzimuthVector").next();
        }
        let Some(az_vec) = matched_vec else {
            continue;
        };

        let lines_raw = az_vec.child_text("line").unwrap_or_default();
        let lut_raw = az_vec.child_text("noiseAzimuthLut").unwrap_or_default();
        let line_tokens: Vec<&str> = lines_raw.split_whitespace().collect();
        let lut_tokens: Vec<&str> = lut_raw.split_whitespace().collect();
        if line_tokens.len() != lut_tokens.len() {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "noiseAzimuthVector".to_string(),
                value: format!("lines={}, lut={}", line_tokens.len(), lut_tokens.len()),
                reason: "parallel <line> and <noiseAzimuthLut> arrays must have equal length"
                    .to_string(),
            });
        }

        let mut pairs: Vec<(i64, &str)> = Vec::with_capacity(line_tokens.len());
        for (l_tok, lut_tok) in line_tokens.iter().zip(lut_tokens.iter()) {
            let l_val = l_tok
                .parse::<i64>()
                .map_err(|_| S1SafeError::InvalidBurstParameter {
                    field: "noiseAzimuthVector/line".to_string(),
                    value: (*l_tok).to_string(),
                    reason: "expected integer line index".to_string(),
                })?;
            pairs.push((l_val, *lut_tok));
        }

        let mut inserted_any = false;
        for &(old_line, lut_tok) in &pairs {
            if old_line >= burst_start && old_line <= burst_end {
                let new_line = (old_line - burst_start + dst_base).clamp(0, last_line);
                deduped.insert(new_line as u64, lut_tok.to_string());
                inserted_any = true;
            }
        }

        if !inserted_any && !pairs.is_empty() {
            // Coarse azimuth LUT fallback: map nearest entry to burst start line.
            if let Some(&(_, lut_tok)) = pairs.iter().min_by_key(|&&(l, _)| (l - burst_start).abs())
            {
                let clamped = dst_base.clamp(0, last_line) as u64;
                deduped.insert(clamped, lut_tok.to_string());
            }
        }
    }

    let line_str = deduped
        .keys()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(" ");
    let lut_str = deduped.values().cloned().collect::<Vec<_>>().join(" ");

    let mut line_el = XmlElement::with_text("line", line_str);
    line_el.set_attr("count", deduped.len().to_string());

    let mut lut_el = XmlElement::with_text("noiseAzimuthLut", lut_str);
    lut_el.set_attr("count", deduped.len().to_string());

    let mut az_vec = XmlElement::new("noiseAzimuthVector");
    az_vec.set_child_text("swath", group.group_key.subswath.as_str());
    az_vec.set_child_text("firstAzimuthLine", "0");
    az_vec.set_child_text("firstRangeSample", "0");
    az_vec.set_child_text(
        "lastAzimuthLine",
        grid.total_lines.saturating_sub(1).to_string(),
    );
    az_vec.set_child_text(
        "lastRangeSample",
        grid.samples_per_burst.saturating_sub(1).to_string(),
    );
    az_vec.push_child(line_el);
    az_vec.push_child(lut_el);

    let mut out = XmlElement::new("noiseAzimuthVectorList");
    out.set_attr("count", "1");
    out.push_child(az_vec);
    Ok(out)
}

/// Conditional RFI reconstruction (IPF >= 3.40): filters `<rfiBurstReportList>` to selected
/// burst azimuth times and safely preserves optional `<rfiDetectionFromNoiseReportList>`.
fn reconstruct_rfi_xml(
    group: &PlannedSwathGroup,
    sources: &[ResolvedBurstSource],
    start_iso: &str,
    stop_iso: &str,
    image_number: u16,
    start_time: UtcTimestamp,
    stop_time: UtcTimestamp,
) -> Result<XmlElement, S1SafeError> {
    let base = sources.iter().find_map(|s| s.rfi.as_ref()).ok_or_else(|| {
        S1SafeError::MissingRequiredMetadata {
            field: "rfi".to_string(),
        }
    })?;

    let mut rfi_el = base.clone();
    rfi_el.attrs.retain(|(k, _)| k != "source_filename");
    sync_ads_header(&mut rfi_el, group, start_iso, stop_iso, image_number);

    // Filter <rfiBurstReportList> to selected burst azimuth times (within ±1.0s).
    let selected_az_times: Vec<UtcTimestamp> = group
        .bursts
        .iter()
        .map(|b| b.metadata.azimuth_time)
        .collect();

    let mut burst_reports: BTreeMap<i64, XmlElement> = BTreeMap::new();
    let mut saw_burst_report_list = false;
    for src in sources {
        if let Some(list) = src.rfi.as_ref().and_then(|r| r.child("rfiBurstReportList")) {
            saw_burst_report_list = true;
            for rep in list.children_named("rfiBurstReport") {
                let Some(raw_ts) = rep.child_text("azimuthTime") else {
                    continue;
                };
                let ts = UtcTimestamp::parse(&raw_ts)?;
                let matches_selected = selected_az_times
                    .iter()
                    .any(|&sel| ts.seconds_since(sel).abs() < 1.0);
                if matches_selected {
                    burst_reports
                        .entry(ts.epoch_micros())
                        .or_insert_with(|| rep.clone());
                }
            }
        }
    }
    if saw_burst_report_list {
        let mut new_list = XmlElement::new("rfiBurstReportList");
        new_list.set_attr("count", burst_reports.len().to_string());
        for (_, rep) in burst_reports {
            new_list.push_child(rep);
        }
        replace_or_insert_child(&mut rfi_el, "rfiBurstReportList", new_list);
    }

    // Safely handle optional/absent <rfiDetectionFromNoiseReportList>.
    let aux_start = start_time
        .epoch_micros()
        .saturating_sub(AUX_POLY_WINDOW_MICROS);
    let aux_stop = stop_time
        .epoch_micros()
        .saturating_add(AUX_POLY_WINDOW_MICROS);
    let det_list = merge_timestamped_list(
        sources
            .iter()
            .filter_map(|s| s.rfi.as_ref())
            .filter_map(|r| r.child("rfiDetectionFromNoiseReportList")),
        "rfiDetectionFromNoiseReportList",
        "rfiDetectionFromNoiseReport",
        "azimuthTime",
        aux_start,
        aux_stop,
    )?;
    if let Some(list) = det_list {
        replace_or_insert_child(&mut rfi_el, "rfiDetectionFromNoiseReportList", list);
    }

    Ok(rfi_el)
}

fn shift_pixel_list(raw: &str, delta_samples_left: u32) -> Result<Vec<u64>, S1SafeError> {
    let shift = u64::from(delta_samples_left);
    let mut out = Vec::new();
    for token in raw.split_whitespace() {
        let v = token
            .parse::<u64>()
            .map_err(|_| S1SafeError::InvalidBurstParameter {
                field: "pixel".to_string(),
                value: token.to_string(),
                reason: "expected unsigned integer".to_string(),
            })?;
        out.push(v + shift);
    }
    Ok(out)
}

fn replace_or_insert_child(parent: &mut XmlElement, local_name: &str, replacement: XmlElement) {
    for child in &mut parent.children {
        if let XmlChild::Element(el) = child {
            if el.local_name() == local_name {
                *el = replacement;
                return;
            }
        }
    }
    parent.push_child(replacement);
}
