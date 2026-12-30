// SPDX-License-Identifier: GPL-3.0-or-later
//! Clean-room pure-Rust QGIS `.qgz` (ZIP + `project.qgs` XML) and `.qml` style exporter.

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{Manager, WebviewWindow};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::commands::validate_application_window;
use crate::error::ShellError;
use crate::hyp3::shell_err;
use crate::insar_burst_l2_cmd::{validate_input_file_path, validate_optional_input_file};
use crate::terrain_shading::{
    estimate_geotiff_robust_bounds, read_geotiff_meta, validate_output_dir_path_with_root,
};
use crate::workspace_commands::strip_windows_verbatim_disk_prefix;

const DEFAULT_FALLBACK_V_MAX: f64 = 20.0;
const MIN_V_MAX: f64 = 1e-4;
const MAX_V_MAX: f64 = 1e6;
const MAX_GEOJSON_BYTES: u64 = 4 * 1024 * 1024;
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
    pub deformation_v_min: Option<f64>,
    #[serde(default)]
    pub deformation_v_max: Option<f64>,
    #[serde(default)]
    pub colormap_id: Option<String>,
    #[serde(default)]
    pub coherence_tif: Option<String>,
    #[serde(default)]
    pub wrapped_phase_tif: Option<String>,
    #[serde(default)]
    pub wrapped_phase_colormap_id: Option<String>,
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
    pub deformation_v_min: f64,
    pub deformation_v_max: f64,
    pub colormap_id: String,
    pub blend_mode: u8,
    pub included_layers: Vec<String>,
}

/// Strips illegal XML 1.0 control/non-characters and escapes XML special chars + `\t`, `\n`, `\r`.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' => out.push_str("&#x9;"),
            '\n' => out.push_str("&#xA;"),
            '\r' => out.push_str("&#xD;"),
            c if (c as u32) < 0x20 || matches!(c, '\u{007F}' | '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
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

fn collect_wgs84_point_coords(val: &Value, pts: &mut Vec<[f64; 2]>) -> Result<(), ShellError> {
    let obj = val
        .as_object()
        .ok_or_else(|| err("QGIS_EXPORT_INVALID_GEOJSON", "GeoJSON must be an object."))?;
    let ty = obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| err("QGIS_EXPORT_INVALID_GEOJSON", "GeoJSON missing 'type'."))?;

    let push_pair = |arr: &[Value], out: &mut Vec<[f64; 2]>| -> Result<(), ShellError> {
        if arr.len() < 2 {
            return Err(err(
                "QGIS_EXPORT_INVALID_GEOJSON",
                "Point coordinate must have [lon, lat].",
            ));
        }
        let lon = arr[0]
            .as_f64()
            .filter(|v| v.is_finite() && (-180.0..=180.0).contains(v))
            .ok_or_else(|| err("QGIS_EXPORT_INVALID_GEOJSON", "Invalid WGS84 longitude."))?;
        let lat = arr[1]
            .as_f64()
            .filter(|v| v.is_finite() && (-90.0..=90.0).contains(v))
            .ok_or_else(|| err("QGIS_EXPORT_INVALID_GEOJSON", "Invalid WGS84 latitude."))?;
        out.push([lon, lat]);
        Ok(())
    };

    match ty {
        "Point" => {
            let coords = obj
                .get("coordinates")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    err(
                        "QGIS_EXPORT_INVALID_GEOJSON",
                        "Point missing coordinates array.",
                    )
                })?;
            push_pair(coords, pts)?;
        }
        "MultiPoint" => {
            let coords = obj
                .get("coordinates")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    err(
                        "QGIS_EXPORT_INVALID_GEOJSON",
                        "MultiPoint missing coordinates array.",
                    )
                })?;
            for item in coords {
                let pair = item.as_array().ok_or_else(|| {
                    err(
                        "QGIS_EXPORT_INVALID_GEOJSON",
                        "MultiPoint element must be an array.",
                    )
                })?;
                push_pair(pair, pts)?;
            }
        }
        "Feature" => {
            let geom = obj
                .get("geometry")
                .filter(|g| !g.is_null())
                .ok_or_else(|| err("QGIS_EXPORT_INVALID_GEOJSON", "Feature missing geometry."))?;
            collect_wgs84_point_coords(geom, pts)?;
        }
        "FeatureCollection" => {
            let feats = obj
                .get("features")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    err(
                        "QGIS_EXPORT_INVALID_GEOJSON",
                        "FeatureCollection missing features array.",
                    )
                })?;
            for f in feats {
                collect_wgs84_point_coords(f, pts)?;
            }
        }
        other => {
            return Err(err(
                "QGIS_EXPORT_INVALID_GEOJSON",
                format!("Reference GeoJSON must be Point/MultiPoint, got '{other}'."),
            ));
        }
    }
    Ok(())
}

fn validate_reference_geojson_file(path: &Path) -> Result<[f64; 4], ShellError> {
    let meta = fs::metadata(path).map_err(|e| err("QGIS_EXPORT_INVALID_GEOJSON", e))?;
    if meta.len() == 0 || meta.len() > MAX_GEOJSON_BYTES {
        return Err(err(
            "QGIS_EXPORT_INVALID_GEOJSON",
            "Reference GeoJSON file is empty or exceeds 4 MiB limit.",
        ));
    }
    let bytes = fs::read(path).map_err(|e| err("QGIS_EXPORT_INVALID_GEOJSON", e))?;
    let val: Value =
        serde_json::from_slice(&bytes).map_err(|e| err("QGIS_EXPORT_INVALID_GEOJSON", e))?;
    let mut pts = Vec::new();
    collect_wgs84_point_coords(&val, &mut pts)?;
    if pts.is_empty() {
        return Err(err(
            "QGIS_EXPORT_INVALID_GEOJSON",
            "Reference GeoJSON contains no Point coordinates.",
        ));
    }
    let (mut xmin, mut xmax) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut ymin, mut ymax) = (f64::INFINITY, f64::NEG_INFINITY);
    for [lon, lat] in pts {
        xmin = xmin.min(lon);
        xmax = xmax.max(lon);
        ymin = ymin.min(lat);
        ymax = ymax.max(lat);
    }
    Ok([xmin, ymin, xmax, ymax])
}

