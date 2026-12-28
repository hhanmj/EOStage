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
/// Emits tags strictly sorted by ascending ID including `ModelPixelScaleTag` (33550),
/// `ModelTiepointTag` (33922), WGS84 `GeoKeyDirectoryTag` (34735), `GeoAsciiParamsTag` (34737),
/// and `GDAL_NODATA` (`"NaN\0"`).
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
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326, 2049, 34_737, 7, 0,
    ];
    write_north_up_geotiff(
        path,
        width,
        height,
        west_deg,
        north_deg,
        pixel_scale_x_deg,
        pixel_scale_y_deg,
        &geo_keys,
        b"WGS 84|\0",
        SampleBuf::Float32(data),
    )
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
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326, 2049, 34_737, 7, 0,
    ];
    write_north_up_geotiff(
        path,
        width,
        height,
        west_deg,
        north_deg,
        pixel_scale_x_deg,
        pixel_scale_y_deg,
        &geo_keys,
        b"WGS 84|\0",
        SampleBuf::UInt8(data),
    )
}

/// Returns `true` if `epsg` is a WGS84 UTM projected CRS (`32601..=32660` or `32701..=32760`).
#[inline]
pub fn is_valid_utm_epsg(epsg: u32) -> bool {
    (32_601..=32_660).contains(&epsg) || (32_701..=32_760).contains(&epsg)
}

fn utm_geokeys_and_citation(epsg: u32) -> Result<([u16; 24], Vec<u8>), BurstL2Error> {
    let geo_ascii = if (32_601..=32_660).contains(&epsg) {
        format!("WGS 84 / UTM zone {}N|\0", epsg - 32_600).into_bytes()
    } else if (32_701..=32_760).contains(&epsg) {
        format!("WGS 84 / UTM zone {}S|\0", epsg - 32_700).into_bytes()
    } else {
        return Err(BurstL2Error::TiffEncode(format!(
            "unsupported projected UTM EPSG {epsg}; expected 32601..=32660 or 32701..=32760"
        )));
    };
    let epsg_u16 = u16::try_from(epsg)
        .map_err(|_| BurstL2Error::TiffEncode(format!("EPSG {epsg} exceeds u16")))?;
    let citation_chars = (geo_ascii.len() - 1) as u16;
    let geo_keys: [u16; 24] = [
        1,
        1,
        0,
        5, // version 1.1.0, 5 keys (strictly ascending key IDs)
        1024,
        0,
        1,
        1, // GTModelTypeGeoKey = ModelTypeProjected
        1025,
        0,
        1,
        1, // GTRasterTypeGeoKey = RasterPixelIsArea
        3072,
        0,
        1,
        epsg_u16, // ProjectedCSTypeGeoKey = UTM EPSG
        3073,
        34_737,
        citation_chars,
        0, // PCSCitationGeoKey -> GeoAsciiParamsTag
        3076,
        0,
        1,
        9001, // ProjLinearUnitsGeoKey = Linear_Meter
    ];
    Ok((geo_keys, geo_ascii))
}

/// Classic North-up WGS84 UTM projected Float32 GeoTIFF writer (`PixelIsArea`, `GDAL_NODATA=NaN`).
#[allow(clippy::too_many_arguments)]
pub fn write_projected_float32_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[f32],
    epsg: u32,
    origin_x_m: f64,
    origin_y_m: f64,
    pixel_scale_x_m: f64,
    pixel_scale_y_m: f64,
) -> Result<(), BurstL2Error> {
    let (geo_keys, geo_ascii) = utm_geokeys_and_citation(epsg)?;
    write_north_up_geotiff(
        path,
        width,
        height,
        origin_x_m,
        origin_y_m,
        pixel_scale_x_m,
        pixel_scale_y_m,
        &geo_keys,
        &geo_ascii,
        SampleBuf::Float32(data),
    )
}

