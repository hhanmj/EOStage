use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use crate::error::BurstL2Error;

/// Classic GeoTIFF Float32 single-band writer emitting WGS84 GeoKeys,
/// optional ModelPixelScale/ModelTiepoint tags, and `GDAL_NODATA=NaN`.
pub fn write_float32_geotiff(
    path: &Path,
    width: usize,
    height: usize,
    data: &[f32],
    bbox_wgs84: Option<[f64; 4]>,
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
    let bytes_per_row = width * 4;
    let total_pixel_bytes = height * bytes_per_row;

    let nodata_ascii = b"NaN\0";
    let geo_ascii = b"WGS 84|\0";
    let geo_keys: [u16; 20] = [
        1, 1, 0, 4, // header: version 1.1.0, 4 keys
        1024, 0, 1, 2, // GTModelTypeGeoKey = Geographic
        1025, 0, 1, 1, // GTRasterTypeGeoKey = PixelIsArea
        2048, 0, 1, 4326, // GeographicTypeGeoKey = WGS 84
        2049, 34737, 7, 0, // GeogCitationGeoKey -> "WGS 84|"
    ];

    let has_geo = bbox_wgs84.is_some();
    // 10 base tags + GDAL_NODATA (42113), plus 4 GeoTIFF tags when bbox is provided.
    let num_entries: u16 = if has_geo { 15 } else { 11 };

    let ifd_offset: u64 = 8;
    let ifd_size: u64 = 2 + (num_entries as u64) * 12 + 4;
    let mut cursor = ifd_offset + ifd_size;

    let strip_offsets_pos = cursor;
    let strip_offsets_bytes = (strip_count as u64) * 4;
    let strip_offsets_inline = strip_count == 1;
    if !strip_offsets_inline {
        cursor += strip_offsets_bytes;
    }

    let strip_counts_pos = cursor;
    let strip_counts_bytes = (strip_count as u64) * 4;
    let strip_counts_inline = strip_count == 1;
    if !strip_counts_inline {
        cursor += strip_counts_bytes;
    }

    let pixel_scale_pos = cursor;
    if has_geo {
        cursor += 3 * 8;
    }
    let tiepoint_pos = cursor;
    if has_geo {
        cursor += 6 * 8;
    }
    let geokeys_pos = cursor;
    cursor += (geo_keys.len() as u64) * 2;
    let geo_ascii_pos = cursor;
    cursor += geo_ascii.len() as u64;
    // Align pixel payload to 4-byte boundary.
    let pad = (4 - (cursor % 4)) % 4;
    cursor += pad;
    let pixel_data_start = cursor;

    let total_file_bytes = pixel_data_start + total_pixel_bytes as u64;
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

    // Classic TIFF little-endian header.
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

    if has_geo {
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

    if let Some([min_lon, min_lat, max_lon, max_lat]) = bbox_wgs84 {
        let sx = (max_lon - min_lon) / (width as f64);
        let sy = (max_lat - min_lat) / (height as f64);
        for v in [sx, sy, 0.0] {
            w.write_all(&v.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write pixel scale", e))?;
        }
        for v in [0.0, 0.0, 0.0, min_lon, max_lat, 0.0] {
            w.write_all(&v.to_le_bytes())
                .map_err(|e| BurstL2Error::io("write tiepoint", e))?;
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

    // Write pixel data as little-endian IEEE-754 Float32.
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