fn wrap_qml(inner: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'>\n\
         <qgis version=\"3.34.0\" styleCategories=\"Symbology\">\n{inner}\n</qgis>\n"
    )
}

fn build_crameri_raster_renderer_xml(
    colormap_id: &str,
    stretch: insar_colormap::ZeroAnchoredStretch,
    unit_label: &str,
) -> String {
    let unit = escape_xml(unit_label);
    let stops = stretch.qml_color_ramp_stops(colormap_id);
    let mut items = String::with_capacity(stops.len() * 88);
    for (v, [r, g, b]) in stops {
        let lbl = if unit.is_empty() {
            format!("{v:.2}")
        } else if v.abs() < 1e-9 {
            format!("0.0 {unit}")
        } else {
            format!("{v:+.2} {unit}")
        };
        items.push_str(&format!(
            "        <item alpha=\"255\" value=\"{v:.6}\" label=\"{}\" color=\"#{r:02X}{g:02X}{b:02X}\"/>\n",
            escape_xml(&lbl)
        ));
    }
    format!(
        "    <rasterrenderer opacity=\"1\" alphaBand=\"-1\" band=\"1\" type=\"singlebandpseudocolor\" classificationMin=\"{min:.6}\" classificationMax=\"{max:.6}\">\n\
         \x20     <rastershader><colorrampshader colorRampType=\"INTERPOLATED\" classificationMode=\"1\" clip=\"0\" minimumValue=\"{min:.6}\" maximumValue=\"{max:.6}\">\n\
         {items}\x20     </colorrampshader></rastershader>\n    </rasterrenderer>",
        min = stretch.vmin,
        max = stretch.vmax
    )
}

pub fn build_crameri_raster_qml(
    colormap_id: &str,
    stretch: insar_colormap::ZeroAnchoredStretch,
    unit_label: &str,
    blend_mode: u8,
) -> String {
    wrap_qml(&format!(
        "  <pipe>\n{}\n  </pipe>\n  <blendMode>{blend_mode}</blendMode>",
        build_crameri_raster_renderer_xml(colormap_id, stretch, unit_label)
    ))
}

pub fn build_symmetric_rdbu_qml(v_max: f64, unit_label: &str) -> String {
    build_symmetric_rdbu_qml_with_blend(v_max, unit_label, QGIS_BLEND_MODE_NORMAL)
}

pub fn build_symmetric_rdbu_qml_with_blend(v_max: f64, unit_label: &str, blend_mode: u8) -> String {
    build_crameri_raster_qml(
        insar_colormap::DEFAULT_DEFORMATION_COLORMAP,
        insar_colormap::ZeroAnchoredStretch::symmetric(v_max),
        unit_label,
        blend_mode,
    )
}

fn build_coherence_crameri_renderer_xml() -> String {
    build_crameri_raster_renderer_xml(
        insar_colormap::DEFAULT_COHERENCE_COLORMAP,
        insar_colormap::ZeroAnchoredStretch::linear(0.0, 1.0),
        "",
    )
}

pub fn build_viridis_coherence_qml() -> String {
    wrap_qml(&format!(
        "  <pipe>\n{}\n  </pipe>",
        build_coherence_crameri_renderer_xml()
    ))
}

fn build_mdow_gray_renderer_xml() -> &'static str {
    "    <rasterrenderer opacity=\"1\" alphaBand=\"-1\" grayBand=\"1\" type=\"singlebandgray\" gradient=\"BlackToWhite\">\n\
     \x20     <contrastEnhancement><minValue>0</minValue><maxValue>255</maxValue><algorithm>NoEnhancement</algorithm></contrastEnhancement>\n\
     \x20   </rasterrenderer>"
}

pub fn build_mdow_hillshade_qml() -> String {
    wrap_qml(&format!(
        "  <pipe>\n{}\n  </pipe>",
        build_mdow_gray_renderer_xml()
    ))
}

fn build_reference_star_renderer_xml() -> &'static str {
    "      <renderer-v2 type=\"singleSymbol\"><symbols><symbol type=\"marker\" name=\"0\" alpha=\"1\">\
     <layer class=\"SimpleMarker\" enabled=\"1\"><Option type=\"Map\">\
     <Option name=\"name\" type=\"QString\" value=\"star\"/>\
     <Option name=\"color\" type=\"QString\" value=\"250,204,21,255\"/>\
     <Option name=\"outline_color\" type=\"QString\" value=\"17,24,39,255\"/>\
     <Option name=\"outline_width\" type=\"QString\" value=\"0.6\"/>\
     <Option name=\"size\" type=\"QString\" value=\"5.0\"/>\
     </Option></layer></symbol></symbols></renderer-v2>"
}

pub fn build_reference_star_qml() -> String {
    wrap_qml(build_reference_star_renderer_xml())
}

struct LayerSpec {
    id: String,
    name: String,
    rel: String,
    is_vec: bool,
    checked: bool,
    blend: u8,
    epsg: u32,
    extent: [f64; 4],
    pipe: Option<String>,
    vector_renderer: Option<String>,
}

