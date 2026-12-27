// SPDX-License-Identifier: GPL-3.0-or-later
//! Clean-room pure-Rust QGIS `.qgz` (ZIP + `project.qgs` XML) and `.qml` style exporter.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_burst_l2::GeoTiffDem;
use serde::{Deserialize, Serialize};
use tauri::WebviewWindow;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::commands::validate_application_window;
use crate::error::ShellError;
use crate::hyp3::shell_err;
use crate::insar_burst_l2_cmd::{validate_input_file_path, validate_optional_input_file};
use crate::terrain_shading::validate_output_dir_path;

const DEFAULT_FALLBACK_V_MAX: f64 = 20.0;
const QGIS_BLEND_MODE_NORMAL: u8 = 0;
const QGIS_BLEND_MODE_MULTIPLY: u8 = 6;
static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

fn err(code: &'static str, msg: impl std::fmt::Display) -> ShellError {
    shell_err(code, &msg.to_string())
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct QgisExportRequest {
    pub project_slug: String,
    #[serde(default)]
    pub project_title: Option<String>,
    pub output_dir: String,
    pub deformation_tif: String,
    #[serde(default)]
    pub deformation_kind: Option<String>,
    #[serde(default)]
    pub deformation_v_max: Option<f64>,
    #[serde(default)]
    pub coherence_tif: Option<String>,
    #[serde(default)]
    pub mdow_hillshade_tif: Option<String>,
    #[serde(default)]
    pub reference_lat_lon: Option<[f64; 2]>,
    #[serde(default)]
    pub reference_point_geojson: Option<String>,
    #[serde(default)]
    pub overwrite: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct QgisExportResponse {
    pub package_dir: String,
    pub qgz_path: String,
    pub deformation_layer_rel: String,
    pub deformation_qml_rel: String,
    pub deformation_v_max: f64,
    pub blend_mode: u8,
    pub included_layers: Vec<String>,
}

/// Escapes all 5 XML special characters (`&`, `<`, `>`, `"`, `'`).
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn sanitize_slug(raw: &str) -> String {
    let s: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let t = s.trim_matches('_');
    if t.is_empty() {
        "insar_project".into()
    } else {
        t.chars().take(64).collect()
    }
}

fn estimate_p98_abs_from_geotiff(path: &Path) -> f64 {
    let Ok(dem) = GeoTiffDem::open(path) else {
        return DEFAULT_FALLBACK_V_MAX;
    };
    let [west, south, east, north] = dem.bbox_wgs84();
    let (sw, sh) = (dem.width().clamp(1, 128), dem.height().clamp(1, 128));
    let mut vals = Vec::with_capacity(sw * sh);
    for r in 0..sh {
        let lat = north - ((r as f64 + 0.5) / sh as f64) * (north - south);
        for c in 0..sw {
            let lon = west + ((c as f64 + 0.5) / sw as f64) * (east - west);
            if let Ok(Some(v)) = dem.sample_bilinear(lat, lon) {
                if v.is_finite() {
                    vals.push(v.abs());
                }
            }
        }
    }
    if vals.is_empty() {
        return DEFAULT_FALLBACK_V_MAX;
    }
    vals.sort_by(f64::total_cmp);
    let p98 = vals[(((vals.len() - 1) as f64 * 0.98).round() as usize).min(vals.len() - 1)];
    if p98.is_finite() && p98 > 1e-4 {
        p98
    } else {
        DEFAULT_FALLBACK_V_MAX
    }
}

fn wrap_qml(inner: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'>\n\
         <qgis version=\"3.34.0\" styleCategories=\"Symbology\">\n{inner}\n</qgis>\n"
    )
}

fn build_symmetric_rdbu_renderer_xml(v_max: f64, unit_label: &str) -> String {
    let unit = escape_xml(unit_label);
    let stops = [
        (-v_max, "#053061"),
        (-v_max * (2.0 / 3.0), "#2166AC"),
        (-v_max * (1.0 / 3.0), "#4393C3"),
        (0.0, "#FFFFFF"),
        (v_max * (1.0 / 3.0), "#FEE08B"),
        (v_max * (2.0 / 3.0), "#F46D43"),
        (v_max, "#B2182B"),
    ];
    let mut items = String::new();
    for (v, color) in stops {
        let lbl = if v == 0.0 {
            format!("0.0 {unit}")
        } else {
            format!("{v:+.2} {unit}")
        };
        items.push_str(&format!(
            "        <item alpha=\"255\" value=\"{v:.6}\" label=\"{}\" color=\"{color}\"/>\n",
            escape_xml(&lbl)
        ));
    }
    format!(
        "    <rasterrenderer opacity=\"1\" alphaBand=\"-1\" band=\"1\" type=\"singlebandpseudocolor\" classificationMin=\"{min:.6}\" classificationMax=\"{max:.6}\">\n\
         \x20     <rastershader><colorrampshader colorRampType=\"INTERPOLATED\" classificationMode=\"1\" clip=\"0\" minimumValue=\"{min:.6}\" maximumValue=\"{max:.6}\">\n\
         {items}\x20     </colorrampshader></rastershader>\n    </rasterrenderer>",
        min = -v_max, max = v_max
    )
}

pub fn build_symmetric_rdbu_qml(v_max: f64, unit_label: &str) -> String {
    wrap_qml(&format!(
        "  <pipe>\n{}\n  </pipe>",
        build_symmetric_rdbu_renderer_xml(v_max, unit_label)
    ))
}

fn build_viridis_renderer_xml() -> &'static str {
    "    <rasterrenderer opacity=\"1\" alphaBand=\"-1\" band=\"1\" type=\"singlebandpseudocolor\" classificationMin=\"0.000000\" classificationMax=\"1.000000\">\n\
     \x20     <rastershader><colorrampshader colorRampType=\"INTERPOLATED\" classificationMode=\"1\" clip=\"0\" minimumValue=\"0.000000\" maximumValue=\"1.000000\">\n\
     \x20       <item alpha=\"255\" value=\"0.000000\" label=\"0.00\" color=\"#440154\"/>\n\
     \x20       <item alpha=\"255\" value=\"0.250000\" label=\"0.25\" color=\"#3B528B\"/>\n\
     \x20       <item alpha=\"255\" value=\"0.500000\" label=\"0.50\" color=\"#21918C\"/>\n\
     \x20       <item alpha=\"255\" value=\"0.750000\" label=\"0.75\" color=\"#5EC962\"/>\n\
     \x20       <item alpha=\"255\" value=\"1.000000\" label=\"1.00\" color=\"#FDE725\"/>\n\
     \x20     </colorrampshader></rastershader>\n    </rasterrenderer>"
}

