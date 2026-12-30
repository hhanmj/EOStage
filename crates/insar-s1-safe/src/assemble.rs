use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::manifest::{
    build_manifest_safe_bytes, build_map_overlay_kml_bytes, compute_product_footprint,
    crc16_ccitt_false, format_safe_dir_name, format_stream_stem, ManifestFileEntry, ManifestSpec,
    MAX_MISSION_DATA_TAKE_ID,
};
use crate::planner::{PlannedSwathGroup, TopologyPlan};
use crate::stitch::{compute_stitched_grid, stitch_bursts_to_tiff, StitchOptions};
use crate::tiff_io::{MeasurementTiffSpec, MAX_TIFF_BUFFER_BYTES};
use crate::types::{Polarization, PolarizationClass, Subswath, UtcTimestamp};
use crate::verify::{verify_safe_directory_with_expected_name, SafeVerificationReport};
use crate::xml_reconstruct::{
    precompute_stream_geogrid_and_timing, reconstruct_stream_xmls, write_bytes_with_md5,
    ReconstructedStreamXmls, SourceIpfSoftware, StreamXmlPaths,
};

static STAGING_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Options controlling atomic ESA `.SAFE` product assembly.
#[derive(Debug, Clone, PartialEq)]
pub struct AssembleOptions {
    pub software: String,
    pub max_reader_buffer_bytes: usize,
    /// Fallback IPF version used ONLY when source XMLs lack `<manifest>/<safe:software>`.
    pub fallback_ipf_version: String,
}

impl Default for AssembleOptions {
    fn default() -> Self {
        Self {
            software: concat!("EOStage insar-s1-safe ", env!("CARGO_PKG_VERSION")).to_string(),
            max_reader_buffer_bytes: MAX_TIFF_BUFFER_BYTES,
            fallback_ipf_version: "003.71".to_string(),
        }
    }
}

/// Summary for one assembled `(subswath, polarization)` stream inside the `.SAFE` directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssembledStreamReport {
    pub subswath: Subswath,
    pub polarization: Polarization,
    pub measurement_href: String,
    pub product_xml_href: String,
    pub calibration_xml_href: String,
    pub noise_xml_href: String,
    pub rfi_xml_href: Option<String>,
    pub measurement_size_bytes: u64,
    pub measurement_md5_hex: String,
}

/// Complete report returned after atomic `.SAFE` assembly and pre-publish fail-closed verification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssembleReport {
    pub safe_dir: PathBuf,
    pub safe_dir_name: String,
    pub crc16: u16,
    pub polarization_class: PolarizationClass,
    pub manifest_md5_hex: String,
    pub streams: Vec<AssembledStreamReport>,
    pub verification: SafeVerificationReport,
}

