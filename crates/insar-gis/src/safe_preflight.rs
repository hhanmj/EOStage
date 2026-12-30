//! Pure-Rust, fail-closed structural preflight for Sentinel-1 SAFE swaths.
//!
//! The public entry point validates every input before it may write anything.
//! Patching is deliberately limited to the range-width scalar and the empty
//! GMTSAR slice-list spelling; it never rewrites scientific burst metadata.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use thiserror::Error;

const MAX_SWATHS: usize = 64;
const MAX_XML_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IFD_ENTRIES: u64 = 4096;
const MAX_TIFF_ARRAY_ELEMENTS: u64 = 262_144;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafePreflightMode {
    InspectOnly,
    InspectAndPatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessorStatus {
    Ready,
    Patchable,
    Blocked,
    AdvisoryUntested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafePreflightIssue {
    pub code: String,
    pub severity: String, // "error" | "warning" | "info"
    pub swath_stem: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafeSwathPreflightReport {
    pub swath_stem: String,
    pub tiff_rel_path: String,
    pub xml_rel_path: String,
    pub tiff_image_width: u64,
    pub tiff_image_length: u64,
    pub xml_number_of_samples: Option<u64>,
    pub xml_samples_per_burst: Option<u64>,
    pub width_aligned: bool,
    pub number_of_samples_patched: bool,
    pub slice_list_self_closing_detected: bool,
    pub slice_list_patched: bool,
    pub issues: Vec<SafePreflightIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafeProcessorReadinessMatrix {
    pub isce2: ProcessorStatus,
    pub gamma: ProcessorStatus,
    pub gmtsar: ProcessorStatus,
    pub snap: ProcessorStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SafePreflightReport {
    pub safe_dir: String,
    pub mode: SafePreflightMode,
    pub overall_ok: bool,
    pub patched_file_count: usize,
    pub swaths: Vec<SafeSwathPreflightReport>,
    pub processors: SafeProcessorReadinessMatrix,
    pub issues: Vec<SafePreflightIssue>,
}

#[derive(Debug, Error)]
pub enum SafePreflightError {
    #[error("SAFE_PREFLIGHT_INVALID_ROOT: {0}")]
    InvalidRoot(String),
    #[error("SAFE_PREFLIGHT_INVALID_LAYOUT: {0}")]
    InvalidLayout(String),
    #[error("SAFE_PREFLIGHT_INVALID_TIFF: {0}")]
    InvalidTiff(String),
    #[error("SAFE_PREFLIGHT_INVALID_XML: {0}")]
    InvalidXml(String),
    #[error("SAFE_PREFLIGHT_INVALID_XML: {0}")]
    Xml(#[from] quick_xml::Error),
    #[error("SAFE_PREFLIGHT_IO: {0}")]
    Io(#[from] io::Error),
    #[error("SAFE_PREFLIGHT_PATCH_REJECTED: {0}")]
    PatchRejected(String),
}

impl SafePreflightError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidRoot(_) => "SAFE_PREFLIGHT_INVALID_ROOT",
            Self::InvalidLayout(_) => "SAFE_PREFLIGHT_INVALID_LAYOUT",
            Self::InvalidTiff(_) => "SAFE_PREFLIGHT_INVALID_TIFF",
            Self::InvalidXml(_) | Self::Xml(_) => "SAFE_PREFLIGHT_INVALID_XML",
            Self::Io(_) => "SAFE_PREFLIGHT_IO",
            Self::PatchRejected(_) => "SAFE_PREFLIGHT_PATCH_REJECTED",
        }
    }
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, bytes: &[u8]) -> u64 {
        let raw = [bytes[0], bytes[1]];
        match self {
            Self::Little => u64::from(u16::from_le_bytes(raw)),
            Self::Big => u64::from(u16::from_be_bytes(raw)),
        }
    }

    fn u32(self, bytes: &[u8]) -> u64 {
        let raw = [bytes[0], bytes[1], bytes[2], bytes[3]];
        match self {
            Self::Little => u64::from(u32::from_le_bytes(raw)),
            Self::Big => u64::from(u32::from_be_bytes(raw)),
        }
    }

    fn u64(self, bytes: &[u8]) -> u64 {
        let raw: [u8; 8] = bytes[..8].try_into().expect("eight-byte integer");
        match self {
            Self::Little => u64::from_le_bytes(raw),
            Self::Big => u64::from_be_bytes(raw),
        }
    }
}

struct TiffEntry {
    kind: u16,
    count: u64,
    value_at: u64,
    inline: Vec<u8>,
}

fn read_at(file: &mut File, offset: u64, length: usize) -> Result<Vec<u8>, SafePreflightError> {
    let mut bytes = vec![0; length];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Read only the first IFD. All scalar and array locations are checked against
/// real file bounds, including every strip/tile extent.
fn validate_tiff(path: &Path) -> Result<(u64, u64), SafePreflightError> {
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    if file_len < 16 {
        return Err(SafePreflightError::InvalidTiff(
            "TIFF is smaller than a 16-byte header".into(),
        ));
    }
    let header = read_at(&mut file, 0, 16)?;
    let endian = match &header[..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => {
            return Err(SafePreflightError::InvalidTiff(
                "invalid TIFF byte-order marker".into(),
            ))
        }
    };
    let magic = endian.u16(&header[2..4]);
    let (big, header_len, ifd_offset) = match magic {
        42 => (false, 8, endian.u32(&header[4..8])),
        43 => {
            if endian.u16(&header[4..6]) != 8 || endian.u16(&header[6..8]) != 0 {
                return Err(SafePreflightError::InvalidTiff(
                    "invalid BigTIFF header parameters".into(),
                ));
            }
            (true, 16, endian.u64(&header[8..16]))
        }
        _ => {
            return Err(SafePreflightError::InvalidTiff(
                "unsupported TIFF version number".into(),
            ))
        }
    };
    if ifd_offset < header_len || ifd_offset >= file_len {
        return Err(SafePreflightError::InvalidTiff(
            "IFD offset outside file bounds".into(),
        ));
    }
    let count_len = if big { 8 } else { 2 };
    if ifd_offset
        .checked_add(count_len)
        .is_none_or(|end| end > file_len)
    {
        return Err(SafePreflightError::InvalidTiff(
            "truncated IFD count".into(),
        ));
    }
    let count_bytes = read_at(&mut file, ifd_offset, count_len as usize)?;
    let entry_count = if big {
        endian.u64(&count_bytes)
    } else {
        endian.u16(&count_bytes)
    };
    if entry_count == 0 || entry_count > MAX_IFD_ENTRIES {
        return Err(SafePreflightError::InvalidTiff(
            "IFD entry count outside 1..=4096".into(),
        ));
    }
    let entries_start = ifd_offset + count_len;
    let entry_len = if big { 20 } else { 12 };
    let next_len = if big { 8 } else { 4 };
    let table_len = entry_count
        .checked_mul(entry_len)
        .and_then(|length| length.checked_add(next_len))
        .ok_or_else(|| SafePreflightError::InvalidTiff("IFD size overflow".into()))?;
    if entries_start
        .checked_add(table_len)
        .is_none_or(|end| end > file_len)
    {
        return Err(SafePreflightError::InvalidTiff(
            "truncated IFD entry table".into(),
        ));
    }
    let table = read_at(&mut file, entries_start, table_len as usize)?;
    let mut entries = BTreeMap::new();
    for index in 0..entry_count {
        let base = index as usize * entry_len as usize;
        let raw = &table[base..base + entry_len as usize];
        let tag = endian.u16(&raw[..2]) as u16;
        let (kind, count, value_at, inline) = if big {
            (
                endian.u16(&raw[2..4]) as u16,
                endian.u64(&raw[4..12]),
                endian.u64(&raw[12..20]),
                raw[12..20].to_vec(),
            )
        } else {
            (
                endian.u16(&raw[2..4]) as u16,
                endian.u32(&raw[4..8]),
                endian.u32(&raw[8..12]),
                raw[8..12].to_vec(),
            )
        };
        if entries
            .insert(
                tag,
                TiffEntry {
                    kind,
                    count,
                    value_at,
                    inline,
                },
            )
            .is_some()
        {
            return Err(SafePreflightError::InvalidTiff(format!(
                "duplicate TIFF tag {tag}"
            )));
        }
    }

    let mut scalar = |tag: u16| -> Result<u64, SafePreflightError> {
        let entry = entries
            .get(&tag)
            .ok_or_else(|| SafePreflightError::InvalidTiff(format!("missing TIFF tag {tag}")))?;
        if entry.count != 1 {
            return Err(SafePreflightError::InvalidTiff(format!(
                "TIFF tag {tag} must be scalar"
            )));
        }
        let values = tiff_values(&mut file, endian, big, file_len, entry)?;
        Ok(values[0])
    };
    let width = scalar(256)?;
    let height = scalar(257)?;
    if width == 0 || height == 0 {
        return Err(SafePreflightError::InvalidTiff(
            "ImageWidth and ImageLength must be non-zero".into(),
        ));
    }

    let mut array_budget = MAX_TIFF_ARRAY_ELEMENTS;
    let mut values = |tag: u16, budget: &mut u64| -> Result<Vec<u64>, SafePreflightError> {
        let entry = entries
            .get(&tag)
            .ok_or_else(|| SafePreflightError::InvalidTiff(format!("missing TIFF tag {tag}")))?;
        let values = tiff_values(&mut file, endian, big, file_len, entry)?;
        if values.len() as u64 > *budget {
            return Err(SafePreflightError::InvalidTiff(
                "TIFF arrays exceed aggregate element budget".into(),
            ));
        }
        *budget -= values.len() as u64;
        Ok(values)
    };
    let strip_offsets = entries
        .get(&273)
        .map(|_| values(273, &mut array_budget))
        .transpose()?;
    let strip_counts = entries
        .get(&279)
        .map(|_| values(279, &mut array_budget))
        .transpose()?;
    let tile_offsets = entries
        .get(&324)
        .map(|_| values(324, &mut array_budget))
        .transpose()?;
    let tile_counts = entries
        .get(&325)
        .map(|_| values(325, &mut array_budget))
        .transpose()?;
    match (strip_offsets, strip_counts, tile_offsets, tile_counts) {
        (Some(offsets), Some(counts), None, None) => {
            validate_chunks(offsets, counts, file_len, header_len)?
        }
        (None, None, Some(offsets), Some(counts)) => {
            validate_chunks(offsets, counts, file_len, header_len)?
        }
        _ => {
            return Err(SafePreflightError::InvalidTiff(
                "expected exactly one complete strip or tile layout".into(),
            ))
        }
    }
    Ok((width, height))
}

fn tiff_values(
    file: &mut File,
    endian: Endian,
    big: bool,
    file_len: u64,
    entry: &TiffEntry,
) -> Result<Vec<u64>, SafePreflightError> {
    if entry.kind == 16 && !big {
        return Err(SafePreflightError::InvalidTiff(
            "LONG8 is only valid in BigTIFF".into(),
        ));
    }
    let width = match entry.kind {
        3 => 2,
        4 => 4,
        16 => 8,
        _ => {
            return Err(SafePreflightError::InvalidTiff(format!(
                "unsupported TIFF integer field type {}",
                entry.kind
            )))
        }
    };
    if entry.count == 0 || entry.count > MAX_TIFF_ARRAY_ELEMENTS {
        return Err(SafePreflightError::InvalidTiff(
            "TIFF integer count outside safety limit".into(),
        ));
    }
    let length = entry
        .count
        .checked_mul(width)
        .ok_or_else(|| SafePreflightError::InvalidTiff("TIFF array size overflow".into()))?;
    let inline_len = if big { 8 } else { 4 };
    let bytes = if length <= inline_len {
        entry.inline[..length as usize].to_vec()
    } else {
        if entry
            .value_at
            .checked_add(length)
            .is_none_or(|end| end > file_len)
        {
            return Err(SafePreflightError::InvalidTiff(
                "TIFF tag array extends past end of file".into(),
            ));
        }
        read_at(file, entry.value_at, length as usize)?
    };
    Ok(bytes
        .chunks_exact(width as usize)
        .map(|chunk| match width {
            2 => endian.u16(chunk),
            4 => endian.u32(chunk),
            _ => endian.u64(chunk),
        })
        .collect())
}

fn validate_chunks(
    offsets: Vec<u64>,
    counts: Vec<u64>,
    file_len: u64,
    header_len: u64,
) -> Result<(), SafePreflightError> {
    if offsets.is_empty() || offsets.len() != counts.len() {
        return Err(SafePreflightError::InvalidTiff(
            "mismatched or empty TIFF offset/byte-count tables".into(),
        ));
    }
    for (offset, count) in offsets.iter().zip(&counts) {
        if *offset < header_len
            || *count == 0
            || offset.checked_add(*count).is_none_or(|end| end > file_len)
        {
            return Err(SafePreflightError::InvalidTiff(
                "TIFF raster data chunk extends past end of file or is empty".into(),
            ));
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ByteSpan {
    start: usize,
    end: usize,
}

struct XmlTextValue {
    value: Option<u64>,
    content: ByteSpan,
}

struct XmlElement {
    name: Vec<u8>,
    content_start: usize,
    text: Vec<u8>,
}

impl AsRef<[u8]> for XmlElement {
    fn as_ref(&self) -> &[u8] {
        &self.name
    }
}

#[derive(Default)]
struct XmlFields {
    number_of_samples: Option<XmlTextValue>,
    number_of_samples_seen: bool,
    samples_per_burst: Option<u64>,
    samples_per_burst_seen: bool,
    empty_slice_lists: Vec<ByteSpan>,
}

fn local_name(name: &[u8]) -> &[u8] {
    name.rsplit(|byte| *byte == b':').next().unwrap_or(name)
}

fn parse_xml(bytes: &[u8]) -> Result<XmlFields, SafePreflightError> {
    // quick-xml strips a UTF-8 BOM without counting it in buffer_position;
    // parse past it and translate every recorded span back to the input bytes.
    let bom_offset = if bytes.starts_with(b"\xEF\xBB\xBF") {
        3
    } else {
        0
    };
    let mut reader = Reader::from_reader(&bytes[bom_offset..]);
    let mut stack: Vec<XmlElement> = Vec::new();
    let mut fields = XmlFields::default();
    loop {
        let start = bom_offset + reader.buffer_position() as usize;
        match reader.read_event()? {
            Event::Start(event) => {
                let content_start = bom_offset + reader.buffer_position() as usize;
                stack.push(XmlElement {
                    name: local_name(event.name().as_ref()).to_vec(),
                    content_start,
                    text: Vec::new(),
                });
            }
            Event::Empty(event) => {
                let end = bom_offset + reader.buffer_position() as usize;
                inspect_empty(&event, &stack, start, end, &mut fields)?;
            }
            Event::Text(event) => {
                if let Some(element) = stack.last_mut() {
                    element.text.extend_from_slice(event.as_ref());
                }
            }
            Event::CData(event) => {
                if let Some(element) = stack.last_mut() {
                    element.text.extend_from_slice(event.as_ref());
                }
            }
            Event::GeneralRef(_)
                if stack.last().is_some_and(|element| {
                    element.name == b"numberOfSamples" || element.name == b"samplesPerBurst"
                }) =>
            {
                return Err(SafePreflightError::InvalidXml(
                    "general references are not allowed in numeric XML elements".into(),
                ));
            }
            Event::End(event) => {
                let element = stack.pop().ok_or_else(|| {
                    SafePreflightError::InvalidXml("unexpected XML closing tag".into())
                })?;
                if element.name != local_name(event.name().as_ref()) {
                    return Err(SafePreflightError::InvalidXml(
                        "mismatched XML closing tag".into(),
                    ));
                }
                let path = path_is(&stack, b"product/imageAnnotation/imageInformation");
                if path && element.name == b"numberOfSamples" {
                    if fields.number_of_samples_seen {
                        return Err(SafePreflightError::InvalidXml(
                            "duplicate numberOfSamples".into(),
                        ));
                    }
                    fields.number_of_samples_seen = true;
                    fields.number_of_samples = Some(XmlTextValue {
                        value: parse_xml_u64(&element.text)?,
                        content: ByteSpan {
                            start: element.content_start,
                            end: start,
                        },
                    });
                }
                if path_is(&stack, b"product/swathTiming") && element.name == b"samplesPerBurst" {
                    if fields.samples_per_burst_seen {
                        return Err(SafePreflightError::InvalidXml(
                            "duplicate samplesPerBurst".into(),
                        ));
                    }
                    fields.samples_per_burst = parse_xml_u64(&element.text)?;
                    fields.samples_per_burst_seen = true;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err(SafePreflightError::InvalidXml(
            "unclosed XML element".into(),
        ));
    }
    if fields.number_of_samples.is_none() {
        return Err(SafePreflightError::InvalidXml(
            "missing product/imageAnnotation/imageInformation/numberOfSamples".into(),
        ));
    }
    Ok(fields)
}

fn inspect_empty(
    event: &BytesStart<'_>,
    stack: &[XmlElement],
    start: usize,
    end: usize,
    fields: &mut XmlFields,
) -> Result<(), SafePreflightError> {
    let event_name = event.name();
    let name = local_name(event_name.as_ref());
    let attributes = event
        .attributes()
        .map(|attribute| {
            attribute.map_err(|error| SafePreflightError::InvalidXml(error.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if path_is(stack, b"product/imageAnnotation/imageInformation")
        && event_name.as_ref() == b"sliceList"
        && attributes.len() == 1
        && attributes[0].key.as_ref() == b"count"
        && attributes[0].value.as_ref() == b"0"
    {
        fields.empty_slice_lists.push(ByteSpan { start, end });
    }
    if path_is(stack, b"product/imageAnnotation/imageInformation") && name == b"numberOfSamples" {
        if fields.number_of_samples_seen {
            return Err(SafePreflightError::InvalidXml(
                "duplicate numberOfSamples".into(),
            ));
        }
        fields.number_of_samples_seen = true;
    }
    if path_is(stack, b"product/swathTiming") && name == b"samplesPerBurst" {
        if fields.samples_per_burst_seen {
            return Err(SafePreflightError::InvalidXml(
                "duplicate samplesPerBurst".into(),
            ));
        }
        fields.samples_per_burst_seen = true;
    }
    Ok(())
}

fn path_is<T: AsRef<[u8]>>(stack: &[T], path: &[u8]) -> bool {
    let components: Vec<&[u8]> = path.split(|byte| *byte == b'/').collect();
    if stack.len() != components.len() {
        return false;
    }
    stack
        .iter()
        .zip(components)
        .all(|(element, expected)| element.as_ref() == expected)
}

fn parse_xml_u64(bytes: &[u8]) -> Result<Option<u64>, SafePreflightError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| SafePreflightError::InvalidXml("numeric XML value is not UTF-8".into()))?
        .trim();
    if text.is_empty() {
        return Ok(None);
    }
    text.parse::<u64>().map(Some).map_err(|_| {
        SafePreflightError::InvalidXml(format!("invalid non-negative XML integer: {text}"))
    })
}

struct SwathInput {
    stem: String,
    tiff_path: PathBuf,
    xml_path: PathBuf,
    tiff_rel_path: String,
    xml_rel_path: String,
    width: u64,
    height: u64,
}

fn ensure_within(path: &Path, root: &Path) -> Result<(), SafePreflightError> {
    if !path.starts_with(root) {
        return Err(SafePreflightError::InvalidLayout(format!(
            "path escapes canonical SAFE root: {}",
            path.display()
        )));
    }
    Ok(())
}

fn contained_directory(root: &Path, child: &str) -> Result<PathBuf, SafePreflightError> {
    let path = root.join(child);
    let metadata = fs::symlink_metadata(&path).map_err(|_| {
        SafePreflightError::InvalidLayout(format!("missing SAFE directory: {child}"))
    })?;
    if !metadata.file_type().is_dir() && !metadata.file_type().is_symlink() {
        return Err(SafePreflightError::InvalidLayout(format!(
            "SAFE path is not a directory: {child}"
        )));
    }
    let canonical = fs::canonicalize(&path)?;
    if !fs::metadata(&canonical)?.is_dir() {
        return Err(SafePreflightError::InvalidLayout(format!(
            "SAFE path is not a directory: {child}"
        )));
    }
    ensure_within(&canonical, root)?;
    Ok(canonical)
}

fn discover_swaths(
    safe_dir: &Path,
) -> Result<(PathBuf, PathBuf, Vec<SwathInput>), SafePreflightError> {
    if !safe_dir.exists() || !safe_dir.is_dir() {
        return Err(SafePreflightError::InvalidRoot(
            "SAFE path does not exist or is not a directory".into(),
        ));
    }
    let root = fs::canonicalize(safe_dir)?;
    let manifest = root.join("manifest.safe");
    let manifest_meta = fs::metadata(&manifest)
        .map_err(|_| SafePreflightError::InvalidLayout("missing manifest.safe".into()))?;
    if !manifest_meta.is_file() {
        return Err(SafePreflightError::InvalidLayout(
            "manifest.safe is not a file".into(),
        ));
    }
    ensure_within(&fs::canonicalize(manifest)?, &root)?;
    let annotation = contained_directory(&root, "annotation")?;
    let measurement = contained_directory(&root, "measurement")?;
    let measurement_entries = fs::read_dir(&measurement)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    let mut tiffs = BTreeMap::new();
    for path in measurement_entries {
        let canonical = fs::canonicalize(&path)?;
        ensure_within(&canonical, &root)?;
        if !canonical.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if extension != "tif" && extension != "tiff" {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| {
                SafePreflightError::InvalidLayout("measurement filename is not UTF-8".into())
            })?;
        let stem = stem.to_owned();
        if tiffs.insert(stem.clone(), path).is_some() {
            return Err(SafePreflightError::InvalidLayout(format!(
                "duplicate canonical measurement stem: {stem}"
            )));
        }
    }
    if tiffs.is_empty() || tiffs.len() > MAX_SWATHS {
        return Err(SafePreflightError::InvalidLayout(format!(
            "SAFE must contain 1..={MAX_SWATHS} measurement TIFFs"
        )));
    }
    let annotation_entries = fs::read_dir(&annotation)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    let mut xmls = BTreeMap::new();
    for path in annotation_entries {
        let canonical = fs::canonicalize(&path)?;
        ensure_within(&canonical, &root)?;
        if !canonical.is_file() {
            continue;
        }
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if extension != "xml" {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| {
                SafePreflightError::InvalidLayout("annotation filename is not UTF-8".into())
            })?;
        let stem = stem.to_owned();
        if xmls.insert(stem.clone(), path).is_some() {
            return Err(SafePreflightError::InvalidLayout(format!(
                "duplicate canonical annotation stem: {stem}"
            )));
        }
    }
    for stem in xmls.keys() {
        if !tiffs.contains_key(stem) {
            return Err(SafePreflightError::InvalidLayout(format!(
                "orphan annotation XML without matching measurement TIFF: {stem}"
            )));
        }
    }
    let mut swaths = Vec::with_capacity(tiffs.len());
    for (stem, tiff_path) in tiffs {
        let xml_path = xmls.get(&stem).cloned().ok_or_else(|| {
            SafePreflightError::InvalidLayout(format!(
                "orphan measurement TIFF without matching annotation XML: {stem}"
            ))
        })?;
        let xml_len = fs::metadata(&xml_path)?.len();
        if xml_len == 0 || xml_len > MAX_XML_BYTES {
            return Err(SafePreflightError::InvalidLayout(format!(
                "annotation XML size outside 1..={} bytes: {stem}",
                MAX_XML_BYTES
            )));
        }
        // Validate all binaries and XML during the no-write phase as well.
        let (width, height) = validate_tiff(&tiff_path)?;
        let mut bytes = Vec::with_capacity(xml_len as usize);
        File::open(&xml_path)?
            .take(MAX_XML_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_XML_BYTES {
            return Err(SafePreflightError::InvalidLayout(
                "annotation XML exceeded size cap while reading".into(),
            ));
        }
        parse_xml(&bytes)?;
        let tiff_rel_path = path_relative(&root, &tiff_path)?;
        let xml_rel_path = path_relative(&root, &xml_path)?;
        swaths.push(SwathInput {
            stem,
            tiff_path,
            xml_path,
            tiff_rel_path,
            xml_rel_path,
            width,
            height,
        });
    }
    Ok((root, annotation, swaths))
}

fn path_relative(root: &Path, path: &Path) -> Result<String, SafePreflightError> {
    let canonical = fs::canonicalize(path)?;
    ensure_within(&canonical, root)?;
    canonical
        .strip_prefix(root)
        .map_err(|_| SafePreflightError::InvalidLayout("path is outside SAFE root".into()))?
        .components()
        .map(|component| {
            component
                .as_os_str()
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| {
                    SafePreflightError::InvalidLayout("SAFE relative path is not UTF-8".into())
                })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|components| components.join("/"))
}

fn read_bounded_xml(path: &Path) -> Result<Vec<u8>, SafePreflightError> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_XML_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_XML_BYTES {
        return Err(SafePreflightError::InvalidLayout(
            "annotation XML exceeded size cap while reading".into(),
        ));
    }
    Ok(bytes)
}

fn issue(code: &str, severity: &str, stem: &str, message: impl Into<String>) -> SafePreflightIssue {
    SafePreflightIssue {
        code: code.to_owned(),
        severity: severity.to_owned(),
        swath_stem: Some(stem.to_owned()),
        message: message.into(),
    }
}

fn worst(current: ProcessorStatus, next: ProcessorStatus) -> ProcessorStatus {
    let rank = |status: ProcessorStatus| match status {
        ProcessorStatus::Blocked => 3,
        ProcessorStatus::Patchable => 2,
        ProcessorStatus::Ready => 1,
        ProcessorStatus::AdvisoryUntested => 0,
    };
    if rank(next) > rank(current) {
        next
    } else {
        current
    }
}

fn apply_replacements(bytes: &[u8], mut replacements: Vec<(ByteSpan, Vec<u8>)>) -> Vec<u8> {
    replacements.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut output = bytes.to_vec();
    let mut cursor = bytes.len();
    for (span, replacement) in replacements {
        if span.end > cursor || span.start > span.end {
            // Unreachable for the two disjoint fields; fail closed rather than
            // silently constructing overlapping output if that ever changes.
            return Vec::new();
        }
        output.splice(span.start..span.end, replacement);
        cursor = span.start;
    }
    output
}

#[cfg(windows)]
fn replace_file_atomic(
    tmp: &Path,
    target: &Path,
    original_permissions: fs::Permissions,
) -> io::Result<()> {
    const BACKOFF_MS: [u64; 5] = [10, 20, 40, 80, 120];
    let mut last_err = None;
    let mut cleared_target_readonly = false;
    for attempt in 0..=BACKOFF_MS.len() {
        match fs::rename(tmp, target) {
            Ok(()) => {
                if original_permissions.readonly() {
                    let _ = fs::set_permissions(target, original_permissions);
                }
                return Ok(());
            }
            Err(err)
                if err.kind() == io::ErrorKind::PermissionDenied
                    || matches!(err.raw_os_error(), Some(5 | 32 | 33)) =>
            {
                if let Ok(meta) = fs::metadata(target) {
                    let mut perms = meta.permissions();
                    if perms.readonly() {
                        // Windows FILE_ATTRIBUTE_READONLY has no Unix world-writable bit semantics.
                        #[allow(clippy::permissions_set_readonly_false)]
                        perms.set_readonly(false);
                        if fs::set_permissions(target, perms).is_ok() {
                            cleared_target_readonly = true;
                        }
                    }
                }
                last_err = Some(err);
                if let Some(&delay_ms) = BACKOFF_MS.get(attempt) {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                }
            }
            Err(err) => {
                if cleared_target_readonly {
                    let _ = fs::set_permissions(target, original_permissions);
                }
                return Err(err);
            }
        }
    }
    if cleared_target_readonly {
        let _ = fs::set_permissions(target, original_permissions);
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "failed to replace SAFE XML file atomically",
        )
    }))
}

#[cfg(not(windows))]
fn replace_file_atomic(
    tmp: &Path,
    target: &Path,
    original_permissions: fs::Permissions,
) -> io::Result<()> {
    fs::set_permissions(tmp, original_permissions)?;
    fs::rename(tmp, target)
}

fn atomic_replace(path: &Path, bytes: &[u8]) -> Result<(), SafePreflightError> {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let permissions = fs::metadata(path)?.permissions();
    for _ in 0..32 {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(
            ".{}.p2a-{}-{serial}.tmp",
            path.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id()
        ));
        let mut file = match OpenOptions::new().write(true).create_new(true).open(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        };
        let result = (|| -> io::Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            replace_file_atomic(&temp, path, permissions.clone())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return result.map_err(Into::into);
    }
    Err(SafePreflightError::PatchRejected(
        "could not allocate an exclusive temporary XML path".into(),
    ))
}

struct StagedPatch {
    path: PathBuf,
    bytes: Vec<u8>,
}

fn preflight_swath(
    swath: &SwathInput,
    mode: SafePreflightMode,
) -> Result<(SafeSwathPreflightReport, Option<StagedPatch>), SafePreflightError> {
    let bytes = read_bounded_xml(&swath.xml_path)?;
    let fields = parse_xml(&bytes)?;
    let samples_per_burst = fields.samples_per_burst;
    let number = fields
        .number_of_samples
        .as_ref()
        .and_then(|field| field.value);
    let samples_match = samples_per_burst == Some(swath.width);
    let width_mismatch = samples_match && number != Some(swath.width);
    let empty_slice = !fields.empty_slice_lists.is_empty();
    let mut issues = Vec::new();
    if width_mismatch {
        issues.push(issue(
            "RANGE_WIDTH_NUMBER_OF_SAMPLES_MISMATCH",
            "warning",
            &swath.stem,
            format!(
                "TIFF width {} does not match numberOfSamples {}; samplesPerBurst matches the TIFF width",
                swath.width,
                number.map_or_else(|| "missing".to_owned(), |value| value.to_string())
            ),
        ));
    }
    if !samples_match {
        issues.push(issue(
            "SWATH_SAMPLES_PER_BURST_MISMATCH",
            "error",
            &swath.stem,
            format!(
                "samplesPerBurst {} does not match TIFF width {}; refusing to infer burst metadata",
                samples_per_burst.map_or_else(|| "missing".to_owned(), |value| value.to_string()),
                swath.width
            ),
        ));
    }
    if empty_slice {
        issues.push(issue(
            "GMTSAR_EMPTY_SLICELIST_SELF_CLOSING",
            "warning",
            &swath.stem,
            "empty self-closing sliceList requires GMTSAR normalization",
        ));
    }
    let patch = mode == SafePreflightMode::InspectAndPatch && samples_match;
    let number_patched = patch && width_mismatch;
    let slice_patched = patch && empty_slice;
    let mut staged_patch = None;
    if patch && (width_mismatch || empty_slice) {
        let mut replacements = Vec::new();
        if width_mismatch {
            let content = fields
                .number_of_samples
                .as_ref()
                .ok_or_else(|| SafePreflightError::InvalidXml("missing numberOfSamples".into()))?
                .content;
            replacements.push((content, swath.width.to_string().into_bytes()));
        }
        replacements.extend(
            fields
                .empty_slice_lists
                .iter()
                .map(|span| (*span, b"<sliceList count=\"0\"></sliceList>".to_vec())),
        );
        let patched = apply_replacements(&bytes, replacements);
        if patched.is_empty() {
            return Err(SafePreflightError::PatchRejected(
                "overlapping XML replacement spans".into(),
            ));
        }
        // Never rename unverified output. Re-parsing also enforces the
        // idempotency contract before the bytes reach the temp file.
        let reparsed = parse_xml(&patched)?;
        if reparsed
            .number_of_samples
            .as_ref()
            .and_then(|field| field.value)
            != Some(swath.width)
            || !reparsed.empty_slice_lists.is_empty()
            || reparsed.samples_per_burst != samples_per_burst
        {
            return Err(SafePreflightError::PatchRejected(
                "patched XML failed semantic re-parse".into(),
            ));
        }
        staged_patch = Some(StagedPatch {
            path: swath.xml_path.clone(),
            bytes: patched,
        });
    }
    Ok((
        SafeSwathPreflightReport {
            swath_stem: swath.stem.clone(),
            tiff_rel_path: swath.tiff_rel_path.clone(),
            xml_rel_path: swath.xml_rel_path.clone(),
            tiff_image_width: swath.width,
            tiff_image_length: swath.height,
            xml_number_of_samples: number,
            xml_samples_per_burst: samples_per_burst,
            width_aligned: number == Some(swath.width) || number_patched,
            number_of_samples_patched: number_patched,
            slice_list_self_closing_detected: empty_slice,
            slice_list_patched: slice_patched,
            issues,
        },
        staged_patch,
    ))
}

/// Validate a SAFE directory and optionally apply the two narrowly scoped XML
/// normalizations. Invalid inputs return an error before any file is written.
pub fn validate_or_patch_safe_dir(
    safe_dir: &Path,
    mode: SafePreflightMode,
) -> Result<SafePreflightReport, SafePreflightError> {
    let (root, annotation, swaths) = discover_swaths(safe_dir)?;
    // Revalidate canonical containment immediately before the write phase.
    for swath in &swaths {
        ensure_within(&fs::canonicalize(&swath.tiff_path)?, &root)?;
        ensure_within(&fs::canonicalize(&swath.xml_path)?, &root)?;
        let canonical_annotation = fs::canonicalize(&annotation)?;
        ensure_within(&canonical_annotation, &root)?;
    }
    let mut reports = Vec::with_capacity(swaths.len());
    let mut isce2 = ProcessorStatus::Ready;
    let mut gamma = ProcessorStatus::Ready;
    let mut gmtsar = ProcessorStatus::Ready;
    let mut issues = Vec::new();
    let mut staged_patches = Vec::new();
    for swath in swaths {
        let (report, staged_patch) = preflight_swath(&swath, mode)?;
        let blocked = report
            .issues
            .iter()
            .any(|issue| issue.code == "SWATH_SAMPLES_PER_BURST_MISMATCH");
        if blocked {
            isce2 = worst(isce2, ProcessorStatus::Blocked);
            gamma = worst(gamma, ProcessorStatus::Blocked);
            gmtsar = worst(gmtsar, ProcessorStatus::Blocked);
        } else {
            isce2 = worst(isce2, ProcessorStatus::Ready);
            gamma = worst(
                gamma,
                if report.width_aligned {
                    ProcessorStatus::Ready
                } else {
                    ProcessorStatus::Patchable
                },
            );
            if report.slice_list_patched || !report.slice_list_self_closing_detected {
                gmtsar = worst(gmtsar, ProcessorStatus::Ready);
            } else {
                gmtsar = worst(gmtsar, ProcessorStatus::Patchable);
            }
        }
        if let Some(staged_patch) = staged_patch {
            staged_patches.push(staged_patch);
        }
        issues.extend(report.issues.iter().cloned());
        reports.push(report);
    }
    let overall_ok = issues.iter().all(|issue| issue.severity != "error");
    let mut patched_file_count = 0;
    if mode == SafePreflightMode::InspectAndPatch && overall_ok {
        // Every swath and every candidate buffer has been validated above.
        // A blocked product must never partially rewrite otherwise-good swaths.
        for staged_patch in staged_patches {
            atomic_replace(&staged_patch.path, &staged_patch.bytes)?;
            patched_file_count += 1;
        }
        for report in &mut reports {
            if report.number_of_samples_patched {
                report.xml_number_of_samples = Some(report.tiff_image_width);
            }
        }
    } else {
        for report in &mut reports {
            report.number_of_samples_patched = false;
            report.slice_list_patched = false;
            report.width_aligned = report.xml_number_of_samples == Some(report.tiff_image_width);
        }
    }
    Ok(SafePreflightReport {
        safe_dir: root.to_string_lossy().into_owned(),
        mode,
        overall_ok,
        patched_file_count,
        swaths: reports,
        processors: SafeProcessorReadinessMatrix {
            isce2,
            gamma,
            gmtsar,
            snap: ProcessorStatus::AdvisoryUntested,
        },
        issues,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn atomic_replace_replaces_readonly_target_and_leaves_no_temp_files() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "eostage-safe-preflight-ro-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("s1a-iw1-slc.xml");
        fs::write(&target, b"<old/>").unwrap();

        let mut perms = fs::metadata(&target).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&target, perms).unwrap();

        atomic_replace(&target, b"<patched/>")
            .expect("atomic_replace must succeed on readonly target");
        assert_eq!(fs::read(&target).unwrap(), b"<patched/>");
        assert!(
            fs::metadata(&target).unwrap().permissions().readonly(),
            "atomic_replace must preserve readonly permission on target"
        );

        let leftover_tmps: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftover_tmps.is_empty(),
            "must not leave temporary files behind"
        );

        // Restore writable bit before cleanup on Windows.
        let mut cleanup_perms = fs::metadata(&target).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        cleanup_perms.set_readonly(false);
        let _ = fs::set_permissions(&target, cleanup_perms);
        let _ = fs::remove_dir_all(&dir);
    }
}
