use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use crate::error::BurstL2Error;

/// Exact Ground Control Point mapping a radar-grid `(pixel, line)` coordinate to WGS84 `(lon, lat, height_m)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoGcp {
    pub pixel: f64,
    pub line: f64,
    pub lon_deg: f64,
    pub lat_deg: f64,
    pub height_m: f64,
}

/// Classic GeoTIFF Float32 single-band writer for un-geocoded radar-grid products.
///
/// When `gcps` is `Some(points)` with non-empty GCPs, emits exact multi-point
/// `ModelTiepointTag` (33922) + WGS84 `GeoKeyDirectoryTag` (34735) + `GeoAsciiParamsTag` (34737)
/// with NO north-up axis-aligned `ModelPixelScaleTag` (avoiding Ascending/Descending flip).
/// When `gcps` is `None` or empty, writes a pure radar-grid Float32 TIFF with `GDAL_NODATA=NaN`.
pub fn write_float32_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[f32],
    gcps: Option<&[GeoGcp]>,
) -> Result<(), BurstL2Error> {
    if width == 0 || height == 0 {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF dimensions must be non-zero".to_string(),
        ));
    }
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel count".to_string()))?;
    if data.len() != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "pixel buffer length {} does not match {width}x{height}",
            data.len()
        )));
    }

    let width_u32 = u32::try_from(width)
        .map_err(|_| BurstL2Error::TiffEncode("width exceeds u32".to_string()))?;
    let height_u32 = u32::try_from(height)
        .map_err(|_| BurstL2Error::TiffEncode("height exceeds u32".to_string()))?;
    let rows_per_strip = 16usize.min(height);
    let strip_count = height.div_ceil(rows_per_strip);
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF row bytes".to_string()))?;
    let total_pixel_bytes = height
        .checked_mul(bytes_per_row)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel bytes".to_string()))?;

    let nodata_ascii = b"NaN\0";
    let geo_ascii = b"WGS 84|\0";
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, // header: version 1.1.0, 4 keys
        1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic
        1025, 0, 1, 1, // GTRasterTypeGeoKey = PixelIsArea
        2048, 0, 1, 4326, // GeographicTypeGeoKey = WGS 84
        2049, 34737, 7, 0, // GeogCitationGeoKey -> "WGS 84|"
    ];

    let active_gcps = gcps.filter(|pts| !pts.is_empty());
    let has_geo = active_gcps.is_some();
    // 10 base tags + GDAL_NODATA (42113) = 11; with GCPs add 33922, 34735, 34737 = 14.
    let num_entries: u16 = if has_geo { 14 } else { 11 };

    let ifd_offset: u64 = 8;
    let ifd_size: u64 = 2 + (num_entries as u64) * 12 + 4;
    let mut cursor = ifd_offset + ifd_size;

    let strip_offsets_pos = cursor;
    let strip_offsets_inline = strip_count == 1;
    if !strip_offsets_inline {
        cursor += (strip_count as u64) * 4;
    }

    let strip_counts_pos = cursor;
    let strip_counts_inline = strip_count == 1;
    if !strip_counts_inline {
        cursor += (strip_count as u64) * 4;
    }

    let tiepoint_pos = cursor;
    let mut geokeys_pos = cursor;
    let mut geo_ascii_pos = cursor;
    if let Some(pts) = active_gcps {
        cursor += (pts.len() as u64) * 6 * 8;
        geokeys_pos = cursor;
        cursor += (geo_keys.len() as u64) * 2;
        geo_ascii_pos = cursor;
        cursor += geo_ascii.len() as u64;
    }

    // Align pixel payload to 4-byte boundary.
    let pad = (4 - (cursor % 4)) % 4;
    cursor += pad;
    let pixel_data_start = cursor;

    let total_file_bytes = pixel_data_start
        .checked_add(total_pixel_bytes as u64)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF file bytes".to_string()))?;
    if total_file_bytes > u32::MAX as u64 {
        return Err(BurstL2Error::TiffEncode(
            "Float32 Classic GeoTIFF exceeds 4 GiB limit".to_string(),
        ));
    }

    let mut strip_offsets = Vec::with_capacity(strip_count);
    let mut strip_counts = Vec::with_capacity(strip_count);
    let mut cur_off = pixel_data_start;
    for s in 0..strip_count {
        let r0 = s * rows_per_strip;
        let h = rows_per_strip.min(height - r0);
        let bc = (h * bytes_per_row) as u32;
        strip_offsets.push(cur_off as u32);
        strip_counts.push(bc);
        cur_off += bc as u64;
    }

    let file = File::create(path)
        .map_err(|e| BurstL2Error::io(format!("create GeoTIFF '{}'", path.display()), e))?;
    let mut w = BufWriter::new(file);

    w.write_all(b"II")
        .map_err(|e| BurstL2Error::io("write TIFF magic", e))?;
    w.write_all(&42u16.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write TIFF version", e))?;
    w.write_all(&(ifd_offset as u32).to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD offset", e))?;
    w.write_all(&num_entries.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD count", e))?;

    let write_entry = |w: &mut BufWriter<File>,
                       tag: u16,
                       field_type: u16,
                       count: u32,
                       val_bytes: [u8; 4]|
     -> Result<(), BurstL2Error> {
        w.write_all(&tag.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD tag", e))?;
        w.write_all(&field_type.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD type", e))?;
        w.write_all(&count.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD count", e))?;
        w.write_all(&val_bytes)
            .map_err(|e| BurstL2Error::io("write IFD value", e))?;
        Ok(())
    };

    // Entries strictly sorted by ascending tag ID.
    write_entry(&mut w, 256, 4, 1, width_u32.to_le_bytes())?;
    write_entry(&mut w, 257, 4, 1, height_u32.to_le_bytes())?;
    write_entry(&mut w, 258, 3, 1, [32, 0, 0, 0])?;
    write_entry(&mut w, 259, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 262, 3, 1, [1, 0, 0, 0])?;
    if strip_offsets_inline {
        write_entry(&mut w, 273, 4, 1, strip_offsets[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            273,
            4,
            strip_count as u32,
            (strip_offsets_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 277, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 278, 4, 1, (rows_per_strip as u32).to_le_bytes())?;
    if strip_counts_inline {
        write_entry(&mut w, 279, 4, 1, strip_counts[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            279,
            4,
            strip_count as u32,
            (strip_counts_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 339, 3, 1, [3, 0, 0, 0])?; // SampleFormat = IEEEFP

    if let Some(pts) = active_gcps {
        let tie_count = u32::try_from(pts.len() * 6)
            .map_err(|_| BurstL2Error::ArithmeticOverflow("GCP tiepoint count".to_string()))?;
        write_entry(
            &mut w,
            33_922,
            12,
            tie_count,
            (tiepoint_pos as u32).to_le_bytes(),
        )?;
        write_entry(
            &mut w,
            34_735,
            3,
            geo_keys.len() as u32,
            (geokeys_pos as u32).to_le_bytes(),
        )?;
        write_entry(
            &mut w,
            34_737,
            2,
            geo_ascii.len() as u32,
            (geo_ascii_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 42_113, 2, nodata_ascii.len() as u32, *nodata_ascii)?;
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write next IFD offset", e))?;

    if !strip_offsets_inline {
        for off in &strip_offsets {
            w.write_all(&off.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip offset", e))?;
        }
    }
    if !strip_counts_inline {
        for bc in &strip_counts {
            w.write_all(&bc.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip byte count", e))?;
        }
    }

    if let Some(pts) = active_gcps {
        for gcp in pts {
            for v in [
                gcp.pixel,
                gcp.line,
                0.0,
                gcp.lon_deg,
                gcp.lat_deg,
                gcp.height_m,
            ] {
                w.write_all(&v.to_le_bytes())
                    .map_err(|e| BurstL2Error::io("write GCP tiepoint", e))?;
            }
        }
        for k in &geo_keys {
            w.write_all(&k.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write geo key", e))?;
        }
        w.write_all(geo_ascii)
            .map_err(|e| BurstL2Error::io("write geo ascii", e))?;
    }

    for _ in 0..pad {
        w.write_all(&[0u8])
            .map_err(|e| BurstL2Error::io("write padding", e))?;
    }

    let mut row_bytes = Vec::with_capacity(bytes_per_row);
    for row in data.chunks_exact(width) {
        row_bytes.clear();
        for &val in row {
            row_bytes.extend_from_slice(&val.to_le_bytes());
        }
        w.write_all(&row_bytes)
            .map_err(|e| BurstL2Error::io("write pixel row", e))?;
    }
    w.flush()
        .map_err(|e| BurstL2Error::io("flush GeoTIFF", e))?;
    w.get_ref()
        .sync_all()
        .map_err(|e| BurstL2Error::io("sync GeoTIFF", e))?;
    Ok(())
}

/// Classic North-up EPSG:4326 WGS84 Float32 GeoTIFF writer (`PixelIsArea`).
///
/// Emits tags strictly sorted by ascending ID including:
/// - `33550` (`ModelPixelScaleTag`): `[pixel_scale_x_deg, pixel_scale_y_deg, 0.0]`
/// - `33922` (`ModelTiepointTag`): `[0.0, 0.0, 0.0, west_deg, north_deg, 0.0]`
/// - `34735` (`GeoKeyDirectoryTag`): `GTModelType=2`, `GTRasterType=1`, `GeographicType=4326`
/// - `34737` (`GeoAsciiParamsTag`): `"WGS 84|\0"`
/// - `42113` (`GDAL_NODATA`): `"NaN\0"`
#[allow(clippy::too_many_arguments)]
pub fn write_wgs84_float32_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[f32],
    west_deg: f64,
    north_deg: f64,
    pixel_scale_x_deg: f64,
    pixel_scale_y_deg: f64,
) -> Result<(), BurstL2Error> {
    if width == 0 || height == 0 {
        return Err(BurstL2Error::TiffEncode(
            "WGS84 GeoTIFF dimensions must be non-zero".to_string(),
        ));
    }
    if !west_deg.is_finite()
        || !north_deg.is_finite()
        || !pixel_scale_x_deg.is_finite()
        || !pixel_scale_y_deg.is_finite()
        || pixel_scale_x_deg <= 0.0
        || pixel_scale_y_deg <= 0.0
    {
        return Err(BurstL2Error::TiffEncode(
            "WGS84 GeoTIFF origin and pixel scales must be finite and positive".to_string(),
        ));
    }
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("WGS84 GeoTIFF pixel count".to_string()))?;
    if data.len() != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "pixel buffer length {} does not match {width}x{height}",
            data.len()
        )));
    }

    let width_u32 = u32::try_from(width)
        .map_err(|_| BurstL2Error::TiffEncode("width exceeds u32".to_string()))?;
    let height_u32 = u32::try_from(height)
        .map_err(|_| BurstL2Error::TiffEncode("height exceeds u32".to_string()))?;
    let rows_per_strip = 16usize.min(height);
    let strip_count = height.div_ceil(rows_per_strip);
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("WGS84 GeoTIFF row bytes".to_string()))?;
    let total_pixel_bytes = height
        .checked_mul(bytes_per_row)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("WGS84 GeoTIFF pixel bytes".to_string()))?;

    let nodata_ascii = b"NaN\0";
    let geo_ascii = b"WGS 84|\0";
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, // version 1.1.0, 4 keys
        1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic
        1025, 0, 1, 1, // GTRasterTypeGeoKey = PixelIsArea
        2048, 0, 1, 4326, // GeographicTypeGeoKey = WGS 84
        2049, 34737, 7, 0, // GeogCitationGeoKey -> "WGS 84|"
    ];

    // 10 base + 33550 + 33922 + 34735 + 34737 + 42113 = 15 entries.
    let num_entries: u16 = 15;
    let ifd_offset: u64 = 8;
    let ifd_size: u64 = 2 + (num_entries as u64) * 12 + 4;
    let mut cursor = ifd_offset + ifd_size;

    let strip_offsets_pos = cursor;
    let strip_offsets_inline = strip_count == 1;
    if !strip_offsets_inline {
        cursor += (strip_count as u64) * 4;
    }

    let strip_counts_pos = cursor;
    let strip_counts_inline = strip_count == 1;
    if !strip_counts_inline {
        cursor += (strip_count as u64) * 4;
    }

    let pixel_scale_pos = cursor;
    cursor += 3 * 8;
    let tiepoint_pos = cursor;
    cursor += 6 * 8;
    let geokeys_pos = cursor;
    cursor += (geo_keys.len() as u64) * 2;
    let geo_ascii_pos = cursor;
    cursor += geo_ascii.len() as u64;

    let pad = (4 - (cursor % 4)) % 4;
    cursor += pad;
    let pixel_data_start = cursor;

    let total_file_bytes = pixel_data_start
        .checked_add(total_pixel_bytes as u64)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("WGS84 GeoTIFF file bytes".to_string()))?;
    if total_file_bytes > u32::MAX as u64 {
        return Err(BurstL2Error::TiffEncode(
            "WGS84 Classic GeoTIFF exceeds 4 GiB limit".to_string(),
        ));
    }

    let mut strip_offsets = Vec::with_capacity(strip_count);
    let mut strip_counts = Vec::with_capacity(strip_count);
    let mut cur_off = pixel_data_start;
    for s in 0..strip_count {
        let r0 = s * rows_per_strip;
        let h = rows_per_strip.min(height - r0);
        let bc = (h * bytes_per_row) as u32;
        strip_offsets.push(cur_off as u32);
        strip_counts.push(bc);
        cur_off += bc as u64;
    }

    let file = File::create(path)
        .map_err(|e| BurstL2Error::io(format!("create WGS84 GeoTIFF '{}'", path.display()), e))?;
    let mut w = BufWriter::new(file);

    w.write_all(b"II")
        .map_err(|e| BurstL2Error::io("write TIFF magic", e))?;
    w.write_all(&42u16.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write TIFF version", e))?;
    w.write_all(&(ifd_offset as u32).to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD offset", e))?;
    w.write_all(&num_entries.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD count", e))?;

    let write_entry = |w: &mut BufWriter<File>,
                       tag: u16,
                       field_type: u16,
                       count: u32,
                       val_bytes: [u8; 4]|
     -> Result<(), BurstL2Error> {
        w.write_all(&tag.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD tag", e))?;
        w.write_all(&field_type.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD type", e))?;
        w.write_all(&count.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD count", e))?;
        w.write_all(&val_bytes)
            .map_err(|e| BurstL2Error::io("write IFD value", e))?;
        Ok(())
    };

    // Strict ascending tag ID order (15 entries).
    write_entry(&mut w, 256, 4, 1, width_u32.to_le_bytes())?;
    write_entry(&mut w, 257, 4, 1, height_u32.to_le_bytes())?;
    write_entry(&mut w, 258, 3, 1, [32, 0, 0, 0])?;
    write_entry(&mut w, 259, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 262, 3, 1, [1, 0, 0, 0])?;
    if strip_offsets_inline {
        write_entry(&mut w, 273, 4, 1, strip_offsets[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            273,
            4,
            strip_count as u32,
            (strip_offsets_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 277, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 278, 4, 1, (rows_per_strip as u32).to_le_bytes())?;
    if strip_counts_inline {
        write_entry(&mut w, 279, 4, 1, strip_counts[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            279,
            4,
            strip_count as u32,
            (strip_counts_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 339, 3, 1, [3, 0, 0, 0])?; // SampleFormat = IEEEFP
    write_entry(
        &mut w,
        33_550,
        12,
        3,
        (pixel_scale_pos as u32).to_le_bytes(),
    )?;
    write_entry(&mut w, 33_922, 12, 6, (tiepoint_pos as u32).to_le_bytes())?;
    write_entry(
        &mut w,
        34_735,
        3,
        geo_keys.len() as u32,
        (geokeys_pos as u32).to_le_bytes(),
    )?;
    write_entry(
        &mut w,
        34_737,
        2,
        geo_ascii.len() as u32,
        (geo_ascii_pos as u32).to_le_bytes(),
    )?;
    write_entry(&mut w, 42_113, 2, nodata_ascii.len() as u32, *nodata_ascii)?;
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write next IFD offset", e))?;

    if !strip_offsets_inline {
        for off in &strip_offsets {
            w.write_all(&off.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip offset", e))?;
        }
    }
    if !strip_counts_inline {
        for bc in &strip_counts {
            w.write_all(&bc.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip byte count", e))?;
        }
    }

    for v in [pixel_scale_x_deg, pixel_scale_y_deg, 0.0] {
        w.write_all(&v.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write pixel scale", e))?;
    }
    for v in [0.0, 0.0, 0.0, west_deg, north_deg, 0.0] {
        w.write_all(&v.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write model tiepoint", e))?;
    }
    for k in &geo_keys {
        w.write_all(&k.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write geo key", e))?;
    }
    w.write_all(geo_ascii)
        .map_err(|e| BurstL2Error::io("write geo ascii", e))?;
    for _ in 0..pad {
        w.write_all(&[0u8])
            .map_err(|e| BurstL2Error::io("write padding", e))?;
    }

    let mut row_bytes = Vec::with_capacity(bytes_per_row);
    for row in data.chunks_exact(width) {
        row_bytes.clear();
        for &val in row {
            row_bytes.extend_from_slice(&val.to_le_bytes());
        }
        w.write_all(&row_bytes)
            .map_err(|e| BurstL2Error::io("write pixel row", e))?;
    }
    w.flush()
        .map_err(|e| BurstL2Error::io("flush WGS84 GeoTIFF", e))?;
    w.get_ref()
        .sync_all()
        .map_err(|e| BurstL2Error::io("sync WGS84 GeoTIFF", e))?;
    Ok(())
}

/// Classic North-up EPSG:4326 UInt8 GeoTIFF writer (`PixelIsArea`, `GDAL_NODATA=0`).
///
/// Used for MintPy-compatible `*_conncomp_clip.tif` connected-component masks where
/// `0` denotes invalid/masked pixels, `1` denotes the primary component, and `2..=255`
/// denote secondary components.
#[allow(clippy::too_many_arguments)]
pub fn write_wgs84_u8_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[u8],
    west_deg: f64,
    north_deg: f64,
    pixel_scale_x_deg: f64,
    pixel_scale_y_deg: f64,
) -> Result<(), BurstL2Error> {
    if width == 0 || height == 0 {
        return Err(BurstL2Error::TiffEncode(
            "WGS84 UInt8 GeoTIFF dimensions must be non-zero".to_string(),
        ));
    }
    if !west_deg.is_finite()
        || !north_deg.is_finite()
        || !pixel_scale_x_deg.is_finite()
        || !pixel_scale_y_deg.is_finite()
        || pixel_scale_x_deg <= 0.0
        || pixel_scale_y_deg <= 0.0
    {
        return Err(BurstL2Error::TiffEncode(
            "WGS84 UInt8 GeoTIFF origin and pixel scales must be finite and positive".to_string(),
        ));
    }
    let expected = width.checked_mul(height).ok_or_else(|| {
        BurstL2Error::ArithmeticOverflow("WGS84 UInt8 GeoTIFF pixel count".to_string())
    })?;
    if data.len() != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "u8 pixel buffer length {} does not match {width}x{height}",
            data.len()
        )));
    }

    let width_u32 = u32::try_from(width)
        .map_err(|_| BurstL2Error::TiffEncode("width exceeds u32".to_string()))?;
    let height_u32 = u32::try_from(height)
        .map_err(|_| BurstL2Error::TiffEncode("height exceeds u32".to_string()))?;
    let rows_per_strip = 16usize.min(height);
    let strip_count = height.div_ceil(rows_per_strip);
    let bytes_per_row = width;
    let total_pixel_bytes = expected;

    let nodata_ascii: [u8; 4] = [b'0', 0, 0, 0];
    let geo_ascii = b"WGS 84|\0";
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, // version 1.1.0, 4 keys
        1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic
        1025, 0, 1, 1, // GTRasterTypeGeoKey = PixelIsArea
        2048, 0, 1, 4326, // GeographicTypeGeoKey = WGS 84
        2049, 34737, 7, 0, // GeogCitationGeoKey -> "WGS 84|"
    ];

    let num_entries: u16 = 15;
    let ifd_offset: u64 = 8;
    let ifd_size: u64 = 2 + (num_entries as u64) * 12 + 4;
    let mut cursor = ifd_offset + ifd_size;

    let strip_offsets_pos = cursor;
    let strip_offsets_inline = strip_count == 1;
    if !strip_offsets_inline {
        cursor += (strip_count as u64) * 4;
    }

    let strip_counts_pos = cursor;
    let strip_counts_inline = strip_count == 1;
    if !strip_counts_inline {
        cursor += (strip_count as u64) * 4;
    }

    let pixel_scale_pos = cursor;
    cursor += 3 * 8;
    let tiepoint_pos = cursor;
    cursor += 6 * 8;
    let geokeys_pos = cursor;
    cursor += (geo_keys.len() as u64) * 2;
    let geo_ascii_pos = cursor;
    cursor += geo_ascii.len() as u64;

    let pad = (4 - (cursor % 4)) % 4;
    cursor += pad;
    let pixel_data_start = cursor;

    let total_file_bytes = pixel_data_start
        .checked_add(total_pixel_bytes as u64)
        .ok_or_else(|| {
            BurstL2Error::ArithmeticOverflow("WGS84 UInt8 GeoTIFF file bytes".to_string())
        })?;
    if total_file_bytes > u32::MAX as u64 {
        return Err(BurstL2Error::TiffEncode(
            "WGS84 UInt8 Classic GeoTIFF exceeds 4 GiB limit".to_string(),
        ));
    }

    let mut strip_offsets = Vec::with_capacity(strip_count);
    let mut strip_counts = Vec::with_capacity(strip_count);
    let mut cur_off = pixel_data_start;
    for s in 0..strip_count {
        let r0 = s * rows_per_strip;
        let h = rows_per_strip.min(height - r0);
        let bc = (h * bytes_per_row) as u32;
        strip_offsets.push(cur_off as u32);
        strip_counts.push(bc);
        cur_off += bc as u64;
    }

    let file = File::create(path).map_err(|e| {
        BurstL2Error::io(
            format!("create WGS84 UInt8 GeoTIFF '{}'", path.display()),
            e,
        )
    })?;
    let mut w = BufWriter::new(file);

    w.write_all(b"II")
        .map_err(|e| BurstL2Error::io("write TIFF magic", e))?;
    w.write_all(&42u16.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write TIFF version", e))?;
    w.write_all(&(ifd_offset as u32).to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD offset", e))?;
    w.write_all(&num_entries.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write IFD count", e))?;

    let write_entry = |w: &mut BufWriter<File>,
                       tag: u16,
                       field_type: u16,
                       count: u32,
                       val_bytes: [u8; 4]|
     -> Result<(), BurstL2Error> {
        w.write_all(&tag.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD tag", e))?;
        w.write_all(&field_type.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD type", e))?;
        w.write_all(&count.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write IFD count", e))?;
        w.write_all(&val_bytes)
            .map_err(|e| BurstL2Error::io("write IFD value", e))?;
        Ok(())
    };

    // Strict ascending tag ID order (15 entries).
    write_entry(&mut w, 256, 4, 1, width_u32.to_le_bytes())?;
    write_entry(&mut w, 257, 4, 1, height_u32.to_le_bytes())?;
    write_entry(&mut w, 258, 3, 1, [8, 0, 0, 0])?; // BitsPerSample = 8
    write_entry(&mut w, 259, 3, 1, [1, 0, 0, 0])?; // Compression = None
    write_entry(&mut w, 262, 3, 1, [1, 0, 0, 0])?; // Photometric = MinIsBlack
    if strip_offsets_inline {
        write_entry(&mut w, 273, 4, 1, strip_offsets[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            273,
            4,
            strip_count as u32,
            (strip_offsets_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 277, 3, 1, [1, 0, 0, 0])?; // SamplesPerPixel = 1
    write_entry(&mut w, 278, 4, 1, (rows_per_strip as u32).to_le_bytes())?;
    if strip_counts_inline {
        write_entry(&mut w, 279, 4, 1, strip_counts[0].to_le_bytes())?;
    } else {
        write_entry(
            &mut w,
            279,
            4,
            strip_count as u32,
            (strip_counts_pos as u32).to_le_bytes(),
        )?;
    }
    write_entry(&mut w, 339, 3, 1, [1, 0, 0, 0])?; // SampleFormat = UINT
    write_entry(
        &mut w,
        33_550,
        12,
        3,
        (pixel_scale_pos as u32).to_le_bytes(),
    )?;
    write_entry(&mut w, 33_922, 12, 6, (tiepoint_pos as u32).to_le_bytes())?;
    write_entry(
        &mut w,
        34_735,
        3,
        geo_keys.len() as u32,
        (geokeys_pos as u32).to_le_bytes(),
    )?;
    write_entry(
        &mut w,
        34_737,
        2,
        geo_ascii.len() as u32,
        (geo_ascii_pos as u32).to_le_bytes(),
    )?;
    write_entry(&mut w, 42_113, 2, 2, nodata_ascii)?; // GDAL_NODATA = "0\0"
    w.write_all(&0u32.to_le_bytes())
        .map_err(|e| BurstL2Error::io("write next IFD offset", e))?;

    if !strip_offsets_inline {
        for off in &strip_offsets {
            w.write_all(&off.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip offset", e))?;
        }
    }
    if !strip_counts_inline {
        for bc in &strip_counts {
            w.write_all(&bc.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write strip byte count", e))?;
        }
    }

    for v in [pixel_scale_x_deg, pixel_scale_y_deg, 0.0] {
        w.write_all(&v.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write pixel scale", e))?;
    }
    for v in [0.0, 0.0, 0.0, west_deg, north_deg, 0.0] {
        w.write_all(&v.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write model tiepoint", e))?;
    }
    for k in &geo_keys {
        w.write_all(&k.to_le_bytes())
            .map_err(|e| BurstL2Error::io("write geo key", e))?;
    }
    w.write_all(geo_ascii)
        .map_err(|e| BurstL2Error::io("write geo ascii", e))?;
    for _ in 0..pad {
        w.write_all(&[0u8])
            .map_err(|e| BurstL2Error::io("write padding", e))?;
    }

    w.write_all(data)
        .map_err(|e| BurstL2Error::io("write u8 pixel buffer", e))?;
    w.flush()
        .map_err(|e| BurstL2Error::io("flush WGS84 UInt8 GeoTIFF", e))?;
    w.get_ref()
        .sync_all()
        .map_err(|e| BurstL2Error::io("sync WGS84 UInt8 GeoTIFF", e))?;
    Ok(())
}
