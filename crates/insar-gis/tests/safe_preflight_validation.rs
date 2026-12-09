use insar_gis::safe_preflight::{validate_or_patch_safe_dir, ProcessorStatus, SafePreflightMode};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let serial = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "eostage-safe-preflight-{}-{serial}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn safe(&self, name: &str) -> PathBuf {
        let safe = self.0.join(name);
        fs::create_dir_all(safe.join("annotation")).unwrap();
        fs::create_dir_all(safe.join("measurement")).unwrap();
        fs::write(safe.join("manifest.safe"), "<xml/>\n").unwrap();
        safe
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy)]
enum TiffVariant {
    ClassicLe,
    ClassicBe,
    BigLe,
    BigBe,
}

impl TiffVariant {
    fn all() -> [Self; 4] {
        [Self::ClassicLe, Self::ClassicBe, Self::BigLe, Self::BigBe]
    }
}

fn tiff(variant: TiffVariant, width: u64, height: u64) -> Vec<u8> {
    let big = matches!(variant, TiffVariant::BigLe | TiffVariant::BigBe);
    let little = matches!(variant, TiffVariant::ClassicLe | TiffVariant::BigLe);
    let u16 = |value: u16| {
        if little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    };
    let u32 = |value: u32| {
        if little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    };
    let u64 = |value: u64| {
        if little {
            value.to_le_bytes()
        } else {
            value.to_be_bytes()
        }
    };
    let header_len = if big { 16 } else { 8 };
    let ifd_len = if big { 8 + 4 * 20 + 8 } else { 2 + 4 * 12 + 4 };
    let data_offset = header_len + ifd_len;
    let mut bytes = Vec::new();
    if little {
        bytes.extend_from_slice(b"II");
    } else {
        bytes.extend_from_slice(b"MM");
    }
    bytes.extend_from_slice(&u16(if big { 43 } else { 42 }));
    if big {
        bytes.extend_from_slice(&u16(8));
        bytes.extend_from_slice(&u16(0));
        bytes.extend_from_slice(&u64(header_len as u64));
        bytes.extend_from_slice(&u64(4));
    } else {
        bytes.extend_from_slice(&u32(header_len));
        bytes.extend_from_slice(&u16(4));
    }
    for (tag, value) in [
        (256, width),
        (257, height),
        (273, data_offset as u64),
        (279, 8),
    ] {
        bytes.extend_from_slice(&u16(tag));
        bytes.extend_from_slice(&u16(4)); // LONG
        if big {
            bytes.extend_from_slice(&u64(1));
            // BigTIFF inline LONG values are left-justified in the 8-byte field.
            bytes.extend_from_slice(&u32(value as u32));
            bytes.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            bytes.extend_from_slice(&u32(1));
            bytes.extend_from_slice(&u32(value as u32));
        }
    }
    if big {
        bytes.extend_from_slice(&u64(0));
    } else {
        bytes.extend_from_slice(&u32(0));
    }
    assert_eq!(bytes.len(), data_offset as usize);
    bytes.extend_from_slice(&[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0]);
    bytes
}

fn xml(number: &str, samples: &str, slice: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- preserve this comment -->
<product xmlns="urn:sentinel:test">
  <imageAnnotation><imageInformation>
    <numberOfSamples>{number}</numberOfSamples>
    <sliceList count="2"><slice count="1">keep</slice></sliceList>
    {slice}
  </imageInformation></imageAnnotation>
  <swathTiming><samplesPerBurst>{samples}</samplesPerBurst></swathTiming>
</product>
"#
    )
    .into_bytes()
}

fn add_swath(safe: &Path, stem: &str, bytes: &[u8], annotation: &[u8]) {
    fs::write(safe.join("measurement").join(format!("{stem}.tiff")), bytes).unwrap();
    fs::write(
        safe.join("annotation").join(format!("{stem}.xml")),
        annotation,
    )
    .unwrap();
}

fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, path: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                visit(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().to_owned(),
                    fs::read(path).unwrap(),
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files);
    files
}

fn has_temp(files: &BTreeMap<PathBuf, Vec<u8>>) -> bool {
    files
        .keys()
        .any(|path| path.extension().and_then(|value| value.to_str()) == Some("tmp"))
}

