//! Native offline NetCDF-4 / HDF5 2D georeferenced grid extractor for SWOT L2 HR
//! Raster (`SWOT_L2_HR_Raster_D` 100m / 250m `.nc`) and standard CF-1.7 NetCDF-4 files.
//!
//! Uses the workspace's statically linked `hdf5-metno` library so `.nc` rasters
//! can be inspected and rendered onto the Map Workbench layer stack offline
//! without requiring an external GDAL NetCDF plugin.

use std::path::Path;

use hdf5::{Attribute, Dataset, File, Group};
use ndarray::Array2;

const MAX_NETCDF4_GRID_CELLS_READ: usize = 64 * 1024 * 1024; // cap raw 2D variable read at 64M cells (~256 MB f32)

/// Preferred SWOT L2 HR Raster & hydrology 2D science variable names in priority order.
const PREFERRED_SCIENCE_VARS: &[&str] = &[
    "wse",
    "water_area",
    "water_frac",
    "sig0",
    "height",
    "elevation",
    "ssh",
];

const COORDINATE_OR_AUX_VARS: &[&str] = &[
    "longitude",
    "latitude",
    "lon",
    "lat",
    "x",
    "y",
    "crs",
    "spatial_ref",
    "utm_crs",
    "illumination_time",
    "illumination_time_tai",
    "cross_track",
];

#[derive(Clone, Debug)]
pub enum NetcdfCoordGrid {
    /// 2D per-cell WGS84 `(lon, lat)` arrays matching the sampled `(rows, cols)` shape.
    Geographic2D { lons: Vec<f64>, lats: Vec<f64> },
    /// 1D sampled coordinate axes (`xs` length `cols`, `ys` length `rows`), either
    /// directly in WGS84 degrees (`is_geographic == true`) or projected metres (`crs_wkt`).
    Axes1D {
        xs: Vec<f64>,
        ys: Vec<f64>,
        is_geographic: bool,
    },
}

#[derive(Clone, Debug)]
pub struct SwotNetcdfRasterSample {
    pub variable_name: String,
    pub units: Option<String>,
    pub full_width: usize,
    pub full_height: usize,
    pub sampled_width: usize,
    pub sampled_height: usize,
    pub crs_wkt: Option<String>,
    pub coords: NetcdfCoordGrid,
    /// Row-major `sampled_height * sampled_width` values (`f32::NAN` for `_FillValue` / masked pixels).
    pub values: Vec<f32>,
}

fn read_attr_f64(ds: &Dataset, name: &str) -> Option<f64> {
    let attr: Attribute = ds.attr(name).ok()?;
    if let Ok(v) = attr.read_scalar::<f64>() {
        return Some(v);
    }
    if let Ok(v) = attr.read_scalar::<f32>() {
        return Some(f64::from(v));
    }
    if let Ok(v) = attr.read_scalar::<i32>() {
        return Some(f64::from(v));
    }
    if let Ok(v) = attr.read_scalar::<i64>() {
        return Some(v as f64);
    }
    if let Ok(v) = attr.read_scalar::<i16>() {
        return Some(f64::from(v));
    }
    if let Ok(v) = attr.read_scalar::<u16>() {
        return Some(f64::from(v));
    }
    if let Ok(v) = attr.read_scalar::<u32>() {
        return Some(f64::from(v));
    }
    if let Ok(v) = attr.read_scalar::<u8>() {
        return Some(f64::from(v));
    }
    if let Ok(v) = attr.read_scalar::<i8>() {
        return Some(f64::from(v));
    }
    if let Ok(arr) = attr.read_1d::<f64>() {
        return arr.first().copied();
    }
    if let Ok(arr) = attr.read_1d::<f32>() {
        return arr.first().copied().map(f64::from);
    }
    if let Ok(arr) = attr.read_1d::<i32>() {
        return arr.first().copied().map(f64::from);
    }
    if let Ok(arr) = attr.read_1d::<i16>() {
        return arr.first().copied().map(f64::from);
    }
    if let Ok(arr) = attr.read_1d::<u16>() {
        return arr.first().copied().map(f64::from);
    }
    if let Ok(arr) = attr.read_1d::<u32>() {
        return arr.first().copied().map(f64::from);
    }
    if let Ok(arr) = attr.read_1d::<u8>() {
        return arr.first().copied().map(f64::from);
    }
    None
}

