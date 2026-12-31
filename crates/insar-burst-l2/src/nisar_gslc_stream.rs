//! Streaming `O(W)` NISAR L2 GSLC interferogram formation, ring-buffer boxcar
//! coherence, strip-based Baran-Goldstein filtering, and decimated WebMercator
//! preview rendering.
//!
//! Eliminates the monolithic `64_000_000`-pixel RAM ceiling (`NISAR_GSLC_OOM_GUARD`)
//! by streaming complex strips from either random-access binary files
//! (`FileSeekComplexReader`) or chunk-aligned HDF5 binary strip pipes
//! (`Hdf5StripStreamReader`), keeping Stage 1 resident memory strictly `O(W)`.

use std::collections::{BTreeMap, VecDeque};
use std::f32::consts::PI as PI_F32;
use std::f64::consts::{FRAC_PI_4, PI};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub use num_complex::Complex32;
use num_complex::Complex64;
use rayon::prelude::*;

use crate::error::BurstL2Error;
use crate::fft2d::fft_2d_inplace;
use crate::goldstein::GoldsteinConfig;
use crate::nisar_gslc::{wgs84_to_utm, GslcGridMeta, GslcOverlapWindow, MAX_GSLC_JSON_BYTES};
use crate::preview::{encode_rgba_png, oslo_rgb, twilight_shifted_rgb};
use crate::tiff_out::{
    ProjectedGeoTiffReader, StreamingProjectedGeoTiffWriter, StreamingTiffOptions,
};

/// Binary stream magic emitted by `nisar_gslc_extract.py --mode stream-strips`.
pub const HDF5_STRIP_STREAM_MAGIC: &[u8; 8] = b"EOGSLC01";
pub const FRAME_META_JSON: u8 = 0x01;
pub const FRAME_STRIP_COMPLEX64: u8 = 0x02;
pub const FRAME_EOF_OK: u8 = 0x03;
pub const FRAME_ERROR_JSON: u8 = 0xFF;

/// Maximum per-strip complex64 payload accepted from an HDF5 strip stream (`64 MiB`).
pub const MAX_STREAM_STRIP_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
/// Default Stage 1 input strip byte budget per reader (`16 MiB`, so master+secondary <= `32 MiB`).
pub const DEFAULT_STAGE1_STRIP_BYTES_PER_READER: usize = 16 * 1024 * 1024;
/// Maximum preview edge for decimated WebMercator PNG overlays (`<= 2048 px`).
pub const MAX_DECIMATED_PREVIEW_EDGE: usize = 2048;
/// Strict upper bound on combined RAM for the 3 f32 preview raster slabs (LOS, phase, coherence).
pub const PREVIEW_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
const PREVIEW_BYTES_PER_PIXEL_3_RASTERS: usize = 3 * std::mem::size_of::<f32>();
const PREVIEW_STRIPE_ROWS: usize = 256;

const SMOOTH_KERNEL: [f64; 5] = [0.2, 0.4, 0.6, 0.4, 0.2];
const SMOOTH_SUM: f64 = 2.0;
const SPEC_EPS: f64 = 1e-12;
const SMAX_FLOOR: f64 = 1e-15;

fn inv(msg: impl Into<String>) -> BurstL2Error {
    BurstL2Error::InvalidRequest(msg.into())
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), BurstL2Error> {
    if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(inv("NISAR_GSLC_CANCELLED: job cancelled by user"));
    }
    Ok(())
}

/// Abstract streaming/windowed reader for a pre-geocoded complex GSLC grid.
pub trait ComplexGridReader {
    fn meta(&self) -> &GslcGridMeta;

    /// Reads `nrows` rows starting at `row_start` and `ncols` columns starting at `col_start`
    /// into `out` (overwriting its contents to exact length `nrows * ncols`).
    fn read_window(
        &mut self,
        row_start: usize,
        nrows: usize,
        col_start: usize,
        ncols: usize,
        out: &mut Vec<Complex32>,
    ) -> Result<(), BurstL2Error>;
}

/// Random-access `seek`/`read_exact` complex64 reader backed by a regular on-disk
/// `complex_f32.bin` file. Never loads the full file into memory and has no 64M-pixel cap.
pub struct FileSeekComplexReader {
    meta: GslcGridMeta,
    file: File,
    row_scratch: Vec<u8>,
}

impl FileSeekComplexReader {
    /// Opens a staged `meta.json` + `complex_f32.bin` pair with strict symlink and exact-size checks.
    pub fn open(meta_json: &Path, complex_bin: &Path) -> Result<Self, BurstL2Error> {
        let meta = GslcGridMeta::load_from_json(meta_json)?;
        Self::open_with_meta(meta, complex_bin)
    }

    /// Opens `complex_bin` using already-loaded `GslcGridMeta` (no 64M-pixel limit).
    pub fn open_with_meta(meta: GslcGridMeta, complex_bin: &Path) -> Result<Self, BurstL2Error> {
        if meta.width == 0 || meta.height == 0 {
            return Err(inv("GSLC dimensions must be non-zero"));
        }
        let expected_bytes = (meta.width as u64)
            .checked_mul(meta.height as u64)
            .and_then(|px| px.checked_mul(8))
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GSLC complex_bin bytes".into()))?;
        let md = fs::symlink_metadata(complex_bin).map_err(|e| {
            BurstL2Error::io(
                format!("stat GSLC complex bin '{}'", complex_bin.display()),
                e,
            )
        })?;
        if md.file_type().is_symlink() || !md.file_type().is_file() {
            return Err(inv(format!(
                "GSLC complex bin '{}' must be a regular non-symlink file",
                complex_bin.display()
            )));
        }
        if md.len() != expected_bytes {
            return Err(inv(format!(
                "GSLC complex bin '{}' size {} bytes does not match expected {expected_bytes} bytes",
                complex_bin.display(),
                md.len()
            )));
        }
        let file = File::open(complex_bin).map_err(|e| {
            BurstL2Error::io(
                format!("open GSLC complex bin '{}'", complex_bin.display()),
                e,
            )
        })?;
        let row_bytes = meta
            .width
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("GSLC row bytes".into()))?;
        Ok(Self {
            meta,
            file,
            row_scratch: vec![0u8; row_bytes],
        })
    }
}

impl ComplexGridReader for FileSeekComplexReader {
    fn meta(&self) -> &GslcGridMeta {
        &self.meta
    }

    fn read_window(
        &mut self,
        row_start: usize,
        nrows: usize,
        col_start: usize,
        ncols: usize,
        out: &mut Vec<Complex32>,
    ) -> Result<(), BurstL2Error> {
        let row_end = row_start
            .checked_add(nrows)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("row_end".into()))?;
        let col_end = col_start
            .checked_add(ncols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("col_end".into()))?;
        if row_end > self.meta.height || col_end > self.meta.width {
            return Err(inv(format!(
                "GSLC read_window [{row_start}..{row_end}, {col_start}..{col_end}] out of bounds ({}x{})",
                self.meta.height, self.meta.width
            )));
        }
        let total = nrows
            .checked_mul(ncols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("window pixels".into()))?;
        out.clear();
        out.reserve(total);
        if total == 0 {
            return Ok(());
        }
        let read_bytes = ncols
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("window row bytes".into()))?;
        let row_stride_bytes = (self.meta.width as u64)
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("row stride bytes".into()))?;
        let col_off_bytes = (col_start as u64)
            .checked_mul(8)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("col offset bytes".into()))?;
        let scratch = &mut self.row_scratch[..read_bytes];
        for r in row_start..row_end {
            let offset = (r as u64)
                .checked_mul(row_stride_bytes)
                .and_then(|v| v.checked_add(col_off_bytes))
                .ok_or_else(|| BurstL2Error::ArithmeticOverflow("file seek offset".into()))?;
            self.file
                .seek(SeekFrom::Start(offset))
                .map_err(|e| BurstL2Error::io("seek GSLC complex bin", e))?;
            self.file
                .read_exact(scratch)
                .map_err(|e| BurstL2Error::io("read GSLC complex bin row", e))?;
            for &[b0, b1, b2, b3, b4, b5, b6, b7] in scratch.as_chunks::<8>().0 {
                let re = f32::from_le_bytes([b0, b1, b2, b3]);
                let im = f32::from_le_bytes([b4, b5, b6, b7]);
                out.push(Complex32::new(re, im));
            }
        }
        Ok(())
    }
}

/// In-memory `ComplexGridReader` adapter for unit tests and parity verification.
pub struct InMemoryComplexReader<'a> {
    meta: GslcGridMeta,
    data: &'a [Complex32],
}

impl<'a> InMemoryComplexReader<'a> {
    pub fn new(meta: GslcGridMeta, data: &'a [Complex32]) -> Result<Self, BurstL2Error> {
        let expected = meta
            .width
            .checked_mul(meta.height)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("in-memory GSLC pixels".into()))?;
        if data.len() != expected {
            return Err(inv(format!(
                "InMemoryComplexReader len {} != {}x{}",
                data.len(),
                meta.width,
                meta.height
            )));
        }
        Ok(Self { meta, data })
    }
}

impl ComplexGridReader for InMemoryComplexReader<'_> {
    fn meta(&self) -> &GslcGridMeta {
        &self.meta
    }

    fn read_window(
        &mut self,
        row_start: usize,
        nrows: usize,
        col_start: usize,
        ncols: usize,
        out: &mut Vec<Complex32>,
    ) -> Result<(), BurstL2Error> {
        let row_end = row_start
            .checked_add(nrows)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("row_end".into()))?;
        let col_end = col_start
            .checked_add(ncols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("col_end".into()))?;
        if row_end > self.meta.height || col_end > self.meta.width {
            return Err(inv("InMemoryComplexReader window out of bounds"));
        }
        let total = nrows
            .checked_mul(ncols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("window pixels".into()))?;
        out.clear();
        out.reserve(total);
        for r in row_start..row_end {
            let base = r * self.meta.width + col_start;
            out.extend_from_slice(&self.data[base..base + ncols]);
        }
        Ok(())
    }
}

/// Sequential chunk-aligned binary strip consumer speaking the `EOGSLC01` protocol
/// emitted by `nisar_gslc_extract.py --mode stream-strips`.
///
/// Buffers at most one strip (`<= 32 MiB`) at a time and validates strict sequential
/// row continuity, frame payload sizes, error frames (`0xFF`), and EOF totals (`0x03`).
pub struct Hdf5StripStreamReader<R: Read> {
    reader: R,
    meta: GslcGridMeta,
    buf_row_start: usize,
    buf_nrows: usize,
    buf_data: Vec<Complex32>,
    raw_scratch: Vec<u8>,
    next_stream_row: usize,
    total_streamed_bytes: u64,
    eof_verified: bool,
}