#[test]
fn classic_and_bigtiff_le_be_are_validated_patched_and_idempotent() {
    for (index, variant) in TiffVariant::all().into_iter().enumerate() {
        let scratch = Scratch::new();
        let safe = scratch.safe(&format!("variant-{index}"));
        add_swath(
            &safe,
            "iw1",
            &tiff(variant, 21351, 17019),
            &xml("21350", "21351", ""),
        );
        let before = snapshot(&safe);
        let inspect = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectOnly)
            .unwrap_or_else(|error| panic!("variant {index}: {error}"));
        assert_eq!(before, snapshot(&safe), "inspect must not write");
        assert!(inspect.overall_ok);
        assert_eq!(inspect.patched_file_count, 0);
        assert_eq!(inspect.processors.isce2, ProcessorStatus::Ready);
        assert_eq!(inspect.processors.gamma, ProcessorStatus::Patchable);
        assert_eq!(inspect.processors.gmtsar, ProcessorStatus::Ready);
        assert_eq!(inspect.processors.snap, ProcessorStatus::AdvisoryUntested);
        assert!(!inspect.swaths[0].width_aligned);
        assert_eq!(
            inspect.swaths[0].issues[0].code,
            "RANGE_WIDTH_NUMBER_OF_SAMPLES_MISMATCH"
        );

        let patched =
            validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
        assert!(patched.overall_ok);
        assert_eq!(patched.patched_file_count, 1);
        assert!(patched.swaths[0].number_of_samples_patched);
        assert!(patched.swaths[0].width_aligned);
        assert_eq!(patched.swaths[0].xml_number_of_samples, Some(21351));
        assert_eq!(patched.processors.gamma, ProcessorStatus::Ready);
        let xml_path = safe.join("annotation/iw1.xml");
        let after = fs::read(&xml_path).unwrap();
        assert!(
            String::from_utf8_lossy(&after).contains("<numberOfSamples>21351</numberOfSamples>")
        );
        assert_eq!(
            String::from_utf8_lossy(&after)
                .matches("preserve this comment")
                .count(),
            1
        );
        assert!(!has_temp(&snapshot(&safe)));

        let second = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
        assert_eq!(second.patched_file_count, 0);
        assert!(!second.swaths[0].number_of_samples_patched);
        assert_eq!(fs::read(xml_path).unwrap(), after);
        assert_eq!(snapshot(&safe).len(), before.len());
    }
}