pub fn build_viridis_coherence_qml() -> String {
    wrap_qml(&format!(
        "  <pipe>\n{}\n  </pipe>",
        build_viridis_renderer_xml()
    ))
}

pub fn build_reference_star_qml() -> String {
    wrap_qml(
        "  <renderer-v2 type=\"singleSymbol\"><symbols><symbol type=\"marker\" name=\"0\" alpha=\"1\">\
         <layer class=\"SimpleMarker\" enabled=\"1\"><Option type=\"Map\">\
         <Option name=\"name\" type=\"QString\" value=\"star\"/>\
         <Option name=\"color\" type=\"QString\" value=\"250,204,21,255\"/>\
         <Option name=\"outline_color\" type=\"QString\" value=\"17,24,39,255\"/>\
         <Option name=\"outline_width\" type=\"QString\" value=\"0.6\"/>\
         <Option name=\"size\" type=\"QString\" value=\"5.0\"/>\
         </Option></layer></symbol></symbols></renderer-v2>",
    )
}

struct LayerSpec {
    id: String,
    name: String,
    rel: String,
    is_vec: bool,
    blend: u8,
    pipe: Option<String>,
}

fn build_project_qgs_xml(title: &str, layers: &[LayerSpec]) -> String {
    let t = escape_xml(title);
    let (mut tree, mut mls) = (String::new(), String::new());
    for l in layers {
        let (id, name, src) = (escape_xml(&l.id), escape_xml(&l.name), escape_xml(&l.rel));
        let (prov, kind) = if l.is_vec {
            ("ogr", "vector")
        } else {
            ("gdal", "raster")
        };
        tree.push_str(&format!("    <layer-tree-layer id=\"{id}\" name=\"{name}\" source=\"{src}\" providerKey=\"{prov}\" checked=\"Qt::Checked\"/>\n"));
        let pipe = l.pipe.as_deref().map_or_else(String::new, |x| {
            format!("      <pipe>\n{x}\n      </pipe>\n")
        });
        mls.push_str(&format!(
            "    <maplayer type=\"{kind}\" hasScaleBasedVisibilityFlag=\"0\"><id>{id}</id><datasource>{src}</datasource>\
             <layername>{name}</layername><provider>{prov}</provider><blendMode>{}</blendMode>\n{pipe}    </maplayer>\n",
            l.blend
        ));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'>\n\
         <qgis projectname=\"{t}\" version=\"3.34.0\"><title>{t}</title>\
         <projectCrs><spatialrefsys><authid>EPSG:4326</authid><description>WGS 84</description></spatialrefsys></projectCrs>\n\
         \x20 <layer-tree-group>\n{tree}  </layer-tree-group>\n  <projectlayers>\n{mls}  </projectlayers>\n</qgis>\n"
    )
}

fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), ShellError> {
    File::create(path)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
        .map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))
}

fn copy_synced(src: &Path, dst: &Path) -> Result<(), ShellError> {
    fs::copy(src, dst).map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;
    File::open(dst)
        .and_then(|f| f.sync_all())
        .map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))
}

fn commit_staging_dir(staging: &Path, target: &Path, overwrite: bool) -> Result<(), ShellError> {
    match fs::symlink_metadata(target) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(err(
                    "QGIS_EXPORT_UNSAFE_PATH",
                    "Target package is symlink or non-dir.",
                ));
            }
            if !overwrite {
                return Err(err(
                    "QGIS_EXPORT_ALREADY_EXISTS",
                    "Target package already exists.",
                ));
            }
            let parent = target
                .parent()
                .ok_or_else(|| err("QGIS_EXPORT_UNSAFE_PATH", "No parent."))?;
            let bak = parent.join(format!(
                ".tmp_qgis_bak_{}_{}",
                std::process::id(),
                STAGING_SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::rename(target, &bak).map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;
            if let Err(e) = fs::rename(staging, target) {
                let _ = fs::rename(&bak, target);
                return Err(err("QGIS_EXPORT_IO_ERROR", e));
            }
            let _ = fs::remove_dir_all(&bak);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::rename(staging, target).map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?
        }
        Err(e) => return Err(err("QGIS_EXPORT_IO_ERROR", e)),
    }
    Ok(())
}

