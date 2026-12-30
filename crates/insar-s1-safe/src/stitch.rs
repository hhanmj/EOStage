use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::S1SafeError;
use crate::planner::BurstMetadata;
use crate::tiff_io::{
    compute_measurement_tiff_layout, default_wgs84_geo_double_params,
    default_wgs84_geo_key_directory, ImageStatistics, MeasurementTiffSpec, MeasurementTiffWriter,
    TiffReader, DEFAULT_GEO_ASCII_PARAMS, MAX_TIFF_BUFFER_BYTES,
};

/// Relative tolerance allowed between burst `range_sampling_rate` values within one subswath.
const RANGE_SAMPLING_RATE_REL_TOL: f64 = 1e-6;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Per-burst alignment geometry inside the stitched measurement TIFF grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BurstGridSlot {
    pub relative_burst_id: u32,
    pub source_samples: u32,
    pub source_lines: u32,
    pub delta_samples_left: u32,
    pub delta_samples_right: u32,
    pub padded_trailing_lines: u32,
    /// Exact byte offset of burst `k` row 0 inside the stitched TIFF file.
    pub byte_offset: u64,
}

/// Complete pre-calculated grid alignment and byte-offset plan for stitching bursts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StitchedGridLayout {
    pub samples_per_burst: u32,
    pub lines_per_burst: u32,
    pub total_lines: u32,
    pub pixel_data_offset: u64,
    pub total_file_bytes: u64,
    pub slots: Vec<BurstGridSlot>,
}

/// Options controlling streaming burst stitching.
#[derive(Debug, Clone, PartialEq)]
pub struct StitchOptions {
    pub image_description: Option<String>,
    pub software: String,
    pub date_time: Option<String>,
    pub model_tiepoints: Option<Vec<f64>>,
    pub max_reader_buffer_bytes: usize,
}

impl Default for StitchOptions {
    fn default() -> Self {
        Self {
            image_description: None,
            software: concat!("EOStage insar-s1-safe ", env!("CARGO_PKG_VERSION")).to_string(),
            date_time: None,
            model_tiepoints: None,
            max_reader_buffer_bytes: MAX_TIFF_BUFFER_BYTES,
        }
    }
}

/// Report returned after atomically writing a stitched ESA measurement TIFF.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StitchReport {
    pub output_path: PathBuf,
    pub file_size_bytes: u64,
    pub md5_hex: String,
    pub grid: StitchedGridLayout,
    pub image_statistics: ImageStatistics,
    pub peak_buffer_bytes: usize,
}

