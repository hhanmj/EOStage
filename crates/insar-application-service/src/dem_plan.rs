//! DEM datum conversion and SARscape export planning shared by task creation,
//! live preview and the desktop executor.
//!
//! The two DEM deliverable decisions are independent product choices: WGS84
//! ellipsoid height conversion needs the reviewed vertical grid of the source
//! datum, while a SARscape export only needs the source raster's own pixels.
//! A legacy single `convert` flag keeps the historical coupled behavior (both
//! exports) for older callers; explicit new-style flags always win.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const DEM_ROLE_RAW_DEM: &str = "raw_dem";
pub const DEM_ROLE_ELLIPSOID_DEM: &str = "ellipsoid_dem";
pub const DEM_ROLE_SARSCAPE_DEM: &str = "sarscape_dem";
pub const DEM_ROLE_SARSCAPE_HDR: &str = "sarscape_hdr";
pub const DEM_ROLE_SARSCAPE_SML: &str = "sarscape_sml";

/// The two independent DEM export options of one DEM download or conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DemExportOptions {
    pub convert_to_wgs84_ellipsoid: bool,
    pub export_sarscape: bool,
}

impl DemExportOptions {
    /// Whether any native GIS work is required: only a pure raw GeoTIFF
    /// download can run without the product-owned native GIS runtime.
    pub fn requires_native_gis(&self) -> bool {
        self.convert_to_wgs84_ellipsoid || self.export_sarscape
    }

    /// Target vertical datum of the request: the source datum stays untouched
    /// unless the user asked for the WGS84 ellipsoid height conversion.
    pub fn target_vertical_datum(&self, source_vertical_datum: &str) -> String {
        if self.convert_to_wgs84_ellipsoid {
            "WGS84_ELLIPSOID".to_owned()
        } else {
            source_vertical_datum.trim().to_ascii_uppercase()
        }
    }
}

/// One planned DEM deliverable: its scientific role and exact output path.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DemPlannedOutput {
    pub role: String,
    pub path: String,
}

/// One persisted DEM deliverable: its role, exact path and actual byte size.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DemDeliverable {
    pub role: String,
    pub path: String,
    pub size_bytes: u64,
}

/// Resolve the DEM export options of one operation payload.
///
/// Precedence: explicit new-style flags win; a legacy `convert` flag keeps
/// the historic coupled behavior (conversion + SARscape export together);
/// a payload that only carries the legacy `output_mode` / `target_vertical_datum`
/// pair (e.g. `application_handoff_dem_conversion`) resolves each side
/// independently so the handoff never fails with NATIVE_DEM_INVALID_PAYLOAD.
pub fn resolve_dem_export_options(
    payload: &Map<String, Value>,
) -> Result<DemExportOptions, String> {
    if payload.contains_key("export_sarscape") || payload.contains_key("convert_to_wgs84_ellipsoid")
    {
        Ok(DemExportOptions {
            convert_to_wgs84_ellipsoid: payload_bool(payload, "convert_to_wgs84_ellipsoid")?
                .unwrap_or(false),
            export_sarscape: payload_bool(payload, "export_sarscape")?.unwrap_or(false),
        })
    } else if payload.contains_key("convert") {
        let legacy_convert = payload_bool(payload, "convert")?.unwrap_or(false);
        Ok(DemExportOptions {
            convert_to_wgs84_ellipsoid: legacy_convert,
            export_sarscape: legacy_convert,
        })
    } else {
        let legacy_ellipsoid = payload
            .get("target_vertical_datum")
            .and_then(Value::as_str)
            .map(|value| value.trim().eq_ignore_ascii_case("WGS84_ELLIPSOID"))
            .unwrap_or(false)
            || payload
                .get("output_mode")
                .and_then(Value::as_str)
                .map(|value| value.trim().eq_ignore_ascii_case("ellipsoid"))
                .unwrap_or(false);
        let legacy_sarscape = payload
            .get("output_mode")
            .and_then(Value::as_str)
            .map(|value| value.trim().eq_ignore_ascii_case("sarscape"))
            .unwrap_or(false);
        Ok(DemExportOptions {
            convert_to_wgs84_ellipsoid: legacy_ellipsoid,
            export_sarscape: legacy_sarscape,
        })
    }
}