fn build_project_qgs_xml(
    title: &str,
    project_epsg: u32,
    project_extent: [f64; 4],
    layers: &[LayerSpec],
) -> String {
    let t = escape_xml(title);
    let units = if project_epsg == 4326 {
        "degrees"
    } else {
        "meters"
    };
    let (mut tree, mut mls) = (String::new(), String::new());
    for l in layers {
        let (id, name, src) = (escape_xml(&l.id), escape_xml(&l.name), escape_xml(&l.rel));
        let (prov, kind, vec_attrs) = if l.is_vec {
            ("ogr", "vector", " geometry=\"Point\" wkbType=\"Point\"")
        } else {
            ("gdal", "raster", "")
        };
        let checked_attr = if l.checked {
            "Qt::Checked"
        } else {
            "Qt::Unchecked"
        };
        tree.push_str(&format!(
            "    <layer-tree-layer id=\"{id}\" name=\"{name}\" source=\"{src}\" providerKey=\"{prov}\" checked=\"{checked_attr}\"/>\n"
        ));
        let pipe = l.pipe.as_deref().map_or_else(String::new, |x| {
            format!("      <pipe>\n{x}\n      </pipe>\n")
        });
        let vec_rend = l
            .vector_renderer
            .as_deref()
            .map_or_else(String::new, |x| format!("{x}\n"));
        let [xmin, ymin, xmax, ymax] = l.extent;
        mls.push_str(&format!(
            "    <maplayer type=\"{kind}\"{vec_attrs} hasScaleBasedVisibilityFlag=\"0\">\
             <id>{id}</id><datasource>{src}</datasource><layername>{name}</layername>\
             <extent><xmin>{xmin:.6}</xmin><ymin>{ymin:.6}</ymin><xmax>{xmax:.6}</xmax><ymax>{ymax:.6}</ymax></extent>\
             <srs><spatialrefsys><authid>EPSG:{epsg}</authid></spatialrefsys></srs>\
             <provider>{prov}</provider><blendMode>{blend}</blendMode>\n{pipe}{vec_rend}    </maplayer>\n",
            epsg = l.epsg,
            blend = l.blend
        ));
    }
    let [pxmin, pymin, pxmax, pymax] = project_extent;
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'>\n\
         <qgis projectname=\"{t}\" version=\"3.34.0\">\n\
         \x20 <title>{t}</title>\n\
         \x20 <projectCrs><spatialrefsys><authid>EPSG:{project_epsg}</authid></spatialrefsys></projectCrs>\n\
         \x20 <mapcanvas name=\"theMapCanvas\">\n\
         \x20   <units>{units}</units>\n\
         \x20   <extent><xmin>{pxmin:.6}</xmin><ymin>{pymin:.6}</ymin><xmax>{pxmax:.6}</xmax><ymax>{pymax:.6}</ymax></extent>\n\
         \x20   <destinationsrs><spatialrefsys><authid>EPSG:{project_epsg}</authid></spatialrefsys></destinationsrs>\n\
         \x20 </mapcanvas>\n\
         \x20 <layer-tree-group>\n{tree}  </layer-tree-group>\n\
         \x20 <projectlayers>\n{mls}  </projectlayers>\n\
         \x20 <properties><Paths><Absolute type=\"bool\">false</Absolute></Paths></properties>\n\
         </qgis>\n"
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

fn normalize_qgis_input_path(label: &str, raw: &str) -> Result<String, ShellError> {
    strip_windows_verbatim_disk_prefix(raw.trim()).map_err(|_| {
        err(
            "INSAR_L2_UNSAFE_PATH",
            format!("{label} uses an unsupported Windows verbatim or device path."),
        )
    })
}

fn normalize_optional_qgis_input_path(
    label: &str,
    raw: Option<&str>,
) -> Result<Option<String>, ShellError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => normalize_qgis_input_path(label, value).map(Some),
        None => Ok(None),
    }
}

pub fn export_insar_qgis_project_sync(
    req: &QgisExportRequest,
) -> Result<QgisExportResponse, ShellError> {
    export_insar_qgis_project_sync_with_root(req, None)
}