/// Computes cross-frame heterogeneous `samplesPerBurst` / `linesPerBurst` alignment
/// and exact per-burst `byteOffset[k]` before any file I/O occurs.
pub fn compute_stitched_grid(
    bursts: &[BurstMetadata],
    spec: &MeasurementTiffSpec,
) -> Result<StitchedGridLayout, S1SafeError> {
    if bursts.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }

    let first = &bursts[0];
    let ref_rate = first.range_sampling_rate;
    if !ref_rate.is_finite() || ref_rate <= 0.0 {
        return Err(S1SafeError::InvalidBurstParameter {
            field: "range_sampling_rate".to_string(),
            value: ref_rate.to_string(),
            reason: "must be finite and > 0".to_string(),
        });
    }

    let mut t_r_min = f64::INFINITY;
    let mut prev_az: Option<(crate::types::UtcTimestamp, u32)> = None;
    for b in bursts {
        if b.platform != first.platform {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "platform".to_string(),
                expected: first.platform.to_string(),
                actual: b.platform.to_string(),
            });
        }
        if b.mission_data_take_id != first.mission_data_take_id {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "mission_data_take_id".to_string(),
                expected: first.mission_data_take_id.to_string(),
                actual: b.mission_data_take_id.to_string(),
            });
        }
        if b.subswath != first.subswath {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "subswath".to_string(),
                expected: first.subswath.to_string(),
                actual: b.subswath.to_string(),
            });
        }
        if b.polarization != first.polarization {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "polarization".to_string(),
                expected: first.polarization.to_string(),
                actual: b.polarization.to_string(),
            });
        }
        if b.pass_direction != first.pass_direction {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "pass_direction".to_string(),
                expected: first.pass_direction.to_string(),
                actual: b.pass_direction.to_string(),
            });
        }
        if let Some((prev_time, prev_id)) = prev_az {
            if b.azimuth_time <= prev_time {
                return Err(S1SafeError::NonMonotonicAzimuthTime {
                    group_key: first.group_key().to_string(),
                    prev_burst_id: prev_id,
                    next_burst_id: b.relative_burst_id,
                });
            }
        }
        prev_az = Some((b.azimuth_time, b.relative_burst_id));

        if !b.slant_range_time.is_finite() || b.slant_range_time <= 0.0 {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "slant_range_time".to_string(),
                value: b.slant_range_time.to_string(),
                reason: "must be finite and > 0".to_string(),
            });
        }
        if !b.range_sampling_rate.is_finite() || b.range_sampling_rate <= 0.0 {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "range_sampling_rate".to_string(),
                value: b.range_sampling_rate.to_string(),
                reason: "must be finite and > 0".to_string(),
            });
        }
        let rel_diff = (b.range_sampling_rate - ref_rate).abs() / ref_rate;
        if rel_diff > RANGE_SAMPLING_RATE_REL_TOL {
            return Err(S1SafeError::IncompatibleBurstGroup {
                field: "range_sampling_rate".to_string(),
                expected: ref_rate.to_string(),
                actual: b.range_sampling_rate.to_string(),
            });
        }
        if b.lines_per_burst == 0 || b.samples_per_burst == 0 {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "lines_per_burst/samples_per_burst".to_string(),
                value: format!("{}x{}", b.samples_per_burst, b.lines_per_burst),
                reason: "dimensions must be > 0".to_string(),
            });
        }
        t_r_min = t_r_min.min(b.slant_range_time);
    }

    let mut delta_left_vec = Vec::with_capacity(bursts.len());
    let mut samples_per_burst: u32 = 0;
    let mut lines_per_burst: u32 = 0;

    for b in bursts {
        let delta_f64 = ((b.slant_range_time - t_r_min) * ref_rate).round();
        if !delta_f64.is_finite() || delta_f64 < 0.0 || delta_f64 > f64::from(u32::MAX) {
            return Err(S1SafeError::InvalidBurstParameter {
                field: "delta_samples_left".to_string(),
                value: delta_f64.to_string(),
                reason: "computed slant-range sample shift out of range".to_string(),
            });
        }
        let delta_left = delta_f64 as u32;
        let span = delta_left
            .checked_add(b.samples_per_burst)
            .ok_or_else(|| S1SafeError::overflow("stitched samples_per_burst"))?;
        delta_left_vec.push(delta_left);
        samples_per_burst = samples_per_burst.max(span);
        lines_per_burst = lines_per_burst.max(b.lines_per_burst);
    }

    let burst_count =
        u32::try_from(bursts.len()).map_err(|_| S1SafeError::overflow("burst count u32"))?;
    let total_lines = burst_count
        .checked_mul(lines_per_burst)
        .ok_or_else(|| S1SafeError::overflow("stitched total_lines"))?;

    let mut adjusted_spec = spec.clone();
    adjusted_spec.width = samples_per_burst;
    adjusted_spec.height = total_lines;
    let layout = compute_measurement_tiff_layout(&adjusted_spec)?;

    let burst_byte_size = u64::from(lines_per_burst)
        .checked_mul(u64::from(layout.row_byte_count))
        .ok_or_else(|| S1SafeError::overflow("burst byte size"))?;

    let mut slots = Vec::with_capacity(bursts.len());
    for (k, b) in bursts.iter().enumerate() {
        let delta_samples_left = delta_left_vec[k];
        let delta_samples_right = samples_per_burst - (delta_samples_left + b.samples_per_burst);
        let padded_trailing_lines = lines_per_burst - b.lines_per_burst;
        let byte_offset = layout
            .pixel_data_offset
            .checked_add(
                (k as u64)
                    .checked_mul(burst_byte_size)
                    .ok_or_else(|| S1SafeError::overflow("burst offset multiplication"))?,
            )
            .ok_or_else(|| S1SafeError::overflow("burst byte offset"))?;

        slots.push(BurstGridSlot {
            relative_burst_id: b.relative_burst_id,
            source_samples: b.samples_per_burst,
            source_lines: b.lines_per_burst,
            delta_samples_left,
            delta_samples_right,
            padded_trailing_lines,
            byte_offset,
        });
    }

    Ok(StitchedGridLayout {
        samples_per_burst,
        lines_per_burst,
        total_lines,
        pixel_data_offset: layout.pixel_data_offset,
        total_file_bytes: layout.total_file_bytes,
        slots,
    })
}