/// Resolve the DEM export options of one typed request.
///
/// A request that carries either new-style flag is planned explicitly; a
/// legacy request (only the old `convert` flag, or the old `output_mode` /
/// `target_vertical_datum` pair) keeps its historic per-flag meaning.
pub fn resolve_dem_export_options_from_flags(
    convert_to_wgs84_ellipsoid: Option<bool>,
    export_sarscape: Option<bool>,
    legacy_ellipsoid: bool,
    legacy_sarscape: bool,
) -> DemExportOptions {
    if export_sarscape.is_some() || convert_to_wgs84_ellipsoid.is_some() {
        DemExportOptions {
            convert_to_wgs84_ellipsoid: convert_to_wgs84_ellipsoid.unwrap_or(false),
            export_sarscape: export_sarscape.unwrap_or(false),
        }
    } else {
        DemExportOptions {
            convert_to_wgs84_ellipsoid: legacy_ellipsoid,
            export_sarscape: legacy_sarscape,
        }
    }
}

/// Exact list of DEM files one request plans to write, in scientific order.
pub fn planned_outputs(
    options: DemExportOptions,
    raw_path: &Path,
    output_root: &Path,
) -> Vec<DemPlannedOutput> {
    let mut outputs = vec![DemPlannedOutput {
        role: DEM_ROLE_RAW_DEM.to_owned(),
        path: raw_path.to_string_lossy().to_string(),
    }];
    let stem = dem_output_stem(raw_path);
    if options.convert_to_wgs84_ellipsoid {
        outputs.push(DemPlannedOutput {
            role: DEM_ROLE_ELLIPSOID_DEM.to_owned(),
            path: output_root
                .join(format!("{stem}_ellipsoid.tif"))
                .to_string_lossy()
                .to_string(),
        });
    }
    if options.export_sarscape {
        outputs.push(DemPlannedOutput {
            role: DEM_ROLE_SARSCAPE_DEM.to_owned(),
            path: output_root
                .join(format!("{stem}_dem"))
                .to_string_lossy()
                .to_string(),
        });
        outputs.push(DemPlannedOutput {
            role: DEM_ROLE_SARSCAPE_HDR.to_owned(),
            path: output_root
                .join(format!("{stem}_dem.hdr"))
                .to_string_lossy()
                .to_string(),
        });
        outputs.push(DemPlannedOutput {
            role: DEM_ROLE_SARSCAPE_SML.to_owned(),
            path: output_root
                .join(format!("{stem}_dem.sml"))
                .to_string_lossy()
                .to_string(),
        });
    }
    outputs
}