impl<R: Read> Hdf5StripStreamReader<R> {
    /// Reads and validates the `EOGSLC01` magic and `0x01` META_JSON header frame.
    pub fn open(mut reader: R) -> Result<Self, BurstL2Error> {
        let mut magic = [0u8; 8];
        reader
            .read_exact(&mut magic)
            .map_err(|e| BurstL2Error::io("read HDF5 strip stream magic", e))?;
        if &magic != HDF5_STRIP_STREAM_MAGIC {
            return Err(inv(
                "NISAR_GSLC_STREAM_PROTOCOL: invalid HDF5 strip stream magic header",
            ));
        }
        let mut fhdr = [0u8; 5];
        reader
            .read_exact(&mut fhdr)
            .map_err(|e| BurstL2Error::io("read HDF5 strip meta frame header", e))?;
        let ftype = fhdr[0];
        let payload_len = u32::from_le_bytes([fhdr[1], fhdr[2], fhdr[3], fhdr[4]]) as usize;
        if payload_len == 0 || (payload_len as u64) > MAX_GSLC_JSON_BYTES {
            return Err(inv(format!(
                "NISAR_GSLC_STREAM_PROTOCOL: invalid header JSON length {payload_len}"
            )));
        }
        let mut payload = vec![0u8; payload_len];
        reader
            .read_exact(&mut payload)
            .map_err(|e| BurstL2Error::io("read HDF5 strip meta JSON", e))?;
        if ftype == FRAME_ERROR_JSON {
            return Err(parse_stream_error_payload(&payload));
        }
        if ftype != FRAME_META_JSON {
            return Err(inv(format!(
                "NISAR_GSLC_STREAM_PROTOCOL: expected META_JSON frame (0x01), got {ftype:#04x}"
            )));
        }
        let meta: GslcGridMeta = serde_json::from_slice(&payload)
            .map_err(|e| inv(format!("NISAR_GSLC_INVALID_META: parse stream meta: {e}")))?;
        if meta.width == 0 || meta.height == 0 {
            return Err(inv(
                "NISAR_GSLC_INVALID_META: zero grid dimension in stream",
            ));
        }
        Ok(Self {
            reader,
            meta,
            buf_row_start: 0,
            buf_nrows: 0,
            buf_data: Vec::new(),
            raw_scratch: Vec::new(),
            next_stream_row: 0,
            total_streamed_bytes: 0,
            eof_verified: false,
        })
    }

    /// Consumes any remaining frames and verifies the terminal `0x03` EOF_OK frame.
    pub fn finish_and_verify_eof(&mut self) -> Result<(), BurstL2Error> {
        while !self.eof_verified {
            self.read_next_frame()?;
        }
        Ok(())
    }

    fn read_next_frame(&mut self) -> Result<bool, BurstL2Error> {
        if self.eof_verified {
            return Ok(false);
        }
        let mut tb = [0u8; 1];
        self.reader
            .read_exact(&mut tb)
            .map_err(|e| BurstL2Error::io("read HDF5 strip frame type", e))?;
        match tb[0] {
            FRAME_STRIP_COMPLEX64 => {
                let mut hdr = [0u8; 16];
                self.reader
                    .read_exact(&mut hdr)
                    .map_err(|e| BurstL2Error::io("read HDF5 strip header", e))?;
                let rel_row = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                let nrows = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
                let ncols = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
                let plen = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
                if rel_row != self.next_stream_row {
                    return Err(inv(format!(
                        "NISAR_GSLC_STREAM_PROTOCOL: non-sequential strip row {rel_row}, expected {}",
                        self.next_stream_row
                    )));
                }
                if ncols != self.meta.width || nrows == 0 {
                    return Err(inv(format!(
                        "NISAR_GSLC_STREAM_PROTOCOL: invalid strip dims {nrows}x{ncols} (expected width {})",
                        self.meta.width
                    )));
                }
                if rel_row.saturating_add(nrows) > self.meta.height {
                    return Err(inv(
                        "NISAR_GSLC_STREAM_PROTOCOL: strip rows exceed declared height",
                    ));
                }
                let expected_bytes = nrows
                    .checked_mul(ncols)
                    .and_then(|px| px.checked_mul(8))
                    .ok_or_else(|| BurstL2Error::ArithmeticOverflow("strip bytes".into()))?;
                if plen != expected_bytes || plen > MAX_STREAM_STRIP_PAYLOAD_BYTES {
                    return Err(inv(format!(
                        "NISAR_GSLC_STREAM_PROTOCOL: strip payload length {plen} invalid (expected {expected_bytes}, cap {MAX_STREAM_STRIP_PAYLOAD_BYTES})"
                    )));
                }
                self.raw_scratch.resize(plen, 0u8);
                self.reader
                    .read_exact(&mut self.raw_scratch)
                    .map_err(|e| BurstL2Error::io("read HDF5 strip payload", e))?;
                let px_count = nrows * ncols;
                self.buf_data.clear();
                self.buf_data.reserve(px_count);
                for &[b0, b1, b2, b3, b4, b5, b6, b7] in self.raw_scratch.as_chunks::<8>().0 {
                    let re = f32::from_le_bytes([b0, b1, b2, b3]);
                    let im = f32::from_le_bytes([b4, b5, b6, b7]);
                    self.buf_data.push(Complex32::new(re, im));
                }
                self.buf_row_start = rel_row;
                self.buf_nrows = nrows;
                self.next_stream_row = rel_row + nrows;
                self.total_streamed_bytes = self
                    .total_streamed_bytes
                    .checked_add(plen as u64)
                    .ok_or_else(|| BurstL2Error::ArithmeticOverflow("stream bytes".into()))?;
                Ok(true)
            }
            FRAME_EOF_OK => {
                let mut tail = [0u8; 12];
                self.reader
                    .read_exact(&mut tail)
                    .map_err(|e| BurstL2Error::io("read HDF5 strip EOF frame", e))?;
                let tot_rows = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) as usize;
                let tot_bytes = u64::from_le_bytes([
                    tail[4], tail[5], tail[6], tail[7], tail[8], tail[9], tail[10], tail[11],
                ]);
                let exp_bytes = (self.meta.width as u64)
                    .checked_mul(self.meta.height as u64)
                    .and_then(|v| v.checked_mul(8))
                    .ok_or_else(|| BurstL2Error::ArithmeticOverflow("EOF bytes".into()))?;
                if tot_rows != self.meta.height
                    || self.next_stream_row != self.meta.height
                    || tot_bytes != self.total_streamed_bytes
                    || tot_bytes != exp_bytes
                {
                    return Err(inv(format!(
                        "NISAR_GSLC_STREAM_PROTOCOL: EOF mismatch rows={tot_rows}/{} bytes={tot_bytes}/{exp_bytes}",
                        self.meta.height
                    )));
                }
                self.eof_verified = true;
                Ok(false)
            }
            FRAME_ERROR_JSON => {
                let mut lb = [0u8; 4];
                self.reader
                    .read_exact(&mut lb)
                    .map_err(|e| BurstL2Error::io("read HDF5 strip error len", e))?;
                let len = u32::from_le_bytes(lb) as usize;
                if len == 0 || (len as u64) > MAX_GSLC_JSON_BYTES {
                    return Err(inv(
                        "NISAR_GSLC_STREAM_PROTOCOL: invalid error frame length",
                    ));
                }
                let mut payload = vec![0u8; len];
                self.reader
                    .read_exact(&mut payload)
                    .map_err(|e| BurstL2Error::io("read HDF5 strip error payload", e))?;
                Err(parse_stream_error_payload(&payload))
            }
            other => Err(inv(format!(
                "NISAR_GSLC_STREAM_PROTOCOL: unexpected frame type {other:#04x}"
            ))),
        }
    }
}

fn parse_stream_error_payload(payload: &[u8]) -> BurstL2Error {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(payload) {
        let code = v["error_code"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("NISAR_GSLC_EXTRACT_FAILED");
        let msg = v["message"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("HDF5 strip stream error");
        return inv(format!("{code}: {msg}"));
    }
    inv("NISAR_GSLC_EXTRACT_FAILED: malformed error frame in HDF5 strip stream")
}

impl<R: Read> ComplexGridReader for Hdf5StripStreamReader<R> {
    fn meta(&self) -> &GslcGridMeta {
        &self.meta
    }

    fn read_window(
        &mut self,
        row_start: usize,
        nrows: usize,
        col_start: usize,
        ncols: usize,
        out: &mut Vec<Complex32>,
    ) -> Result<(), BurstL2Error> {
        let row_end = row_start
            .checked_add(nrows)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("row_end".into()))?;
        let col_end = col_start
            .checked_add(ncols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("col_end".into()))?;
        if row_end > self.meta.height || col_end > self.meta.width {
            return Err(inv(format!(
                "Hdf5StripStreamReader window [{row_start}..{row_end}, {col_start}..{col_end}] out of bounds ({}x{})",
                self.meta.height, self.meta.width
            )));
        }
        let total = nrows
            .checked_mul(ncols)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("window pixels".into()))?;
        out.clear();
        out.reserve(total);
        if total == 0 {
            return Ok(());
        }
        if self.buf_nrows > 0 && row_start < self.buf_row_start {
            return Err(inv(format!(
                "Hdf5StripStreamReader cannot seek backwards to row {row_start} (buffer starts at {})",
                self.buf_row_start
            )));
        }
        let mut cur_r = row_start;
        while cur_r < row_end {
            let buf_end = self.buf_row_start + self.buf_nrows;
            if self.buf_nrows == 0 || cur_r >= buf_end {
                let got_strip = self.read_next_frame()?;
                if !got_strip {
                    return Err(inv(format!(
                        "Hdf5StripStreamReader unexpected EOF before row {cur_r}"
                    )));
                }
                continue;
            }
            let take_end = row_end.min(buf_end);
            for r in cur_r..take_end {
                let local_r = r - self.buf_row_start;
                let base = local_r * self.meta.width + col_start;
                out.extend_from_slice(&self.buf_data[base..base + ncols]);
            }
            cur_r = take_end;
        }
        Ok(())
    }
}

/// Finalized single multilooked row emitted by [`StreamingCoherenceRing`].
pub struct EmittedIfgRow {
    pub row_index: usize,
    pub ml_c: Vec<Complex32>,
    pub wph: Vec<f32>,
    pub coh: Vec<f32>,
    pub amp_db: Vec<f32>,
}

struct RingSlot {
    row_index: usize,
    ml_c: Vec<Complex32>,
    wph: Vec<f32>,
    amp_db: Vec<f32>,
    row_ps: Vec<[f64; 4]>,
}

/// `O(W * coh_y)` sliding-window ring buffer for exact boxcar coherence computation.
///
/// Replaces the monolithic `32 B * W * H` 2D Summed Area Table with a sliding window
/// of `coh_y` 1D horizontal prefix-sum rows, preserving `< 1e-6` numerical parity
/// (typically `< 1e-14`) against exact SAT while dropping RAM from GBs to ~5 MiB.
pub struct StreamingCoherenceRing {
    width: usize,
    height: usize,
    hx: usize,
    hy: usize,
    slots: VecDeque<RingSlot>,
    pushed_rows: usize,
    emitted_rows: usize,
    valid_pixels: u64,
    coh_sum: f64,
    coh_count: u64,
}