/// Streams a sequence of ordered Sentinel-1 bursts into a single zero-seek uncompressed
/// `CInt16` ESA measurement GeoTIFF with bounded RAM, single-pass MD5, and complex statistics.
///
/// Validates all inputs and the `< 3.8 GiB` Classic TIFF ceiling **before** creating any
/// output or temp file. Writes to a sibling temporary file and atomically replaces `output_path`.
pub fn stitch_bursts_to_tiff(
    bursts: &[BurstMetadata],
    output_path: &Path,
    options: &StitchOptions,
) -> Result<StitchReport, S1SafeError> {
    if bursts.is_empty() {
        return Err(S1SafeError::EmptyInput);
    }

    // Build initial spec with placeholder dimensions; `compute_stitched_grid` resolves exact width/height.
    let first = &bursts[0];
    let image_description = options
        .image_description
        .clone()
        .unwrap_or_else(|| format!("{} IW SLC L1", first.platform.mission_label()));
    let date_time = options
        .date_time
        .clone()
        .unwrap_or_else(|| first.azimuth_time.format_tiff_datetime());

    let mut spec = MeasurementTiffSpec {
        width: 1,
        height: 1,
        image_description,
        software: options.software.clone(),
        date_time,
        model_tiepoints: options.model_tiepoints.clone(),
        geo_key_directory: default_wgs84_geo_key_directory(),
        geo_double_params: default_wgs84_geo_double_params(),
        geo_ascii_params: DEFAULT_GEO_ASCII_PARAMS.to_string(),
    };

    // Pre-validate heterogeneous grid math and Classic TIFF 3.8 GiB ceiling BEFORE any disk write.
    let grid = compute_stitched_grid(bursts, &spec)?;
    spec.width = grid.samples_per_burst;
    spec.height = grid.total_lines;

    // Pre-validate every input burst TIFF header/IFD and declared dimensions before creating temp file.
    for burst in bursts {
        let probe =
            TiffReader::open_with_budget(&burst.tiff_path, options.max_reader_buffer_bytes)?;
        let meta = probe.metadata();
        if meta.width != burst.samples_per_burst || meta.height != burst.lines_per_burst {
            return Err(S1SafeError::TiffDimensionMismatch {
                relative_burst_id: burst.relative_burst_id,
                meta_width: burst.samples_per_burst,
                meta_height: burst.lines_per_burst,
                tiff_width: meta.width,
                tiff_height: meta.height,
            });
        }
    }

    let row_byte_len = usize::try_from(
        u64::from(grid.samples_per_burst)
            .checked_mul(4)
            .ok_or_else(|| S1SafeError::overflow("stitched row buffer bytes"))?,
    )
    .map_err(|_| S1SafeError::overflow("stitched row buffer bytes usize"))?;

    if row_byte_len > options.max_reader_buffer_bytes {
        return Err(S1SafeError::TiffBufferLimitExceeded {
            required_bytes: row_byte_len as u64,
            limit_bytes: options.max_reader_buffer_bytes as u64,
        });
    }

    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() && !parent.exists() {
        fs::create_dir_all(parent).map_err(|e| {
            S1SafeError::io(format!("create output directory '{}'", parent.display()), e)
        })?;
    }

    let (temp_path, temp_file) = create_exclusive_temp_file(output_path)?;
    let write_result = stream_stitch_into_file(
        bursts,
        &grid,
        &spec,
        temp_file,
        row_byte_len,
        options.max_reader_buffer_bytes,
    );

    match write_result {
        Ok((file, summary, peak_buffer_bytes)) => {
            if let Err(err) = file.sync_all() {
                let _ = fs::remove_file(&temp_path);
                return Err(S1SafeError::io(
                    format!("fsync temp TIFF '{}'", temp_path.display()),
                    err,
                ));
            }
            drop(file);
            if let Err(err) = atomic_replace(&temp_path, output_path) {
                let _ = fs::remove_file(&temp_path);
                return Err(S1SafeError::io(
                    format!("atomic replace '{}'", output_path.display()),
                    err,
                ));
            }
            Ok(StitchReport {
                output_path: output_path.to_path_buf(),
                file_size_bytes: summary.layout.total_file_bytes,
                md5_hex: summary.md5_hex,
                grid,
                image_statistics: summary.image_statistics,
                peak_buffer_bytes,
            })
        }
        Err(err) => {
            let _ = fs::remove_file(&temp_path);
            Err(err)
        }
    }
}