pub(crate) fn export_insar_qgis_project_sync_with_root(
    req: &QgisExportRequest,
    data_root: Option<&Path>,
) -> Result<QgisExportResponse, ShellError> {
    let slug = sanitize_slug(&req.project_slug);
    let title = req
        .project_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&slug)
        .to_owned();
    let out_dir = validate_output_dir_path_with_root("output_dir", &req.output_dir, data_root)?;
    let def_norm = normalize_qgis_input_path("deformation_tif", &req.deformation_tif)?;
    let coh_norm =
        normalize_optional_qgis_input_path("coherence_tif", req.coherence_tif.as_deref())?;
    let wrapped_norm =
        normalize_optional_qgis_input_path("wrapped_phase_tif", req.wrapped_phase_tif.as_deref())?;
    let mdow_norm = normalize_optional_qgis_input_path(
        "mdow_hillshade_tif",
        req.mdow_hillshade_tif.as_deref(),
    )?;
    let ref_gj_norm = normalize_optional_qgis_input_path(
        "reference_point_geojson",
        req.reference_point_geojson.as_deref(),
    )?;
    let def_src = validate_input_file_path("deformation_tif", &def_norm)?;
    let coh_src = validate_optional_input_file("coherence_tif", coh_norm.as_deref())?;
    let wrapped_src = validate_optional_input_file("wrapped_phase_tif", wrapped_norm.as_deref())?;
    let mdow_src = validate_optional_input_file("mdow_hillshade_tif", mdow_norm.as_deref())?;
    let ref_gj_src =
        validate_optional_input_file("reference_point_geojson", ref_gj_norm.as_deref())?;

    let (stem, label, unit, bounds_kind) = match req
        .deformation_kind
        .as_deref()
        .unwrap_or("velocity_mm_yr")
        .trim()
    {
        "velocity_mm_yr" => (
            "velocity_mm_yr",
            "LOS Velocity (mm/yr)",
            "mm/yr",
            insar_colormap::BoundsKind::VelocityMmYr,
        ),
        "los_displacement_mm" => (
            "los_displacement_mm",
            "LOS Displacement (mm)",
            "mm",
            insar_colormap::BoundsKind::DisplacementMm,
        ),
        other => {
            return Err(err(
                "QGIS_EXPORT_INVALID_KIND",
                format!("Invalid deformation_kind '{other}'."),
            ))
        }
    };

    // Fail closed on invalid/non-GeoTIFF raster inputs and extract real CRS & extents.
    let def_meta = read_geotiff_meta(&def_src)?;
    let coh_meta = coh_src.as_deref().map(read_geotiff_meta).transpose()?;
    let wrapped_meta = wrapped_src.as_deref().map(read_geotiff_meta).transpose()?;
    let mdow_meta = mdow_src.as_deref().map(read_geotiff_meta).transpose()?;

    let wrapped_colormap_id = insar_colormap::resolve_colormap_id(
        req.wrapped_phase_colormap_id.as_deref(),
        insar_colormap::DEFAULT_WRAPPED_PHASE_COLORMAP,
    );

    let colormap_id = insar_colormap::resolve_colormap_id(
        req.colormap_id.as_deref(),
        insar_colormap::DEFAULT_DEFORMATION_COLORMAP,
    );
    let def_stretch = match req.deformation_v_min {
        None => {
            // Symmetric mode: deformation_v_max defines [-v_max, +v_max] with v_max in [MIN_V_MAX, MAX_V_MAX].
            let v_max = match req.deformation_v_max {
                Some(v) if v.is_finite() && (MIN_V_MAX..=MAX_V_MAX).contains(&v) => v,
                Some(_) => {
                    return Err(err(
                        "QGIS_EXPORT_INVALID_VMAX",
                        format!("deformation_v_max must be in [{MIN_V_MAX}, {MAX_V_MAX}]."),
                    ))
                }
                None => estimate_geotiff_robust_bounds(&def_src, bounds_kind)?
                    .map(|est| est.vabs_auto)
                    .unwrap_or(DEFAULT_FALLBACK_V_MAX),
            };
            insar_colormap::ZeroAnchoredStretch::symmetric(v_max)
        }
        Some(v_min) => {
            // Explicit dual-bound mode: allow all-negative or zero-upper-bound intervals (e.g. [-80, -5], [-80, 0]).
            if !v_min.is_finite() || v_min.abs() > MAX_V_MAX {
                return Err(err(
                    "QGIS_EXPORT_INVALID_VMIN",
                    format!(
                        "deformation_v_min must be finite and within [-{MAX_V_MAX}, {MAX_V_MAX}]."
                    ),
                ));
            }
            let v_max = match req.deformation_v_max {
                Some(v) if v.is_finite() && v.abs() <= MAX_V_MAX => v,
                Some(_) => {
                    return Err(err(
                        "QGIS_EXPORT_INVALID_VMAX",
                        format!(
                        "deformation_v_max must be finite and within [-{MAX_V_MAX}, {MAX_V_MAX}]."
                    ),
                    ))
                }
                None => estimate_geotiff_robust_bounds(&def_src, bounds_kind)?
                    .map(|est| est.vabs_auto)
                    .unwrap_or(DEFAULT_FALLBACK_V_MAX),
            };
            if v_max - v_min < MIN_V_MAX {
                return Err(err(
                    "QGIS_EXPORT_INVALID_VMIN",
                    format!("deformation_v_max - deformation_v_min must be at least {MIN_V_MAX}."),
                ));
            }
            if insar_colormap::is_zero_anchored(&colormap_id) && v_min < 0.0 && v_max > 0.0 {
                insar_colormap::ZeroAnchoredStretch::asymmetric(v_min, v_max)
            } else {
                insar_colormap::ZeroAnchoredStretch::linear(v_min, v_max)
            }
        }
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
    let ref_extent = if let Some(ref gj_path) = ref_gj_src {
        Some(validate_reference_geojson_file(gj_path)?)
    } else {
        req.reference_lat_lon.map(|[lat, lon]| [lon, lat, lon, lat])
    };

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
        let blend = if mdow_src.is_some() {
            QGIS_BLEND_MODE_MULTIPLY
        } else {
            QGIS_BLEND_MODE_NORMAL
        };
        let (def_tif, def_qml) = (format!("{stem}.tif"), format!("{stem}.qml"));
        let (def_rel, def_qml_rel) = (format!("./layers/{def_tif}"), format!("./layers/{def_qml}"));
        copy_synced(&def_src, &layers_dir.join(&def_tif))?;
        write_synced(
            &layers_dir.join(&def_qml),
            build_crameri_raster_qml(&colormap_id, def_stretch, unit, blend).as_bytes(),
        )?;

        let (mut specs, mut included) = (Vec::new(), Vec::new());

        if let Some(ref_ext) = ref_extent {
            if let Some(ref src) = ref_gj_src {
                copy_synced(src, &layers_dir.join("reference_point.geojson"))?;
            } else if let Some([lat, lon]) = req.reference_lat_lon {
                let gj = serde_json::json!({
                    "type": "FeatureCollection",
                    "features": [{
                        "type": "Feature",
                        "properties": {"name": "Reference Point", "lat": lat, "lon": lon},
                        "geometry": {"type": "Point", "coordinates": [lon, lat]}
                    }]
                });
                let bytes =
                    serde_json::to_vec_pretty(&gj).map_err(|e| err("QGIS_EXPORT_IO_ERROR", e))?;
                write_synced(&layers_dir.join("reference_point.geojson"), &bytes)?;
            }
            write_synced(
                &layers_dir.join("reference_point.qml"),
                build_reference_star_qml().as_bytes(),
            )?;
            let rel = "./layers/reference_point.geojson";
            included.push(rel.to_owned());
            specs.push(LayerSpec {
                id: "insar_reference_point".into(),
                name: "Reference Point".into(),
                rel: rel.into(),
                is_vec: true,
                checked: true,
                blend: QGIS_BLEND_MODE_NORMAL,
                epsg: 4326,
                extent: ref_ext,
                pipe: None,
                vector_renderer: Some(build_reference_star_renderer_xml().into()),
            });
        }

        included.push(def_rel.clone());
        specs.push(LayerSpec {
            id: format!("insar_{stem}"),
            name: label.into(),
            rel: def_rel.clone(),
            is_vec: false,
            checked: true,
            blend,
            epsg: def_meta.epsg,
            extent: def_meta.extent,
            pipe: Some(build_crameri_raster_renderer_xml(
                &colormap_id,
                def_stretch,
                unit,
            )),
            vector_renderer: None,
        });

        if let (Some(ref src), Some(ref meta)) = (wrapped_src, wrapped_meta) {
            let wrap_stretch = insar_colormap::ZeroAnchoredStretch::linear(
                -std::f64::consts::PI,
                std::f64::consts::PI,
            );
            copy_synced(src, &layers_dir.join("wrapped_phase_rad.tif"))?;
            write_synced(
                &layers_dir.join("wrapped_phase_rad.qml"),
                build_crameri_raster_qml(
                    &wrapped_colormap_id,
                    wrap_stretch,
                    "rad",
                    QGIS_BLEND_MODE_NORMAL,
                )
                .as_bytes(),
            )?;
            let rel = "./layers/wrapped_phase_rad.tif";
            included.push(rel.to_owned());
            specs.push(LayerSpec {
                id: "insar_wrapped_phase".into(),
                name: "Wrapped Fringes (-pi to +pi rad)".into(),
                rel: rel.into(),
                is_vec: false,
                checked: false, // Unchecked by default so LOS displacement composites cleanly over hillshade
                blend: QGIS_BLEND_MODE_NORMAL,
                epsg: meta.epsg,
                extent: meta.extent,
                pipe: Some(build_crameri_raster_renderer_xml(
                    &wrapped_colormap_id,
                    wrap_stretch,
                    "rad",
                )),
                vector_renderer: None,
            });
        }

        if let (Some(ref src), Some(ref meta)) = (coh_src, coh_meta) {
            copy_synced(src, &layers_dir.join("coherence.tif"))?;
            write_synced(
                &layers_dir.join("coherence.qml"),
                build_viridis_coherence_qml().as_bytes(),
            )?;
            let rel = "./layers/coherence.tif";
            included.push(rel.to_owned());
            specs.push(LayerSpec {
                id: "insar_coherence".into(),
                name: "Coherence (0-1)".into(),
                rel: rel.into(),
                is_vec: false,
                checked: false, // Unchecked by default so Multiply composites onto MDOW immediately
                blend: QGIS_BLEND_MODE_NORMAL,
                epsg: meta.epsg,
                extent: meta.extent,
                pipe: Some(build_coherence_crameri_renderer_xml()),
                vector_renderer: None,
            });
        }

        if let (Some(ref src), Some(ref meta)) = (mdow_src, mdow_meta) {
            copy_synced(src, &layers_dir.join("mdow_hillshade.tif"))?;
            write_synced(
                &layers_dir.join("mdow_hillshade.qml"),
                build_mdow_hillshade_qml().as_bytes(),
            )?;
            let rel = "./layers/mdow_hillshade.tif";
            included.push(rel.to_owned());
            specs.push(LayerSpec {
                id: "insar_mdow_hillshade".into(),
                name: "MDOW Terrain Hillshade".into(),
                rel: rel.into(),
                is_vec: false,
                checked: true,
                blend: QGIS_BLEND_MODE_NORMAL,
                epsg: meta.epsg,
                extent: meta.extent,
                pipe: Some(build_mdow_gray_renderer_xml().into()),
                vector_renderer: None,
            });
        }

        let qgs = build_project_qgs_xml(&title, def_meta.epsg, def_meta.extent, &specs);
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
            deformation_v_min: def_stretch.vmin,
            deformation_v_max: def_stretch.vmax,
            colormap_id: colormap_id.clone(),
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
    let data_root = window
        .app_handle()
        .try_state::<crate::agent::AgentHostState>()
        .and_then(|s| s.application().data_root());
    let response = tauri::async_runtime::spawn_blocking(move || {
        export_insar_qgis_project_sync_with_root(&request, data_root.as_deref())
    })
    .await
    .map_err(|_| ShellError::application_service("V3_APPLICATION_UNAVAILABLE"))??;
    if let Some(agent_state) = window
        .app_handle()
        .try_state::<crate::agent::AgentHostState>()
    {
        agent_state.record_exported_file(std::path::PathBuf::from(&response.qgz_path));
    }
    Ok(response)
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

    #[allow(clippy::too_many_arguments)]
    fn write_test_utm_float32_geotiff(
        path: &Path,
        width: usize,
        height: usize,
        pixels: &[f32],
        epsg: u16,
        xmin: f64,
        ymax: f64,
        dx: f64,
        dy: f64,
    ) {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(b"II");
        buf.extend_from_slice(&42u16.to_le_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes());
        let num_entries: u16 = 14;
        buf.extend_from_slice(&num_entries.to_le_bytes());
        let ifd_start = buf.len();
        buf.resize(ifd_start + usize::from(num_entries) * 12 + 4, 0);

        let scale_off = buf.len() as u32;
        for v in [dx, dy, 0.0_f64] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let tie_off = buf.len() as u32;
        for v in [0.0_f64, 0.0, 0.0, xmin, ymax, 0.0] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let gk_off = buf.len() as u32;
        for v in [
            1u16, 1, 0, 3, 1024, 0, 1, 1, 1025, 0, 1, 1, 3072, 0, 1, epsg,
        ] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        let nodata_str = b"-9999\0";
        let nodata_off = buf.len() as u32;
        buf.extend_from_slice(nodata_str);
        if buf.len() % 2 == 1 {
            buf.push(0);
        }
        let data_off = buf.len() as u32;
        for &p in pixels {
            buf.extend_from_slice(&p.to_le_bytes());
        }
        let byte_count = (pixels.len() * 4) as u32;

        let entries: [(u16, u16, u32, u32); 14] = [
            (256, 4, 1, width as u32),
            (257, 4, 1, height as u32),
            (258, 3, 1, 32),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (273, 4, 1, data_off),
            (277, 3, 1, 1),
            (278, 4, 1, height as u32),
            (279, 4, 1, byte_count),
            (339, 3, 1, 3), // IEEE FP
            (33550, 12, 3, scale_off),
            (33922, 12, 6, tie_off),
            (34735, 3, 16, gk_off),
            (42113, 2, nodata_str.len() as u32, nodata_off),
        ];
        for (i, (tag, ty, cnt, val)) in entries.into_iter().enumerate() {
            let p = ifd_start + i * 12;
            buf[p..p + 2].copy_from_slice(&tag.to_le_bytes());
            buf[p + 2..p + 4].copy_from_slice(&ty.to_le_bytes());
            buf[p + 4..p + 8].copy_from_slice(&cnt.to_le_bytes());
            buf[p + 8..p + 12].copy_from_slice(&val.to_le_bytes());
        }
        fs::write(path, &buf).expect("write utm geotiff");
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
        assert!(resp.deformation_v_max > 25.0 && resp.deformation_v_max <= 40.0);

        let qgs = read_qgs(&resp.qgz_path);
        assert_xml_ok(&qgs);
        assert!(qgs.contains("<blendMode>6</blendMode>") && !qgs.contains('\\'));
        // P0-1: Coherence must be unchecked by default so Multiply composites onto MDOW immediately
        assert!(
            qgs.contains("id=\"insar_coherence\"") && qgs.contains("checked=\"Qt::Unchecked\"")
        );
        // P1-1: Relative paths flag, inline vector renderer-v2, and singlebandgray MDOW renderer
        assert!(qgs.contains("<Absolute type=\"bool\">false</Absolute>"));
        assert!(qgs.contains("type=\"vector\" geometry=\"Point\" wkbType=\"Point\""));
        assert!(qgs.contains("<renderer-v2 type=\"singleSymbol\">"));
        assert!(qgs.contains("type=\"singlebandgray\" gradient=\"BlackToWhite\""));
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
        assert!(qml.contains("<blendMode>6</blendMode>"));
        assert_eq!(qml.matches("<item alpha=\"255\"").count(), 257);
        let [zr, zg, zb] = insar_colormap::sample_rgb("roma", 0.5);
        let expected_zero =
            format!("value=\"0.000000\" label=\"0.0 mm/yr\" color=\"#{zr:02X}{zg:02X}{zb:02X}\"");
        assert!(qml.contains(&expected_zero));
        assert!(qml.contains(&format!(
            "classificationMin=\"{:.6}\"",
            -resp.deformation_v_max
        )));
        assert!(qml.contains(&format!(
            "classificationMax=\"{:.6}\"",
            resp.deformation_v_max
        )));
        let cqml = fs::read_to_string(pkg.join("layers/coherence.qml")).expect("cqml");
        assert_xml_ok(&cqml);
        assert_eq!(cqml.matches("<item alpha=\"255\"").count(), 256);
        assert_xml_ok(&fs::read_to_string(pkg.join("layers/mdow_hillshade.qml")).expect("mqml"));
        assert_xml_ok(&fs::read_to_string(pkg.join("layers/reference_point.qml")).expect("sqml"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn asymmetric_vik_r_qml_emits_257_stops_and_pins_zero_pivot() {
        let stretch = insar_colormap::ZeroAnchoredStretch::asymmetric(-120.0, 20.0);
        let qml = build_crameri_raster_qml("vik_r", stretch, "mm/yr", QGIS_BLEND_MODE_NORMAL);
        assert_xml_ok(&qml);
        assert_eq!(qml.matches("<item alpha=\"255\"").count(), 257);
        assert!(qml.contains("classificationMin=\"-120.000000\""));
        assert!(qml.contains("classificationMax=\"20.000000\""));
        let [zr, zg, zb] = insar_colormap::sample_rgb("vik_r", 0.5);
        assert!(qml.contains(&format!(
            "value=\"0.000000\" label=\"0.0 mm/yr\" color=\"#{zr:02X}{zg:02X}{zb:02X}\""
        )));
    }

    #[test]
    fn utm_geotiff_estimates_real_p98_emits_crs_extent_mapcanvas_and_rejects_corrupt_tiff() {
        let dir = tmp_dir("utm_p98");
        let (vel, coh, mdow) = (
            dir.join("utm_vel.tif"),
            dir.join("coh.tif"),
            dir.join("mdow.tif"),
        );
        // 16x16 UTM EPSG:32645 raster with values up to 85 mm/yr plus -9999 nodata sentinels
        let mut vdata = Vec::with_capacity(256);
        for i in 0..256 {
            if i % 17 == 0 {
                vdata.push(-9999.0_f32);
            } else {
                vdata.push(((i as f32 / 255.0) * 170.0) - 85.0);
            }
        }
        write_test_utm_float32_geotiff(
            &vel,
            16,
            16,
            &vdata,
            32645,
            500_000.0,
            3_500_000.0,
            30.0,
            30.0,
        );
        write_wgs84_float32_geotiff(&coh, 8, 8, &[0.75_f32; 64], 87.0, 31.6, 0.01, 0.01)
            .expect("coh");
        write_wgs84_u8_geotiff(&mdow, 8, 8, &[146_u8; 64], 87.0, 31.6, 0.01, 0.01).expect("mdow");

        let resp = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "tibet_utm".into(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            deformation_tif: vel.to_string_lossy().into_owned(),
            coherence_tif: Some(coh.to_string_lossy().into_owned()),
            mdow_hillshade_tif: Some(mdow.to_string_lossy().into_owned()),
            reference_lat_lon: Some([31.55, 87.04]),
            ..Default::default()
        })
        .expect("utm export");

        // P0-3: Robust bounds reflect ~85 mm/yr rounded to clean scientific tick (NOT hardcoded 20.0, and ignoring -9999 nodata!)
        assert!(
            resp.deformation_v_max > 75.0 && resp.deformation_v_max <= 100.5,
            "unexpected robust bound: {}",
            resp.deformation_v_max
        );

        let qgs = read_qgs(&resp.qgz_path);
        assert_xml_ok(&qgs);
        // P0-2: Real CRS & mapcanvas for UTM deformation + WGS84 for MDOW & reference point
        assert!(qgs.contains(
            "<projectCrs><spatialrefsys><authid>EPSG:32645</authid></spatialrefsys></projectCrs>"
        ));
        assert!(qgs.contains("<mapcanvas name=\"theMapCanvas\">"));
        assert!(qgs.contains("<units>meters</units>"));
        assert!(qgs.contains("<xmin>500000.000000</xmin>"));
        assert!(qgs.contains("<ymax>3500000.000000</ymax>"));
        assert!(qgs.contains("<authid>EPSG:4326</authid>"));

        // Corrupt non-TIFF must fail closed with QGIS_EXPORT_INVALID_TIFF
        let fake = dir.join("fake.tif");
        fs::write(&fake, b"not a geotiff at all").expect("fake");
        let err = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "bad_tif".into(),
            output_dir: dir.join("out2").to_string_lossy().into_owned(),
            deformation_tif: fake.to_string_lossy().into_owned(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err.code, "QGIS_EXPORT_INVALID_TIFF");

        // Sub-floor deformation_v_max must be rejected
        let vmax_err = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "bad_vmax".into(),
            output_dir: dir.join("out3").to_string_lossy().into_owned(),
            deformation_tif: vel.to_string_lossy().into_owned(),
            deformation_v_max: Some(1e-9),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(vmax_err.code, "QGIS_EXPORT_INVALID_VMAX");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_reference_point_geojson_and_accepts_valid_point() {
        let dir = tmp_dir("geojson");
        let vel = dir.join("v.tif");
        write_wgs84_float32_geotiff(&vel, 4, 4, &[5.0_f32; 16], 100.0, 31.0, 0.01, 0.01)
            .expect("v");

        let bad_gj = dir.join("bad.geojson");
        fs::write(&bad_gj, b"{not json").expect("bad");
        let err1 = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "bad_gj".into(),
            output_dir: dir.join("out1").to_string_lossy().into_owned(),
            deformation_tif: vel.to_string_lossy().into_owned(),
            reference_point_geojson: Some(bad_gj.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err1.code, "QGIS_EXPORT_INVALID_GEOJSON");

        let poly_gj = dir.join("poly.geojson");
        fs::write(
            &poly_gj,
            r#"{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}"#,
        )
        .expect("poly");
        let err2 = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "poly_gj".into(),
            output_dir: dir.join("out2").to_string_lossy().into_owned(),
            deformation_tif: vel.to_string_lossy().into_owned(),
            reference_point_geojson: Some(poly_gj.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(err2.code, "QGIS_EXPORT_INVALID_GEOJSON");

        let ok_gj = dir.join("ok.geojson");
        fs::write(&ok_gj, r#"{"type":"Point","coordinates":[100.02,30.98]}"#).expect("ok");
        assert!(export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "ok_gj".into(),
            output_dir: dir.join("out3").to_string_lossy().into_owned(),
            deformation_tif: vel.to_string_lossy().into_owned(),
            reference_point_geojson: Some(ok_gj.to_string_lossy().into_owned()),
            ..Default::default()
        })
        .is_ok());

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
    fn xml_escape_handles_special_chars_and_scrubs_illegal_control_chars() {
        assert_eq!(
            escape_xml("A & B <C> \"D\" 'E'\t\n\r\x00\x0B\x1F\x7F\u{FFFE}\u{FFFF}"),
            "A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos;&#x9;&#xA;&#xD;"
        );
    }

    #[test]
    fn normalizes_windows_verbatim_disk_inputs_and_rejects_unc_and_device_paths() {
        assert_eq!(
            normalize_qgis_input_path(
                "deformation_tif",
                r"\\?\C:\Users\demo\proj\los_displacement_wgs84.tif"
            )
            .expect("drive-letter verbatim prefix should normalize"),
            r"C:\Users\demo\proj\los_displacement_wgs84.tif"
        );
        assert_eq!(
            normalize_optional_qgis_input_path(
                "coherence_tif",
                Some(r"  \\?\D:\insar\coherence_wgs84.tif  ")
            )
            .expect("optional drive-letter verbatim prefix should normalize"),
            Some(r"D:\insar\coherence_wgs84.tif".to_owned())
        );

        let unc_err = normalize_qgis_input_path("deformation_tif", r"\\?\UNC\server\share\a.tif")
            .unwrap_err();
        assert_eq!(unc_err.code, "INSAR_L2_UNSAFE_PATH");

        let dev_err =
            normalize_qgis_input_path("mdow_hillshade_tif", r"\\.\PhysicalDrive0").unwrap_err();
        assert_eq!(dev_err.code, "INSAR_L2_UNSAFE_PATH");

        let dir = tmp_dir("win_unc");
        let export_err = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "win_unc".into(),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            deformation_tif: r"\\?\UNC\server\share\a.tif".into(),
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(export_err.code, "INSAR_L2_UNSAFE_PATH");
        let _ = fs::remove_dir_all(&dir);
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

    #[test]
    fn explicit_dual_bound_allows_all_negative_and_zero_upper_bound_and_returns_metadata() {
        let dir = tmp_dir("dual_bound");
        let def_tif = dir.join("vel.tif");
        let out_dir = dir.join("out");
        fs::create_dir_all(&out_dir).expect("mkdir");
        write_wgs84_float32_geotiff(&def_tif, 4, 4, &[-25.0_f32; 16], 100.0, 31.0, 0.01, 0.01)
            .expect("tif");

        for (slug, vmin, vmax) in [("all_neg", -80.0, -5.0), ("zero_top", -80.0, 0.0)] {
            let resp = export_insar_qgis_project_sync(&QgisExportRequest {
                project_slug: slug.into(),
                output_dir: out_dir.to_string_lossy().into_owned(),
                deformation_tif: def_tif.to_string_lossy().into_owned(),
                deformation_v_min: Some(vmin),
                deformation_v_max: Some(vmax),
                colormap_id: Some("rdbu_r".into()),
                ..Default::default()
            })
            .expect("all-negative / zero-upper-bound dual range must succeed");
            assert!((resp.deformation_v_min - vmin).abs() < 1e-9);
            assert!((resp.deformation_v_max - vmax).abs() < 1e-9);
            assert_eq!(resp.colormap_id, "vik_r");
        }

        // Degenerate / too-narrow span (< MIN_V_MAX = 1e-4) must fail closed
        for (vmin, vmax) in [(-5.0, -4.99999), (-5.0, -80.0)] {
            let err = export_insar_qgis_project_sync(&QgisExportRequest {
                project_slug: "narrow".into(),
                output_dir: out_dir.to_string_lossy().into_owned(),
                deformation_tif: def_tif.to_string_lossy().into_owned(),
                deformation_v_min: Some(vmin),
                deformation_v_max: Some(vmax),
                ..Default::default()
            });
            assert!(err.is_err(), "expected error for [{vmin}, {vmax}]");
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_insar_qgis_dinsar_with_wrapped_fringes_includes_romao_qml() {
        let dir = tmp_dir("dinsar_wrapped");
        let (los, coh, wrap) = (
            dir.join("los_displacement_mm.tif"),
            dir.join("coherence.tif"),
            dir.join("wrapped_phase_rad.tif"),
        );
        let los_data: Vec<f32> = (0..64).map(|i| (i as f32 - 32.0) * 12.5).collect();
        let wrap_data: Vec<f32> = (0..64)
            .map(|i| -std::f32::consts::PI + (i as f32 / 63.0) * 2.0 * std::f32::consts::PI)
            .collect();
        write_wgs84_float32_geotiff(&los, 8, 8, &los_data, 87.0, 29.0, 0.01, 0.01).expect("los");
        write_wgs84_float32_geotiff(&coh, 8, 8, &[0.82_f32; 64], 87.0, 29.0, 0.01, 0.01)
            .expect("coh");
        write_wgs84_float32_geotiff(&wrap, 8, 8, &wrap_data, 87.0, 29.0, 0.01, 0.01).expect("wrap");

        let resp = export_insar_qgis_project_sync(&QgisExportRequest {
            project_slug: "dingri_dinsar".into(),
            project_title: Some("Dingri Mw 7.1 D-InSAR".into()),
            output_dir: dir.join("out").to_string_lossy().into_owned(),
            deformation_tif: los.to_string_lossy().into_owned(),
            deformation_kind: Some("los_displacement_mm".into()),
            colormap_id: Some("vik".into()),
            coherence_tif: Some(coh.to_string_lossy().into_owned()),
            wrapped_phase_tif: Some(wrap.to_string_lossy().into_owned()),
            wrapped_phase_colormap_id: None, // defaults to cyclic Crameri romaO
            reference_lat_lon: Some([28.51, 87.62]),
            ..Default::default()
        })
        .expect("dinsar qgis export");

        assert!(resp
            .included_layers
            .contains(&"./layers/los_displacement_mm.tif".to_owned()));
        assert!(resp
            .included_layers
            .contains(&"./layers/coherence.tif".to_owned()));
        assert!(resp
            .included_layers
            .contains(&"./layers/wrapped_phase_rad.tif".to_owned()));

        let pkg = PathBuf::from(&resp.package_dir);
        assert!(pkg.join("layers/los_displacement_mm.tif").is_file());
        assert!(pkg.join("layers/los_displacement_mm.qml").is_file());
        assert!(pkg.join("layers/coherence.tif").is_file());
        assert!(pkg.join("layers/wrapped_phase_rad.tif").is_file());

        let wqml = fs::read_to_string(pkg.join("layers/wrapped_phase_rad.qml")).expect("wqml");
        assert_xml_ok(&wqml);
        assert!(wqml.contains("classificationMin=\"-3.141593\""));
        assert!(wqml.contains("classificationMax=\"3.141593\""));
        assert!(wqml.contains(" rad\""));
        assert_eq!(wqml.matches("<item alpha=\"255\"").count(), 256);
        let [r0, g0, b0] = insar_colormap::sample_rgb("romaO", 0.0);
        assert!(wqml.contains(&format!("color=\"#{r0:02X}{g0:02X}{b0:02X}\"")));

        let qgs = read_qgs(&resp.qgz_path);
        assert_xml_ok(&qgs);
        assert!(qgs.contains("id=\"insar_wrapped_phase\""));
        assert!(qgs.contains("./layers/wrapped_phase_rad.tif"));
        assert!(qgs.contains("id=\"insar_wrapped_phase\" name=\"Wrapped Fringes (-pi to +pi rad)\" source=\"./layers/wrapped_phase_rad.tif\" providerKey=\"gdal\" checked=\"Qt::Unchecked\""));

        let _ = fs::remove_dir_all(&dir);
    }
}