impl StreamingCoherenceRing {
    pub fn new(
        width: usize,
        height: usize,
        coherence_window: [usize; 2],
    ) -> Result<Self, BurstL2Error> {
        if width == 0 || height == 0 {
            return Err(inv("StreamingCoherenceRing dimensions must be non-zero"));
        }
        if coherence_window[0] == 0
            || coherence_window[1] == 0
            || coherence_window[0].is_multiple_of(2)
            || coherence_window[1].is_multiple_of(2)
        {
            return Err(inv(format!(
                "coherence_window dimensions must be positive odd integers, got {coherence_window:?}"
            )));
        }
        let hy = coherence_window[1] / 2;
        Ok(Self {
            width,
            height,
            hx: coherence_window[0] / 2,
            hy,
            slots: VecDeque::with_capacity(coherence_window[1] + 2),
            pushed_rows: 0,
            emitted_rows: 0,
            valid_pixels: 0,
            coh_sum: 0.0,
            coh_count: 0,
        })
    }

    /// Computes one multilooked row from `my` full-resolution rows of master and secondary,
    /// pushes it into the ring buffer, and invokes `on_row` for every newly finalized row.
    #[allow(clippy::too_many_arguments)]
    pub fn push_full_res_strip<F>(
        &mut self,
        master_rows: &[Complex32],
        secondary_rows: &[Complex32],
        full_width: usize,
        ml_x: usize,
        ml_y: usize,
        mut on_row: F,
    ) -> Result<(), BurstL2Error>
    where
        F: FnMut(EmittedIfgRow) -> Result<(), BurstL2Error>,
    {
        if ml_x == 0 || ml_y == 0 {
            return Err(inv("multilook factors must be >= 1"));
        }
        if full_width < self.width.saturating_mul(ml_x) {
            return Err(inv("full_width smaller than multilooked width * ml_x"));
        }
        let row_chunk = full_width
            .checked_mul(ml_y)
            .ok_or_else(|| BurstL2Error::ArithmeticOverflow("ml strip pixels".into()))?;
        if master_rows.len() != secondary_rows.len() || !master_rows.len().is_multiple_of(row_chunk)
        {
            return Err(inv(
                "master/secondary strip lengths must match and be multiples of full_width * ml_y",
            ));
        }
        let n_ml_rows = master_rows.len() / row_chunk;
        for local_mr in 0..n_ml_rows {
            if self.pushed_rows >= self.height {
                return Err(inv("pushed more multilooked rows than declared height"));
            }
            let base_px = local_mr * row_chunk;
            let mut ml_c = vec![Complex32::default(); self.width];
            let mut wph = vec![f32::NAN; self.width];
            let mut amp_db = vec![f32::NAN; self.width];
            let mut row_ps = vec![[0.0f64; 4]; self.width + 1];
            let mut run = [0.0f64; 4];

            for mc in 0..self.width {
                let mut acc = [0.0f64; 4];
                let mut n = 0usize;
                for dr in 0..ml_y {
                    let row_off = base_px + dr * full_width + mc * ml_x;
                    for dc in 0..ml_x {
                        let z1 = master_rows[row_off + dc];
                        let z2 = secondary_rows[row_off + dc];
                        let (r1, i1, r2, i2) =
                            (z1.re as f64, z1.im as f64, z2.re as f64, z2.im as f64);
                        let p1 = r1 * r1 + i1 * i1;
                        let p2 = r2 * r2 + i2 * i2;
                        if p1.is_finite() && p2.is_finite() && p1 > 0.0 && p2 > 0.0 {
                            acc[0] += r1 * r2 + i1 * i2;
                            acc[1] += i1 * r2 - r1 * i2;
                            acc[2] += p1;
                            acc[3] += p2;
                            n += 1;
                        }
                    }
                }
                if n > 0 {
                    let den = (acc[2] * acc[3]).sqrt();
                    if den.is_finite() && den > 0.0 && acc[0].is_finite() && acc[1].is_finite() {
                        for j in 0..4 {
                            run[j] += acc[j];
                        }
                        if acc[0] * acc[0] + acc[1] * acc[1] > 0.0 {
                            ml_c[mc] = Complex32::new((acc[0] / den) as f32, (acc[1] / den) as f32);
                            wph[mc] = acc[1].atan2(acc[0]) as f32;
                            amp_db[mc] =
                                (10.0 * (0.5 * (acc[2] + acc[3]) / (n as f64)).log10()) as f32;
                            self.valid_pixels += 1;
                        }
                    }
                }
                row_ps[mc + 1] = run;
            }

            let row_index = self.pushed_rows;
            self.slots.push_back(RingSlot {
                row_index,
                ml_c,
                wph,
                amp_db,
                row_ps,
            });
            self.pushed_rows += 1;
            self.drain_ready(&mut on_row, false)?;
        }
        Ok(())
    }

    /// Flushes the final `hy` trailing rows at EOF and returns `(valid_ratio, mean_coherence)`.
    pub fn finish<F>(mut self, mut on_row: F) -> Result<(f64, f64), BurstL2Error>
    where
        F: FnMut(EmittedIfgRow) -> Result<(), BurstL2Error>,
    {
        if self.pushed_rows != self.height {
            return Err(inv(format!(
                "StreamingCoherenceRing finished early: pushed {} of {} rows",
                self.pushed_rows, self.height
            )));
        }
        self.drain_ready(&mut on_row, true)?;
        let tot = (self.width as u64)
            .saturating_mul(self.height as u64)
            .max(1);
        let valid_ratio = (self.valid_pixels as f64) / (tot as f64);
        let mean_coh = if self.coh_count > 0 {
            self.coh_sum / (self.coh_count as f64)
        } else {
            0.0
        };
        Ok((valid_ratio, mean_coh))
    }

    fn drain_ready<F>(&mut self, on_row: &mut F, flush_all: bool) -> Result<(), BurstL2Error>
    where
        F: FnMut(EmittedIfgRow) -> Result<(), BurstL2Error>,
    {
        while self.emitted_rows < self.height {
            let r = self.emitted_rows;
            let need_end = (r + self.hy + 1).min(self.height);
            if !flush_all && self.pushed_rows < need_end {
                break;
            }
            let r0 = r.saturating_sub(self.hy);
            let r1 = need_end;

            // Find index of row `r` inside `self.slots`.
            let front_idx = match self.slots.front() {
                Some(s) => s.row_index,
                None => return Err(inv("StreamingCoherenceRing empty unexpectedly")),
            };
            let target_pos = r.saturating_sub(front_idx);
            let slot_r0 = r0.saturating_sub(front_idx);
            let slot_r1 = r1.saturating_sub(front_idx);
            let mut coh = vec![f32::NAN; self.width];
            {
                let target_wph = &self.slots[target_pos].wph;
                for c in 0..self.width {
                    if !target_wph[c].is_finite() {
                        continue;
                    }
                    let c0 = c.saturating_sub(self.hx);
                    let c1 = (c + self.hx + 1).min(self.width);
                    let mut s = [0.0f64; 4];
                    for slot in self.slots.iter().take(slot_r1).skip(slot_r0) {
                        let ps = &slot.row_ps;
                        for j in 0..4 {
                            s[j] += ps[c1][j] - ps[c0][j];
                        }
                    }
                    let den = (s[2] * s[3]).sqrt();
                    if den > 1e-30 && den.is_finite() {
                        let g = (s[0].hypot(s[1]) / den).clamp(0.0, 1.0);
                        coh[c] = g as f32;
                        self.coh_sum += g;
                        self.coh_count += 1;
                    }
                }
            }

            let emitted = EmittedIfgRow {
                row_index: r,
                ml_c: std::mem::take(&mut self.slots[target_pos].ml_c),
                wph: std::mem::take(&mut self.slots[target_pos].wph),
                coh,
                amp_db: std::mem::take(&mut self.slots[target_pos].amp_db),
            };
            self.emitted_rows += 1;

            // Drop any leading row that can no longer fall inside [next_r - hy, ...).
            let next_keep_from = self.emitted_rows.saturating_sub(self.hy);
            while self
                .slots
                .front()
                .is_some_and(|slot| slot.row_index < next_keep_from)
            {
                let _ = self.slots.pop_front();
            }

            on_row(emitted)?;
        }
        Ok(())
    }
}

/// Sliding-window `O(W * 2 * patch_size)` Baran coherence-adaptive Goldstein filter.
///
/// Parallelizes horizontally across patch columns with `rayon`, blends overlapping
/// strips using modified Bartlett weights, and flushes finalized filtered phase rows
/// immediately so peak RAM stays `O(W * patch_size)` instead of `84 B * W * H`.
pub struct StreamingGoldsteinFilter {
    width: usize,
    height: usize,
    cfg: GoldsteinConfig,
    row_starts: Vec<usize>,
    col_starts: Vec<usize>,
    win2d: Vec<f64>,
    next_patch_idx: usize,
    in_base_row: usize,
    in_c: VecDeque<Vec<Complex32>>,
    in_coh: VecDeque<Vec<f32>>,
    in_valid: VecDeque<Vec<bool>>,
    acc_base_row: usize,
    acc_sum: VecDeque<Vec<Complex64>>,
    acc_wsum: VecDeque<Vec<f64>>,
    acc_orig: VecDeque<Vec<Complex32>>,
    acc_valid: VecDeque<Vec<bool>>,
    alpha_sum: f64,
    patch_count: usize,
}