pub fn export_insar_qgis_project_sync(
    req: &QgisExportRequest,
) -> Result<QgisExportResponse, ShellError> {
    let slug = sanitize_slug(&req.project_slug);
    let title = req
        .project_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&slug)
        .to_owned();
    let out_dir = validate_output_dir_path("output_dir", &req.output_dir)?;
    let def_src = validate_input_file_path("deformation_tif", &req.deformation_tif)?;
    let coh_src = validate_optional_input_file("coherence_tif", req.coherence_tif.as_deref())?;
    let mdow_src =
        validate_optional_input_file("mdow_hillshade_tif", req.mdow_hillshade_tif.as_deref())?;
    let ref_gj_src = validate_optional_input_file(
        "reference_point_geojson",
        req.reference_point_geojson.as_deref(),
    )?;

    let (stem, label, unit) = match req
        .deformation_kind
        .as_deref()
        .unwrap_or("velocity_mm_yr")
        .trim()
    {
        "velocity_mm_yr" => ("velocity_mm_yr", "LOS Velocity (mm/yr)", "mm/yr"),
        "los_displacement_mm" => ("los_displacement_mm", "LOS Displacement (mm)", "mm"),
        other => {
            return Err(err(
                "QGIS_EXPORT_INVALID_KIND",
                format!("Invalid deformation_kind '{other}'."),
            ))
        }
    };
    let v_max = match req.deformation_v_max {
        Some(v) if v.is_finite() && v > 0.0 => v,
        Some(_) => {
            return Err(err(
                "QGIS_EXPORT_INVALID_VMAX",
                "deformation_v_max must be > 0.",
            ))
        }
        None => estimate_p98_abs_from_geotiff(&def_src),
    };
    if let Some([lat, lon]) = req.reference_lat_lon {
        if !lat.is_finite()
            || !lon.is_finite()
            || !(-90.0..=90.0).contains(&lat)
            || !(-180.0..=180.0).contains(&lon)
        {
            return Err(err(
                "QGIS_EXPORT_INVALID_REF_POINT",
                "Invalid reference_lat_lon.",
            ));
        }
    }

    fs::create_dir_all(&out_dir).map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;
    let package_dir = out_dir.join(format!("{slug}_qgis"));
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ (STAGING_SEQ.fetch_add(1, Ordering::Relaxed) as u128);
    let staging = out_dir.join(format!(".tmp_qgis_stage_{}_{nonce:x}", std::process::id()));
    let layers_dir = staging.join("layers");
    fs::create_dir_all(&layers_dir).map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;

    let res = (|| -> Result<QgisExportResponse, ShellError> {
        let (def_tif, def_qml) = (format!("{stem}.tif"), format!("{stem}.qml"));
        let (def_rel, def_qml_rel) = (format!("./layers/{def_tif}"), format!("./layers/{def_qml}"));
        copy_synced(&def_src, &layers_dir.join(&def_tif))?;
        write_synced(
            &layers_dir.join(&def_qml),
            build_symmetric_rdbu_qml(v_max, unit).as_bytes(),
        )?;

        let (mut specs, mut included) = (Vec::new(), Vec::new());
        let mut push_l =
            |id: String, name: &str, rel: &str, is_vec: bool, blend: u8, pipe: Option<String>| {
                included.push(rel.to_owned());
                specs.push(LayerSpec {
                    id,
                    name: name.into(),
                    rel: rel.into(),
                    is_vec,
                    blend,
                    pipe,
                });
            };

        if ref_gj_src.is_some() || req.reference_lat_lon.is_some() {
            if let Some(ref src) = ref_gj_src {
                copy_synced(src, &layers_dir.join("reference_point.geojson"))?;
            } else if let Some([lat, lon]) = req.reference_lat_lon {
                let gj = serde_json::json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"name": "Reference Point", "lat": lat, "lon": lon}, "geometry": {"type": "Point", "coordinates": [lon, lat]}}]});
                let bytes =
                    serde_json::to_vec_pretty(&gj).map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;
                write_synced(&layers_dir.join("reference_point.geojson"), &bytes)?;
            }
            write_synced(
                &layers_dir.join("reference_point.qml"),
                build_reference_star_qml().as_bytes(),
            )?;
            push_l(
                "insar_reference_point".into(),
                "Reference Point",
                "./layers/reference_point.geojson",
                true,
                QGIS_BLEND_MODE_NORMAL,
                None,
            );
        }

        let blend = if mdow_src.is_some() {
            QGIS_BLEND_MODE_MULTIPLY
        } else {
            QGIS_BLEND_MODE_NORMAL
        };
        push_l(
            format!("insar_{stem}"),
            label,
            &def_rel,
            false,
            blend,
            Some(build_symmetric_rdbu_renderer_xml(v_max, unit)),
        );

        if let Some(ref src) = coh_src {
            copy_synced(src, &layers_dir.join("coherence.tif"))?;
            write_synced(
                &layers_dir.join("coherence.qml"),
                build_viridis_coherence_qml().as_bytes(),
            )?;
            push_l(
                "insar_coherence".into(),
                "Coherence (0-1)",
                "./layers/coherence.tif",
                false,
                QGIS_BLEND_MODE_NORMAL,
                Some(build_viridis_renderer_xml().into()),
            );
        }
        if let Some(ref src) = mdow_src {
            copy_synced(src, &layers_dir.join("mdow_hillshade.tif"))?;
            push_l(
                "insar_mdow_hillshade".into(),
                "MDOW Terrain Hillshade",
                "./layers/mdow_hillshade.tif",
                false,
                QGIS_BLEND_MODE_NORMAL,
                None,
            );
        }

        let qgs = build_project_qgs_xml(&title, &specs);
        let qgz_name = format!("{slug}.qgz");
        {
            let file = File::create(staging.join(&qgz_name))
                .map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;
            let mut zip = ZipWriter::new(file);
            zip.start_file(
                "project.qgs",
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .map_err(|e| err("QGIS_EXPORT_ZIP_ERROR", e))?;
            zip.write_all(qgs.as_bytes())
                .map_err(|e| err("QGIS_EXPORT_ZIP_ERROR", e))?;
            zip.finish()
                .map_err(|e| err("QGIS_EXPORT_ZIP_ERROR", e))?
                .sync_all()
                .map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;
        }

        commit_staging_dir(&staging, &package_dir, req.overwrite.unwrap_or(true))?;
        Ok(QgisExportResponse {
            package_dir: package_dir.to_string_lossy().into_owned(),
            qgz_path: package_dir.join(&qgz_name).to_string_lossy().into_owned(),
            deformation_layer_rel: def_rel,
            deformation_qml_rel: def_qml_rel,
            deformation_v_max: v_max,
            blend_mode: blend,
            included_layers: included,
        })
    })();

    if res.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    res
}