/// Classic North-up WGS84 UTM projected UInt8 GeoTIFF writer (`PixelIsArea`, `GDAL_NODATA=0`).
#[allow(clippy::too_many_arguments)]
pub fn write_projected_u8_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[u8],
    epsg: u32,
    origin_x_m: f64,
    origin_y_m: f64,
    pixel_scale_x_m: f64,
    pixel_scale_y_m: f64,
) -> Result<(), BurstL2Error> {
    let (geo_keys, geo_ascii) = utm_geokeys_and_citation(epsg)?;
    write_north_up_geotiff(
        path,
        width,
        height,
        origin_x_m,
        origin_y_m,
        pixel_scale_x_m,
        pixel_scale_y_m,
        &geo_keys,
        &geo_ascii,
        SampleBuf::UInt8(data),
    )
}

enum SampleBuf<'a> {
    Float32(&'a [f32]),
    UInt8(&'a [u8]),
}

#[allow(clippy::too_many_arguments)]
fn write_north_up_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    origin_x: f64,
    origin_y: f64,
    scale_x: f64,
    scale_y: f64,
    geo_keys: &[u16],
    geo_ascii: &[u8],
    samples: SampleBuf<'_>,
) -> Result<(), BurstL2Error> {
    if width == 0 || height == 0 {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF dimensions must be non-zero".to_string(),
        ));
    }
    if !origin_x.is_finite()
        || !origin_y.is_finite()
        || !scale_x.is_finite()
        || !scale_y.is_finite()
        || scale_x <= 0.0
        || scale_y <= 0.0
    {
        return Err(BurstL2Error::TiffEncode(
            "GeoTIFF origin and pixel scales must be finite and positive".to_string(),
        ));
    }
    let expected = width
        .checked_mul(height)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel count".to_string()))?;
    let (bits, fmt, bps, nodata_len, nodata_bytes, buf_len): (u8, u8, usize, u32, [u8; 4], usize) =
        match samples {
            SampleBuf::Float32(d) => (32, 3, 4, 4, *b"NaN\0", d.len()),
            SampleBuf::UInt8(d) => (8, 1, 1, 2, [b'0', 0, 0, 0], d.len()),
        };
    if buf_len != expected {
        return Err(BurstL2Error::TiffEncode(format!(
            "pixel buffer length {buf_len} does not match {width}x{height}"
        )));
    }

    let width_u32 = u32::try_from(width)
        .map_err(|_| BurstL2Error::TiffEncode("width exceeds u32".to_string()))?;
    let height_u32 = u32::try_from(height)
        .map_err(|_| BurstL2Error::TiffEncode("height exceeds u32".to_string()))?;
    let rows_per_strip = 16usize.min(height);
    let strip_count = height.div_ceil(rows_per_strip);
    let bytes_per_row = width
        .checked_mul(bps)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF row bytes".to_string()))?;
    let total_pixel_bytes = height
        .checked_mul(bytes_per_row)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF pixel bytes".to_string()))?;

    let num_entries: u16 = 15;
    let ifd_offset: u64 = 8;
    let mut cursor = ifd_offset + 2 + (num_entries as u64) * 12 + 4;
    let inline_strips = strip_count == 1;
    let strip_offsets_pos = cursor;
    if !inline_strips {
        cursor += (strip_count as u64) * 4;
    }
    let strip_counts_pos = cursor;
    if !inline_strips {
        cursor += (strip_count as u64) * 4;
    }
    let pixel_scale_pos = cursor;
    cursor += 24;
    let tiepoint_pos = cursor;
    cursor += 48;
    let geokeys_pos = cursor;
    cursor += (geo_keys.len() as u64) * 2;
    let geo_ascii_pos = cursor;
    cursor += geo_ascii.len() as u64;
    let pad = (4 - (cursor % 4)) % 4;
    cursor += pad;
    let pixel_data_start = cursor;

    let total_file_bytes = pixel_data_start
        .checked_add(total_pixel_bytes as u64)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GeoTIFF file bytes".to_string()))?;
    if total_file_bytes > u32::MAX as u64 {
        return Err(BurstL2Error::TiffEncode(
            "Classic GeoTIFF exceeds 4 GiB limit".to_string(),
        ));
    }

    let mut strip_offsets = Vec::with_capacity(strip_count);
    let mut strip_counts = Vec::with_capacity(strip_count);
    let mut cur_off = pixel_data_start;
    for s in 0..strip_count {
        let h = rows_per_strip.min(height - s * rows_per_strip);
        let bc = (h * bytes_per_row) as u32;
        strip_offsets.push(cur_off as u32);
        strip_counts.push(bc);
        cur_off += bc as u64;
    }

    let file = File::create(path)
        .map_err(|e| BurstL2Error::io(format!("create GeoTIFF '{}'", path.display()), e))?;
    let mut w = BufWriter::new(file);
    let write_all = |w: &mut BufWriter<File>, bytes: &[u8]| -> Result<(), BurstL2Error> {
        w.write_all(bytes)
            .map_err(|e| BurstL2Error::io("write GeoTIFF", e))
    };
    let write_entry = |w: &mut BufWriter<File>,
                       tag: u16,
                       ty: u16,
                       cnt: u32,
                       val: [u8; 4]|
     -> Result<(), BurstL2Error> {
        write_all(w, &tag.to_le_bytes())?;
        write_all(w, &ty.to_le_bytes())?;
        write_all(w, &cnt.to_le_bytes())?;
        write_all(w, &val)
    };

    write_all(&mut w, b"II")?;
    write_all(&mut w, &42u16.to_le_bytes())?;
    write_all(&mut w, &(ifd_offset as u32).to_le_bytes())?;
    write_all(&mut w, &num_entries.to_le_bytes())?;

    let off_val = if inline_strips {
        strip_offsets[0].to_le_bytes()
    } else {
        (strip_offsets_pos as u32).to_le_bytes()
    };
    let cnt_val = if inline_strips {
        strip_counts[0].to_le_bytes()
    } else {
        (strip_counts_pos as u32).to_le_bytes()
    };
    // Strict ascending tag ID order (15 entries).
    write_entry(&mut w, 256, 4, 1, width_u32.to_le_bytes())?;
    write_entry(&mut w, 257, 4, 1, height_u32.to_le_bytes())?;
    write_entry(&mut w, 258, 3, 1, [bits, 0, 0, 0])?;
    write_entry(&mut w, 259, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 262, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 273, 4, strip_count as u32, off_val)?;
    write_entry(&mut w, 277, 3, 1, [1, 0, 0, 0])?;
    write_entry(&mut w, 278, 4, 1, (rows_per_strip as u32).to_le_bytes())?;
    write_entry(&mut w, 279, 4, strip_count as u32, cnt_val)?;
    write_entry(&mut w, 339, 3, 1, [fmt, 0, 0, 0])?;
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
    write_entry(&mut w, 42_113, 2, nodata_len, nodata_bytes)?;
    write_all(&mut w, &0u32.to_le_bytes())?;

    if !inline_strips {
        for off in &strip_offsets {
            write_all(&mut w, &off.to_le_bytes())?;
        }
        for bc in &strip_counts {
            write_all(&mut w, &bc.to_le_bytes())?;
        }
    }
    for v in [
        scale_x, scale_y, 0.0, 0.0, 0.0, 0.0, origin_x, origin_y, 0.0,
    ] {
        write_all(&mut w, &v.to_le_bytes())?;
    }
    for &k in geo_keys {
        write_all(&mut w, &k.to_le_bytes())?;
    }
    write_all(&mut w, geo_ascii)?;
    for _ in 0..pad {
        write_all(&mut w, &[0u8])?;
    }

    match samples {
        SampleBuf::Float32(data) => {
            let mut row_bytes = Vec::with_capacity(bytes_per_row);
            for row in data.chunks_exact(width) {
                row_bytes.clear();
                for &val in row {
                    row_bytes.extend_from_slice(&val.to_le_bytes());
                }
                write_all(&mut w, &row_bytes)?;
            }
        }
        SampleBuf::UInt8(data) => write_all(&mut w, data)?,
    }
    w.flush()
        .map_err(|e| BurstL2Error::io("flush GeoTIFF", e))?;
    w.get_ref()
        .sync_all()
        .map_err(|e| BurstL2Error::io("sync GeoTIFF", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn read_u16_le(buf: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([buf[off], buf[off + 1]])
    }

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
    }

    fn read_f64_le(buf: &[u8], off: usize) -> f64 {
        f64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
    }

    fn read_f32_le(buf: &[u8], off: usize) -> f32 {
        f32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    #[derive(Debug)]
    struct IfdEntry {
        field_type: u16,
        count: u32,
        val_or_off: u32,
        raw_val: [u8; 4],
    }

    fn parse_classic_tiff_ifd(buf: &[u8]) -> (Vec<u16>, BTreeMap<u16, IfdEntry>) {
        assert_eq!(&buf[0..2], b"II");
        assert_eq!(read_u16_le(buf, 2), 42);
        let ifd_off = read_u32_le(buf, 4) as usize;
        let num_entries = read_u16_le(buf, ifd_off) as usize;
        let mut tags = Vec::with_capacity(num_entries);
        let mut map = BTreeMap::new();
        for i in 0..num_entries {
            let base = ifd_off + 2 + i * 12;
            let tag = read_u16_le(buf, base);
            let field_type = read_u16_le(buf, base + 2);
            let count = read_u32_le(buf, base + 4);
            let raw_val = [buf[base + 8], buf[base + 9], buf[base + 10], buf[base + 11]];
            let val_or_off = u32::from_le_bytes(raw_val);
            tags.push(tag);
            map.insert(
                tag,
                IfdEntry {
                    field_type,
                    count,
                    val_or_off,
                    raw_val,
                },
            );
        }
        (tags, map)
    }

    #[test]
    fn projected_utm_geotiff_emits_valid_geokeys() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp_dir = std::env::temp_dir().join(format!("eostage_utm_tiff_test_{nonce}"));
        fs::create_dir_all(&tmp_dir).unwrap();

        // 1. Float32 UTM Zone 45N (EPSG:32645), multi-strip height (20 rows > 16 rows/strip).
        let f32_path = tmp_dir.join("utm_f32.tif");
        let w = 6usize;
        let h = 20usize;
        let mut f32_data = vec![0.0f32; w * h];
        for (i, slot) in f32_data.iter_mut().enumerate() {
            *slot = if i == 3 {
                f32::NAN
            } else {
                (i as f32) * 0.25 - 5.0
            };
        }
        write_projected_float32_geotiff(
            &f32_path,
            w,
            h,
            &f32_data,
            32_645,
            512_340.0,
            3_456_780.0,
            20.0,
            20.0,
        )
        .unwrap();

        let bytes = fs::read(&f32_path).unwrap();
        let (tags, ifd) = parse_classic_tiff_ifd(&bytes);
        assert!(
            tags.windows(2).all(|pair| pair[0] < pair[1]),
            "IFD tags must be strictly ascending: {tags:?}"
        );
        assert_eq!(ifd[&256].val_or_off, w as u32);
        assert_eq!(ifd[&257].val_or_off, h as u32);
        assert_eq!(ifd[&258].raw_val[0], 32);
        assert_eq!(ifd[&339].raw_val[0], 3); // IEEEFP
        assert_eq!(&ifd[&42_113].raw_val[..4], b"NaN\0");

        let scale_off = ifd[&33_550].val_or_off as usize;
        assert_eq!(read_f64_le(&bytes, scale_off), 20.0);
        assert_eq!(read_f64_le(&bytes, scale_off + 8), 20.0);
        assert_eq!(read_f64_le(&bytes, scale_off + 16), 0.0);

        let tie_off = ifd[&33_922].val_or_off as usize;
        assert_eq!(read_f64_le(&bytes, tie_off + 24), 512_340.0);
        assert_eq!(read_f64_le(&bytes, tie_off + 32), 3_456_780.0);

        let gk_entry = &ifd[&34_735];
        assert_eq!(gk_entry.field_type, 3);
        let gk_off = gk_entry.val_or_off as usize;
        let gk_vals: Vec<u16> = (0..gk_entry.count as usize)
            .map(|k| read_u16_le(&bytes, gk_off + k * 2))
            .collect();
        assert_eq!(&gk_vals[0..4], &[1, 1, 0, 5]);
        let mut gmap = BTreeMap::new();
        for k in 0..5 {
            let base = 4 + k * 4;
            gmap.insert(
                gk_vals[base],
                (gk_vals[base + 1], gk_vals[base + 2], gk_vals[base + 3]),
            );
        }
        assert_eq!(gmap[&1024], (0, 1, 1)); // GTModelTypeGeoKey = Projected
        assert_eq!(gmap[&1025], (0, 1, 1)); // GTRasterTypeGeoKey = PixelIsArea
        assert_eq!(gmap[&3072], (0, 1, 32_645)); // ProjectedCSTypeGeoKey = 32645
        assert_eq!(gmap[&3076], (0, 1, 9001)); // ProjLinearUnitsGeoKey = Linear_Meter

        let ascii_entry = &ifd[&34_737];
        let ascii_off = ascii_entry.val_or_off as usize;
        let ascii_str =
            std::str::from_utf8(&bytes[ascii_off..ascii_off + ascii_entry.count as usize]).unwrap();
        assert_eq!(ascii_str, "WGS 84 / UTM zone 45N|\0");

        // Verify Float32 pixel payload across both strips.
        let strip_off_pos = ifd[&273].val_or_off as usize;
        let first_strip_off = read_u32_le(&bytes, strip_off_pos) as usize;
        assert!((read_f32_le(&bytes, first_strip_off) - (-5.0)).abs() < 1e-6);
        assert!(read_f32_le(&bytes, first_strip_off + 3 * 4).is_nan());
        let last_px_off = first_strip_off + (w * h - 1) * 4;
        assert!(
            (read_f32_le(&bytes, last_px_off) - (((w * h - 1) as f32) * 0.25 - 5.0)).abs() < 1e-6
        );

        // 2. UInt8 UTM Zone 18S (EPSG:32718), single-strip.
        let u8_path = tmp_dir.join("utm_u8.tif");
        let u8_data = vec![0u8, 1, 1, 2, 0, 1, 3, 1, 0, 0, 1, 2];
        write_projected_u8_geotiff(
            &u8_path,
            4,
            3,
            &u8_data,
            32_718,
            280_000.0,
            8_640_000.0,
            40.0,
            40.0,
        )
        .unwrap();

        let u8_bytes = fs::read(&u8_path).unwrap();
        let (u8_tags, u8_ifd) = parse_classic_tiff_ifd(&u8_bytes);
        assert!(u8_tags.windows(2).all(|pair| pair[0] < pair[1]));
        assert_eq!(u8_ifd[&258].raw_val[0], 8);
        assert_eq!(u8_ifd[&339].raw_val[0], 1); // UINT
        assert_eq!(u8_ifd[&42_113].count, 2);
        assert_eq!(&u8_ifd[&42_113].raw_val[..2], b"0\0");
        let u8_gk_off = u8_ifd[&34_735].val_or_off as usize;
        // ProjectedCSTypeGeoKey is key index 2 (offset 4 + 2*4 + 3 = 15 u16s)
        assert_eq!(read_u16_le(&u8_bytes, u8_gk_off + 15 * 2), 32_718);
        let u8_px_off = u8_ifd[&273].val_or_off as usize;
        assert_eq!(
            &u8_bytes[u8_px_off..u8_px_off + u8_data.len()],
            &u8_data[..]
        );

        // 3. Reject non-UTM EPSG (e.g. 4326).
        let bad = write_projected_float32_geotiff(
            &tmp_dir.join("bad.tif"),
            2,
            2,
            &[0.0; 4],
            4326,
            0.0,
            0.0,
            20.0,
            20.0,
        );
        assert!(bad.is_err());

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