impl StreamingGoldsteinFilter {
    pub fn new(width: usize, height: usize, cfg: GoldsteinConfig) -> Result<Self, BurstL2Error> {
        cfg.validate()?;
        let (row_starts, col_starts, win2d) = if cfg.enabled && width > 0 && height > 0 {
            let n = cfg.patch_size;
            let step = n - cfg.overlap;
            let w1 = modified_bartlett_1d(n);
            let mut w2 = vec![0.0f64; n * n];
            for r in 0..n {
                for c in 0..n {
                    w2[r * n + c] = w1[r] * w1[c];
                }
            }
            (
                build_patch_starts(height, n, step),
                build_patch_starts(width, n, step),
                w2,
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        let cap = if cfg.enabled { cfg.patch_size * 2 } else { 2 };
        Ok(Self {
            width,
            height,
            cfg,
            row_starts,
            col_starts,
            win2d,
            next_patch_idx: 0,
            in_base_row: 0,
            in_c: VecDeque::with_capacity(cap),
            in_coh: VecDeque::with_capacity(cap),
            in_valid: VecDeque::with_capacity(cap),
            acc_base_row: 0,
            acc_sum: VecDeque::with_capacity(cap),
            acc_wsum: VecDeque::with_capacity(cap),
            acc_orig: VecDeque::with_capacity(cap),
            acc_valid: VecDeque::with_capacity(cap),
            alpha_sum: 0.0,
            patch_count: 0,
        })
    }

    /// Pushes one multilooked row and flushes every finalized filtered-phase row to `on_row`.
    pub fn push_row<F>(
        &mut self,
        ml_c: Vec<Complex32>,
        coh: Vec<f32>,
        valid: Vec<bool>,
        cancel: Option<&AtomicBool>,
        mut on_row: F,
    ) -> Result<(), BurstL2Error>
    where
        F: FnMut(usize, Vec<f32>) -> Result<(), BurstL2Error>,
    {
        if ml_c.len() != self.width || coh.len() != self.width || valid.len() != self.width {
            return Err(inv("StreamingGoldsteinFilter row width mismatch"));
        }
        if !self.cfg.enabled {
            let row_idx = self.acc_base_row;
            self.acc_base_row += 1;
            let mut out = vec![f32::NAN; self.width];
            for c in 0..self.width {
                let z = ml_c[c];
                if valid[c] && z.re.is_finite() && z.im.is_finite() && (z.re != 0.0 || z.im != 0.0)
                {
                    out[c] = z.im.atan2(z.re);
                }
            }
            return on_row(row_idx, out);
        }

        let loaded_end = self.in_base_row + self.in_c.len();
        if loaded_end >= self.height {
            return Err(inv("StreamingGoldsteinFilter pushed beyond height"));
        }
        self.acc_orig.push_back(ml_c.clone());
        self.acc_valid.push_back(valid.clone());
        self.acc_sum
            .push_back(vec![Complex64::new(0.0, 0.0); self.width]);
        self.acc_wsum.push_back(vec![0.0f64; self.width]);
        self.in_c.push_back(ml_c);
        self.in_coh.push_back(coh);
        self.in_valid.push_back(valid);

        self.process_ready_patch_rows(cancel, &mut on_row)
    }

    /// Flushes any remaining rows and returns `(mean_alpha, patch_count)`.
    pub fn finish<F>(
        mut self,
        cancel: Option<&AtomicBool>,
        mut on_row: F,
    ) -> Result<(f64, usize), BurstL2Error>
    where
        F: FnMut(usize, Vec<f32>) -> Result<(), BurstL2Error>,
    {
        if !self.cfg.enabled {
            return Ok((0.0, 0));
        }
        self.process_ready_patch_rows(cancel, &mut on_row)?;
        if self.acc_base_row != self.height {
            return Err(inv(format!(
                "StreamingGoldsteinFilter finished with {} of {} rows emitted",
                self.acc_base_row, self.height
            )));
        }
        let mean_alpha = if self.patch_count > 0 {
            self.alpha_sum / (self.patch_count as f64)
        } else {
            0.0
        };
        Ok((mean_alpha, self.patch_count))
    }

    fn process_ready_patch_rows<F>(
        &mut self,
        cancel: Option<&AtomicBool>,
        on_row: &mut F,
    ) -> Result<(), BurstL2Error>
    where
        F: FnMut(usize, Vec<f32>) -> Result<(), BurstL2Error>,
    {
        let n = self.cfg.patch_size;
        while self.next_patch_idx < self.row_starts.len() {
            let r0 = self.row_starts[self.next_patch_idx];
            let need_end = (r0 + n).min(self.height);
            let loaded_end = self.in_base_row + self.in_c.len();
            if loaded_end < need_end {
                break;
            }
            check_cancelled(cancel)?;
            let band_h = need_end - r0;
            let local_in_r0 = r0.saturating_sub(self.in_base_row);
            // Borrow contiguous slice views of the `band_h` input rows for horizontal rayon.
            let c_rows: Vec<&[Complex32]> = (0..band_h)
                .map(|dr| self.in_c[local_in_r0 + dr].as_slice())
                .collect();
            let coh_rows: Vec<&[f32]> = (0..band_h)
                .map(|dr| self.in_coh[local_in_r0 + dr].as_slice())
                .collect();
            let valid_rows: Vec<&[bool]> = (0..band_h)
                .map(|dr| self.in_valid[local_in_r0 + dr].as_slice())
                .collect();

            let cfg = self.cfg;
            let width = self.width;
            let col_results: Result<Vec<Option<FilteredPatchCol>>, BurstL2Error> = self
                .col_starts
                .par_iter()
                .map(|&c0| {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err(inv("NISAR_GSLC_CANCELLED: job cancelled by user"));
                    }
                    filter_single_goldstein_patch(
                        band_h,
                        width,
                        c0,
                        &c_rows,
                        &coh_rows,
                        &valid_rows,
                        &cfg,
                    )
                })
                .collect();
            let col_results = col_results?;

            // Deterministic horizontal accumulation in `col_starts` order.
            let acc_offset = r0.saturating_sub(self.acc_base_row);
            for item in col_results.into_iter().flatten() {
                let FilteredPatchCol { c0, patch, alpha } = item;
                if let Some(a) = alpha {
                    self.alpha_sum += a;
                    self.patch_count += 1;
                }
                let cols_write = n.min(self.width.saturating_sub(c0));
                for pr in 0..band_h {
                    let dst_acc = &mut self.acc_sum[acc_offset + pr];
                    let dst_w = &mut self.acc_wsum[acc_offset + pr];
                    let src_base = pr * n;
                    for pc in 0..cols_write {
                        let w = self.win2d[src_base + pc];
                        dst_acc[c0 + pc] += patch[src_base + pc] * w;
                        dst_w[c0 + pc] += w;
                    }
                }
            }

            self.next_patch_idx += 1;
            let ready_until = if self.next_patch_idx < self.row_starts.len() {
                self.row_starts[self.next_patch_idx]
            } else {
                self.height
            };

            // Drop input rows `< ready_until` (never needed by future patch rows).
            while self.in_base_row < ready_until && !self.in_c.is_empty() {
                let _ = self.in_c.pop_front();
                let _ = self.in_coh.pop_front();
                let _ = self.in_valid.pop_front();
                self.in_base_row += 1;
            }

            // Finalize and emit output rows `< ready_until`.
            while self.acc_base_row < ready_until {
                let row_idx = self.acc_base_row;
                let (Some(acc_row), Some(w_row), Some(orig_row), Some(val_row)) = (
                    self.acc_sum.pop_front(),
                    self.acc_wsum.pop_front(),
                    self.acc_orig.pop_front(),
                    self.acc_valid.pop_front(),
                ) else {
                    return Err(inv("StreamingGoldsteinFilter accumulator underflow"));
                };
                self.acc_base_row += 1;
                let mut phase_row = vec![f32::NAN; self.width];
                for c in 0..self.width {
                    if !val_row[c] {
                        continue;
                    }
                    let w = w_row[c];
                    let z = if w > 0.0 {
                        let cf = acc_row[c] / w;
                        Complex32::new(cf.re as f32, cf.im as f32)
                    } else {
                        orig_row[c]
                    };
                    if z.re.is_finite() && z.im.is_finite() && (z.re != 0.0 || z.im != 0.0) {
                        phase_row[c] = z.im.atan2(z.re);
                    }
                }
                on_row(row_idx, phase_row)?;
            }
        }
        Ok(())
    }
}

struct FilteredPatchCol {
    c0: usize,
    patch: Vec<Complex64>,
    alpha: Option<f64>,
}

struct BilinearCoord {
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
    wt: [f64; 4],
}

fn filter_single_goldstein_patch(
    band_h: usize,
    width: usize,
    c0: usize,
    c_rows: &[&[Complex32]],
    coh_rows: &[&[f32]],
    valid_rows: &[&[bool]],
    cfg: &GoldsteinConfig,
) -> Result<Option<FilteredPatchCol>, BurstL2Error> {
    let n = cfg.patch_size;
    let mut patch = vec![Complex64::new(0.0, 0.0); n * n];
    let mut valid_n = 0usize;
    let mut coh_sum = 0.0f64;
    let cols_write = n.min(width.saturating_sub(c0));
    for pr in 0..band_h {
        let crow = c_rows[pr];
        let coh_row = coh_rows[pr];
        let vrow = valid_rows[pr];
        let dst_row = pr * n;
        for pc in 0..cols_write {
            let gc = c0 + pc;
            let z = crow[gc];
            if vrow[gc] && z.re.is_finite() && z.im.is_finite() {
                patch[dst_row + pc] = Complex64::new(z.re as f64, z.im as f64);
                let coh = coh_row[gc];
                if coh.is_finite() {
                    coh_sum += (coh as f64).clamp(0.0, 1.0);
                }
                valid_n += 1;
            }
        }
    }
    if valid_n < 4 {
        return Ok(None);
    }
    let mean_coh = coh_sum / (valid_n as f64);
    let alpha = match cfg.alpha_override {
        Some(a) => a.clamp(0.0, 1.0),
        None => (1.0 - mean_coh).clamp(cfg.alpha_min, cfg.alpha_max),
    };
    let orig_ok = if alpha > 0.0 {
        let patch_backup = patch.clone();
        fft_2d_inplace(&mut patch, n, false)?;
        let mut amp = vec![0.0f64; n * n];
        for i in 0..(n * n) {
            amp[i] = patch[i].norm();
        }
        let mut smooth_row = vec![0.0f64; n * n];
        for u in 0..n {
            let base = u * n;
            for v in 0..n {
                let mut s = 0.0f64;
                for (ki, &w) in SMOOTH_KERNEL.iter().enumerate() {
                    let vv = (v + n + ki - 2) % n;
                    s += w * amp[base + vv];
                }
                smooth_row[base + v] = s / SMOOTH_SUM;
            }
        }
        let mut smooth = vec![0.0f64; n * n];
        let mut s_max = 0.0f64;
        for u in 0..n {
            for v in 0..n {
                let mut s = 0.0f64;
                for (ki, &w) in SMOOTH_KERNEL.iter().enumerate() {
                    let uu = (u + n + ki - 2) % n;
                    s += w * smooth_row[uu * n + v];
                }
                let val = s / SMOOTH_SUM;
                smooth[u * n + v] = val;
                if val > s_max {
                    s_max = val;
                }
            }
        }
        if s_max > SMAX_FLOOR {
            let inv_smax = 1.0 / s_max;
            for i in 0..(n * n) {
                let s_tilde = smooth[i] * inv_smax;
                let h = (s_tilde + SPEC_EPS).powf(alpha);
                patch[i] *= h;
            }
            fft_2d_inplace(&mut patch, n, true)?;
            true
        } else {
            patch.copy_from_slice(&patch_backup);
            false
        }
    } else {
        true
    };
    Ok(Some(FilteredPatchCol {
        c0,
        patch,
        alpha: orig_ok.then_some(alpha),
    }))
}

fn modified_bartlett_1d(n: usize) -> Vec<f64> {
    let nf = n as f64;
    (0..n)
        .map(|k| 1.0 - ((2 * k + 1) as f64 - nf).abs() / nf)
        .collect()
}

fn build_patch_starts(len: usize, patch: usize, step: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    let mut starts = Vec::new();
    let mut s = 0usize;
    while s < len {
        starts.push(s);
        if s + patch >= len {
            break;
        }
        s += step;
    }
    starts
}

/// Summary returned by [`stream_stage1_ifg_and_goldstein`].
#[derive(Debug, Clone)]
pub struct Stage1StreamSummary {
    pub width: usize,
    pub height: usize,
    pub valid_pixel_ratio: f64,
    pub mean_coherence: f64,
    pub goldstein_mean_alpha: f64,
    pub goldstein_patch_count: usize,
    pub any_bigtiff: bool,
    /// Inline SHA-256 of the pixel payload used as Phase Unwrap input (`filtered_phase` or `wrapped_phase`).
    pub phase_for_unwrap_sha256: String,
    /// Inline SHA-256 of the `coherence_utm.tif` pixel payload.
    pub coherence_sha256: String,
}

/// Output paths written directly during Stage 1 streaming interferogram formation.
pub struct Stage1OutputPaths<'a> {
    pub wrapped_phase_tif: &'a Path,
    pub coherence_tif: &'a Path,
    pub amplitude_db_tif: &'a Path,
    pub filtered_phase_tif: Option<&'a Path>,
}