#[test]
fn truncated_tiff_invalid_magic_and_ifd_offset_fail_without_mutation() {
    let valid = tiff(TiffVariant::ClassicLe, 21351, 100);
    let mut bad_ifd = valid.clone();
    bad_ifd[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
    let cases = [
        valid[..7].to_vec(),
        b"not a TIFF at all........".to_vec(),
        bad_ifd,
    ];
    for (index, bytes) in cases.into_iter().enumerate() {
        let scratch = Scratch::new();
        let safe = scratch.safe(&format!("bad-tiff-{index}"));
        add_swath(&safe, "iw1", &bytes, &xml("21350", "21351", ""));
        let before = snapshot(&safe);
        let error =
            validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
        assert!(error.code().contains("TIFF"));
        assert_eq!(snapshot(&safe), before);
    }
}

#[test]
fn excessive_ifd_entry_count_fails_without_mutation() {
    let scratch = Scratch::new();
    let safe = scratch.safe("too-many-tags");
    let mut bytes = tiff(TiffVariant::ClassicLe, 21351, 100);
    bytes[8..10].copy_from_slice(&4097_u16.to_le_bytes());
    add_swath(&safe, "iw1", &bytes, &xml("21350", "21351", ""));
    let before = snapshot(&safe);
    let error = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
    assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_TIFF");
    assert_eq!(snapshot(&safe), before);
}

#[test]
fn real_strip_ranges_past_eof_are_rejected_before_any_swath_is_patched() {
    let scratch = Scratch::new();
    let safe = scratch.safe("bad-strip");
    let mut bad = tiff(TiffVariant::ClassicLe, 21351, 100);
    // Second strip byte count's inline value follows the four directory entries.
    let byte_count_position = 8 + 2 + 3 * 12 + 8;
    bad[byte_count_position..byte_count_position + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    add_swath(
        &safe,
        "aaa-good",
        &tiff(TiffVariant::ClassicLe, 21351, 100),
        &xml("21350", "21351", ""),
    );
    add_swath(&safe, "zzz-bad", &bad, &xml("21350", "21351", ""));
    let before = snapshot(&safe);
    let error = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
    assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_TIFF");
    assert_eq!(
        snapshot(&safe),
        before,
        "all swaths must be checked before writes"
    );
}

#[test]
fn mismatched_offset_byte_count_tables_and_empty_chunks_fail_closed() {
    for tag in [273, 279] {
        let scratch = Scratch::new();
        let safe = scratch.safe("incomplete-layout");
        let mut bytes = tiff(TiffVariant::ClassicLe, 21351, 100);
        // Corrupt one required integer tag's field type while keeping the IFD
        // structurally readable; the layout must still fail closed.
        let tag_index = if tag == 273 { 2 } else { 3 };
        let field_type_position = 8 + 2 + tag_index * 12 + 2;
        bytes[field_type_position..field_type_position + 2].copy_from_slice(&1_u16.to_le_bytes());
        add_swath(&safe, "iw1", &bytes, &xml("21350", "21351", ""));
        let before = snapshot(&safe);
        assert!(validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).is_err());
        assert_eq!(snapshot(&safe), before);
    }

    let scratch = Scratch::new();
    let safe = scratch.safe("zero-chunk");
    let mut bytes = tiff(TiffVariant::ClassicLe, 21351, 100);
    let position = 8 + 2 + 3 * 12 + 8;
    bytes[position..position + 4].copy_from_slice(&0_u32.to_le_bytes());
    add_swath(&safe, "iw1", &bytes, &xml("21350", "21351", ""));
    assert!(validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).is_err());
}

#[test]
fn missing_and_corrupt_samples_per_burst_block_every_processor_and_never_write() {
    for samples in ["21349", ""] {
        let scratch = Scratch::new();
        let safe = scratch.safe("bad-samples");
        add_swath(
            &safe,
            "iw1",
            &tiff(TiffVariant::BigLe, 21351, 100),
            &xml("21350", samples, ""),
        );
        let before = snapshot(&safe);
        let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
        assert!(!report.overall_ok);
        assert_eq!(report.patched_file_count, 0);
        assert_eq!(report.processors.isce2, ProcessorStatus::Blocked);
        assert_eq!(report.processors.gamma, ProcessorStatus::Blocked);
        assert_eq!(report.processors.gmtsar, ProcessorStatus::Blocked);
        assert_eq!(report.processors.snap, ProcessorStatus::AdvisoryUntested);
        assert!(report
            .issues
            .iter()
            .any(|issue| issue.code == "SWATH_SAMPLES_PER_BURST_MISMATCH"));
        assert_eq!(snapshot(&safe), before);
    }
}

#[test]
fn empty_slice_list_spellings_are_patched_without_touching_siblings() {
    for slice in ["<sliceList count=\"0\"/>", "<sliceList count=\"0\" />"] {
        let scratch = Scratch::new();
        let safe = scratch.safe("empty-slice");
        let original = xml("21351", "21351", slice);
        add_swath(
            &safe,
            "iw1",
            &tiff(TiffVariant::ClassicBe, 21351, 100),
            &original,
        );
        let inspect = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectOnly).unwrap();
        assert!(inspect.swaths[0].slice_list_self_closing_detected);
        assert!(!inspect.swaths[0].slice_list_patched);
        assert_eq!(inspect.processors.isce2, ProcessorStatus::Ready);
        assert_eq!(inspect.processors.gamma, ProcessorStatus::Ready);
        assert_eq!(inspect.processors.gmtsar, ProcessorStatus::Patchable);
        assert_eq!(fs::read(safe.join("annotation/iw1.xml")).unwrap(), original);

        let patched =
            validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
        assert!(patched.swaths[0].slice_list_patched);
        assert_eq!(patched.patched_file_count, 1);
        assert_eq!(patched.processors.gmtsar, ProcessorStatus::Ready);
        let output = fs::read_to_string(safe.join("annotation/iw1.xml")).unwrap();
        assert!(output.contains("<sliceList count=\"0\"></sliceList>"));
        assert!(
            output.contains("<sliceList count=\"2\"><slice count=\"1\">keep</slice></sliceList>")
        );
        assert!(output.contains("<!-- preserve this comment -->"));
        assert!(!output.contains("<sliceList count=\"0\" />"));
        let second = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
        assert_eq!(second.patched_file_count, 0);
        assert!(!second.swaths[0].slice_list_self_closing_detected);
        assert!(!has_temp(&snapshot(&safe)));
    }
}