/// Deliverables actually written by one native DEM operation result.
///
/// Every candidate is stat-ed after the operation succeeded, so a recorded
/// deliverable is always a real file on disk with its real byte size; files
/// that were not written are never listed.
pub fn deliverables_from_conversion_result(
    result: &Value,
    raw_path: &Path,
) -> Result<Vec<DemDeliverable>, String> {
    let mut deliverables = Vec::new();
    // A missing raw GeoTIFF means the operation left no deliverable to record
    // (legacy mock ports); claimed conversion outputs below stay strict.
    if let Some(raw_bytes) = file_size(raw_path) {
        deliverables.push(DemDeliverable {
            role: DEM_ROLE_RAW_DEM.to_owned(),
            path: raw_path.to_string_lossy().to_string(),
            size_bytes: raw_bytes,
        });
    }
    // Major-4: a multi-tile raw-only download without native GIS persists one
    // GeoTIFF per source tile; record every actually-written tile file, not
    // only the promoted primary raster.  The native download executor nests
    // tile_paths under `preparation` (and the no-native-GIS path keeps a
    // top-level fallback), so both shapes are accepted.
    let tile_paths = result
        .get("tile_paths")
        .and_then(Value::as_array)
        .or_else(|| {
            result
                .get("preparation")
                .and_then(|preparation| preparation.get("tile_paths"))
                .and_then(Value::as_array)
        });
    if let Some(tiles) = tile_paths {
        for tile in tiles {
            let Some(path) = tile.as_str() else {
                continue;
            };
            let tile_path = Path::new(path);
            if deliverables.iter().any(|delivered| delivered.path == path) {
                continue;
            }
            if let Some(bytes) = file_size(tile_path) {
                deliverables.push(DemDeliverable {
                    role: DEM_ROLE_RAW_DEM.to_owned(),
                    path: path.to_owned(),
                    size_bytes: bytes,
                });
            }
        }
    }
    let Some(conversion) = result.get("conversion") else {
        return Ok(deliverables);
    };
    let ellipsoid = conversion.get("ellipsoid_path").and_then(Value::as_str);
    if let Some(path) = ellipsoid {
        let path = Path::new(path);
        let bytes = file_size(path).ok_or_else(|| {
            format!(
                "NATIVE_DEM_INVALID_RASTER: claimed ellipsoid deliverable is missing on disk: {}",
                path.display()
            )
        })?;
        deliverables.push(DemDeliverable {
            role: DEM_ROLE_ELLIPSOID_DEM.to_owned(),
            path: path.to_string_lossy().to_string(),
            size_bytes: bytes,
        });
    }
    let sarscape = conversion.get("sarscape_path").and_then(Value::as_str);
    if let Some(path) = sarscape {
        let path = Path::new(path);
        let bytes = file_size(path).ok_or_else(|| {
            format!(
                "NATIVE_DEM_INVALID_RASTER: claimed SARscape deliverable is missing on disk: {}",
                path.display()
            )
        })?;
        deliverables.push(DemDeliverable {
            role: DEM_ROLE_SARSCAPE_DEM.to_owned(),
            path: path.to_string_lossy().to_string(),
            size_bytes: bytes,
        });
        for (suffix, role) in [
            (".hdr", DEM_ROLE_SARSCAPE_HDR),
            (".sml", DEM_ROLE_SARSCAPE_SML),
        ] {
            let sidecar = path.with_file_name(format!(
                "{}{suffix}",
                path.file_name()
                    .and_then(|value| value.to_str())
                    .unwrap_or("dem")
            ));
            let bytes = file_size(&sidecar).ok_or_else(|| {
                format!(
                    "NATIVE_DEM_INVALID_RASTER: claimed SARscape sidecar is missing on disk: {}",
                    sidecar.display()
                )
            })?;
            deliverables.push(DemDeliverable {
                role: role.to_owned(),
                path: sidecar.to_string_lossy().to_string(),
                size_bytes: bytes,
            });
        }
    }
    Ok(deliverables)
}

fn file_size(path: &Path) -> Option<u64> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() == 0 {
        return None;
    }
    Some(metadata.len())
}

/// Shared output stem of one DEM deliverable set (file stem, sanitized).
pub fn dem_output_stem(raw_path: &Path) -> String {
    raw_path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("dem")
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect::<String>()
        .chars()
        .take(255)
        .collect()
}