fn stream_stitch_into_file(
    bursts: &[BurstMetadata],
    grid: &StitchedGridLayout,
    spec: &MeasurementTiffSpec,
    file: File,
    row_byte_len: usize,
    max_reader_buffer_bytes: usize,
) -> Result<(File, crate::tiff_io::MeasurementTiffSummary, usize), S1SafeError> {
    let mut writer = MeasurementTiffWriter::new(file, spec)?;
    let mut row_out = vec![0u8; row_byte_len];
    let mut zero_row: Option<Vec<u8>> = None;
    let mut peak_buffer_bytes = row_out.capacity();

    for (burst, slot) in bursts.iter().zip(grid.slots.iter()) {
        let mut reader = TiffReader::open_with_budget(&burst.tiff_path, max_reader_buffer_bytes)?;
        let src_row_bytes = reader.row_byte_len();
        let left_pad_bytes = (slot.delta_samples_left as usize) * 4;
        let copy_end = left_pad_bytes + src_row_bytes;

        for r in 0..slot.source_lines {
            if slot.delta_samples_left > 0 {
                row_out[..left_pad_bytes].fill(0);
            }
            if slot.delta_samples_right > 0 {
                row_out[copy_end..].fill(0);
            }
            let got = reader.read_next_row(&mut row_out[left_pad_bytes..copy_end])?;
            if !got {
                return Err(S1SafeError::TiffTruncated {
                    reason: format!(
                        "burst {} ended early at row {r}/{}",
                        burst.relative_burst_id, slot.source_lines
                    ),
                });
            }
            writer.write_row(&row_out)?;
            peak_buffer_bytes =
                peak_buffer_bytes.max(row_out.capacity().saturating_add(reader.buffer_bytes()));
        }

        if slot.padded_trailing_lines > 0 {
            let zr = zero_row.get_or_insert_with(|| vec![0u8; row_byte_len]);
            for _ in 0..slot.padded_trailing_lines {
                writer.write_row(zr)?;
            }
            peak_buffer_bytes =
                peak_buffer_bytes.max(row_out.capacity().saturating_add(zr.capacity()));
        }
    }

    let (file, summary) = writer.finish()?;
    Ok((file, summary, peak_buffer_bytes))
}

fn create_exclusive_temp_file(output_path: &Path) -> Result<(PathBuf, File), S1SafeError> {
    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("measurement.tiff");
    let pid = std::process::id();

    for attempt in 0..64u32 {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temp_name = format!(".{file_name}.{pid}.{seq}.{attempt}.tmp");
        let temp_path = parent.join(temp_name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)
        {
            Ok(file) => return Ok((temp_path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(S1SafeError::io(
                    format!("create temp TIFF '{}'", temp_path.display()),
                    e,
                ));
            }
        }
    }

    Err(S1SafeError::io(
        "create unique temp TIFF",
        io::Error::new(io::ErrorKind::AlreadyExists, "exhausted temp file attempts"),
    ))
}

fn atomic_replace(temp_path: &Path, dest_path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        if dest_path.exists() {
            fs::remove_file(dest_path)?;
        }
    }
    fs::rename(temp_path, dest_path)
}