#[test]
fn combined_patches_use_exact_byte_spans_and_count_one_file() {
    let scratch = Scratch::new();
    let safe = scratch.safe("combined");
    let original = xml("21350", "21351", "<sliceList count=\"0\" />");
    add_swath(
        &safe,
        "iw1",
        &tiff(TiffVariant::BigBe, 21351, 100),
        &original,
    );
    let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
    assert_eq!(report.patched_file_count, 1);
    assert!(report.swaths[0].number_of_samples_patched);
    assert!(report.swaths[0].slice_list_patched);
    assert_eq!(report.processors.gamma, ProcessorStatus::Ready);
    assert_eq!(report.processors.gmtsar, ProcessorStatus::Ready);
    let expected = String::from_utf8(original)
        .unwrap()
        .replacen(">21350<", ">21351<", 1)
        .replace(
            "<sliceList count=\"0\" />",
            "<sliceList count=\"0\"></sliceList>",
        );
    assert_eq!(
        fs::read_to_string(safe.join("annotation/iw1.xml")).unwrap(),
        expected
    );
    assert!(!has_temp(&snapshot(&safe)));
}

#[test]
fn malformed_xml_and_zero_image_dimensions_fail_without_mutation() {
    for (bytes, annotation) in [
        (
            tiff(TiffVariant::ClassicLe, 0, 100),
            xml("21351", "21351", ""),
        ),
        (
            tiff(TiffVariant::ClassicLe, 21351, 100),
            b"<product><imageAnnotation>".to_vec(),
        ),
    ] {
        let scratch = Scratch::new();
        let safe = scratch.safe("malformed");
        add_swath(&safe, "iw1", &bytes, &annotation);
        let before = snapshot(&safe);
        assert!(validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).is_err());
        assert_eq!(snapshot(&safe), before);
    }
}

#[test]
fn missing_manifest_and_orphan_tiff_leave_no_side_effects() {
    for case in ["manifest", "orphan"] {
        let scratch = Scratch::new();
        let safe = scratch.safe(case);
        add_swath(
            &safe,
            "iw1",
            &tiff(TiffVariant::ClassicLe, 21351, 100),
            &xml("21350", "21351", ""),
        );
        if case == "manifest" {
            fs::remove_file(safe.join("manifest.safe")).unwrap();
        } else {
            fs::remove_file(safe.join("annotation/iw1.xml")).unwrap();
        }
        let before = snapshot(&safe);
        let error =
            validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
        assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_LAYOUT");
        assert_eq!(snapshot(&safe), before);
    }
}

#[cfg(unix)]
#[test]
fn escaping_annotation_and_measurement_symlinks_are_rejected() {
    use std::os::unix::fs::symlink;
    for directory in ["annotation", "measurement"] {
        let scratch = Scratch::new();
        let safe = scratch.safe("escape");
        add_swath(
            &safe,
            "iw1",
            &tiff(TiffVariant::ClassicLe, 21351, 100),
            &xml("21350", "21351", ""),
        );
        let name = if directory == "annotation" {
            "iw1.xml"
        } else {
            "iw1.tiff"
        };
        let outside = scratch.0.join(format!("outside-{name}"));
        fs::copy(safe.join(directory).join(name), &outside).unwrap();
        fs::remove_file(safe.join(directory).join(name)).unwrap();
        symlink(&outside, safe.join(directory).join(name)).unwrap();
        let before = snapshot(&safe);
        let error =
            validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
        assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_LAYOUT");
        assert_eq!(snapshot(&safe), before);
        assert_eq!(
            fs::read(outside).unwrap(),
            if directory == "annotation" {
                xml("21350", "21351", "")
            } else {
                tiff(TiffVariant::ClassicLe, 21351, 100)
            }
        );
    }
}