fn payload_bool(payload: &Map<String, Value>, key: &str) -> Result<Option<bool>, String> {
    match payload.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(format!(
            "NATIVE_DEM_INVALID_PAYLOAD: {key} must be a boolean"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_path(output_root: &Path, stem: &str) -> std::path::PathBuf {
        output_root.join(format!("{stem}.tif"))
    }

    #[test]
    fn legacy_convert_flag_keeps_the_coupled_behavior() {
        let mut only_convert_true = Map::new();
        only_convert_true.insert("convert".to_owned(), Value::Bool(true));
        assert_eq!(
            resolve_dem_export_options(&only_convert_true).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: true,
                export_sarscape: true,
            }
        );
        let mut only_convert_false = Map::new();
        only_convert_false.insert("convert".to_owned(), Value::Bool(false));
        assert_eq!(
            resolve_dem_export_options(&only_convert_false).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: false,
                export_sarscape: false,
            }
        );
        assert_eq!(
            resolve_dem_export_options(&Map::new()).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: false,
                export_sarscape: false,
            }
        );
    }

    #[test]
    fn legacy_output_mode_resolves_each_side_independently() {
        // Blocker-4: application_handoff_dem_conversion freezes legacy
        // output_mode / target_vertical_datum payloads; resolve_dem_export_options
        // must honor them instead of failing with NATIVE_DEM_INVALID_PAYLOAD.
        let mut sarscape_only = Map::new();
        sarscape_only.insert(
            "output_mode".to_owned(),
            Value::String("sarscape".to_owned()),
        );
        assert_eq!(
            resolve_dem_export_options(&sarscape_only).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: false,
                export_sarscape: true,
            }
        );

        let mut ellipsoid_only = Map::new();
        ellipsoid_only.insert(
            "output_mode".to_owned(),
            Value::String("ellipsoid".to_owned()),
        );
        assert_eq!(
            resolve_dem_export_options(&ellipsoid_only).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: true,
                export_sarscape: false,
            }
        );

        let mut target_datum = Map::new();
        target_datum.insert(
            "target_vertical_datum".to_owned(),
            Value::String("WGS84_ELLIPSOID".to_owned()),
        );
        assert_eq!(
            resolve_dem_export_options(&target_datum).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: true,
                export_sarscape: false,
            }
        );

        let mut both = Map::new();
        both.insert(
            "output_mode".to_owned(),
            Value::String("ellipsoid".to_owned()),
        );
        both.insert(
            "target_vertical_datum".to_owned(),
            Value::String("WGS84_ELLIPSOID".to_owned()),
        );
        both.insert("convert".to_owned(), Value::Bool(false));
        // The explicit convert flag keeps the coupled behavior and wins over
        // the legacy pair.
        assert_eq!(
            resolve_dem_export_options(&both).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: false,
                export_sarscape: false,
            }
        );
    }

    #[test]
    fn explicit_flags_override_the_legacy_coupled_flag() {
        let mut payload = Map::new();
        payload.insert("convert".to_owned(), Value::Bool(true));
        payload.insert("convert_to_wgs84_ellipsoid".to_owned(), Value::Bool(false));
        payload.insert("export_sarscape".to_owned(), Value::Bool(true));
        assert_eq!(
            resolve_dem_export_options(&payload).unwrap(),
            DemExportOptions {
                convert_to_wgs84_ellipsoid: false,
                export_sarscape: true,
            }
        );
        assert!(resolve_dem_export_options(&payload)
            .unwrap()
            .requires_native_gis());
    }

    #[test]
    fn non_boolean_flags_are_rejected() {
        let mut payload = Map::new();
        payload.insert(
            "export_sarscape".to_owned(),
            Value::String("yes".to_owned()),
        );
        assert!(resolve_dem_export_options(&payload).is_err());
    }

    #[test]
    fn target_datum_truthfully_reflects_the_selected_conversion() {
        let convert = DemExportOptions {
            convert_to_wgs84_ellipsoid: true,
            export_sarscape: false,
        };
        assert_eq!(convert.target_vertical_datum("EGM2008"), "WGS84_ELLIPSOID");
        assert_eq!(convert.target_vertical_datum("egm96"), "WGS84_ELLIPSOID");
        let raw_only = DemExportOptions {
            convert_to_wgs84_ellipsoid: false,
            export_sarscape: false,
        };
        assert_eq!(raw_only.target_vertical_datum("EGM2008"), "EGM2008");
        assert_eq!(
            raw_only.target_vertical_datum("WGS84_ELLIPSOID"),
            "WGS84_ELLIPSOID"
        );
    }

    #[test]
    fn planned_outputs_match_all_four_flag_combinations() {
        let root = std::env::temp_dir().join(format!("insar-dem-plan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let raw = raw_path(&root, "COP30_EGM2008_2026");
        std::fs::write(&raw, b"fixture").unwrap();

        let raw_only = DemExportOptions {
            convert_to_wgs84_ellipsoid: false,
            export_sarscape: false,
        };
        assert_eq!(
            planned_outputs(raw_only, &raw, &root),
            vec![DemPlannedOutput {
                role: DEM_ROLE_RAW_DEM.to_owned(),
                path: raw.to_string_lossy().to_string(),
            }]
        );

        let ellipsoid_only = DemExportOptions {
            convert_to_wgs84_ellipsoid: true,
            export_sarscape: false,
        };
        assert_eq!(
            planned_outputs(ellipsoid_only, &raw, &root)
                .into_iter()
                .map(|output| output.role)
                .collect::<Vec<_>>(),
            vec![DEM_ROLE_RAW_DEM, DEM_ROLE_ELLIPSOID_DEM]
        );
        assert_eq!(
            planned_outputs(ellipsoid_only, &raw, &root)[1].path,
            root.join("COP30_EGM2008_2026_ellipsoid.tif")
                .to_string_lossy()
                .to_string()
        );
        assert!(!root.join("COP30_EGM2008_2026_ellipsoid.tif").exists());

        let sarscape_only = DemExportOptions {
            convert_to_wgs84_ellipsoid: false,
            export_sarscape: true,
        };
        assert_eq!(
            planned_outputs(sarscape_only, &raw, &root)
                .into_iter()
                .map(|output| output.role)
                .collect::<Vec<_>>(),
            vec![
                DEM_ROLE_RAW_DEM,
                DEM_ROLE_SARSCAPE_DEM,
                DEM_ROLE_SARSCAPE_HDR,
                DEM_ROLE_SARSCAPE_SML
            ]
        );
        assert_eq!(
            planned_outputs(sarscape_only, &raw, &root)[3].path,
            root.join("COP30_EGM2008_2026_dem.sml")
                .to_string_lossy()
                .to_string()
        );

        let both = DemExportOptions {
            convert_to_wgs84_ellipsoid: true,
            export_sarscape: true,
        };
        assert_eq!(
            planned_outputs(both, &raw, &root)
                .into_iter()
                .map(|output| output.role)
                .collect::<Vec<_>>(),
            vec![
                DEM_ROLE_RAW_DEM,
                DEM_ROLE_ELLIPSOID_DEM,
                DEM_ROLE_SARSCAPE_DEM,
                DEM_ROLE_SARSCAPE_HDR,
                DEM_ROLE_SARSCAPE_SML
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn deliverables_only_list_files_actually_written_with_real_sizes() {
        let root =
            std::env::temp_dir().join(format!("insar-dem-deliverables-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let raw = raw_path(&root, "COP30_EGM2008_2026");
        std::fs::write(&raw, b"raw-bytes").unwrap();
        let ellipsoid = root.join("COP30_EGM2008_2026_ellipsoid.tif");
        std::fs::write(&ellipsoid, b"ellipsoid-bytes").unwrap();
        let sarscape = root.join("COP30_EGM2008_2026_dem");
        std::fs::write(&sarscape, b"sarscape-bytes").unwrap();
        std::fs::write(
            sarscape.with_file_name("COP30_EGM2008_2026_dem.hdr"),
            b"hdr",
        )
        .unwrap();
        std::fs::write(
            sarscape.with_file_name("COP30_EGM2008_2026_dem.sml"),
            b"sml",
        )
        .unwrap();

        let result = serde_json::json!({
            "ok": true,
            "raw_path": raw,
            "conversion": {
                "ellipsoid_path": ellipsoid,
                "sarscape_path": sarscape,
            },
        });
        let deliverables = deliverables_from_conversion_result(&result, &raw).unwrap();
        assert_eq!(
            deliverables,
            vec![
                DemDeliverable {
                    role: DEM_ROLE_RAW_DEM.to_owned(),
                    path: raw.to_string_lossy().to_string(),
                    size_bytes: 9,
                },
                DemDeliverable {
                    role: DEM_ROLE_ELLIPSOID_DEM.to_owned(),
                    path: ellipsoid.to_string_lossy().to_string(),
                    size_bytes: 15,
                },
                DemDeliverable {
                    role: DEM_ROLE_SARSCAPE_DEM.to_owned(),
                    path: sarscape.to_string_lossy().to_string(),
                    size_bytes: 14,
                },
                DemDeliverable {
                    role: DEM_ROLE_SARSCAPE_HDR.to_owned(),
                    path: sarscape
                        .with_file_name("COP30_EGM2008_2026_dem.hdr")
                        .to_string_lossy()
                        .to_string(),
                    size_bytes: 3,
                },
                DemDeliverable {
                    role: DEM_ROLE_SARSCAPE_SML.to_owned(),
                    path: sarscape
                        .with_file_name("COP30_EGM2008_2026_dem.sml")
                        .to_string_lossy()
                        .to_string(),
                    size_bytes: 3,
                },
            ]
        );

        // A pure raw download records exactly the raw file.
        let raw_only = serde_json::json!({ "ok": true, "raw_path": raw });
        assert_eq!(
            deliverables_from_conversion_result(&raw_only, &raw).unwrap(),
            vec![DemDeliverable {
                role: DEM_ROLE_RAW_DEM.to_owned(),
                path: raw.to_string_lossy().to_string(),
                size_bytes: 9,
            }]
        );

        // A missing generated file is a truth error, never a silent skip.
        let _ = std::fs::remove_file(&ellipsoid);
        let broken = serde_json::json!({
            "conversion": { "ellipsoid_path": ellipsoid, "sarscape_path": sarscape }
        });
        assert!(deliverables_from_conversion_result(&broken, &raw).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn multitile_raw_only_download_records_every_written_tile() {
        // Major-4: a multi-tile raw-only download without native GIS persists
        // one GeoTIFF per source tile; every actually-written tile file is
        // recorded, not only the promoted primary raster.
        let root = std::env::temp_dir().join(format!("insar-dem-multitile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let primary = raw_path(&root, "COP30_EGM2008_2026");
        std::fs::write(&primary, b"primary-bytes").unwrap();
        let west = root.join("COP30_EGM2008_2026__Copernicus_DSM_COG_10_N47_00_E117_00_DEM.tif");
        std::fs::write(&west, b"west-bytes").unwrap();
        let east = root.join("COP30_EGM2008_2026__Copernicus_DSM_COG_10_N47_00_E118_00_DEM.tif");
        std::fs::write(&east, b"east-bytes").unwrap();

        let result = serde_json::json!({
            "ok": true,
            "raw_path": primary,
            "tile_paths": [primary, west, east],
        });
        let deliverables = deliverables_from_conversion_result(&result, &primary).unwrap();
        assert_eq!(deliverables.len(), 3);
        assert_eq!(deliverables[0].role, DEM_ROLE_RAW_DEM);
        assert_eq!(deliverables[0].size_bytes, 13);
        assert_eq!(deliverables[1].path, west.to_string_lossy().to_string());
        assert_eq!(deliverables[1].size_bytes, 10);
        assert_eq!(deliverables[2].path, east.to_string_lossy().to_string());
        assert_eq!(deliverables[2].size_bytes, 10);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nested_preparation_tile_paths_are_recorded() {
        // Major-4b-R2: the native download executor nests tile_paths under
        // `preparation` (`result["preparation"]["tile_paths"]`); every
        // actually-written tile file of that shape must be recorded too.
        let root =
            std::env::temp_dir().join(format!("insar-dem-nested-tiles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let primary = raw_path(&root, "COP30_EGM2008_2026");
        std::fs::write(&primary, b"primary-bytes").unwrap();
        let west = root.join("COP30_EGM2008_2026__tile_west.tif");
        std::fs::write(&west, b"west-bytes").unwrap();
        let east = root.join("COP30_EGM2008_2026__tile_east.tif");
        std::fs::write(&east, b"east-bytes").unwrap();

        let result = serde_json::json!({
            "ok": true,
            "raw_path": primary,
            "preparation": {
                "operation": "raw_geotiff_multitile_no_native_gis",
                "tile_paths": [primary, west, east],
            },
        });
        let deliverables = deliverables_from_conversion_result(&result, &primary).unwrap();
        assert_eq!(deliverables.len(), 3);
        assert_eq!(deliverables[0].role, DEM_ROLE_RAW_DEM);
        assert_eq!(deliverables[0].path, primary.to_string_lossy().to_string());
        assert_eq!(deliverables[1].path, west.to_string_lossy().to_string());
        assert_eq!(deliverables[1].size_bytes, 10);
        assert_eq!(deliverables[2].path, east.to_string_lossy().to_string());
        assert_eq!(deliverables[2].size_bytes, 10);
        let _ = std::fs::remove_dir_all(&root);
    }
}