fn read_attr_string_from_attrs(attrs: Result<Attribute, hdf5::Error>) -> Option<String> {
    let attr = attrs.ok()?;
    if let Ok(s) = attr.read_scalar::<hdf5::types::VarLenUnicode>() {
        let trimmed = s.as_str().trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Ok(s) = attr.read_scalar::<hdf5::types::VarLenAscii>() {
        let trimmed = s.as_str().trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Ok(s) = attr.read_scalar::<hdf5::types::FixedAscii<1024>>() {
        let trimmed = s.as_str().trim_matches('\0').trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Ok(s) = attr.read_scalar::<hdf5::types::FixedUnicode<1024>>() {
        let trimmed = s.as_str().trim_matches('\0').trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Ok(bytes) = attr.read_raw::<u8>() {
        let text = String::from_utf8_lossy(&bytes)
            .trim_matches('\0')
            .trim()
            .to_owned();
        if !text.is_empty()
            && !text
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
        {
            return Some(text);
        }
    }
    None
}

fn read_dataset_2d_as_f64(ds: &Dataset) -> Result<Array2<f64>, String> {
    let shape = ds.shape();
    if shape.len() != 2 {
        return Err("dataset is not 2D".to_owned());
    }
    let cells = shape[0].saturating_mul(shape[1]);
    if cells == 0 || cells > MAX_NETCDF4_GRID_CELLS_READ {
        return Err(format!(
            "2D dataset cell count ({cells}) exceeds safety bound"
        ));
    }
    if let Ok(arr) = ds.read_2d::<f64>() {
        return Ok(arr);
    }
    if let Ok(arr) = ds.read_2d::<f32>() {
        return Ok(arr.mapv(f64::from));
    }
    if let Ok(arr) = ds.read_2d::<i32>() {
        return Ok(arr.mapv(f64::from));
    }
    if let Ok(arr) = ds.read_2d::<u32>() {
        return Ok(arr.mapv(f64::from));
    }
    if let Ok(arr) = ds.read_2d::<i16>() {
        return Ok(arr.mapv(f64::from));
    }
    if let Ok(arr) = ds.read_2d::<u16>() {
        return Ok(arr.mapv(f64::from));
    }
    if let Ok(arr) = ds.read_2d::<u8>() {
        return Ok(arr.mapv(f64::from));
    }
    if let Ok(arr) = ds.read_2d::<i8>() {
        return Ok(arr.mapv(f64::from));
    }
    Err("unsupported numeric dtype in NetCDF-4 2D dataset".to_owned())
}

fn read_dataset_1d_as_f64(ds: &Dataset) -> Result<Vec<f64>, String> {
    let shape = ds.shape();
    if shape.len() != 1 || shape[0] == 0 || shape[0] > 1_000_000 {
        return Err("dataset is not a bounded 1D axis".to_owned());
    }
    let scale = read_attr_f64(ds, "scale_factor").unwrap_or(1.0);
    let offset = read_attr_f64(ds, "add_offset").unwrap_or(0.0);
    let raw: Vec<f64> = if let Ok(a) = ds.read_1d::<f64>() {
        a.to_vec()
    } else if let Ok(a) = ds.read_1d::<f32>() {
        a.iter().map(|&v| f64::from(v)).collect()
    } else if let Ok(a) = ds.read_1d::<i32>() {
        a.iter().map(|&v| f64::from(v)).collect()
    } else if let Ok(a) = ds.read_1d::<i64>() {
        a.iter().map(|&v| v as f64).collect()
    } else {
        return Err("unsupported 1D axis dtype".to_owned());
    };
    Ok(raw.into_iter().map(|v| v * scale + offset).collect())
}

fn is_fill_or_invalid(
    raw: f64,
    fill_value: Option<f64>,
    missing_value: Option<f64>,
    valid_min: Option<f64>,
    valid_max: Option<f64>,
) -> bool {
    if !raw.is_finite() {
        return true;
    }
    let matches_sentinel = |s: f64| {
        if !s.is_finite() {
            return true;
        }
        let tol = (s.abs() * 1e-6).max(1e-9);
        (raw - s).abs() <= tol
    };
    if fill_value.is_some_and(matches_sentinel) || missing_value.is_some_and(matches_sentinel) {
        return true;
    }
    // SWOT NetCDF-4 float variables commonly use ~9.96921e36 or -999999999999 as default CF fill
    if raw.abs() >= 1.0e20 {
        return true;
    }
    if let Some(vmin) = valid_min {
        if vmin.is_finite() && raw < vmin - 1e-6 {
            return true;
        }
    }
    if let Some(vmax) = valid_max {
        if vmax.is_finite() && raw > vmax + 1e-6 {
            return true;
        }
    }
    false
}

fn normalize_swot_lon(lon: f64) -> Option<f64> {
    if !lon.is_finite() {
        return None;
    }
    if (-180.0..=180.0).contains(&lon) {
        Some(lon)
    } else if lon > 180.0 && lon <= 360.0 {
        Some(lon - 360.0)
    } else {
        None
    }
}

fn find_crs_wkt(group: &Group, file: &File) -> Option<String> {
    for var_name in ["crs", "spatial_ref", "utm_crs", " transverse_mercator"] {
        if let Ok(ds) = group.dataset(var_name.trim()) {
            for attr_name in ["crs_wkt", "spatial_ref", "wkt"] {
                if let Some(wkt) = read_attr_string_from_attrs(ds.attr(attr_name)) {
                    return Some(wkt);
                }
            }
        }
    }
    for attr_name in ["crs_wkt", "spatial_ref"] {
        if let Some(wkt) = read_attr_string_from_attrs(group.attr(attr_name)) {
            return Some(wkt);
        }
        if let Some(wkt) = read_attr_string_from_attrs(file.attr(attr_name)) {
            return Some(wkt);
        }
    }
    None
}

fn pick_science_dataset_in_group(group: &Group) -> Option<(String, Dataset)> {
    let member_names = group.member_names().ok()?;
    for &preferred in PREFERRED_SCIENCE_VARS {
        if let Some(found) = member_names
            .iter()
            .find(|m| m.eq_ignore_ascii_case(preferred))
        {
            if let Ok(ds) = group.dataset(found) {
                let shape = ds.shape();
                if shape.len() == 2 && shape[0] >= 2 && shape[1] >= 2 {
                    return Some((found.clone(), ds));
                }
            }
        }
    }
    for name in &member_names {
        let lower = name.to_ascii_lowercase();
        if COORDINATE_OR_AUX_VARS.contains(&lower.as_str())
            || lower.ends_with("_qual")
            || lower.ends_with("_Bitmask")
            || lower.contains("uncert")
        {
            continue;
        }
        if let Ok(ds) = group.dataset(name) {
            let shape = ds.shape();
            if shape.len() == 2 && shape[0] >= 2 && shape[1] >= 2 {
                return Some((name.clone(), ds));
            }
        }
    }
    None
}

/// Inspect and subsample a local NetCDF-4 / HDF5 raster file (such as
/// `SWOT_L2_HR_Raster_100m_*.nc` or `SWOT_L2_HR_Raster_250m_*.nc`) into a bounded
/// 2D sample grid (`<= max_dim x max_dim`) with CF-1.7 `_FillValue`/`scale_factor`/`add_offset`
/// applied and georeferencing coordinates extracted.
pub fn read_swot_netcdf4_raster_sample(
    path: &Path,
    max_dim: usize,
) -> Result<SwotNetcdfRasterSample, String> {
    let max_dim = max_dim.clamp(32, 1024);
    // Fail closed: never hand an external NetCDF-4 / HDF5 file to the HDF5 C
    // library while dynamic plugin (filter/VOL/VFD) loading is still enabled.
    if !crate::hdf5_plugin_loading_disabled() {
        return Err(
            "HDF5 动态插件隔离未启用，拒绝打开外部 NetCDF-4/HDF5 文件（fail-closed）".to_owned(),
        );
    }
    if !matches!(
        crate::probe_existing_path(path),
        Ok(crate::StructuralIntegrity::Intact)
    ) {
        return Err("NetCDF-4 / HDF5 文件头或超级块校验未通过（文件截断或损坏）".to_owned());
    }
    // `crate::hdf5_file::open` applies the Windows extended-length (`\\?\`)
    // path prefix and the descriptor-path driver, which a bare
    // `hdf5::File::open` does not.
    let file =
        crate::hdf5_file::open(path).map_err(|e| format!("无法作为 NetCDF-4/HDF5 打开 ({e})"))?;

    let mut chosen_group: Option<Group> = None;
    let mut chosen_var: Option<(String, Dataset)> = None;
    if let Ok(root_group) = file.as_group() {
        if let Some(hit) = pick_science_dataset_in_group(&root_group) {
            chosen_group = Some(root_group);
            chosen_var = Some(hit);
        } else if let Ok(names) = root_group.member_names() {
            for sub in names {
                if let Ok(sub_grp) = root_group.group(&sub) {
                    if let Some(hit) = pick_science_dataset_in_group(&sub_grp) {
                        chosen_group = Some(sub_grp);
                        chosen_var = Some(hit);
                        break;
                    }
                }
            }
        }
    }

    let (group, (variable_name, ds)) = match (chosen_group, chosen_var) {
        (Some(g), Some(v)) => (g, v),
        _ => {
            return Err(
                "NetCDF-4 中未找到可渲染的二维科学栅格变量（如 wse / water_area / water_frac）"
                    .to_owned(),
            )
        }
    };

    let shape = ds.shape();
    let full_height = shape[0];
    let full_width = shape[1];
    let fill_value = read_attr_f64(&ds, "_FillValue");
    let missing_value = read_attr_f64(&ds, "missing_value");
    let valid_min = read_attr_f64(&ds, "valid_min");
    let valid_max = read_attr_f64(&ds, "valid_max");
    let scale = read_attr_f64(&ds, "scale_factor").unwrap_or(1.0);
    let offset = read_attr_f64(&ds, "add_offset").unwrap_or(0.0);
    let units = read_attr_string_from_attrs(ds.attr("units"));
    let crs_wkt = find_crs_wkt(&group, &file);

    let raw_2d = read_dataset_2d_as_f64(&ds)?;
    let step_y = (full_height / max_dim).max(1);
    let step_x = (full_width / max_dim).max(1);
    let row_indices: Vec<usize> = (0..full_height).step_by(step_y).collect();
    let col_indices: Vec<usize> = (0..full_width).step_by(step_x).collect();
    let sampled_height = row_indices.len();
    let sampled_width = col_indices.len();

    let mut values = Vec::with_capacity(sampled_height * sampled_width);
    for &r in &row_indices {
        for &c in &col_indices {
            let raw = raw_2d[[r, c]];
            if is_fill_or_invalid(raw, fill_value, missing_value, valid_min, valid_max) {
                values.push(f32::NAN);
            } else {
                let phys = raw * scale + offset;
                values.push(if phys.is_finite() {
                    phys as f32
                } else {
                    f32::NAN
                });
            }
        }
    }

    // Georeferencing extraction:
    // 1. Try 2D longitude + latitude (canonical SWOT_L2_HR_Raster_D layout)
    let lon_ds_opt = group
        .dataset("longitude")
        .or_else(|_| group.dataset("lon"))
        .ok();
    let lat_ds_opt = group
        .dataset("latitude")
        .or_else(|_| group.dataset("lat"))
        .ok();

    if let (Some(lon_ds), Some(lat_ds)) = (&lon_ds_opt, &lat_ds_opt) {
        if lon_ds.shape() == shape && lat_ds.shape() == shape {
            let lon_fill = read_attr_f64(lon_ds, "_FillValue");
            let lon_scale = read_attr_f64(lon_ds, "scale_factor").unwrap_or(1.0);
            let lon_offset = read_attr_f64(lon_ds, "add_offset").unwrap_or(0.0);
            let lat_fill = read_attr_f64(lat_ds, "_FillValue");
            let lat_scale = read_attr_f64(lat_ds, "scale_factor").unwrap_or(1.0);
            let lat_offset = read_attr_f64(lat_ds, "add_offset").unwrap_or(0.0);
            let lon_2d = read_dataset_2d_as_f64(lon_ds)?;
            let lat_2d = read_dataset_2d_as_f64(lat_ds)?;

            let mut lons = Vec::with_capacity(sampled_height * sampled_width);
            let mut lats = Vec::with_capacity(sampled_height * sampled_width);
            for &r in &row_indices {
                for &c in &col_indices {
                    let raw_lon = lon_2d[[r, c]];
                    let raw_lat = lat_2d[[r, c]];
                    let lon = if is_fill_or_invalid(raw_lon, lon_fill, None, None, None) {
                        f64::NAN
                    } else {
                        normalize_swot_lon(raw_lon * lon_scale + lon_offset).unwrap_or(f64::NAN)
                    };
                    let lat = if is_fill_or_invalid(raw_lat, lat_fill, None, None, None) {
                        f64::NAN
                    } else {
                        let v = raw_lat * lat_scale + lat_offset;
                        if (-90.0..=90.0).contains(&v) {
                            v
                        } else {
                            f64::NAN
                        }
                    };
                    lons.push(lon);
                    lats.push(lat);
                }
            }
            return Ok(SwotNetcdfRasterSample {
                variable_name,
                units,
                full_width,
                full_height,
                sampled_width,
                sampled_height,
                crs_wkt: Some(crs_wkt.unwrap_or_else(|| "EPSG:4326".to_owned())),
                coords: NetcdfCoordGrid::Geographic2D { lons, lats },
                values,
            });
        }
        if lon_ds.shape().len() == 1
            && lat_ds.shape().len() == 1
            && lon_ds.shape()[0] == full_width
            && lat_ds.shape()[0] == full_height
        {
            let full_lons = read_dataset_1d_as_f64(lon_ds)?;
            let full_lats = read_dataset_1d_as_f64(lat_ds)?;
            let xs: Vec<f64> = col_indices
                .iter()
                .map(|&c| normalize_swot_lon(full_lons[c]).unwrap_or(f64::NAN))
                .collect();
            let ys: Vec<f64> = row_indices.iter().map(|&r| full_lats[r]).collect();
            return Ok(SwotNetcdfRasterSample {
                variable_name,
                units,
                full_width,
                full_height,
                sampled_width,
                sampled_height,
                crs_wkt: Some(crs_wkt.unwrap_or_else(|| "EPSG:4326".to_owned())),
                coords: NetcdfCoordGrid::Axes1D {
                    xs,
                    ys,
                    is_geographic: true,
                },
                values,
            });
        }
    }

    // 2. Try 1D projected / geographic x & y axes
    if let (Ok(x_ds), Ok(y_ds)) = (group.dataset("x"), group.dataset("y")) {
        if x_ds.shape().len() == 1
            && y_ds.shape().len() == 1
            && x_ds.shape()[0] == full_width
            && y_ds.shape()[0] == full_height
        {
            let full_xs = read_dataset_1d_as_f64(&x_ds)?;
            let full_ys = read_dataset_1d_as_f64(&y_ds)?;
            let xs: Vec<f64> = col_indices.iter().map(|&c| full_xs[c]).collect();
            let ys: Vec<f64> = row_indices.iter().map(|&r| full_ys[r]).collect();
            let is_geographic = xs.iter().all(|x| (-180.0..=360.0).contains(x))
                && ys.iter().all(|y| (-90.0..=90.0).contains(y))
                && crs_wkt.as_deref().is_none_or(|w| {
                    let lc = w.to_ascii_lowercase();
                    !lc.starts_with("projcs") && !lc.starts_with("projcrs")
                });
            let xs_norm = if is_geographic {
                xs.into_iter()
                    .map(|x| normalize_swot_lon(x).unwrap_or(f64::NAN))
                    .collect()
            } else {
                xs
            };
            return Ok(SwotNetcdfRasterSample {
                variable_name,
                units,
                full_width,
                full_height,
                sampled_width,
                sampled_height,
                crs_wkt,
                coords: NetcdfCoordGrid::Axes1D {
                    xs: xs_norm,
                    ys,
                    is_geographic,
                },
                values,
            });
        }
    }

    Err("NetCDF-4 缺少可识别的地理坐标数组（longitude/latitude 或 x/y + crs）".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndarray::Array2;

    fn lock() -> crate::hdf5_plugin_isolation::Hdf5TestLockGuard {
        crate::hdf5_plugin_isolation::HDF5_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fixture_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "eostage-swot-nc-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    /// A minimal SWOT `SWOT_L2_HR_Raster_D`-shaped NetCDF-4 file: a 2D `wse`
    /// science variable plus 2D WGS84 `longitude` / `latitude` grids.
    fn write_swot_raster_fixture(path: &Path) {
        let file = hdf5::File::create(crate::long_path::native_path(path)).expect("create hdf5");
        let rows = 4_usize;
        let cols = 4_usize;
        let mut wse = Array2::<f32>::from_elem((rows, cols), 0.0);
        let mut lon = Array2::<f64>::from_elem((rows, cols), 0.0);
        let mut lat = Array2::<f64>::from_elem((rows, cols), 0.0);
        for r in 0..rows {
            for c in 0..cols {
                wse[[r, c]] = (r * cols + c) as f32 + 1.0;
                // Exercise longitude normalization: 180.0..360.0 wraps to -180..0.
                lon[[r, c]] = 181.0 + (c as f64) * 0.01;
                lat[[r, c]] = 29.0 + (r as f64) * 0.01;
            }
        }
        let wse_ds = file
            .new_dataset::<f32>()
            .shape([rows, cols])
            .create("wse")
            .expect("wse dataset");
        wse_ds.write(&wse).expect("write wse");
        let lon_ds = file
            .new_dataset::<f64>()
            .shape([rows, cols])
            .create("longitude")
            .expect("longitude dataset");
        lon_ds.write(&lon).expect("write longitude");
        let lat_ds = file
            .new_dataset::<f64>()
            .shape([rows, cols])
            .create("latitude")
            .expect("latitude dataset");
        lat_ds.write(&lat).expect("write latitude");
    }

    #[test]
    fn swot_raster_sample_reads_hdf5_grid_and_normalizes_longitudes() {
        let _guard = lock();
        crate::hdf5_plugin_isolation::establish_hdf5_process_isolation()
            .expect("establish isolation");
        let dir = fixture_dir("ok");
        let path = dir.join("SWOT_L2_HR_Raster_100m_fixture.nc");
        write_swot_raster_fixture(&path);

        let sample = read_swot_netcdf4_raster_sample(&path, 32).expect("sample");
        assert_eq!(sample.variable_name, "wse");
        assert_eq!((sample.full_width, sample.full_height), (4, 4));
        assert_eq!((sample.sampled_width, sample.sampled_height), (4, 4));
        assert_eq!(sample.values.len(), 16);
        assert!((sample.values[0] - 1.0).abs() < 1e-6);
        assert!((sample.values[15] - 16.0).abs() < 1e-6);
        match &sample.coords {
            NetcdfCoordGrid::Geographic2D { lons, lats } => {
                assert_eq!(lons.len(), 16);
                assert_eq!(lats.len(), 16);
                // 181.x wraps to -178.x rather than being rejected as out of range.
                assert!((lons[0] - (-179.0)).abs() < 1e-9, "lons[0]={}", lons[0]);
                assert!((lats[0] - 29.0).abs() < 1e-9, "lats[0]={}", lats[0]);
            }
            other => panic!("expected geographic 2D coordinates, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swot_raster_sample_fails_closed_when_hdf5_plugin_isolation_is_not_enabled() {
        let _guard = lock();
        crate::hdf5_plugin_isolation::establish_hdf5_process_isolation()
            .expect("establish isolation");
        let dir = fixture_dir("isolated");
        let path = dir.join("fixture.nc");
        write_swot_raster_fixture(&path);

        crate::hdf5_plugin_isolation::crt_env::remove("HDF5_PLUGIN_PRELOAD");
        crate::hdf5_plugin_isolation::reenable_hdf5_plugin_loading_for_test();
        if crate::hdf5_plugin_loading_disabled() {
            // Another test in this process already opened the HDF5 library with
            // isolation in place; the live mask cannot be re-enabled here.
            crate::hdf5_plugin_isolation::establish_hdf5_process_isolation()
                .expect("restore isolation");
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let error = read_swot_netcdf4_raster_sample(&path, 32)
            .expect_err("plugin isolation must be checked before opening the file");
        assert!(
            error.contains("HDF5 动态插件隔离未启用"),
            "unexpected error: {error}"
        );

        crate::hdf5_plugin_isolation::establish_hdf5_process_isolation()
            .expect("restore isolation");
        assert!(read_swot_netcdf4_raster_sample(&path, 32).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