#[cfg(unix)]
#[test]
fn read_only_annotation_directory_returns_io_error_without_temp_or_xml_changes() {
    use std::os::unix::fs::PermissionsExt;
    for slice in ["", "<sliceList count=\"0\"/>"] {
        let scratch = Scratch::new();
        let safe = scratch.safe("read-only");
        add_swath(
            &safe,
            "iw1",
            &tiff(TiffVariant::ClassicLe, 21351, 100),
            &xml("21350", "21351", slice),
        );
        let xml_path = safe.join("annotation/iw1.xml");
        let original = fs::read(&xml_path).unwrap();
        let before = snapshot(&safe);
        let annotation = safe.join("annotation");
        fs::set_permissions(&annotation, fs::Permissions::from_mode(0o555)).unwrap();
        let result = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch);
        fs::set_permissions(&annotation, fs::Permissions::from_mode(0o755)).unwrap();
        let error = result.unwrap_err();
        assert_eq!(error.code(), "SAFE_PREFLIGHT_IO");
        assert!(error.to_string().contains("Permission denied"));
        assert_eq!(fs::read(&xml_path).unwrap(), original);
        let after = snapshot(&safe);
        assert_eq!(after, before);
        assert!(!has_temp(&after));
    }
}

#[test]
fn oversized_xml_is_rejected_before_read_or_write() {
    let scratch = Scratch::new();
    let safe = scratch.safe("large-xml");
    add_swath(
        &safe,
        "iw1",
        &tiff(TiffVariant::ClassicLe, 21351, 100),
        &xml("21350", "21351", ""),
    );
    let xml_path = safe.join("annotation/iw1.xml");
    let file = OpenOptions::new().write(true).open(&xml_path).unwrap();
    file.set_len(64 * 1024 * 1024 + 1).unwrap();
    let before = snapshot(&safe);
    let error = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
    assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_LAYOUT");
    assert_eq!(snapshot(&safe), before);
}

#[test]
fn swath_count_limit_is_enforced_without_mutation() {
    let scratch = Scratch::new();
    let safe = scratch.safe("too-many-swaths");
    let tiff_bytes = tiff(TiffVariant::ClassicLe, 21351, 100);
    let xml_bytes = xml("21350", "21351", "");
    for index in 0..65 {
        add_swath(&safe, &format!("iw{index:02}"), &tiff_bytes, &xml_bytes);
    }
    let before = snapshot(&safe);
    let error = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
    assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_LAYOUT");
    assert_eq!(snapshot(&safe), before);
}

#[test]
fn tile_layout_is_structurally_validated() {
    let mut bytes = tiff(TiffVariant::ClassicLe, 21351, 100);
    // TileOffsets + TileByteCounts replace the strip tags in the same slots.
    for (base, tag) in [(8 + 2 + 2 * 12, 324_u16), (8 + 2 + 3 * 12, 325_u16)] {
        bytes[base..base + 2].copy_from_slice(&tag.to_le_bytes());
    }
    let scratch = Scratch::new();
    let safe = scratch.safe("tiles");
    add_swath(&safe, "iw1", &bytes, &xml("21351", "21351", ""));
    let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectOnly).unwrap();
    assert!(report.overall_ok);
    assert_eq!(report.swaths[0].tiff_image_width, 21351);
    assert_eq!(report.swaths[0].tiff_image_length, 100);
}