#[tauri::command]
pub async fn export_insar_qgis_project(
    window: WebviewWindow,
    request: QgisExportRequest,
) -> Result<QgisExportResponse, ShellError> {
    validate_application_window(&window)?;
    tauri::async_runtime::spawn_blocking(move || export_insar_qgis_project_sync(&request))
        .await
        .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use insar_burst_l2::{write_wgs84_float32_geotiff, write_wgs84_u8_geotiff};
    use quick_xml::events::Event;
    use quick_xml::Reader;
    use std::io::Read;
    use std::path::PathBuf;
    use zip::ZipArchive;

    fn tmp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("t")
            .as_nanos()
            ^ (STAGING_SEQ.fetch_add(1, Ordering::Relaxed) as u128);
        let d =
            std::env::temp_dir().join(format!("eostage_qgis_{tag}_{}_{n:x}", std::process::id()));
        fs::create_dir_all(&d).expect("mkdir");
        d
    }

    fn assert_xml_ok(xml: &str) {
        let mut r = Reader::from_str(xml);
        r.config_mut().check_end_names = true;
        let mut buf = Vec::new();
        while !matches!(r.read_event_into(&mut buf).expect("valid xml"), Event::Eof) {
            buf.clear();
        }
    }

    fn read_qgs(path: &str) -> String {
        let mut z = ZipArchive::new(File::open(path).expect("open")).expect("zip");
        let mut s = String::new();
        z.by_name("project.qgs")
            .expect("qgs")
            .read_to_string(&mut s)
            .expect("read");
        s
    }

    #[test]
    fn qgz_export_with_mdow_coherence_and_ref_point_is_valid_portable_and_multiply_blended() {
        let dir = tmp_dir("full");
        let (vel, coh, mdow) = (dir.join("v.tif"), dir.join("c.tif"), dir.join("m.tif"));
        let vdata: Vec<f32> = (0..64).map(|i| i as f32 - 32.0).collect();
        write_wgs84_float32_geotiff(&vel, 8, 8, &vdata, 100.0, 31.0, 0.01, 0.01).expect("v");
        write_wgs84_float32_geotiff(&coh, 8, 8, &[0.8_f32; 64], 100.0, 31.0, 0.01, 0.01)
            .expect("c");
        write_wgs84_u8_geotiff(&mdow, 8, 8, &[146_u8; 64], 100.0, 31.0, 0.01, 0.01).expect("m");

        let resp = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "hefei_sbas".into(),
            project_title: Some("Hefei <Subsidence> & \"Uplift\" '2026'".into()),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            deformation_tif: vel.to_string_lossy().into_owned(),
            coherence_tif: Some(coh.to_string_lossy().into_owned()),
            mdow_hillshade_tif: Some(mdow.to_string_lossy().into_owned()),
            reference_lat_lon: Some([31.82, 117.22]),
            ..Default::default()
        })
        .expect("export");
        assert_eq!(resp.blend_mode, QGIS_BLEND_MODE_MULTIPLY);
        assert!(resp.deformation_v_max > 25.0 && resp.deformation_v_max <= 32.0);

        let qgs = read_qgs(&resp.qgz_path);
        assert_xml_ok(&qgs);
        assert!(qgs.contains("<blendMode>6</blendMode>") && !qgs.contains('\\'));
        for rel in [
            "./layers/velocity_mm_yr.tif",
            "./layers/coherence.tif",
            "./layers/mdow_hillshade.tif",
            "./layers/reference_point.geojson",
        ] {
            assert!(qgs.contains(rel));
        }
        assert!(qgs.contains("Hefei &lt;Subsidence&gt; &amp; &quot;Uplift&quot; &apos;2026&apos;"));

        let pkg = PathBuf::from(&resp.package_dir);
        let qml = fs::read_to_string(pkg.join("layers/velocity_mm_yr.qml")).expect("qml");
        assert_xml_ok(&qml);
        assert!(qml.contains("value=\"0.000000\" label=\"0.0 mm/yr\" color=\"#FFFFFF\""));
        assert!(qml.contains(&format!(
            "classificationMin=\"{:.6}\"",
            -resp.deformation_v_max
        )));
        assert!(qml.contains(&format!(
            "classificationMax=\"{:.6}\"",
            resp.deformation_v_max
        )));
        assert_xml_ok(&fs::read_to_string(pkg.join("layers/coherence.qml")).expect("cqml"));
        assert_xml_ok(&fs::read_to_string(pkg.join("layers/reference_point.qml")).expect("sqml"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn qgz_export_without_mdow_uses_normal_blend_and_caller_vmax() {
        let dir = tmp_dir("nomdow");
        let los = dir.join("los.tif");
        write_wgs84_float32_geotiff(&los, 4, 4, &[5.0_f32; 16], 100.0, 31.0, 0.01, 0.01)
            .expect("los");
        let resp = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "single_pair".into(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            deformation_tif: los.to_string_lossy().into_owned(),
            deformation_kind: Some("los_displacement_mm".into()),
            deformation_v_max: Some(50.0),
            ..Default::default()
        })
        .expect("export");
        assert_eq!(resp.blend_mode, QGIS_BLEND_MODE_NORMAL);
        assert_eq!(resp.deformation_v_max, 50.0);
        let qgs = read_qgs(&resp.qgz_path);
        assert_xml_ok(&qgs);
        assert!(
            qgs.contains("<blendMode>0</blendMode>") && !qgs.contains("<blendMode>6</blendMode>")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn xml_escape_handles_all_five_special_characters() {
        assert_eq!(
            escape_xml(r#"A & B <C> "D" 'E'"#),
            "A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos;"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_inputs_and_traversal_outputs() {
        use std::os::unix::fs::symlink;
        let dir = tmp_dir("sec");
        let (real, link, out, outside) = (
            dir.join("r.tif"),
            dir.join("l.tif"),
            dir.join("out"),
            dir.join("ext"),
        );
        fs::create_dir_all(&out).expect("mkdir");
        fs::create_dir_all(&outside).expect("mkdir");
        write_wgs84_float32_geotiff(&real, 4, 4, &[1.0_f32; 16], 100.0, 31.0, 0.01, 0.01)
            .expect("tif");
        symlink(&real, &link).expect("s1");
        symlink(&outside, out.join("sympkg_qgis")).expect("s2");
        let (os, rs, ls) = (
            out.to_string_lossy().into_owned(),
            real.to_string_lossy().into_owned(),
            link.to_string_lossy().into_owned(),
        );
        for (slug, o, d) in [
            ("bad", &os, &ls),
            ("bad", &"/tmp/../etc".to_owned(), &rs),
            ("sympkg", &os, &rs),
        ] {
            assert!(export_insar_qgis_project_sync(&QgisExportRequest {
                project_slug: slug.into(),
                output_dir: o.clone(),
                deformation_tif: d.clone(),
                deformation_v_max: Some(10.0),
                ..Default::default()
            })
            .is_err());
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