/// Atomically assembles a complete ESA Sentinel-1 `.SAFE` directory from a planned burst topology.
///
/// Builds inside a unique sibling staging directory, computes `manifest.safe` + `CRC-16/CCITT-FALSE`,
/// runs the independent fail-closed verifier BEFORE publishing, refuses to overwrite an existing
/// `.SAFE` directory, and cleans up the staging directory on any failure.
pub fn assemble_safe_product(
    plan: &TopologyPlan,
    output_parent_dir: &Path,
    options: &AssembleOptions,
) -> Result<AssembleReport, S1SafeError> {
    if plan.groups.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }

    // Pre-validate cross-group product consistency BEFORE creating any staging directory.
    let first_group = &plan.groups[0];
    let first_burst = first_group.bursts.first().ok_or(S1SafeError::EmptyInput)?;
    let platform = first_group.group_key.platform;
    let mission_data_take_id = first_group.group_key.mission_data_take_id;
    if mission_data_take_id > MAX_MISSION_DATA_TAKE_ID {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "mission_data_take_id".to_string(),
            value: mission_data_take_id.to_string(),
            reason: format!(
                "exceeds ESA PSD 24-bit limit 0x{MAX_MISSION_DATA_TAKE_ID:06X} ({MAX_MISSION_DATA_TAKE_ID})"
            ),
        });
    }
    let pass_direction = first_burst.metadata.pass_direction;

    let mut min_orbit = u32::MAX;
    let mut max_orbit = 0u32;
    let mut emitted_subswaths: BTreeSet<Subswath> = BTreeSet::new();
    let mut emitted_polarizations: BTreeSet<Polarization> = BTreeSet::new();

    for group in &plan.groups {
        if group.bursts.is_empty() {
            return Err(S1SafeError::EmptyInput);
        }
        if group.group_key.platform != platform {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "platform".to_string(),
                expected: platform.to_string(),
                actual: group.group_key.platform.to_string(),
            });
        }
        if group.group_key.mission_data_take_id != mission_data_take_id {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "mission_data_take_id".to_string(),
                expected: mission_data_take_id.to_string(),
                actual: group.group_key.mission_data_take_id.to_string(),
            });
        }
        for pb in &group.bursts {
            if pb.metadata.pass_direction != pass_direction {
                return Err(S1SafeError::IncompatibleBurstGroup {
                    field: "pass_direction".to_string(),
                    expected: pass_direction.to_string(),
                    actual: pb.metadata.pass_direction.to_string(),
                });
            }
            min_orbit = min_orbit.min(pb.metadata.absolute_orbit);
            max_orbit = max_orbit.max(pb.metadata.absolute_orbit);
        }
        emitted_subswaths.insert(group.group_key.subswath);
        emitted_polarizations.insert(group.group_key.polarization);
    }

    if max_orbit.saturating_sub(min_orbit) > 1 {
        return Err(S1SafeError::IncompatibleBurstGroup {
            field: "absolute_orbit".to_string(),
            expected: format!("{min_orbit} or {}", min_orbit.saturating_add(1)),
            actual: max_orbit.to_string(),
        });
    }

    let polarization_class = PolarizationClass::from_polarizations(emitted_polarizations.iter())?;

    if !output_parent_dir.exists() {
        fs::create_dir_all(output_parent_dir).map_err(|e| {
            S1SafeError::io(
                format!(
                    "create output parent directory '{}'",
                    output_parent_dir.display()
                ),
                e,
            )
        })?;
    }

    let staging_dir = create_unique_staging_dir(output_parent_dir)?;
    let result = assemble_inside_staging(
        plan,
        output_parent_dir,
        &staging_dir,
        platform,
        mission_data_take_id,
        pass_direction,
        min_orbit,
        max_orbit,
        polarization_class,
        emitted_subswaths,
        emitted_polarizations,
        options,
    );

    if result.is_err() {
        let _ = fs::remove_dir_all(&staging_dir);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn assemble_inside_staging(
    plan: &TopologyPlan,
    output_parent_dir: &Path,
    staging_dir: &Path,
    platform: crate::types::Platform,
    mission_data_take_id: u32,
    pass_direction: crate::types::PassDirection,
    absolute_orbit_start: u32,
    absolute_orbit_stop: u32,
    polarization_class: PolarizationClass,
    emitted_subswaths: BTreeSet<Subswath>,
    emitted_polarizations: BTreeSet<Polarization>,
    options: &AssembleOptions,
) -> Result<AssembleReport, S1SafeError> {
    fs::create_dir_all(staging_dir.join("measurement"))
        .map_err(|e| S1SafeError::io("create measurement dir", e))?;
    fs::create_dir_all(staging_dir.join("annotation/calibration"))
        .map_err(|e| S1SafeError::io("create annotation/calibration dir", e))?;
    fs::create_dir_all(staging_dir.join("preview"))
        .map_err(|e| S1SafeError::io("create preview dir", e))?;

    // Order streams deterministically by (polarization, subswath) for stable image numbers 001..M.
    let mut ordered_groups: Vec<&PlannedSwathGroup> = plan.groups.iter().collect();
    ordered_groups.sort_by_key(|g| (g.group_key.polarization, g.group_key.subswath));

    let mut manifest_files: Vec<ManifestFileEntry> = Vec::new();
    let mut stream_reports: Vec<AssembledStreamReport> = Vec::with_capacity(ordered_groups.len());
    let mut reconstructed_streams: Vec<(Subswath, ReconstructedStreamXmls)> =
        Vec::with_capacity(ordered_groups.len());

    let mut product_start: Option<UtcTimestamp> = None;
    let mut product_stop: Option<UtcTimestamp> = None;
    let mut ipf_software: Option<SourceIpfSoftware> = None;
    let mut nssdc_identifier: Option<String> = None;
    let mut relative_orbit_start: Option<u32> = None;
    let mut relative_orbit_stop: Option<u32> = None;
    let mut cycle_number: Option<u32> = None;
    let ascending_node_time = ordered_groups.first().map(|g| g.anchor_ascending_node_time);

    for (idx, group) in ordered_groups.iter().enumerate() {
        let img_num = u16::try_from(idx + 1).map_err(|_| S1SafeError::overflow("image number"))?;
        let burst_metas: Vec<_> = group.bursts.iter().map(|pb| pb.metadata.clone()).collect();

        // Pre-compute grid + remapped geolocationGrid + TIFF ModelTiepointTag BEFORE stitching.
        let prelim_grid = compute_stitched_grid(&burst_metas, &MeasurementTiffSpec::new(1, 1))?;
        let (stream_start, stream_stop, _, model_tiepoints) =
            precompute_stream_geogrid_and_timing(group, &prelim_grid)?;

        product_start = Some(match product_start {
            Some(prev) => prev.min(stream_start),
            None => stream_start,
        });
        product_stop = Some(match product_stop {
            Some(prev) => prev.max(stream_stop),
            None => stream_stop,
        });

        let stem = format_stream_stem(
            platform,
            group.group_key.subswath,
            group.group_key.polarization,
            stream_start,
            stream_stop,
            group.group_key.absolute_orbit,
            mission_data_take_id,
            img_num,
        )?;

        let meas_rel = format!("measurement/{stem}.tiff");
        let prod_rel = format!("annotation/{stem}.xml");
        let cal_rel = format!("annotation/calibration/calibration-{stem}.xml");
        let noise_rel = format!("annotation/calibration/noise-{stem}.xml");
        let rfi_rel = format!("annotation/rfi/rfi-{stem}.xml");

        // Stitch measurement TIFF with synced ModelTiepointTag (33922).
        let stitch_opts = StitchOptions {
            image_description: Some(format!("{} IW SLC L1", platform.mission_label())),
            software: options.software.clone(),
            date_time: Some(stream_start.format_tiff_datetime()),
            model_tiepoints: Some(model_tiepoints),
            max_reader_buffer_bytes: options.max_reader_buffer_bytes,
        };
        let stitch_report =
            stitch_bursts_to_tiff(&burst_metas, &staging_dir.join(&meas_rel), &stitch_opts)?;

        // Reconstruct sibling XMLs with exact byteOffset[k], imageNumber & Welford imageStatistics.
        let xml_paths = StreamXmlPaths {
            product_xml: staging_dir.join(&prod_rel),
            calibration_xml: staging_dir.join(&cal_rel),
            noise_xml: staging_dir.join(&noise_rel),
            rfi_xml: staging_dir.join(&rfi_rel),
        };
        let recon = reconstruct_stream_xmls(
            group,
            &stitch_report.grid,
            stitch_report.image_statistics,
            img_num,
            &xml_paths,
        )?;

        if ipf_software.is_none() {
            ipf_software = recon.manifest_hints.ipf_software.clone();
        }
        if nssdc_identifier.is_none() {
            nssdc_identifier = recon.manifest_hints.nssdc_identifier.clone();
        }
        if relative_orbit_start.is_none() {
            relative_orbit_start = recon
                .manifest_hints
                .relative_orbit_start
                .or_else(|| group.bursts.first().and_then(|b| b.metadata.relative_orbit));
        }
        if let Some(stop_rel) = recon.manifest_hints.relative_orbit_stop {
            relative_orbit_stop = Some(stop_rel);
        }
        if cycle_number.is_none() {
            cycle_number = recon.manifest_hints.cycle_number;
        }

        let sw_tag = group.group_key.subswath.lower_str();
        let pol_tag = group.group_key.polarization.lower_str();
        let meas_href = format!("./{meas_rel}");
        let prod_href = format!("./{prod_rel}");
        let cal_href = format!("./{cal_rel}");
        let noise_href = format!("./{noise_rel}");

        let meas_obj_id = format!("s1Level1Measurement_{sw_tag}_{pol_tag}_{img_num:03}");
        let prod_obj_id = format!("s1Level1Product_{sw_tag}_{pol_tag}_{img_num:03}");
        let cal_obj_id = format!("s1Level1Calibration_{sw_tag}_{pol_tag}_{img_num:03}");
        let noise_obj_id = format!("s1Level1Noise_{sw_tag}_{pol_tag}_{img_num:03}");
        let rfi_obj_id = format!("s1Level1Rfi_{sw_tag}_{pol_tag}_{img_num:03}");

        let prod_dmd_id = format!("{prod_obj_id}Annotation");
        let noise_dmd_id = format!("{noise_obj_id}Annotation");
        let cal_dmd_id = format!("{cal_obj_id}Annotation");
        let rfi_dmd_id = format!("{rfi_obj_id}Annotation");

        let mut meas_dmd_ids = vec![prod_dmd_id.clone(), noise_dmd_id.clone()];
        if recon.rfi.is_some() {
            meas_dmd_ids.push(rfi_dmd_id.clone());
        }
        meas_dmd_ids.push(cal_dmd_id.clone());

        manifest_files.push(ManifestFileEntry {
            object_id: meas_obj_id,
            mime_type: "application/octet-stream".to_string(),
            href: meas_href.clone(),
            size_bytes: stitch_report.file_size_bytes,
            md5_hex: stitch_report.md5_hex.clone(),
            unit_type: "Measurement Data Unit".to_string(),
            text_info: format!(
                "SLC Measurement Data ({} {})",
                group.group_key.subswath, group.group_key.polarization
            ),
            rep_id: Some("s1Level1MeasurementSchema".to_string()),
            dmd_ids: meas_dmd_ids,
            annotation_dmd_id: None,
        });
        manifest_files.push(ManifestFileEntry {
            object_id: prod_obj_id,
            mime_type: "text/xml".to_string(),
            href: prod_href.clone(),
            size_bytes: recon.product.size_bytes,
            md5_hex: recon.product.md5_hex.clone(),
            unit_type: "Metadata Unit".to_string(),
            text_info: format!(
                "Product Annotation ({} {})",
                group.group_key.subswath, group.group_key.polarization
            ),
            rep_id: Some("s1Level1ProductSchema".to_string()),
            dmd_ids: Vec::new(),
            annotation_dmd_id: Some(prod_dmd_id),
        });
        manifest_files.push(ManifestFileEntry {
            object_id: cal_obj_id,
            mime_type: "text/xml".to_string(),
            href: cal_href.clone(),
            size_bytes: recon.calibration.size_bytes,
            md5_hex: recon.calibration.md5_hex.clone(),
            unit_type: "Metadata Unit".to_string(),
            text_info: format!(
                "Calibration Annotation ({} {})",
                group.group_key.subswath, group.group_key.polarization
            ),
            rep_id: Some("s1Level1CalibrationSchema".to_string()),
            dmd_ids: Vec::new(),
            annotation_dmd_id: Some(cal_dmd_id),
        });
        manifest_files.push(ManifestFileEntry {
            object_id: noise_obj_id,
            mime_type: "text/xml".to_string(),
            href: noise_href.clone(),
            size_bytes: recon.noise.size_bytes,
            md5_hex: recon.noise.md5_hex.clone(),
            unit_type: "Metadata Unit".to_string(),
            text_info: format!(
                "Noise Annotation ({} {})",
                group.group_key.subswath, group.group_key.polarization
            ),
            rep_id: Some("s1Level1NoiseSchema".to_string()),
            dmd_ids: Vec::new(),
            annotation_dmd_id: Some(noise_dmd_id),
        });

        let rfi_href = if let Some(rfi_digest) = &recon.rfi {
            let h = format!("./{rfi_rel}");
            manifest_files.push(ManifestFileEntry {
                object_id: rfi_obj_id,
                mime_type: "text/xml".to_string(),
                href: h.clone(),
                size_bytes: rfi_digest.size_bytes,
                md5_hex: rfi_digest.md5_hex.clone(),
                unit_type: "Metadata Unit".to_string(),
                text_info: format!(
                    "RFI Annotation ({} {})",
                    group.group_key.subswath, group.group_key.polarization
                ),
                rep_id: Some("s1Level1RfiSchema".to_string()),
                dmd_ids: Vec::new(),
                annotation_dmd_id: Some(rfi_dmd_id),
            });
            Some(h)
        } else {
            None
        };

        stream_reports.push(AssembledStreamReport {
            subswath: group.group_key.subswath,
            polarization: group.group_key.polarization,
            measurement_href: meas_href,
            product_xml_href: prod_href,
            calibration_xml_href: cal_href,
            noise_xml_href: noise_href,
            rfi_xml_href: rfi_href,
            measurement_size_bytes: stitch_report.file_size_bytes,
            measurement_md5_hex: stitch_report.md5_hex,
        });

        reconstructed_streams.push((group.group_key.subswath, recon));
    }

    let start_time = product_start.ok_or(S1SafeError::EmptyInput)?;
    let stop_time = product_stop.ok_or(S1SafeError::EmptyInput)?;

    // Compute 4-corner footprint across all emitted streams & generate preview/map-overlay.kml.
    let fp_inputs: Vec<(Subswath, &[_])> = reconstructed_streams
        .iter()
        .map(|(sw, r)| (*sw, r.geo_grid_points.as_slice()))
        .collect();
    let footprint = compute_product_footprint(&fp_inputs)?;

    let kml_label = format!(
        "{}_IW_SLC__{}_{}_{}",
        platform.as_str(),
        polarization_class.as_str(),
        start_time.format_compact_utc(),
        stop_time.format_compact_utc()
    );
    let kml_bytes = build_map_overlay_kml_bytes(&kml_label, &footprint)?;
    let kml_digest =
        write_bytes_with_md5(&staging_dir.join("preview/map-overlay.kml"), &kml_bytes)?;
    manifest_files.push(ManifestFileEntry {
        object_id: "mapOverlay".to_string(),
        mime_type: "text/xml".to_string(),
        href: "./preview/map-overlay.kml".to_string(),
        size_bytes: kml_digest.size_bytes,
        md5_hex: kml_digest.md5_hex,
        unit_type: "Metadata Unit".to_string(),
        text_info: "Map Overlay KML".to_string(),
        rep_id: Some("s1Level1MapOverlaySchema".to_string()),
        dmd_ids: Vec::new(),
        annotation_dmd_id: None,
    });

    let resolved_ipf = ipf_software.unwrap_or_else(|| SourceIpfSoftware {
        name: "Sentinel-1 IPF".to_string(),
        version: options.fallback_ipf_version.clone(),
    });

    let manifest_spec = ManifestSpec {
        platform,
        nssdc_identifier,
        polarization_class,
        emitted_subswaths,
        emitted_polarizations,
        pass_direction,
        start_time,
        stop_time,
        ascending_node_time,
        absolute_orbit_start,
        absolute_orbit_stop,
        relative_orbit_start,
        relative_orbit_stop,
        cycle_number,
        mission_data_take_id,
        ipf_software: resolved_ipf,
        footprint,
        files: manifest_files,
    };

    let manifest_bytes = build_manifest_safe_bytes(&manifest_spec)?;
    let crc16 = crc16_ccitt_false(&manifest_bytes);
    let manifest_digest =
        write_bytes_with_md5(&staging_dir.join("manifest.safe"), &manifest_bytes)?;

    let safe_dir_name = format_safe_dir_name(
        platform,
        polarization_class,
        start_time,
        stop_time,
        absolute_orbit_start,
        mission_data_take_id,
        crc16,
    )?;
    let final_safe_dir = output_parent_dir.join(&safe_dir_name);

    // Refuse to overwrite an existing .SAFE directory.
    if final_safe_dir.exists() {
        return Err(S1SafeError::OutputAlreadyExists {
            path: final_safe_dir.display().to_string(),
        });
    }

    // Run independent Fail-Closed offline verifier BEFORE publishing!
    let verification = verify_safe_directory_with_expected_name(staging_dir, &safe_dir_name)?;

    // Atomic sibling publish.
    if let Err(err) = fs::rename(staging_dir, &final_safe_dir) {
        if err.kind() == io::ErrorKind::AlreadyExists || final_safe_dir.exists() {
            return Err(S1SafeError::OutputAlreadyExists {
                path: final_safe_dir.display().to_string(),
            });
        }
        return Err(S1SafeError::io(
            format!("atomic publish SAFE '{}'", final_safe_dir.display()),
            err,
        ));
    }

    Ok(AssembleReport {
        safe_dir: final_safe_dir,
        safe_dir_name,
        crc16,
        polarization_class,
        manifest_md5_hex: manifest_digest.md5_hex,
        streams: stream_reports,
        verification,
    })
}

fn create_unique_staging_dir(parent: &Path) -> Result<PathBuf, S1SafeError> {
    let pid = std::process::id();
    for attempt in 0..64u32 {
        let seq = STAGING_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = parent.join(format!(".tmp-safe-{pid}-{seq}-{attempt}"));
        match fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(S1SafeError::io(
                    format!("create staging directory '{}'", dir.display()),
                    e,
                ));
            }
        }
    }
    Err(S1SafeError::io(
        "create unique staging directory",
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "exhausted staging directory attempts",
        ),
    ))
}