#[test]
fn serialized_contract_uses_frozen_snake_case_mode_and_status_values() {
    use insar_gis::safe_preflight::{ProcessorStatus, SafePreflightMode};
    assert_eq!(
        serde_json::to_string(&SafePreflightMode::InspectAndPatch).unwrap(),
        "\"inspect_and_patch\""
    );
    assert_eq!(
        serde_json::to_string(&ProcessorStatus::AdvisoryUntested).unwrap(),
        "\"advisory_untested\""
    );
    let scratch = Scratch::new();
    let safe = scratch.safe("serde");
    add_swath(
        &safe,
        "iw1",
        &tiff(TiffVariant::ClassicLe, 21351, 100),
        &xml("21350", "21351", ""),
    );
    let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectOnly).unwrap();
    let value = serde_json::to_value(report).unwrap();
    assert_eq!(value["mode"], "inspect_only");
    assert_eq!(value["processors"]["snap"], "advisory_untested");
    assert_eq!(value["swaths"][0]["tiff_rel_path"], "measurement/iw1.tiff");
    assert_eq!(value["swaths"][0]["xml_rel_path"], "annotation/iw1.xml");
}

#[test]
fn bom_preserved_with_byte_accurate_indented_slice_patch() {
    let scratch = Scratch::new();
    let safe = scratch.safe("bom-slice");
    let original = xml("21351", "21351", "    <sliceList count=\"0\"/>");
    let mut with_bom = b"\xEF\xBB\xBF".to_vec();
    with_bom.extend_from_slice(&original);
    add_swath(
        &safe,
        "iw1",
        &tiff(TiffVariant::ClassicLe, 21351, 100),
        &with_bom,
    );
    let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
    assert_eq!(report.patched_file_count, 1);
    assert!(report.swaths[0].slice_list_patched);
    let expected = String::from_utf8(with_bom).unwrap().replace(
        "    <sliceList count=\"0\"/>",
        "    <sliceList count=\"0\"></sliceList>",
    );
    assert_eq!(
        fs::read_to_string(safe.join("annotation/iw1.xml")).unwrap(),
        expected
    );
    let second = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
    assert_eq!(second.patched_file_count, 0);
    assert!(!second.swaths[0].slice_list_self_closing_detected);
}

#[test]
fn bom_preserved_with_byte_accurate_number_of_samples_patch() {
    let scratch = Scratch::new();
    let safe = scratch.safe("bom-number");
    let mut with_bom = b"\xEF\xBB\xBF".to_vec();
    with_bom.extend_from_slice(&xml("21350", "21351", ""));
    add_swath(
        &safe,
        "iw1",
        &tiff(TiffVariant::ClassicLe, 21351, 100),
        &with_bom,
    );
    let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
    assert_eq!(report.patched_file_count, 1);
    let output = fs::read(safe.join("annotation/iw1.xml")).unwrap();
    assert!(output.starts_with(b"\xEF\xBB\xBF<?xml"));
    let expected = String::from_utf8(with_bom)
        .unwrap()
        .replacen(">21350<", ">21351<", 1);
    assert_eq!(String::from_utf8(output).unwrap(), expected);
    assert_eq!(
        validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch)
            .unwrap()
            .patched_file_count,
        0
    );
}

#[test]
fn orphan_annotation_xml_in_partial_three_swath_safe_is_rejected_without_writes() {
    let scratch = Scratch::new();
    let safe = scratch.safe("partial-three-swath");
    let tiff_bytes = tiff(TiffVariant::ClassicLe, 21351, 100);
    for stem in ["iw1", "iw2", "iw3"] {
        fs::write(
            safe.join("annotation").join(format!("{stem}.xml")),
            xml("21350", "21351", ""),
        )
        .unwrap();
    }
    fs::write(safe.join("measurement/iw1.tiff"), &tiff_bytes).unwrap();
    let before = snapshot(&safe);
    let error = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
    assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_LAYOUT");
    assert!(error.to_string().contains("orphan annotation XML"));
    assert_eq!(snapshot(&safe), before);
}

#[test]
fn uppercase_xml_extension_is_paired_and_xml_named_directories_are_ignored() {
    let scratch = Scratch::new();
    let safe = scratch.safe("uppercase-xml");
    fs::write(
        safe.join("measurement/iw1.TIFF"),
        tiff(TiffVariant::ClassicLe, 21351, 100),
    )
    .unwrap();
    fs::write(safe.join("annotation/iw1.XML"), xml("21350", "21351", "")).unwrap();
    fs::create_dir(safe.join("annotation/not-a-file.XML")).unwrap();
    let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
    assert_eq!(report.patched_file_count, 1);
    assert!(fs::read_to_string(safe.join("annotation/iw1.XML"))
        .unwrap()
        .contains("<numberOfSamples>21351</numberOfSamples>"));
}