/// Executes Stage 1 end-to-end in `O(W)` RAM: streams strips from `master` and `secondary`
/// readers over `ov`, computes multilooked interferogram + ring-buffer boxcar coherence +
/// optional strip Goldstein filter, and streams directly into projected GeoTIFF/BigTIFFs.
#[allow(clippy::too_many_arguments)]
pub fn stream_stage1_ifg_and_goldstein(
    master: &mut dyn ComplexGridReader,
    secondary: &mut dyn ComplexGridReader,
    ov: GslcOverlapWindow,
    multilook_x: usize,
    multilook_y: usize,
    coherence_window: [usize; 2],
    goldstein: GoldsteinConfig,
    out_paths: &Stage1OutputPaths<'_>,
    tiff_opts: StreamingTiffOptions,
    cancel: Option<&AtomicBool>,
) -> Result<Stage1StreamSummary, BurstL2Error> {
    if multilook_x == 0 || multilook_y == 0 {
        return Err(inv("multilook_x and multilook_y must be >= 1"));
    }
    goldstein.validate()?;
    let ow = ov.width / multilook_x;
    let oh = ov.height / multilook_y;
    if ow == 0 || oh == 0 {
        return Err(inv("multilooked overlap dimensions must be >= 1"));
    }
    let sc_x = ov.dx * (multilook_x as f64);
    let sc_y = ov.dy_abs * (multilook_y as f64);

    let mut wph_writer = StreamingProjectedGeoTiffWriter::create_float32(
        out_paths.wrapped_phase_tif,
        ow,
        oh,
        ov.epsg,
        ov.origin_x,
        ov.origin_y,
        sc_x,
        sc_y,
        tiff_opts,
    )?;
    let mut coh_writer = StreamingProjectedGeoTiffWriter::create_float32(
        out_paths.coherence_tif,
        ow,
        oh,
        ov.epsg,
        ov.origin_x,
        ov.origin_y,
        sc_x,
        sc_y,
        tiff_opts,
    )?;
    let mut amp_writer = StreamingProjectedGeoTiffWriter::create_float32(
        out_paths.amplitude_db_tif,
        ow,
        oh,
        ov.epsg,
        ov.origin_x,
        ov.origin_y,
        sc_x,
        sc_y,
        tiff_opts,
    )?;
    let mut filt_writer = match (goldstein.enabled, out_paths.filtered_phase_tif) {
        (true, Some(p)) => Some(StreamingProjectedGeoTiffWriter::create_float32(
            p,
            ow,
            oh,
            ov.epsg,
            ov.origin_x,
            ov.origin_y,
            sc_x,
            sc_y,
            tiff_opts,
        )?),
        _ => None,
    };

    let mut ring = StreamingCoherenceRing::new(ow, oh, coherence_window)?;
    let mut gold = if goldstein.enabled && filt_writer.is_some() {
        Some(StreamingGoldsteinFilter::new(ow, oh, goldstein)?)
    } else {
        None
    };

    // Choose strip height in multilooked rows so each reader buffer stays <= 16 MiB.
    let bytes_per_ml_row = ov
        .width
        .saturating_mul(multilook_y)
        .saturating_mul(8)
        .max(1);
    let strip_ml_rows = (DEFAULT_STAGE1_STRIP_BYTES_PER_READER / bytes_per_ml_row)
        .clamp(1, 256)
        .min(oh);

    let mut m_buf = Vec::new();
    let mut s_buf = Vec::new();
    let used_full_width = ow * multilook_x;

    let mut mr = 0usize;
    while mr < oh {
        check_cancelled(cancel)?;
        let batch_ml = strip_ml_rows.min(oh - mr);
        let full_nrows = batch_ml * multilook_y;
        let m_row_start = ov.master_row_offset + mr * multilook_y;
        let s_row_start = ov.secondary_row_offset + mr * multilook_y;

        master.read_window(
            m_row_start,
            full_nrows,
            ov.master_col_offset,
            used_full_width,
            &mut m_buf,
        )?;
        secondary.read_window(
            s_row_start,
            full_nrows,
            ov.secondary_col_offset,
            used_full_width,
            &mut s_buf,
        )?;

        ring.push_full_res_strip(
            &m_buf,
            &s_buf,
            used_full_width,
            multilook_x,
            multilook_y,
            |emitted| {
                wph_writer.write_f32_rows(&emitted.wph)?;
                coh_writer.write_f32_rows(&emitted.coh)?;
                amp_writer.write_f32_rows(&emitted.amp_db)?;
                if let (Some(ref mut gf), Some(ref mut fw)) = (&mut gold, &mut filt_writer) {
                    let valid: Vec<bool> = emitted.wph.iter().map(|v| v.is_finite()).collect();
                    gf.push_row(emitted.ml_c, emitted.coh, valid, cancel, |_r, prow| {
                        fw.write_f32_rows(&prow)
                    })?;
                }
                Ok(())
            },
        )?;
        mr += batch_ml;
    }

    let (valid_pixel_ratio, mean_coherence) = ring.finish(|emitted| {
        wph_writer.write_f32_rows(&emitted.wph)?;
        coh_writer.write_f32_rows(&emitted.coh)?;
        amp_writer.write_f32_rows(&emitted.amp_db)?;
        if let (Some(ref mut gf), Some(ref mut fw)) = (&mut gold, &mut filt_writer) {
            let valid: Vec<bool> = emitted.wph.iter().map(|v| v.is_finite()).collect();
            gf.push_row(emitted.ml_c, emitted.coh, valid, cancel, |_r, prow| {
                fw.write_f32_rows(&prow)
            })?;
        }
        Ok(())
    })?;

    let (goldstein_mean_alpha, goldstein_patch_count) =
        if let (Some(gf), Some(ref mut fw)) = (gold, &mut filt_writer) {
            gf.finish(cancel, |_r, prow| fw.write_f32_rows(&prow))?
        } else {
            (0.0, 0)
        };

    let s_wph = wph_writer.finish()?;
    let s_coh = coh_writer.finish()?;
    let s_amp = amp_writer.finish()?;
    let s_filt = match filt_writer {
        Some(fw) => Some(fw.finish()?),
        None => None,
    };
    let any_bigtiff = s_wph.is_bigtiff
        || s_coh.is_bigtiff
        || s_amp.is_bigtiff
        || s_filt.as_ref().is_some_and(|s| s.is_bigtiff);
    let phase_for_unwrap_sha256 = s_filt
        .as_ref()
        .map(|s| s.payload_sha256.clone())
        .unwrap_or_else(|| s_wph.payload_sha256.clone());

    Ok(Stage1StreamSummary {
        width: ow,
        height: oh,
        valid_pixel_ratio,
        mean_coherence,
        goldstein_mean_alpha,
        goldstein_patch_count,
        any_bigtiff,
        phase_for_unwrap_sha256,
        coherence_sha256: s_coh.payload_sha256,
    })
}

#[derive(Debug, Clone, Copy)]
struct PreviewGridGeometry {
    epsg: u32,
    origin_x: f64,
    origin_y: f64,
    pixel_scale_m: [f64; 2],
    w: usize,
    h: usize,
    pw: usize,
    ph: usize,
    west: f64,
    lon_span: f64,
    y_max: f64,
    y_span: f64,
}

#[derive(Debug, Clone)]
struct PreviewBandBucket {
    min_r0: usize,
    max_r1: usize,
    pixels: Vec<(u16, u16)>,
}

#[derive(Debug, Clone, Copy, Default)]
struct PreviewCacheStats {
    max_band_rows_loaded: usize,
    max_cache_bytes: usize,
    band_reads: usize,
}

/// Computes the strict maximum source-row slab height allowed under `max_cache_bytes`
/// across all 3 `f32` preview rasters (LOS, phase, coherence = 12 bytes/pixel).
///
/// Never expands to a skewed preview row's `need_r1 - need_r0` span; bilinear sampling
/// only requires `>= 2` adjacent source rows `(r0, r1 = r0 + 1)`.
pub(crate) fn compute_preview_band_rows(
    width: usize,
    height: usize,
    max_cache_bytes: usize,
) -> usize {
    if height <= 1 {
        return height.max(1);
    }
    let row_bytes = width
        .saturating_mul(PREVIEW_BYTES_PER_PIXEL_3_RASTERS)
        .max(1);
    let budget_rows = max_cache_bytes / row_bytes;
    budget_rows.max(2).min(height)
}

#[inline]
fn preview_pixel_bilinear_coord(
    geom: &PreviewGridGeometry,
    lat: f64,
    px: usize,
) -> Option<BilinearCoord> {
    let lon = geom.west + ((px as f64) + 0.5) / (geom.pw as f64) * geom.lon_span;
    let (e, n_m) = wgs84_to_utm(geom.epsg, lat, lon).ok()?;
    let max_c = (geom.w.saturating_sub(1)) as f64;
    let max_r = (geom.h.saturating_sub(1)) as f64;
    let fc = (e - geom.origin_x) / geom.pixel_scale_m[0] - 0.5;
    let fr = (geom.origin_y - n_m) / geom.pixel_scale_m[1] - 0.5;
    if fc < 0.0 || fr < 0.0 || fc > max_c || fr > max_r {
        return None;
    }
    let c0 = (fc.floor() as usize).min(geom.w - 1);
    let r0 = (fr.floor() as usize).min(geom.h - 1);
    let c1 = (c0 + 1).min(geom.w - 1);
    let r1 = (r0 + 1).min(geom.h - 1);
    let tx = (fc - c0 as f64).clamp(0.0, 1.0);
    let ty = (fr - r0 as f64).clamp(0.0, 1.0);
    let wt = [
        (1.0 - tx) * (1.0 - ty),
        tx * (1.0 - ty),
        (1.0 - tx) * ty,
        tx * ty,
    ];
    Some(BilinearCoord { r0, r1, c0, c1, wt })
}

/// Buckets preview pixels in `py0..py1` by source-row band of height `<= band_rows` so
/// every loaded GeoTIFF window stays strictly within the cache budget even under extreme
/// high-latitude UTM->WebMercator projection skew.
fn plan_preview_stripe_bands(
    geom: &PreviewGridGeometry,
    py0: usize,
    py1: usize,
    band_rows: usize,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<f64>, BTreeMap<usize, PreviewBandBucket>), BurstL2Error> {
    let band_step = if geom.h <= band_rows {
        geom.h.max(1)
    } else {
        (band_rows - 1).max(1)
    };
    let mut lats = Vec::with_capacity(py1.saturating_sub(py0));
    let mut buckets: BTreeMap<usize, PreviewBandBucket> = BTreeMap::new();
    for py in py0..py1 {
        if py % 32 == 0 {
            check_cancelled(cancel)?;
        }
        let ym = geom.y_max - ((py as f64) + 0.5) / (geom.ph as f64) * geom.y_span;
        let lat = (2.0 * ym.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
        lats.push(lat);
        for px in 0..geom.pw {
            let Some(coord) = preview_pixel_bilinear_coord(geom, lat, px) else {
                continue;
            };
            let b = coord.r0 / band_step;
            let entry = buckets.entry(b).or_insert_with(|| PreviewBandBucket {
                min_r0: coord.r0,
                max_r1: coord.r1,
                pixels: Vec::new(),
            });
            entry.min_r0 = entry.min_r0.min(coord.r0);
            entry.max_r1 = entry.max_r1.max(coord.r1);
            entry.pixels.push((py as u16, px as u16));
        }
    }
    Ok((lats, buckets))
}

/// Renders decimated (`<= 2048 px` max edge) transparent WebMercator RGBA PNG overlays
/// (`los_displacement_map_3857.png`, `wrapped_phase_map_3857.png`, `coherence_map_3857.png`)
/// directly from on-disk UTM GeoTIFF/BigTIFF rasters without allocating any full-resolution
/// WGS84 resampled raster in memory.
#[allow(clippy::too_many_arguments)]
pub fn write_decimated_utm_mercator_pngs(
    out_dir: &Path,
    epsg: u32,
    origin_x: f64,
    origin_y: f64,
    pixel_scale_m: [f64; 2],
    wgs84_bbox: [f64; 4],
    los_utm_tif: &Path,
    phase_utm_tif: &Path,
    coh_utm_tif: &Path,
    los_clip_abs_mm: f64,
    cancel: Option<&AtomicBool>,
) -> Result<(), BurstL2Error> {
    let _ = write_decimated_utm_mercator_pngs_with_budget(
        out_dir,
        epsg,
        origin_x,
        origin_y,
        pixel_scale_m,
        wgs84_bbox,
        los_utm_tif,
        phase_utm_tif,
        coh_utm_tif,
        los_clip_abs_mm,
        PREVIEW_CACHE_MAX_BYTES,
        cancel,
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn write_decimated_utm_mercator_pngs_with_budget(
    out_dir: &Path,
    epsg: u32,
    origin_x: f64,
    origin_y: f64,
    pixel_scale_m: [f64; 2],
    wgs84_bbox: [f64; 4],
    los_utm_tif: &Path,
    phase_utm_tif: &Path,
    coh_utm_tif: &Path,
    los_clip_abs_mm: f64,
    max_cache_bytes: usize,
    cancel: Option<&AtomicBool>,
) -> Result<PreviewCacheStats, BurstL2Error> {
    let mut r_los = ProjectedGeoTiffReader::open(los_utm_tif)?;
    let mut r_phase = ProjectedGeoTiffReader::open(phase_utm_tif)?;
    let mut r_coh = ProjectedGeoTiffReader::open(coh_utm_tif)?;
    let (w, h) = (r_los.width(), r_los.height());
    if (r_phase.width(), r_phase.height()) != (w, h) || (r_coh.width(), r_coh.height()) != (w, h) {
        return Err(inv(
            "decimated preview input GeoTIFF dimensions do not match",
        ));
    }

    let (pw, ph) = overlay_dims(w, h, MAX_DECIMATED_PREVIEW_EDGE);
    let [west, south, east, north] = wgs84_bbox;
    let y_min = mercator_y(south);
    let y_max = mercator_y(north);
    let y_span = (y_max - y_min).max(1e-12);
    let lon_span = (east - west).max(1e-12);
    let geom = PreviewGridGeometry {
        epsg,
        origin_x,
        origin_y,
        pixel_scale_m,
        w,
        h,
        pw,
        ph,
        west,
        lon_span,
        y_max,
        y_span,
    };

    let bound = if los_clip_abs_mm.is_finite() && los_clip_abs_mm > 1e-6 {
        los_clip_abs_mm
    } else {
        2.0
    };
    let los_stretch = insar_colormap::ZeroAnchoredStretch::symmetric(bound);

    let mut rgba_los = vec![0u8; pw * ph * 4];
    let mut rgba_phase = vec![0u8; pw * ph * 4];
    let mut rgba_coh = vec![0u8; pw * ph * 4];

    let band_rows = compute_preview_band_rows(w, h, max_cache_bytes);
    let mut cache_r0 = usize::MAX;
    let mut cache_r1 = 0usize;
    let mut cache_los: Vec<f32> = Vec::new();
    let mut cache_phase: Vec<f32> = Vec::new();
    let mut cache_coh: Vec<f32> = Vec::new();
    let mut stats = PreviewCacheStats::default();

    let mut py0 = 0usize;
    while py0 < ph {
        let py1 = (py0 + PREVIEW_STRIPE_ROWS).min(ph);
        let (lats, buckets) = plan_preview_stripe_bands(&geom, py0, py1, band_rows, cancel)?;

        for bucket in buckets.into_values() {
            check_cancelled(cancel)?;
            let load_r0 = bucket.min_r0;
            let load_r1 = (bucket.max_r1 + 1).min(h);
            if load_r0 >= load_r1 {
                continue;
            }
            if load_r0 < cache_r0 || load_r1 > cache_r1 {
                // Release old slabs before reading the new band so peak slab RAM never doubles.
                cache_los.clear();
                cache_los.shrink_to_fit();
                cache_phase.clear();
                cache_phase.shrink_to_fit();
                cache_coh.clear();
                cache_coh.shrink_to_fit();
                cache_los = r_los.read_f32_window(load_r0, load_r1, 0, w)?;
                cache_phase = r_phase.read_f32_window(load_r0, load_r1, 0, w)?;
                cache_coh = r_coh.read_f32_window(load_r0, load_r1, 0, w)?;
                cache_r0 = load_r0;
                cache_r1 = load_r1;
                let n_rows = load_r1 - load_r0;
                stats.max_band_rows_loaded = stats.max_band_rows_loaded.max(n_rows);
                stats.max_cache_bytes = stats.max_cache_bytes.max(
                    n_rows
                        .saturating_mul(w)
                        .saturating_mul(PREVIEW_BYTES_PER_PIXEL_3_RASTERS),
                );
                stats.band_reads += 1;
            }

            for (py_u16, px_u16) in bucket.pixels {
                let py = py_u16 as usize;
                let px = px_u16 as usize;
                let Some(BilinearCoord { r0, r1, c0, c1, wt }) =
                    preview_pixel_bilinear_coord(&geom, lats[py - py0], px)
                else {
                    continue;
                };
                let lr0 = r0 - cache_r0;
                let lr1 = r1 - cache_r0;
                let idx = (py * pw + px) * 4;

                let v_los = bilinear_scalar_local(&cache_los, w, lr0, lr1, c0, c1, wt);
                if v_los.is_finite() {
                    let u = los_stretch.normalize(f64::from(v_los));
                    let [r, g, b] = insar_colormap::sample_rgb("roma", u);
                    rgba_los[idx] = r;
                    rgba_los[idx + 1] = g;
                    rgba_los[idx + 2] = b;
                    rgba_los[idx + 3] = 255;
                }

                let v_phase = bilinear_phase_local(&cache_phase, w, lr0, lr1, c0, c1, wt);
                if v_phase.is_finite() {
                    let t = ((v_phase + PI_F32) / (2.0 * PI_F32)).rem_euclid(1.0);
                    let [r, g, b] = twilight_shifted_rgb(t);
                    rgba_phase[idx] = r;
                    rgba_phase[idx + 1] = g;
                    rgba_phase[idx + 2] = b;
                    rgba_phase[idx + 3] = 255;
                }

                let v_coh = bilinear_scalar_local(&cache_coh, w, lr0, lr1, c0, c1, wt);
                if v_coh.is_finite() {
                    let [r, g, b] = oslo_rgb(v_coh.clamp(0.0, 1.0));
                    rgba_coh[idx] = r;
                    rgba_coh[idx + 1] = g;
                    rgba_coh[idx + 2] = b;
                    rgba_coh[idx + 3] = 255;
                }
            }
        }
        py0 = py1;
    }

    encode_rgba_png(
        &out_dir.join("los_displacement_map_3857.png"),
        pw,
        ph,
        &rgba_los,
    )?;
    encode_rgba_png(
        &out_dir.join("wrapped_phase_map_3857.png"),
        pw,
        ph,
        &rgba_phase,
    )?;
    encode_rgba_png(&out_dir.join("coherence_map_3857.png"), pw, ph, &rgba_coh)?;
    Ok(stats)
}

fn bilinear_scalar_local(
    buf: &[f32],
    w: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
    wt: [f64; 4],
) -> f32 {
    let vals = [
        buf[r0 * w + c0],
        buf[r0 * w + c1],
        buf[r1 * w + c0],
        buf[r1 * w + c1],
    ];
    let (mut sum, mut wsum) = (0.0f64, 0.0f64);
    for (v, k) in vals.into_iter().zip(wt) {
        if v.is_finite() && k > 0.0 {
            sum += (v as f64) * k;
            wsum += k;
        }
    }
    if wsum > 0.0 {
        (sum / wsum) as f32
    } else {
        f32::NAN
    }
}

fn bilinear_phase_local(
    buf: &[f32],
    w: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
    wt: [f64; 4],
) -> f32 {
    let vals = [
        buf[r0 * w + c0],
        buf[r0 * w + c1],
        buf[r1 * w + c0],
        buf[r1 * w + c1],
    ];
    let (mut sc, mut ss, mut wsum) = (0.0f64, 0.0f64, 0.0f64);
    for (v, k) in vals.into_iter().zip(wt) {
        if v.is_finite() && k > 0.0 {
            let (sv, cv) = (v as f64).sin_cos();
            sc += cv * k;
            ss += sv * k;
            wsum += k;
        }
    }
    if wsum > 0.0 && (sc * sc + ss * ss) > 0.0 {
        ss.atan2(sc) as f32
    } else {
        f32::NAN
    }
}

fn mercator_y(lat_deg: f64) -> f64 {
    let lat = lat_deg.clamp(-85.051_129, 85.051_129) * (PI / 180.0);
    (FRAC_PI_4 + 0.5 * lat).tan().ln()
}

fn overlay_dims(width: usize, height: usize, max_edge: usize) -> (usize, usize) {
    let m = width.max(height);
    if m <= max_edge {
        return (width.max(1), height.max(1));
    }
    let scale = (max_edge as f64) / (m as f64);
    (
        ((width as f64) * scale).round().max(1.0) as usize,
        ((height as f64) * scale).round().max(1.0) as usize,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goldstein::apply_goldstein_filter;
    use crate::nisar_gslc::compute_ifg_reference_for_parity;
    use std::io::Cursor;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_meta(w: usize, h: usize, acq: &str) -> GslcGridMeta {
        serde_json::from_str(&format!(
            r#"{{"epsg":32645,"origin_x":500000,"origin_y":3400000,"dx":20,"dy":-20,"width":{w},"height":{h},"pass_direction":"ASCENDING","track":128,"frame":42,"frequency":"A","polarization":"HH","acq_time_utc":"{acq}","incidence_deg":38,"heading_deg":-12}}"#
        ))
        .unwrap()
    }

    fn synth_complex_pair(w: usize, h: usize) -> (Vec<Complex32>, Vec<Complex32>) {
        let mut st = 0x1234_5678_9abc_def0u64;
        let mut next_u = || {
            st = st
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((st >> 11) as f64 / ((1u64 << 53) as f64)).clamp(1e-6, 1.0 - 1e-6)
        };
        let mut s1 = Vec::with_capacity(w * h);
        let mut s2 = Vec::with_capacity(w * h);
        for r in 0..h {
            for c in 0..w {
                if (r == 17 && c == 23) || ((40..43).contains(&r) && (30..34).contains(&c)) {
                    s1.push(Complex32::new(f32::NAN, f32::NAN));
                    s2.push(Complex32::new(1.0, 0.0));
                    continue;
                }
                let p0 = 0.27 * (r as f64) - 0.19 * (c as f64) + 0.4 * next_u();
                let dp = 0.07 * (r as f64) + 0.05 * (c as f64) + 0.25 * (next_u() - 0.5);
                let amp1 = 2.0 + 3.0 * next_u();
                let amp2 = 1.5 + 2.5 * next_u();
                s1.push(Complex32::new(
                    (amp1 * p0.cos()) as f32,
                    (amp1 * p0.sin()) as f32,
                ));
                s2.push(Complex32::new(
                    (amp2 * (p0 - dp).cos()) as f32,
                    (amp2 * (p0 - dp).sin()) as f32,
                ));
            }
        }
        (s1, s2)
    }

    #[test]
    fn strip_coherence_ring_matches_exact_sat_under_1e_6() {
        let (w, h) = (97usize, 83usize);
        let (s1, s2) = synth_complex_pair(w, h);
        let mm = test_meta(w, h, "2026-01-12T00:00:00Z");
        let sm = test_meta(w, h, "2026-01-24T00:00:00Z");
        for (ml_x, ml_y, cw) in [(1usize, 1usize, [5, 5]), (2, 2, [5, 5]), (3, 2, [7, 5])] {
            let pref =
                compute_ifg_reference_for_parity(&mm, &s1, &sm, &s2, ml_x, ml_y, cw).unwrap();
            let (ref_wph, ref_coh, ref_amp, ref_mlc, ref_valid, ref_mcoh) = (
                pref.wph,
                pref.coh,
                pref.amp_db,
                pref.ml_c,
                pref.valid_ratio,
                pref.mean_coh,
            );
            let ow = w / ml_x;
            let oh = h / ml_y;
            let mut ring = StreamingCoherenceRing::new(ow, oh, cw).unwrap();
            let mut got_wph = Vec::with_capacity(ow * oh);
            let mut got_coh = Vec::with_capacity(ow * oh);
            let mut got_amp = Vec::with_capacity(ow * oh);
            let mut got_mlc = Vec::with_capacity(ow * oh);

            let used_w = ow * ml_x;
            let mut m_strip = Vec::new();
            let mut s_strip = Vec::new();
            let mut m_reader = InMemoryComplexReader::new(mm.clone(), &s1).unwrap();
            let mut s_reader = InMemoryComplexReader::new(sm.clone(), &s2).unwrap();
            let mut mr = 0usize;
            while mr < oh {
                let batch = 7usize.min(oh - mr);
                m_reader
                    .read_window(mr * ml_y, batch * ml_y, 0, used_w, &mut m_strip)
                    .unwrap();
                s_reader
                    .read_window(mr * ml_y, batch * ml_y, 0, used_w, &mut s_strip)
                    .unwrap();
                ring.push_full_res_strip(&m_strip, &s_strip, used_w, ml_x, ml_y, |row| {
                    got_wph.extend_from_slice(&row.wph);
                    got_coh.extend_from_slice(&row.coh);
                    got_amp.extend_from_slice(&row.amp_db);
                    got_mlc.extend_from_slice(&row.ml_c);
                    Ok(())
                })
                .unwrap();
                mr += batch;
            }
            let (got_valid, got_mcoh) = ring
                .finish(|row| {
                    got_wph.extend_from_slice(&row.wph);
                    got_coh.extend_from_slice(&row.coh);
                    got_amp.extend_from_slice(&row.amp_db);
                    got_mlc.extend_from_slice(&row.ml_c);
                    Ok(())
                })
                .unwrap();

            assert_eq!(got_coh.len(), ref_coh.len());
            let mut max_coh_diff = 0.0f64;
            let mut max_wph_diff = 0.0f64;
            for i in 0..ref_coh.len() {
                assert_eq!(got_coh[i].is_nan(), ref_coh[i].is_nan(), "coh NaN idx={i}");
                if ref_coh[i].is_finite() {
                    max_coh_diff = max_coh_diff.max((got_coh[i] as f64 - ref_coh[i] as f64).abs());
                }
                assert_eq!(got_wph[i].is_nan(), ref_wph[i].is_nan(), "wph NaN idx={i}");
                if ref_wph[i].is_finite() {
                    max_wph_diff = max_wph_diff.max((got_wph[i] as f64 - ref_wph[i] as f64).abs());
                }
                assert_eq!(got_amp[i].is_nan(), ref_amp[i].is_nan());
                assert_eq!(got_mlc[i].re.to_bits(), ref_mlc[i].re.to_bits());
                assert_eq!(got_mlc[i].im.to_bits(), ref_mlc[i].im.to_bits());
            }
            assert!(
                max_coh_diff < 1e-6,
                "ml={ml_x}x{ml_y} cw={cw:?}: max_coh_diff={max_coh_diff:.3e}"
            );
            assert!(
                max_wph_diff < 1e-7,
                "ml={ml_x}x{ml_y} cw={cw:?}: max_wph_diff={max_wph_diff:.3e}"
            );
            assert!((got_valid - ref_valid).abs() < 1e-12);
            assert!((got_mcoh - ref_mcoh).abs() < 1e-6);
        }
    }

    #[test]
    fn strip_goldstein_matches_monolithic_goldstein_under_1e_5() {
        for (w, h, patch_size, overlap) in
            [(96usize, 85usize, 32usize, 16usize), (130, 110, 64, 32)]
        {
            let (s1, s2) = synth_complex_pair(w, h);
            let mm = test_meta(w, h, "2026-01-12T00:00:00Z");
            let sm = test_meta(w, h, "2026-01-24T00:00:00Z");
            let pref = compute_ifg_reference_for_parity(&mm, &s1, &sm, &s2, 1, 1, [5, 5]).unwrap();
            let (wph, coh, mlc) = (pref.wph, pref.coh, pref.ml_c);
            let valid: Vec<bool> = wph.iter().map(|v| v.is_finite()).collect();
            let cfg = GoldsteinConfig {
                enabled: true,
                patch_size,
                overlap,
                alpha_override: None,
                alpha_min: 0.2,
                alpha_max: 0.8,
            };
            let mono = apply_goldstein_filter(w, h, &mlc, &coh, &valid, &cfg).unwrap();

            let mut stream_g = StreamingGoldsteinFilter::new(w, h, cfg).unwrap();
            let mut got_phase = vec![f32::NAN; w * h];
            let mut emitted_rows = 0usize;
            for r in 0..h {
                let b = r * w;
                stream_g
                    .push_row(
                        mlc[b..b + w].to_vec(),
                        coh[b..b + w].to_vec(),
                        valid[b..b + w].to_vec(),
                        None,
                        |row_idx, prow| {
                            got_phase[row_idx * w..(row_idx + 1) * w].copy_from_slice(&prow);
                            emitted_rows += 1;
                            Ok(())
                        },
                    )
                    .unwrap();
            }
            let (mean_alpha, patch_count) = stream_g
                .finish(None, |row_idx, prow| {
                    got_phase[row_idx * w..(row_idx + 1) * w].copy_from_slice(&prow);
                    emitted_rows += 1;
                    Ok(())
                })
                .unwrap();

            assert_eq!(emitted_rows, h);
            assert_eq!(patch_count, mono.patch_count);
            assert!((mean_alpha - mono.mean_alpha).abs() < 1e-9);
            let mut max_diff = 0.0f64;
            for (i, (&got, &exp)) in got_phase.iter().zip(mono.filtered_phase.iter()).enumerate() {
                assert_eq!(got.is_nan(), exp.is_nan(), "NaN mismatch at {i}");
                if exp.is_finite() {
                    let d = (got as f64 - exp as f64).abs();
                    // Handle wrap-around near +/-pi cleanly.
                    let wrapped_d = d.min((2.0 * PI - d).abs());
                    max_diff = max_diff.max(wrapped_d);
                }
            }
            assert!(
                max_diff < 1e-5,
                "{w}x{h} patch={patch_size}: max_diff={max_diff:.3e}"
            );
        }
    }

    #[test]
    fn file_seek_and_hdf5_strip_stream_readers_roundtrip_and_fail_closed() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp = std::env::temp_dir().join(format!("eostage_stream_readers_{nonce}"));
        fs::create_dir_all(&tmp).unwrap();

        let (w, h) = (32usize, 24usize);
        let m = test_meta(w, h, "2026-01-12T00:00:00Z");
        let data: Vec<Complex32> = (0..(w * h))
            .map(|i| Complex32::new((i as f32) * 0.25, -(i as f32) * 0.125))
            .collect();
        let meta_p = tmp.join("m.json");
        let bin_p = tmp.join("m.bin");
        fs::write(&meta_p, serde_json::to_vec(&m).unwrap()).unwrap();
        let mut raw_bin = Vec::with_capacity(w * h * 8);
        for z in &data {
            raw_bin.extend_from_slice(&z.re.to_le_bytes());
            raw_bin.extend_from_slice(&z.im.to_le_bytes());
        }
        fs::write(&bin_p, &raw_bin).unwrap();

        // 1. FileSeekComplexReader window readback.
        let mut freader = FileSeekComplexReader::open(&meta_p, &bin_p).unwrap();
        let mut win = Vec::new();
        freader.read_window(5, 8, 6, 14, &mut win).unwrap();
        assert_eq!(win.len(), 8 * 14);
        for lr in 0..8 {
            for lc in 0..14 {
                assert_eq!(win[lr * 14 + lc], data[(5 + lr) * w + (6 + lc)]);
            }
        }

        // 2. Hdf5StripStreamReader multi-strip binary protocol roundtrip.
        let mut stream_bytes = Vec::new();
        stream_bytes.extend_from_slice(HDF5_STRIP_STREAM_MAGIC);
        let meta_bytes = serde_json::to_vec(&m).unwrap();
        stream_bytes.push(FRAME_META_JSON);
        stream_bytes.extend_from_slice(&(meta_bytes.len() as u32).to_le_bytes());
        stream_bytes.extend_from_slice(&meta_bytes);
        let strip_h = 10usize;
        let mut r0 = 0usize;
        while r0 < h {
            let nr = strip_h.min(h - r0);
            let plen = nr * w * 8;
            stream_bytes.push(FRAME_STRIP_COMPLEX64);
            stream_bytes.extend_from_slice(&(r0 as u32).to_le_bytes());
            stream_bytes.extend_from_slice(&(nr as u32).to_le_bytes());
            stream_bytes.extend_from_slice(&(w as u32).to_le_bytes());
            stream_bytes.extend_from_slice(&(plen as u32).to_le_bytes());
            stream_bytes.extend_from_slice(&raw_bin[r0 * w * 8..(r0 + nr) * w * 8]);
            r0 += nr;
        }
        stream_bytes.push(FRAME_EOF_OK);
        stream_bytes.extend_from_slice(&(h as u32).to_le_bytes());
        stream_bytes.extend_from_slice(&((w * h * 8) as u64).to_le_bytes());

        let mut sreader = Hdf5StripStreamReader::open(Cursor::new(stream_bytes)).unwrap();
        let mut reconstructed = Vec::new();
        let mut chunk = Vec::new();
        let mut row = 0usize;
        while row < h {
            let nr = 7usize.min(h - row);
            sreader.read_window(row, nr, 0, w, &mut chunk).unwrap();
            reconstructed.extend_from_slice(&chunk);
            row += nr;
        }
        sreader.finish_and_verify_eof().unwrap();
        assert_eq!(reconstructed, data);

        // 3. Error frame (0xFF) fails closed with structured code.
        let mut err_stream = Vec::new();
        err_stream.extend_from_slice(HDF5_STRIP_STREAM_MAGIC);
        let err_json =
            br#"{"ok":false,"error_code":"NISAR_GSLC_CRS_MISMATCH","message":"bad crs"}"#;
        err_stream.push(FRAME_ERROR_JSON);
        err_stream.extend_from_slice(&(err_json.len() as u32).to_le_bytes());
        err_stream.extend_from_slice(err_json);
        let err = Hdf5StripStreamReader::open(Cursor::new(err_stream))
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("NISAR_GSLC_CRS_MISMATCH"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn preview_cache_enforces_32mib_budget_on_skewed_40k_epsg32633_and_matches_unbounded_pixels() {
        use crate::nisar_gslc::compute_utm_wgs84_bbox;
        use crate::tiff_out::write_projected_float32_geotiff;

        // Part 1: High-latitude 40,000 x 40,000 EPSG:32633 scene (10 m spacing, east of central
        // meridian at ~68N-71N) where a single WebMercator preview row spans >1,000 UTM source rows
        // (~600+ MiB if uncapped).
        let (w_big, h_big) = (40_000usize, 40_000usize);
        let (epsg, ox, oy, dx, dy) = (32633u32, 500_000.0f64, 7_900_000.0f64, 10.0f64, 10.0f64);
        let bbox_big = compute_utm_wgs84_bbox(
            epsg,
            ox,
            ox + (w_big as f64) * dx,
            oy,
            oy - (h_big as f64) * dy,
        )
        .unwrap();
        let (pw_big, ph_big) = overlay_dims(w_big, h_big, MAX_DECIMATED_PREVIEW_EDGE);
        let y_min = mercator_y(bbox_big[1]);
        let y_max = mercator_y(bbox_big[3]);
        let geom_big = PreviewGridGeometry {
            epsg,
            origin_x: ox,
            origin_y: oy,
            pixel_scale_m: [dx, dy],
            w: w_big,
            h: h_big,
            pw: pw_big,
            ph: ph_big,
            west: bbox_big[0],
            lon_span: (bbox_big[2] - bbox_big[0]).max(1e-12),
            y_max,
            y_span: (y_max - y_min).max(1e-12),
        };
        // Confirm real single-row projection skew exceeds 1,000 source rows on a middle preview row.
        let mid_py = ph_big / 2;
        let ym = geom_big.y_max - ((mid_py as f64) + 0.5) / (ph_big as f64) * geom_big.y_span;
        let lat = (2.0 * ym.exp().atan() - std::f64::consts::FRAC_PI_2).to_degrees();
        let (mut raw_r0, mut raw_r1) = (usize::MAX, 0usize);
        for px in 0..pw_big {
            if let Some(c) = preview_pixel_bilinear_coord(&geom_big, lat, px) {
                raw_r0 = raw_r0.min(c.r0);
                raw_r1 = raw_r1.max(c.r1 + 1);
            }
        }
        let single_row_skew = raw_r1.saturating_sub(raw_r0);
        assert!(
            single_row_skew > 1_000,
            "expected >1000-row UTM->WebMercator skew at 40k EPSG:32633, got {single_row_skew}"
        );

        let band_rows = compute_preview_band_rows(w_big, h_big, PREVIEW_CACHE_MAX_BYTES);
        assert_eq!(band_rows, 69);
        assert!(
            band_rows * w_big * PREVIEW_BYTES_PER_PIXEL_3_RASTERS <= PREVIEW_CACHE_MAX_BYTES,
            "band_rows must stay strictly within 32 MiB cache budget"
        );
        let (_lats, buckets) =
            plan_preview_stripe_bands(&geom_big, mid_py, mid_py + 4, band_rows, None).unwrap();
        assert!(
            buckets.len() > 10,
            "skewed 40k preview rows must be split across multiple bounded bands"
        );
        for bucket in buckets.values() {
            let span = (bucket.max_r1 + 1) - bucket.min_r0;
            assert!(
                span <= band_rows,
                "band span {span} exceeded strict cap {band_rows}"
            );
            assert!(
                span * w_big * PREVIEW_BYTES_PER_PIXEL_3_RASTERS <= PREVIEW_CACHE_MAX_BYTES,
                "band slab exceeded 32 MiB cache budget"
            );
        }

        // Part 2: End-to-end GeoTIFF preview rendering on a skewed high-latitude EPSG:32633
        // raster with tight cache budget (band_rows = 3 < single-row skew) vs unbounded full read
        // MUST produce byte-for-byte identical PNGs for all 3 overlays.
        let tmp = std::env::temp_dir().join(format!(
            "insar_preview_skew_parity_{}_{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let (w, h) = (160usize, 160usize);
        let (sx, sy) = (2_500.0f64, 2_500.0f64); // 400 km x 400 km at ~68N-71N
        let bbox = compute_utm_wgs84_bbox(epsg, ox, ox + (w as f64) * sx, oy, oy - (h as f64) * sy)
            .unwrap();
        let mut los = vec![0.0f32; w * h];
        let mut phs = vec![0.0f32; w * h];
        let mut coh = vec![0.0f32; w * h];
        for r in 0..h {
            for c in 0..w {
                let idx = r * w + c;
                if r == 7 && c == 11 {
                    los[idx] = f32::NAN;
                    phs[idx] = f32::NAN;
                    coh[idx] = f32::NAN;
                } else {
                    los[idx] = ((r as f32) * 0.15 - (c as f32) * 0.12) * 2.5;
                    let ang = (r as f32) * 0.09 + (c as f32) * 0.07;
                    phs[idx] = ang.sin().atan2(ang.cos());
                    coh[idx] = (0.1 + 0.85 * ((r + c) as f32) / ((w + h) as f32)).clamp(0.0, 1.0);
                }
            }
        }
        let los_tif = tmp.join("los.tif");
        let phs_tif = tmp.join("phase.tif");
        let coh_tif = tmp.join("coh.tif");
        write_projected_float32_geotiff(&los_tif, w, h, &los, epsg, ox, oy, sx, sy).unwrap();
        write_projected_float32_geotiff(&phs_tif, w, h, &phs, epsg, ox, oy, sx, sy).unwrap();
        write_projected_float32_geotiff(&coh_tif, w, h, &coh, epsg, ox, oy, sx, sy).unwrap();

        let dir_tight = tmp.join("out_tight");
        let dir_full = tmp.join("out_full");
        fs::create_dir_all(&dir_tight).unwrap();
        fs::create_dir_all(&dir_full).unwrap();

        let tight_budget = 3 * w * PREVIEW_BYTES_PER_PIXEL_3_RASTERS;
        let stats_tight = write_decimated_utm_mercator_pngs_with_budget(
            &dir_tight,
            epsg,
            ox,
            oy,
            [sx, sy],
            bbox,
            &los_tif,
            &phs_tif,
            &coh_tif,
            25.0,
            tight_budget,
            None,
        )
        .unwrap();
        let stats_full = write_decimated_utm_mercator_pngs_with_budget(
            &dir_full,
            epsg,
            ox,
            oy,
            [sx, sy],
            bbox,
            &los_tif,
            &phs_tif,
            &coh_tif,
            25.0,
            usize::MAX,
            None,
        )
        .unwrap();

        assert!(
            stats_tight.max_band_rows_loaded <= 3,
            "tight budget loaded {} rows > 3",
            stats_tight.max_band_rows_loaded
        );
        assert!(
            stats_tight.max_cache_bytes <= tight_budget,
            "tight budget {} exceeded cap {tight_budget}",
            stats_tight.max_cache_bytes
        );
        assert!(stats_tight.band_reads > 10);
        assert_eq!(stats_full.band_reads, 1);

        for name in [
            "los_displacement_map_3857.png",
            "wrapped_phase_map_3857.png",
            "coherence_map_3857.png",
        ] {
            let a = fs::read(dir_tight.join(name)).unwrap();
            let b = fs::read(dir_full.join(name)).unwrap();
            assert_eq!(a, b, "pixel-identical PNG mismatch for {name}");
        }

        let _ = fs::remove_dir_all(&tmp);
    }
}