#[test]
fn blocked_later_swath_prevents_all_earlier_patch_writes() {
    let scratch = Scratch::new();
    let safe = scratch.safe("blocked-later-swath");
    add_swath(
        &safe,
        "aaa-iw1",
        &tiff(TiffVariant::ClassicLe, 21351, 100),
        &xml("21350", "21351", ""),
    );
    add_swath(
        &safe,
        "zzz-iw2",
        &tiff(TiffVariant::ClassicLe, 25000, 100),
        &xml("24999", "24998", ""),
    );
    let before = snapshot(&safe);
    let report = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap();
    assert!(!report.overall_ok);
    assert_eq!(report.patched_file_count, 0);
    assert_eq!(report.processors.isce2, ProcessorStatus::Blocked);
    assert_eq!(report.processors.gamma, ProcessorStatus::Blocked);
    assert_eq!(report.processors.gmtsar, ProcessorStatus::Blocked);
    assert!(!report.swaths[0].number_of_samples_patched);
    assert!(!report.swaths[0].width_aligned);
    assert_eq!(snapshot(&safe), before);
}

#[test]
fn malformed_prefixed_or_repeated_numeric_xml_is_rejected_without_writes() {
    let cases = [
        String::from_utf8(xml(
            "21351",
            "21351",
            "<sliceList count=\"0\" broken=\"x\"/>",
        ))
        .unwrap()
        .replace("broken=\"x\"", "broken=\""),
        String::from_utf8(xml(
            "21351",
            "21351",
            "<s1:sliceList xmlns:s1=\"urn:test\" count=\"0\"/>",
        ))
        .unwrap(),
        String::from_utf8(xml("21351", "21351", ""))
            .unwrap()
            .replace(
                "<numberOfSamples>21351</numberOfSamples>",
                "<numberOfSamples/><numberOfSamples>21351</numberOfSamples>",
            ),
        String::from_utf8(xml("&#50;1351", "21351", "")).unwrap(),
        String::from_utf8(xml("21351", "&#50;1351", "")).unwrap(),
    ];
    for (index, annotation) in cases.into_iter().enumerate() {
        let scratch = Scratch::new();
        let safe = scratch.safe(&format!("bad-xml-{index}"));
        add_swath(
            &safe,
            "iw1",
            &tiff(TiffVariant::ClassicLe, 21351, 100),
            annotation.as_bytes(),
        );
        let before = snapshot(&safe);
        let result = validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch);
        if index == 1 {
            // Unknown to this patcher's frozen contract: preserve prefixed
            // elements untouched rather than silently stripping the prefix.
            let report = result.unwrap();
            assert!(!report.swaths[0].slice_list_self_closing_detected);
            assert_eq!(snapshot(&safe), before);
        } else {
            assert_eq!(result.unwrap_err().code(), "SAFE_PREFLIGHT_INVALID_XML");
            assert_eq!(snapshot(&safe), before);
        }
    }
}

#[test]
fn tiff_header_overlap_and_classic_long8_are_rejected() {
    let mut overlap = tiff(TiffVariant::ClassicLe, 21351, 100);
    let offset_position = 8 + 2 + 2 * 12 + 8;
    overlap[offset_position..offset_position + 4].copy_from_slice(&0_u32.to_le_bytes());
    let mut long8 = tiff(TiffVariant::ClassicLe, 21351, 100);
    let width_type = 8 + 2 + 2;
    long8[width_type..width_type + 2].copy_from_slice(&16_u16.to_le_bytes());
    for bytes in [overlap, long8] {
        let scratch = Scratch::new();
        let safe = scratch.safe("bad-tiff-range-or-type");
        add_swath(&safe, "iw1", &bytes, &xml("21350", "21351", ""));
        let before = snapshot(&safe);
        let error =
            validate_or_patch_safe_dir(&safe, SafePreflightMode::InspectAndPatch).unwrap_err();
        assert_eq!(error.code(), "SAFE_PREFLIGHT_INVALID_TIFF");
        assert_eq!(snapshot(&safe), before);
    }
}

use std::fs::OpenOptions;
