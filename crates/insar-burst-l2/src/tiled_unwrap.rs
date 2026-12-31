//! Overlapped tile-parallel 2D phase unwrapping, overlap seam stitching with
//! global `2*pi` integer reconciliation, and atomic per-tile checkpointing.
//!
//! Partitions arbitrarily large multilooked interferograms `(W, H)` into
//! deterministic `(n_ty, n_tx)` tiles of core size `T` with overlap halo `H`,
//! executes bounded-concurrency workers (`N_workers = clamp(ram_budget / 512, 1, cpus)`),
//! persists SHA-256 verified atomic per-tile checkpoints for crash/cancel resume,
//! reconciles tile cycle jumps via MWST + weighted L1 integer optimization, and
//! streams stitched outputs directly to projected GeoTIFF/BigTIFFs in `O(W)` RAM.

use std::collections::{BTreeMap, VecDeque};
use std::f64::consts::PI;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::atomic_io::compute_file_artifact;
use crate::error::BurstL2Error;
use crate::mcf::MCF_FALLBACK_WARNING;
use crate::nisar_gslc::{check_no_symlink_ancestors, utm_to_wgs84, GslcOverlapWindow};
use crate::tiff_out::{
    ProjectedGeoTiffReader, StreamingProjectedGeoTiffWriter, StreamingTiffOptions,
};
use crate::unwrap::{
    estimate_los_robust_clip_abs_mm, phase_to_los_mm, unwrap_phase_2d, wrap_principal,
    UnwrapConfig, UnwrapMethod, UnwrapQcReport,
};

const TWO_PI: f64 = 2.0 * PI;

pub const DEFAULT_TILE_SIZE: usize = 2048;
pub const MIN_PRODUCTION_TILE_SIZE: usize = 512;
pub const MAX_PRODUCTION_TILE_SIZE: usize = 4096;
pub const DEFAULT_TILE_OVERLAP: usize = 128;
pub const DEFAULT_RAM_BUDGET_MB: usize = 2048;
pub const DEFAULT_SEAM_COHERENCE_MIN: f64 = 0.40;
pub const DEFAULT_SEAM_INLIER_THRESHOLD_RAD: f64 = 0.25;
pub const DEFAULT_SEAM_MIN_INLIER_FRACTION: f64 = 0.60;
pub const DEFAULT_SEAM_MIN_INLIER_COUNT: usize = 64;
pub const TILE_CHECKPOINT_DIR_NAME: &str = ".tile_checkpoints";
pub const TILE_CHECKPOINT_SCHEMA_VERSION: u32 = 1;
pub const TILE_SEAM_CLOSURE_RESIDUAL_WARNING: &str = "TILE_SEAM_CLOSURE_RESIDUAL";
pub const TILE_SEAM_WEAK_WARNING: &str = "TILE_SEAM_WEAK_OVERLAP";

static CKPT_NONCE: AtomicU64 = AtomicU64::new(0);

fn inv(msg: impl Into<String>) -> BurstL2Error {
    BurstL2Error::InvalidRequest(msg.into())
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), BurstL2Error> {
    if cancel.is_some_and(|f| f.load(Ordering::SeqCst)) {
        return Err(inv("NISAR_GSLC_CANCELLED: job cancelled by user"));
    }
    Ok(())
}

/// Computes bounded worker concurrency: `clamp(floor(ram_budget_mb / 512), 1, num_cpus)`.
pub fn compute_tiled_worker_count(ram_budget_mb: usize) -> usize {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .max(1);
    let by_ram = (ram_budget_mb / 512).max(1);
    by_ram.clamp(1, cpus)
}

/// Selectable per-tile unwrapping backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TiledUnwrapperKind {
    /// Pure-Rust Costantini MCF per tile with automatic QGFF fallback (always available).
    #[default]
    RustMcfTile,
    /// Optional external SNAPHU / snaphu-py tile backend.
    SnaphuTile,
    /// Optional external ISCE3 ICU / PHASS tile backend.
    Isce3IcuTile,
}

impl TiledUnwrapperKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RustMcfTile => "rust_mcf_tile",
            Self::SnaphuTile => "snaphu_tile",
            Self::Isce3IcuTile => "isce3_icu_tile",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, BurstL2Error> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "rust_mcf_tile" | "rust_mcf" | "mcf" => Ok(Self::RustMcfTile),
            "snaphu_tile" | "snaphu" => Ok(Self::SnaphuTile),
            "isce3_icu_tile" | "isce3_icu" | "icu" => Ok(Self::Isce3IcuTile),
            other => Err(inv(format!(
                "invalid tiled unwrapper backend '{other}', expected rust_mcf_tile | snaphu_tile | isce3_icu_tile"
            ))),
        }
    }
}

/// Configuration for overlapped tile-parallel phase unwrapping and seam stitching.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TiledUnwrapConfig {
    pub tile_size: usize,
    pub tile_overlap: usize,
    pub ram_budget_mb: usize,
    pub seam_coherence_min: f64,
    pub seam_inlier_threshold_rad: f64,
    pub seam_min_inlier_fraction: f64,
    pub seam_min_inlier_count: usize,
    pub resume_skip_valid: bool,
    pub unwrap: UnwrapConfig,
    pub backend: TiledUnwrapperKind,
    /// Internal test flag permitting smaller tile sizes (`>= 32`) for fast unit tests.
    #[serde(default)]
    pub allow_small_tiles_for_test: bool,
}

impl Default for TiledUnwrapConfig {
    fn default() -> Self {
        Self {
            tile_size: DEFAULT_TILE_SIZE,
            tile_overlap: DEFAULT_TILE_OVERLAP,
            ram_budget_mb: DEFAULT_RAM_BUDGET_MB,
            seam_coherence_min: DEFAULT_SEAM_COHERENCE_MIN,
            seam_inlier_threshold_rad: DEFAULT_SEAM_INLIER_THRESHOLD_RAD,
            seam_min_inlier_fraction: DEFAULT_SEAM_MIN_INLIER_FRACTION,
            seam_min_inlier_count: DEFAULT_SEAM_MIN_INLIER_COUNT,
            resume_skip_valid: true,
            unwrap: UnwrapConfig::default(),
            backend: TiledUnwrapperKind::RustMcfTile,
            allow_small_tiles_for_test: false,
        }
    }
}

impl TiledUnwrapConfig {
    /// Internal helper constructor for deterministic small-grid multi-tile tests.
    pub fn for_small_grid_test(tile_size: usize, tile_overlap: usize) -> Self {
        Self {
            tile_size,
            tile_overlap,
            seam_min_inlier_count: 16,
            allow_small_tiles_for_test: true,
            ..Default::default()
        }
    }

    pub fn validate(&self) -> Result<(), BurstL2Error> {
        self.unwrap.validate()?;
        let min_t = if self.allow_small_tiles_for_test {
            32
        } else {
            MIN_PRODUCTION_TILE_SIZE
        };
        let min_h = if self.allow_small_tiles_for_test {
            4
        } else {
            16
        };
        if self.tile_size < min_t || self.tile_size > MAX_PRODUCTION_TILE_SIZE {
            return Err(inv(format!(
                "tile_size must be in [{min_t}, {MAX_PRODUCTION_TILE_SIZE}], got {}",
                self.tile_size
            )));
        }
        if self.tile_overlap < min_h || self.tile_overlap.saturating_mul(2) >= self.tile_size {
            return Err(inv(format!(
                "tile_overlap ({}) must satisfy >= {min_h} and 2 * overlap < tile_size ({})",
                self.tile_overlap, self.tile_size
            )));
        }
        if !self.seam_coherence_min.is_finite() || !(0.0..=1.0).contains(&self.seam_coherence_min) {
            return Err(inv("seam_coherence_min must be finite in [0.0, 1.0]"));
        }
        if !self.seam_inlier_threshold_rad.is_finite()
            || self.seam_inlier_threshold_rad <= 0.0
            || self.seam_inlier_threshold_rad >= PI
        {
            return Err(inv("seam_inlier_threshold_rad must be finite in (0, pi)"));
        }
        if !self.seam_min_inlier_fraction.is_finite()
            || !(0.0..=1.0).contains(&self.seam_min_inlier_fraction)
        {
            return Err(inv("seam_min_inlier_fraction must be finite in [0.0, 1.0]"));
        }
        if self.seam_min_inlier_count == 0 {
            return Err(inv("seam_min_inlier_count must be >= 1"));
        }
        Ok(())
    }
}

/// Deterministic core + overlap-halo coordinates for a single tile in `(n_ty, n_tx)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileBounds {
    pub tr: usize,
    pub tc: usize,
    pub tile_id: usize,
    pub core_r0: usize,
    pub core_r1: usize,
    pub core_c0: usize,
    pub core_c1: usize,
    pub pad_r0: usize,
    pub pad_r1: usize,
    pub pad_c0: usize,
    pub pad_c1: usize,
}

impl TileBounds {
    #[inline]
    pub fn pad_height(&self) -> usize {
        self.pad_r1 - self.pad_r0
    }
    #[inline]
    pub fn pad_width(&self) -> usize {
        self.pad_c1 - self.pad_c0
    }
    #[inline]
    pub fn core_height(&self) -> usize {
        self.core_r1 - self.core_r0
    }
    #[inline]
    pub fn core_width(&self) -> usize {
        self.core_c1 - self.core_c0
    }
}

/// Partitions a `(width, height)` grid into deterministic `(n_ty, n_tx)` overlapped tiles.
pub fn build_tile_grid(
    width: usize,
    height: usize,
    tile_size: usize,
    tile_overlap: usize,
) -> Result<([usize; 2], Vec<TileBounds>), BurstL2Error> {
    if width == 0 || height == 0 || tile_size == 0 {
        return Err(inv("tile grid dimensions must be non-zero"));
    }
    let n_ty = height.div_ceil(tile_size);
    let n_tx = width.div_ceil(tile_size);
    let n_tiles = n_ty
        .checked_mul(n_tx)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("tile count".into()))?;
    let mut tiles = Vec::with_capacity(n_tiles);
    for tr in 0..n_ty {
        let core_r0 = tr * tile_size;
        let core_r1 = ((tr + 1) * tile_size).min(height);
        let pad_r0 = core_r0.saturating_sub(tile_overlap);
        let pad_r1 = (core_r1 + tile_overlap).min(height);
        for tc in 0..n_tx {
            let core_c0 = tc * tile_size;
            let core_c1 = ((tc + 1) * tile_size).min(width);
            let pad_c0 = core_c0.saturating_sub(tile_overlap);
            let pad_c1 = (core_c1 + tile_overlap).min(width);
            tiles.push(TileBounds {
                tr,
                tc,
                tile_id: tr * n_tx + tc,
                core_r0,
                core_r1,
                core_c0,
                core_c1,
                pad_r0,
                pad_r1,
                pad_c0,
                pad_c1,
            });
        }
    }
    Ok(([n_ty, n_tx], tiles))
}

/// Output produced by a [`TiledUnwrapperBackend`] for a single padded tile.
///
/// `unwrapped_phase` MUST be congruent to `wrapped_phase` modulo `2*pi` on valid
/// primary-component pixels (`cc == 1`) so overlap differences between adjacent tiles
/// are exact integer multiples of `2*pi`.
pub struct TileUnwrapOutput {
    pub unwrapped_phase: Vec<f32>,
    pub conn_comp: Vec<u8>,
    pub unwrapper_used: String,
    pub residue_count: u64,
    pub valid_2x2_cells: u64,
    pub warning: Option<String>,
}

/// Pluggable per-tile 2D phase unwrapping backend trait.
pub trait TiledUnwrapperBackend: Send + Sync {
    fn backend_id(&self) -> &'static str;

    fn unwrap_tile(
        &self,
        tile: &TileBounds,
        wrapped_phase: &[f32],
        coherence: &[f32],
        wavelength_m: f64,
        cfg: &UnwrapConfig,
    ) -> Result<TileUnwrapOutput, BurstL2Error>;
}

/// Default pure-Rust per-tile Costantini MCF unwrapper (with automatic QGFF fallback).
#[derive(Debug, Default, Clone, Copy)]
pub struct RustMcfTileBackend;

impl TiledUnwrapperBackend for RustMcfTileBackend {
    fn backend_id(&self) -> &'static str {
        "rust_mcf_tile"
    }

    fn unwrap_tile(
        &self,
        tile: &TileBounds,
        wrapped_phase: &[f32],
        coherence: &[f32],
        wavelength_m: f64,
        cfg: &UnwrapConfig,
    ) -> Result<TileUnwrapOutput, BurstL2Error> {
        let pw = tile.pad_width();
        let ph = tile.pad_height();
        let mut tile_cfg = *cfg;
        // Local tile reference is chosen automatically; global reference is applied during stitching.
        tile_cfg.reference_pixel = None;
        let (prod, uname, warn_opt) =
            unwrap_phase_2d(pw, ph, wrapped_phase, coherence, wavelength_m, &tile_cfg)?;

        let total = pw * ph;
        let mut unw = vec![f32::NAN; total];
        let mut cc_u8 = vec![0u8; total];

        // Restore exact principal wrapped-phase congruence per component so
        // `wrap_principal(unw[i] - wrapped_phase[i]) == 0` for every pixel in each component.
        let mut comp_wrap_offset: BTreeMap<u32, f64> = BTreeMap::new();
        comp_wrap_offset.insert(1, prod.reference_wrapped_phase_rad);
        for i in 0..total {
            let cid = prod.conn_comp[i];
            if cid == 0 {
                continue;
            }
            let u = prod.unwrapped_phase[i];
            let wp = wrapped_phase[i];
            if !u.is_finite() || !wp.is_finite() {
                continue;
            }
            let off = *comp_wrap_offset
                .entry(cid)
                .or_insert_with(|| wrap_principal((wp as f64) - (u as f64)));
            unw[i] = ((u as f64) + off) as f32;
            cc_u8[i] = cid.min(255) as u8;
        }

        // Count valid 2x2 cells inside this tile's non-overlapping core for global residue density.
        let mut core_valid_2x2 = 0u64;
        let mut core_residues = 0u64;
        let cr0 = tile.core_r0 - tile.pad_r0;
        let cr1 = tile.core_r1 - tile.pad_r0;
        let cc0 = tile.core_c0 - tile.pad_c0;
        let cc1 = tile.core_c1 - tile.pad_c0;
        for lr in cr0..cr1.min(ph.saturating_sub(1)) {
            let row = lr * pw;
            for lc in cc0..cc1.min(pw.saturating_sub(1)) {
                let p00 = wrapped_phase[row + lc];
                let p01 = wrapped_phase[row + lc + 1];
                let p10 = wrapped_phase[row + pw + lc];
                let p11 = wrapped_phase[row + pw + lc + 1];
                if !(p00.is_finite() && p01.is_finite() && p10.is_finite() && p11.is_finite()) {
                    continue;
                }
                core_valid_2x2 += 1;
                let ls = wrap_principal((p01 as f64) - (p00 as f64))
                    + wrap_principal((p11 as f64) - (p01 as f64))
                    + wrap_principal((p10 as f64) - (p11 as f64))
                    + wrap_principal((p00 as f64) - (p10 as f64));
                if ls.abs() > PI {
                    core_residues += 1;
                }
            }
        }

        Ok(TileUnwrapOutput {
            unwrapped_phase: unw,
            conn_comp: cc_u8,
            unwrapper_used: uname.to_string(),
            residue_count: core_residues,
            valid_2x2_cells: core_valid_2x2,
            warning: warn_opt,
        })
    }
}

/// Optional external SNAPHU tile backend placeholder (wired in external runtime slices).
#[derive(Debug, Clone, Default)]
pub struct SnaphuTileBackend {
    pub executable: Option<PathBuf>,
}

impl TiledUnwrapperBackend for SnaphuTileBackend {
    fn backend_id(&self) -> &'static str {
        "snaphu_tile"
    }

    fn unwrap_tile(
        &self,
        _tile: &TileBounds,
        _wrapped_phase: &[f32],
        _coherence: &[f32],
        _wavelength_m: f64,
        _cfg: &UnwrapConfig,
    ) -> Result<TileUnwrapOutput, BurstL2Error> {
        Err(inv(
            "NISAR_GSLC_BACKEND_UNAVAILABLE: SnaphuTile backend requires a configured external SNAPHU runtime; use RustMcfTile for pure-Rust local execution",
        ))
    }
}

/// Optional external ISCE3 ICU tile backend placeholder (wired in WSL2/Linux ISCE3 runtime).
#[derive(Debug, Clone, Default)]
pub struct Isce3IcuTileBackend {
    pub python_executable: Option<PathBuf>,
}

impl TiledUnwrapperBackend for Isce3IcuTileBackend {
    fn backend_id(&self) -> &'static str {
        "isce3_icu_tile"
    }

    fn unwrap_tile(
        &self,
        _tile: &TileBounds,
        _wrapped_phase: &[f32],
        _coherence: &[f32],
        _wavelength_m: f64,
        _cfg: &UnwrapConfig,
    ) -> Result<TileUnwrapOutput, BurstL2Error> {
        Err(inv(
            "NISAR_GSLC_BACKEND_UNAVAILABLE: Isce3IcuTile backend requires a configured ISCE3 runtime; use RustMcfTile for pure-Rust local execution",
        ))
    }
}

/// Returns the default boxed backend for a [`TiledUnwrapperKind`].
pub fn create_default_backend(kind: TiledUnwrapperKind) -> Box<dyn TiledUnwrapperBackend> {
    match kind {
        TiledUnwrapperKind::RustMcfTile => Box::new(RustMcfTileBackend),
        TiledUnwrapperKind::SnaphuTile => Box::new(SnaphuTileBackend::default()),
        TiledUnwrapperKind::Isce3IcuTile => Box::new(Isce3IcuTileBackend::default()),
    }
}

/// Per-tile atomic checkpoint manifest (`tile_r{tr:03}_c{tc:03}.done.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileCheckpointManifest {
    pub schema_version: u32,
    pub tile: [usize; 2],
    pub core_bounds: [usize; 4],
    pub padded_bounds: [usize; 4],
    pub config_fingerprint_sha256: String,
    pub unw_sha256: String,
    pub cc_sha256: String,
    pub unwrapper_used: String,
    pub residue_count: u64,
    #[serde(default)]
    pub valid_2x2_cells: u64,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub warning: Option<String>,
}

/// Computes a deterministic SHA-256 tile-checkpoint fingerprint binding input raster
/// digests (`phase_sha256`, `coherence_sha256`), the full [`TiledUnwrapConfig`]
/// (including all seam-stitching thresholds), the backend ID, and caller metadata.
pub fn compute_effective_tile_fingerprint(
    base_fingerprint: &str,
    phase_sha256: &str,
    coherence_sha256: &str,
    cfg: &TiledUnwrapConfig,
    backend_id: &str,
) -> Result<String, BurstL2Error> {
    let mut cfg_for_hash = cfg.clone();
    // `resume_skip_valid` and `ram_budget_mb` do not alter tile mathematical outputs.
    cfg_for_hash.resume_skip_valid = true;
    cfg_for_hash.ram_budget_mb = DEFAULT_RAM_BUDGET_MB;
    let cfg_json = serde_json::to_string(&cfg_for_hash)
        .map_err(|e| inv(format!("serialize tiled cfg: {e}")))?;
    let raw = format!(
        "tile_ckpt_v2|base={base_fingerprint}|phase={phase_sha256}|coh={coherence_sha256}|backend={backend_id}|cfg={cfg_json}"
    );
    Ok(sha256_hex(raw.as_bytes()))
}

/// Computes the SHA-256 hex digest of an on-disk regular file.
pub fn hash_file_sha256(path: &Path) -> Result<String, BurstL2Error> {
    Ok(compute_file_artifact(path, "")?.sha256)
}

/// Paths for a tile's three checkpoint files.
#[derive(Debug, Clone)]
pub struct TileCheckpointPaths {
    pub unw_bin: PathBuf,
    pub cc_bin: PathBuf,
    pub done_json: PathBuf,
}

pub fn tile_checkpoint_paths(ckpt_dir: &Path, tr: usize, tc: usize) -> TileCheckpointPaths {
    let stem = format!("tile_r{tr:03}_c{tc:03}");
    TileCheckpointPaths {
        unw_bin: ckpt_dir.join(format!("{stem}.unw.bin")),
        cc_bin: ckpt_dir.join(format!("{stem}.cc.bin")),
        done_json: ckpt_dir.join(format!("{stem}.done.json")),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn sha256_file_checked(path: &Path, expected_len: u64) -> Result<Option<String>, BurstL2Error> {
    let Ok(md) = fs::symlink_metadata(path) else {
        return Ok(None);
    };
    if md.file_type().is_symlink() || !md.file_type().is_file() || md.len() != expected_len {
        return Ok(None);
    }
    let mut file = File::open(path)
        .map_err(|e| BurstL2Error::io(format!("open checkpoint '{}'", path.display()), e))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| BurstL2Error::io("read checkpoint payload", e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    if total != expected_len {
        return Ok(None);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(Some(hex))
}

fn write_atomic_synced(path: &Path, bytes: &[u8]) -> Result<(), BurstL2Error> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let fname = path.file_name().and_then(|s| s.to_str()).unwrap_or("tile");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
        ^ (CKPT_NONCE.fetch_add(1, Ordering::Relaxed) as u128);
    let tmp = parent.join(format!(".tmp_{fname}_{}_{nonce:x}", std::process::id()));
    let write_res = File::create(&tmp).and_then(|mut f| {
        f.write_all(bytes)?;
        f.sync_all()
    });
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(BurstL2Error::io(
            format!("write temp checkpoint '{}'", tmp.display()),
            e,
        ));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(BurstL2Error::io(
            format!("atomic rename checkpoint '{}'", path.display()),
            e,
        ));
    }
    Ok(())
}

/// Verifies whether a tile's on-disk checkpoint is complete, uncorrupted, and matches
/// the expected `config_fingerprint_sha256` and bounds.
pub fn validate_tile_checkpoint(
    ckpt_dir: &Path,
    tile: &TileBounds,
    expected_fingerprint: &str,
) -> Result<Option<TileCheckpointManifest>, BurstL2Error> {
    let paths = tile_checkpoint_paths(ckpt_dir, tile.tr, tile.tc);
    let Ok(done_md) = fs::symlink_metadata(&paths.done_json) else {
        return Ok(None);
    };
    if done_md.file_type().is_symlink() || !done_md.file_type().is_file() || done_md.len() > 65_536
    {
        return Ok(None);
    }
    let Ok(raw_json) = fs::read_to_string(&paths.done_json) else {
        return Ok(None);
    };
    let Ok(manifest) = serde_json::from_str::<TileCheckpointManifest>(&raw_json) else {
        return Ok(None);
    };
    let expected_core = [tile.core_r0, tile.core_r1, tile.core_c0, tile.core_c1];
    let expected_pad = [tile.pad_r0, tile.pad_r1, tile.pad_c0, tile.pad_c1];
    if manifest.schema_version != TILE_CHECKPOINT_SCHEMA_VERSION
        || manifest.tile != [tile.tr, tile.tc]
        || manifest.core_bounds != expected_core
        || manifest.padded_bounds != expected_pad
        || manifest.config_fingerprint_sha256 != expected_fingerprint
    {
        return Ok(None);
    }
    let pad_px = (tile.pad_width() as u64)
        .checked_mul(tile.pad_height() as u64)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("tile pad pixels".into()))?;
    let unw_bytes = pad_px
        .checked_mul(4)
        .ok_or_else(|| BurstL2Error::ArithmeticOverflow("tile unw bytes".into()))?;
    let Some(unw_sha) = sha256_file_checked(&paths.unw_bin, unw_bytes)? else {
        return Ok(None);
    };
    if unw_sha != manifest.unw_sha256 {
        return Ok(None);
    }
    let Some(cc_sha) = sha256_file_checked(&paths.cc_bin, pad_px)? else {
        return Ok(None);
    };
    if cc_sha != manifest.cc_sha256 {
        return Ok(None);
    }
    Ok(Some(manifest))
}

fn save_tile_checkpoint(
    ckpt_dir: &Path,
    tile: &TileBounds,
    config_fingerprint_sha256: &str,
    out: &TileUnwrapOutput,
    elapsed_ms: u64,
) -> Result<TileCheckpointManifest, BurstL2Error> {
    let paths = tile_checkpoint_paths(ckpt_dir, tile.tr, tile.tc);
    let mut unw_raw = Vec::with_capacity(out.unwrapped_phase.len() * 4);
    for &v in &out.unwrapped_phase {
        unw_raw.extend_from_slice(&v.to_le_bytes());
    }
    let unw_sha256 = sha256_hex(&unw_raw);
    let cc_sha256 = sha256_hex(&out.conn_comp);

    write_atomic_synced(&paths.unw_bin, &unw_raw)?;
    write_atomic_synced(&paths.cc_bin, &out.conn_comp)?;

    let manifest = TileCheckpointManifest {
        schema_version: TILE_CHECKPOINT_SCHEMA_VERSION,
        tile: [tile.tr, tile.tc],
        core_bounds: [tile.core_r0, tile.core_r1, tile.core_c0, tile.core_c1],
        padded_bounds: [tile.pad_r0, tile.pad_r1, tile.pad_c0, tile.pad_c1],
        config_fingerprint_sha256: config_fingerprint_sha256.to_string(),
        unw_sha256,
        cc_sha256,
        unwrapper_used: out.unwrapper_used.clone(),
        residue_count: out.residue_count,
        valid_2x2_cells: out.valid_2x2_cells,
        elapsed_ms,
        warning: out.warning.clone(),
    };
    let done_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| inv(e.to_string()))?;
    write_atomic_synced(&paths.done_json, &done_bytes)?;
    Ok(manifest)
}

fn read_tile_f32_subrect(
    unw_bin: &Path,
    pad_w: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
) -> Result<Vec<f32>, BurstL2Error> {
    let mut f = File::open(unw_bin)
        .map_err(|e| BurstL2Error::io(format!("open '{}'", unw_bin.display()), e))?;
    let nrows = r1 - r0;
    let ncols = c1 - c0;
    let mut out = Vec::with_capacity(nrows * ncols);
    let mut buf = vec![0u8; ncols * 4];
    for r in r0..r1 {
        let off = ((r as u64) * (pad_w as u64) + (c0 as u64)) * 4;
        f.seek(SeekFrom::Start(off))
            .map_err(|e| BurstL2Error::io("seek tile unw.bin", e))?;
        f.read_exact(&mut buf)
            .map_err(|e| BurstL2Error::io("read tile unw.bin", e))?;
        for &chunk in buf.as_chunks::<4>().0 {
            out.push(f32::from_le_bytes(chunk));
        }
    }
    Ok(out)
}

fn read_tile_u8_subrect(
    cc_bin: &Path,
    pad_w: usize,
    r0: usize,
    r1: usize,
    c0: usize,
    c1: usize,
) -> Result<Vec<u8>, BurstL2Error> {
    let mut f = File::open(cc_bin)
        .map_err(|e| BurstL2Error::io(format!("open '{}'", cc_bin.display()), e))?;
    let nrows = r1 - r0;
    let ncols = c1 - c0;
    let mut out = vec![0u8; nrows * ncols];
    for (i, r) in (r0..r1).enumerate() {
        let off = (r as u64) * (pad_w as u64) + (c0 as u64);
        f.seek(SeekFrom::Start(off))
            .map_err(|e| BurstL2Error::io("seek tile cc.bin", e))?;
        f.read_exact(&mut out[i * ncols..(i + 1) * ncols])
            .map_err(|e| BurstL2Error::io("read tile cc.bin", e))?;
    }
    Ok(out)
}

/// Directed overlap seam observation between two 4-adjacent tiles `u < v`.
///
/// Convention: `K_v - K_u ≈ k_u_to_v`, where `k_u_to_v = round(median(phi_u - phi_v) / (2*pi))`.
#[derive(Debug, Clone)]
pub struct SeamEdge {
    pub u: usize,
    pub v: usize,
    pub u_tile: [usize; 2],
    pub v_tile: [usize; 2],
    pub k_u_to_v: i64,
    pub weight: f64,
    pub inlier_count: usize,
    pub total_obs: usize,
    pub inlier_fraction: f64,
    pub strong: bool,
    pub median_residual_rad: f64,
}

/// Result of MWST propagation, cycle-closure audit, and weighted L1 integer reconciliation.
#[derive(Debug, Clone)]
pub struct SeamSolveResult {
    /// Exact integer cycle offset `K_u` for each tile `u`.
    pub tile_cycle_offsets: Vec<i64>,
    /// Connected component index in the tile adjacency graph (`0` = root component).
    pub tile_component_ids: Vec<usize>,
    /// Number of non-tree cycle edges audited.
    pub loops_checked: usize,
    /// Number of seam edges with non-zero integer residual after L1 reconciliation.
    pub closure_residuals: usize,
    /// Exact list of `(u_tile, v_tile, residual_cycles)` for any non-zero residual edges.
    pub residual_edges: Vec<([usize; 2], [usize; 2], i64)>,
    /// Structured warnings emitted (e.g. `TILE_SEAM_CLOSURE_RESIDUAL`).
    pub warnings: Vec<String>,
}

/// Computes exact weighted median of `(value, weight)` pairs (deterministic sort).
pub fn weighted_median_f64(mut samples: Vec<(f64, f64)>) -> Option<f64> {
    samples.retain(|(v, w)| v.is_finite() && w.is_finite() && *w > 0.0);
    if samples.is_empty() {
        return None;
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total_w: f64 = samples.iter().map(|(_, w)| *w).sum();
    if total_w <= 0.0 {
        return None;
    }
    let half = 0.5 * total_w;
    let mut acc = 0.0f64;
    for (v, w) in &samples {
        acc += *w;
        if acc >= half {
            return Some(*v);
        }
    }
    samples.last().map(|(v, _)| *v)
}

fn weighted_median_int(samples: &[(i64, f64)]) -> i64 {
    let mut pairs: Vec<(f64, f64)> = samples
        .iter()
        .filter(|(_, w)| w.is_finite() && *w > 0.0)
        .map(|&(v, w)| (v as f64, w))
        .collect();
    if pairs.is_empty() {
        return 0;
    }
    pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total_w: f64 = pairs.iter().map(|(_, w)| *w).sum();
    let half = 0.5 * total_w;
    let mut acc = 0.0f64;
    let mut cand = pairs[0].0.round() as i64;
    for &(v, w) in &pairs {
        acc += w;
        if acc >= half {
            cand = v.round() as i64;
            break;
        }
    }
    // Check cand-1, cand, cand+1 to pick exact integer minimizer of weighted L1.
    let eval = |x: i64| -> f64 {
        samples
            .iter()
            .map(|&(v, w)| w * ((x - v).abs() as f64))
            .sum()
    };
    let mut best_x = cand;
    let mut best_c = eval(cand);
    for alt in [cand - 1, cand + 1] {
        let c = eval(alt);
        if c + 1e-12 < best_c || ((c - best_c).abs() <= 1e-12 && alt.abs() < best_x.abs()) {
            best_c = c;
            best_x = alt;
        }
    }
    best_x
}

struct UnionFind {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            rank: vec![0u8; n],
        }
    }
    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }
    fn union(&mut self, a: usize, b: usize) -> bool {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return false;
        }
        if self.rank[ra] < self.rank[rb] {
            self.parent[ra] = rb;
        } else if self.rank[ra] > self.rank[rb] {
            self.parent[rb] = ra;
        } else {
            self.parent[rb] = ra;
            self.rank[ra] = self.rank[ra].saturating_add(1);
        }
        true
    }
}

/// Solves global integer `2*pi` cycle offsets across the tile adjacency graph using:
/// 1. Deterministic Maximum-Weight Spanning Tree (MWST) propagation from `root_tile`.
/// 2. Cycle-closure audit across all non-tree seam edges.
/// 3. Weighted L1-norm integer reconciliation whenever any loop residual `!= 0`.
pub fn solve_seam_graph(n_tiles: usize, root_tile: usize, edges: &[SeamEdge]) -> SeamSolveResult {
    if n_tiles == 0 {
        return SeamSolveResult {
            tile_cycle_offsets: Vec::new(),
            tile_component_ids: Vec::new(),
            loops_checked: 0,
            closure_residuals: 0,
            residual_edges: Vec::new(),
            warnings: Vec::new(),
        };
    }
    let root = root_tile.min(n_tiles - 1);

    // 1. Kruskal MWST sorted by descending edge weight, deterministic tie-break by (u, v).
    let mut order: Vec<usize> = (0..edges.len()).collect();
    order.sort_by(|&a, &b| {
        edges[b]
            .weight
            .total_cmp(&edges[a].weight)
            .then_with(|| edges[a].u.cmp(&edges[b].u))
            .then_with(|| edges[a].v.cmp(&edges[b].v))
    });

    let mut uf = UnionFind::new(n_tiles);
    let mut in_tree = vec![false; edges.len()];
    let mut tree_adj: Vec<Vec<(usize, i64, usize)>> = vec![Vec::new(); n_tiles];
    let mut full_adj: Vec<Vec<(usize, i64, f64)>> = vec![Vec::new(); n_tiles];

    for (ei, e) in edges.iter().enumerate() {
        if e.u < n_tiles && e.v < n_tiles && e.u != e.v {
            full_adj[e.u].push((e.v, e.k_u_to_v, e.weight));
            full_adj[e.v].push((e.u, -e.k_u_to_v, e.weight));
        }
        let _ = ei;
    }

    for &ei in &order {
        let e = &edges[ei];
        if e.u < n_tiles && e.v < n_tiles && e.u != e.v && uf.union(e.u, e.v) {
            in_tree[ei] = true;
            tree_adj[e.u].push((e.v, e.k_u_to_v, ei));
            tree_adj[e.v].push((e.u, -e.k_u_to_v, ei));
        }
    }

    // 2. BFS propagation along MWST starting from `root`, then any disconnected components.
    let mut offsets = vec![0i64; n_tiles];
    let mut comp_ids = vec![usize::MAX; n_tiles];
    let mut queue = VecDeque::new();
    let mut next_comp = 0usize;

    let mut seeds = Vec::with_capacity(n_tiles);
    seeds.push(root);
    for t in 0..n_tiles {
        if t != root {
            seeds.push(t);
        }
    }
    for seed in seeds {
        if comp_ids[seed] != usize::MAX {
            continue;
        }
        let cid = next_comp;
        next_comp += 1;
        comp_ids[seed] = cid;
        offsets[seed] = 0;
        queue.push_back(seed);
        while let Some(u) = queue.pop_front() {
            for &(v, k_uv, _) in &tree_adj[u] {
                if comp_ids[v] == usize::MAX {
                    comp_ids[v] = cid;
                    offsets[v] = offsets[u].saturating_add(k_uv);
                    queue.push_back(v);
                }
            }
        }
    }

    // 3. Cycle-closure audit on all non-tree edges.
    let mut loops_checked = 0usize;
    let mut any_loop_residual = false;
    for (ei, e) in edges.iter().enumerate() {
        if in_tree[ei] || e.u >= n_tiles || e.v >= n_tiles {
            continue;
        }
        if comp_ids[e.u] == comp_ids[e.v] {
            loops_checked += 1;
            let res = (offsets[e.v] - offsets[e.u]) - e.k_u_to_v;
            if res != 0 {
                any_loop_residual = true;
            }
        }
    }

    // 4. Weighted L1-norm integer reconciliation if any cycle fails closure.
    if any_loop_residual {
        let total_l1 = |k: &[i64]| -> f64 {
            edges
                .iter()
                .filter(|e| e.u < n_tiles && e.v < n_tiles)
                .map(|e| e.weight * (((k[e.v] - k[e.u]) - e.k_u_to_v).abs() as f64))
                .sum()
        };

        let mut cur_cost = total_l1(&offsets);
        for _sweep in 0..64 {
            let mut improved = false;

            // (a) Exact single-node weighted-median coordinate descent.
            for u in 0..n_tiles {
                if u == root || full_adj[u].is_empty() {
                    continue;
                }
                // For neighbor (v, k_u_to_v, w): residual is (K_v - K_u) - k_u_to_v = (K_v - k_u_to_v) - K_u.
                let targets: Vec<(i64, f64)> = full_adj[u]
                    .iter()
                    .map(|&(v, k_uv, w)| (offsets[v] - k_uv, w))
                    .collect();
                let best_k = weighted_median_int(&targets);
                if best_k != offsets[u] {
                    let old = offsets[u];
                    offsets[u] = best_k;
                    let new_cost = total_l1(&offsets);
                    if new_cost + 1e-12 < cur_cost {
                        cur_cost = new_cost;
                        improved = true;
                    } else {
                        offsets[u] = old;
                    }
                }
            }

            // (b) Exact MWST fundamental-cut shift descent: removing each tree edge splits
            // the component into side A (containing component root) and side B; shift all of B
            // by the exact weighted median integer delta minimizing L1 across the cut.
            for (ei, e) in edges.iter().enumerate() {
                if !in_tree[ei] {
                    continue;
                }
                let comp = comp_ids[e.u];
                // Find component anchor (root if comp == 0, else lowest node in comp).
                let anchor = if comp == 0 {
                    root
                } else {
                    (0..n_tiles).find(|&t| comp_ids[t] == comp).unwrap_or(e.u)
                };
                // BFS from anchor avoiding tree edge `ei`.
                let mut side_a = vec![false; n_tiles];
                let mut q = VecDeque::new();
                side_a[anchor] = true;
                q.push_back(anchor);
                while let Some(cur) = q.pop_front() {
                    for &(nxt, _, tei) in &tree_adj[cur] {
                        if tei != ei && !side_a[nxt] {
                            side_a[nxt] = true;
                            q.push_back(nxt);
                        }
                    }
                }
                let mut cut_targets: Vec<(i64, f64)> = Vec::new();
                for ce in edges {
                    if ce.u >= n_tiles || ce.v >= n_tiles || comp_ids[ce.u] != comp {
                        continue;
                    }
                    let ua = side_a[ce.u];
                    let va = side_a[ce.v];
                    if ua && !va {
                        // v in B gets shifted by +delta: residual = (K_v + delta - K_u) - k_uv -> delta = -(K_v - K_u - k_uv)
                        cut_targets
                            .push((ce.k_u_to_v - (offsets[ce.v] - offsets[ce.u]), ce.weight));
                    } else if !ua && va {
                        // u in B gets shifted by +delta: residual = (K_v - (K_u + delta)) - k_uv -> delta = (K_v - K_u - k_uv)
                        cut_targets
                            .push(((offsets[ce.v] - offsets[ce.u]) - ce.k_u_to_v, ce.weight));
                    }
                }
                let delta = weighted_median_int(&cut_targets);
                if delta != 0 {
                    for t in 0..n_tiles {
                        if comp_ids[t] == comp && !side_a[t] {
                            offsets[t] = offsets[t].saturating_add(delta);
                        }
                    }
                    let new_cost = total_l1(&offsets);
                    if new_cost + 1e-12 < cur_cost {
                        cur_cost = new_cost;
                        improved = true;
                    } else {
                        for t in 0..n_tiles {
                            if comp_ids[t] == comp && !side_a[t] {
                                offsets[t] = offsets[t].saturating_sub(delta);
                            }
                        }
                    }
                }
            }

            if !improved {
                break;
            }
        }
    }

    // 5. Audit post-reconciliation residuals & emit warnings.
    let mut residual_edges = Vec::new();
    let mut warnings = Vec::new();
    let mut weak_count = 0usize;
    for e in edges {
        if !e.strong {
            weak_count += 1;
        }
        if e.u < n_tiles && e.v < n_tiles && comp_ids[e.u] == comp_ids[e.v] {
            let res = (offsets[e.v] - offsets[e.u]) - e.k_u_to_v;
            if res != 0 {
                residual_edges.push((e.u_tile, e.v_tile, res));
            }
        }
    }
    if weak_count > 0 {
        warnings.push(format!("{TILE_SEAM_WEAK_WARNING} ({weak_count} seams)"));
    }
    if !residual_edges.is_empty() {
        let coords: Vec<String> = residual_edges
            .iter()
            .take(8)
            .map(|(u, v, r)| format!("[{},{}]->[{},{}]:{r:+}cy", u[0], u[1], v[0], v[1]))
            .collect();
        warnings.push(format!(
            "{TILE_SEAM_CLOSURE_RESIDUAL_WARNING} (residuals={}, edges=[{}])",
            residual_edges.len(),
            coords.join(", ")
        ));
    }

    SeamSolveResult {
        tile_cycle_offsets: offsets,
        tile_component_ids: comp_ids,
        loops_checked,
        closure_residuals: residual_edges.len(),
        residual_edges,
        warnings,
    }
}

/// Output paths written incrementally during Stage 3 tiled unwrap stitching.
pub struct TiledUnwrapOutputPaths<'a> {
    pub unwrapped_phase_tif: &'a Path,
    pub los_displacement_tif: &'a Path,
    pub conncomp_tif: &'a Path,
}

/// Complete QC and telemetry result returned by [`run_tiled_unwrap_to_geotiffs`].
#[derive(Debug, Clone)]
pub struct TiledUnwrapSummary {
    pub unwrap_qc: UnwrapQcReport,
    pub tile_grid: [usize; 2],
    pub tile_size: usize,
    pub tile_overlap: usize,
    pub unwrapper_backend: String,
    pub seam_closure_loops_checked: usize,
    pub seam_closure_residuals: usize,
    pub seam_max_phase_jump_rad: f64,
    pub tiles_resumed: usize,
    pub tiles_computed: usize,
    pub warnings: Vec<String>,
    pub any_bigtiff: bool,
}

/// Runs Stage 2 (overlapped tile-parallel phase unwrapping with atomic checkpoints)
/// and Stage 3 (overlap seam stitching, global `2*pi` reconciliation, and `O(W)`
/// streaming GeoTIFF/BigTIFF export).
#[allow(clippy::too_many_arguments)]
pub fn run_tiled_unwrap_to_geotiffs(
    phase_utm_tif: &Path,
    coherence_utm_tif: &Path,
    ov: GslcOverlapWindow,
    pixel_scale_m: [f64; 2],
    wavelength_m: f64,
    cfg: &TiledUnwrapConfig,
    backend: &dyn TiledUnwrapperBackend,
    checkpoint_dir: &Path,
    config_fingerprint_sha256: &str,
    out_paths: &TiledUnwrapOutputPaths<'_>,
    tiff_opts: StreamingTiffOptions,
    cleanup_checkpoints_on_success: bool,
    cancel: Option<&AtomicBool>,
) -> Result<TiledUnwrapSummary, BurstL2Error> {
    cfg.validate()?;
    if !wavelength_m.is_finite() || wavelength_m <= 0.0 {
        return Err(inv(format!("invalid wavelength_m {wavelength_m}")));
    }
    check_cancelled(cancel)?;
    check_no_symlink_ancestors(checkpoint_dir, "tile checkpoint dir")?;
    if let Ok(md) = fs::symlink_metadata(checkpoint_dir) {
        if md.file_type().is_symlink() || !md.file_type().is_dir() {
            return Err(inv(format!(
                "tile checkpoint dir '{}' must be a real non-symlink directory",
                checkpoint_dir.display()
            )));
        }
    } else {
        fs::create_dir_all(checkpoint_dir).map_err(|e| {
            BurstL2Error::io(
                format!("create tile checkpoint dir '{}'", checkpoint_dir.display()),
                e,
            )
        })?;
    }

    let r_probe = ProjectedGeoTiffReader::open(phase_utm_tif)?;
    let (width, height) = (r_probe.width(), r_probe.height());
    let r_coh_probe = ProjectedGeoTiffReader::open(coherence_utm_tif)?;
    if (r_coh_probe.width(), r_coh_probe.height()) != (width, height) {
        return Err(inv(
            "tiled unwrap phase and coherence GeoTIFF dimensions do not match",
        ));
    }
    drop(r_probe);
    drop(r_coh_probe);

    let (tile_grid, tiles) = build_tile_grid(width, height, cfg.tile_size, cfg.tile_overlap)?;
    let [n_ty, n_tx] = tile_grid;
    let n_tiles = tiles.len();

    // Stage 2: Bounded-concurrency tile-parallel unwrap with atomic checkpoints.
    let n_workers = compute_tiled_worker_count(cfg.ram_budget_mb).min(n_tiles.max(1));
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(n_workers)
        .build()
        .map_err(|e| inv(format!("create tiled unwrap thread pool: {e}")))?;

    let resumed_counter = AtomicUsize::new(0);
    let computed_counter = AtomicUsize::new(0);

    struct TileRunMeta {
        manifest: TileCheckpointManifest,
        warning: Option<String>,
    }

    let tile_metas: Result<Vec<TileRunMeta>, BurstL2Error> = pool.install(|| {
        tiles
            .par_iter()
            .map(|tile| {
                check_cancelled(cancel)?;
                if cfg.resume_skip_valid {
                    if let Some(existing) =
                        validate_tile_checkpoint(checkpoint_dir, tile, config_fingerprint_sha256)?
                    {
                        resumed_counter.fetch_add(1, Ordering::Relaxed);
                        let restored_warning = existing.warning.clone();
                        return Ok(TileRunMeta {
                            manifest: existing,
                            warning: restored_warning,
                        });
                    }
                }
                check_cancelled(cancel)?;
                let t0 = Instant::now();
                let mut pr = ProjectedGeoTiffReader::open(phase_utm_tif)?;
                let mut cr = ProjectedGeoTiffReader::open(coherence_utm_tif)?;
                let wph = pr.read_f32_window(tile.pad_r0, tile.pad_r1, tile.pad_c0, tile.pad_c1)?;
                let coh = cr.read_f32_window(tile.pad_r0, tile.pad_r1, tile.pad_c0, tile.pad_c1)?;
                check_cancelled(cancel)?;
                let out = backend.unwrap_tile(tile, &wph, &coh, wavelength_m, &cfg.unwrap)?;
                check_cancelled(cancel)?;
                let elapsed_ms = t0.elapsed().as_millis() as u64;
                let manifest = save_tile_checkpoint(
                    checkpoint_dir,
                    tile,
                    config_fingerprint_sha256,
                    &out,
                    elapsed_ms,
                )?;
                computed_counter.fetch_add(1, Ordering::Relaxed);
                Ok(TileRunMeta {
                    manifest,
                    warning: out.warning,
                })
            })
            .collect()
    });
    let tile_metas = tile_metas?;
    let tiles_resumed = resumed_counter.load(Ordering::Relaxed);
    let tiles_computed = computed_counter.load(Ordering::Relaxed);

    let mut warnings = Vec::new();
    let mut total_residues = 0u64;
    let mut total_valid_2x2 = 0u64;
    let mut any_qgff_fallback = false;
    for tm in &tile_metas {
        total_residues = total_residues.saturating_add(tm.manifest.residue_count);
        total_valid_2x2 = total_valid_2x2.saturating_add(tm.manifest.valid_2x2_cells);
        if tm.warning.as_deref() == Some(MCF_FALLBACK_WARNING)
            || (cfg.unwrap.method == UnwrapMethod::Mcf
                && tm.manifest.unwrapper_used == "rust_quality_guided_flood_fill")
        {
            any_qgff_fallback = true;
        }
        if let Some(ref w) = tm.warning {
            if !warnings.contains(w) {
                warnings.push(w.clone());
            }
        }
    }
    if any_qgff_fallback && !warnings.iter().any(|w| w == MCF_FALLBACK_WARNING) {
        warnings.push(MCF_FALLBACK_WARNING.to_string());
    }

    // Stage 3a: Extract strictly primary (u_cc == 1 && v_cc == 1) seam edges AND
    // per-component overlap links for globally unique secondary `conncomp` reconciliation.
    check_cancelled(cancel)?;
    let mut coh_reader = ProjectedGeoTiffReader::open(coherence_utm_tif)?;
    let mut seam_edges: Vec<SeamEdge> = Vec::new();
    let mut comp_links: Vec<ComponentSeamLink> = Vec::new();
    for tr in 0..n_ty {
        for tc in 0..n_tx {
            let u = tr * n_tx + tc;
            let tu = &tiles[u];
            // Right neighbor (tr, tc + 1)
            if tc + 1 < n_tx {
                let v = tr * n_tx + (tc + 1);
                let tv = &tiles[v];
                let ext = extract_overlap_seam_and_links(
                    checkpoint_dir,
                    &mut coh_reader,
                    tu,
                    tv,
                    tu.core_r0,
                    tu.core_r1,
                    tv.pad_c0,
                    tu.pad_c1,
                    cfg,
                )?;
                if let Some(edge) = ext.primary_seam {
                    seam_edges.push(edge);
                }
                comp_links.extend(ext.component_links);
            }
            // Bottom neighbor (tr + 1, tc)
            if tr + 1 < n_ty {
                let v = (tr + 1) * n_tx + tc;
                let tv = &tiles[v];
                let ext = extract_overlap_seam_and_links(
                    checkpoint_dir,
                    &mut coh_reader,
                    tu,
                    tv,
                    tv.pad_r0,
                    tu.pad_r1,
                    tu.core_c0,
                    tu.core_c1,
                    cfg,
                )?;
                if let Some(edge) = ext.primary_seam {
                    seam_edges.push(edge);
                }
                comp_links.extend(ext.component_links);
            }
        }
    }

    // Choose global reference pixel (explicit user ref if valid, else highest-coherence cc==1 core pixel).
    let (root_tile, ref_pixel, ref_local_unw) = select_global_reference_pixel(
        checkpoint_dir,
        &mut coh_reader,
        &tiles,
        cfg.unwrap.reference_pixel,
        width,
        height,
    )?;

    // Solve global integer 2*pi cycle offsets & cycle-closure audit strictly on primary seams.
    let seam_sol = solve_seam_graph(n_tiles, root_tile, &seam_edges);
    warnings.extend(seam_sol.warnings.clone());

    // Build globally unique non-colliding `conncomp` labels + per-component cycle shifts
    // across `(tile_id, local_cc)` so disconnected islands never merge into `out_cc = 1`
    // and unrelated islands across distinct tiles never collide on `out_cc = 2`.
    let global_cc =
        build_global_component_map(checkpoint_dir, &tiles, root_tile, &seam_sol, &comp_links)?;

    let mut phase_reader = ProjectedGeoTiffReader::open(phase_utm_tif)?;
    let ref_wrap_val = phase_reader
        .read_f32_window(
            ref_pixel[0],
            ref_pixel[0] + 1,
            ref_pixel[1],
            ref_pixel[1] + 1,
        )?
        .first()
        .copied()
        .unwrap_or(0.0);
    let ref_wrapped_phase_rad = if ref_wrap_val.is_finite() {
        ref_wrap_val as f64
    } else {
        0.0
    };
    let phi_global_ref = if ref_local_unw.is_finite() {
        ref_local_unw + TWO_PI * (seam_sol.tile_cycle_offsets[root_tile] as f64)
    } else {
        0.0
    };

    // Stage 3b: Stream stitched core rows directly into projected GeoTIFF/BigTIFFs in O(W) RAM.
    let mut unw_writer = StreamingProjectedGeoTiffWriter::create_float32(
        out_paths.unwrapped_phase_tif,
        width,
        height,
        ov.epsg,
        ov.origin_x,
        ov.origin_y,
        pixel_scale_m[0],
        pixel_scale_m[1],
        tiff_opts,
    )?;
    let mut los_writer = StreamingProjectedGeoTiffWriter::create_float32(
        out_paths.los_displacement_tif,
        width,
        height,
        ov.epsg,
        ov.origin_x,
        ov.origin_y,
        pixel_scale_m[0],
        pixel_scale_m[1],
        tiff_opts,
    )?;
    let mut cc_writer = StreamingProjectedGeoTiffWriter::create_u8(
        out_paths.conncomp_tif,
        width,
        height,
        ov.epsg,
        ov.origin_x,
        ov.origin_y,
        pixel_scale_m[0],
        pixel_scale_m[1],
        tiff_opts,
    )?;

    let total_pixels = (width as u64).saturating_mul(height as u64);
    let sample_stride = (total_pixels / 262_144).max(1);
    let mut los_samples: Vec<f32> = Vec::with_capacity(262_144.min(total_pixels as usize));

    let mut orig_valid_count = 0u64;
    let mut unw_valid_count = 0u64;
    let mut main_comp_count = 0u64;
    let mut rewrap_sq_sum = 0.0f64;
    let mut rewrap_count = 0u64;
    let mut los_sum = 0.0f64;
    let mut los_min = f64::INFINITY;
    let mut los_max = f64::NEG_INFINITY;
    let mut seam_max_phase_jump_rad = 0.0f64;

    // Keep previous bottom row of tile-row `tr - 1` (just 1 row = O(W)) to audit horizontal seams.
    let mut prev_row_unw: Vec<f32> = Vec::new();
    let mut prev_row_wrap: Vec<f32> = Vec::new();
    let mut prev_row_coh: Vec<f32> = Vec::new();
    let mut prev_row_cc: Vec<u8> = Vec::new();

    let mut row_unw = vec![f32::NAN; width];
    let mut row_los = vec![f32::NAN; width];
    let mut row_cc = vec![0u8; width];

    for tr in 0..n_ty {
        check_cancelled(cancel)?;
        let row_r0 = tiles[tr * n_tx].core_r0;
        let row_r1 = tiles[tr * n_tx].core_r1;

        // Open the `n_tx` checkpoint files for this tile-row (O(n_tx) handles, O(W) RAM).
        let mut unw_files: Vec<File> = Vec::with_capacity(n_tx);
        let mut cc_files: Vec<File> = Vec::with_capacity(n_tx);
        for tc in 0..n_tx {
            let paths = tile_checkpoint_paths(checkpoint_dir, tr, tc);
            unw_files.push(
                File::open(&paths.unw_bin)
                    .map_err(|e| BurstL2Error::io("open tile unw checkpoint", e))?,
            );
            cc_files.push(
                File::open(&paths.cc_bin)
                    .map_err(|e| BurstL2Error::io("open tile cc checkpoint", e))?,
            );
        }

        let mut tile_u8_scratch: Vec<u8> = Vec::new();
        let mut tile_f32_raw: Vec<u8> = Vec::new();

        for gr in row_r0..row_r1 {
            if gr % 128 == 0 {
                check_cancelled(cancel)?;
            }
            let wrap_row = phase_reader.read_f32_window(gr, gr + 1, 0, width)?;
            let coh_row = coh_reader.read_f32_window(gr, gr + 1, 0, width)?;
            row_unw.fill(f32::NAN);
            row_los.fill(f32::NAN);
            row_cc.fill(0);

            for tc in 0..n_tx {
                let tid = tr * n_tx + tc;
                let t = &tiles[tid];
                let lr = gr - t.pad_r0;
                let lc0 = t.core_c0 - t.pad_c0;
                let cw = t.core_width();
                let pw = t.pad_width();

                let unw_off = ((lr as u64) * (pw as u64) + (lc0 as u64)) * 4;
                unw_files[tc]
                    .seek(SeekFrom::Start(unw_off))
                    .map_err(|e| BurstL2Error::io("seek tile unw core row", e))?;
                tile_f32_raw.resize(cw * 4, 0u8);
                unw_files[tc]
                    .read_exact(&mut tile_f32_raw)
                    .map_err(|e| BurstL2Error::io("read tile unw core row", e))?;

                let cc_off = (lr as u64) * (pw as u64) + (lc0 as u64);
                cc_files[tc]
                    .seek(SeekFrom::Start(cc_off))
                    .map_err(|e| BurstL2Error::io("seek tile cc core row", e))?;
                tile_u8_scratch.resize(cw, 0u8);
                cc_files[tc]
                    .read_exact(&mut tile_u8_scratch)
                    .map_err(|e| BurstL2Error::io("read tile cc core row", e))?;

                for local_c in 0..cw {
                    let gc = t.core_c0 + local_c;
                    let wp = wrap_row[gc];
                    if wp.is_finite() {
                        orig_valid_count += 1;
                    }
                    let cc = tile_u8_scratch[local_c];
                    let b = &tile_f32_raw[local_c * 4..(local_c + 1) * 4];
                    let phi_local = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    if cc == 0 || !phi_local.is_finite() {
                        continue;
                    }
                    let out_cc = global_cc.label_for(tid, cc);
                    if out_cc == 0 {
                        continue;
                    }
                    let k_shift = TWO_PI * (global_cc.cycle_offset_for(tid, cc) as f64);
                    let u_f64 = (phi_local as f64) + k_shift - phi_global_ref;
                    let los_f64 = phase_to_los_mm(u_f64, wavelength_m);
                    row_unw[gc] = u_f64 as f32;
                    row_los[gc] = los_f64 as f32;
                    row_cc[gc] = out_cc;
                    unw_valid_count += 1;
                    if out_cc == 1 {
                        main_comp_count += 1;
                        if wp.is_finite() {
                            let err = wrap_principal(u_f64 - ((wp as f64) - ref_wrapped_phase_rad));
                            rewrap_sq_sum += err * err;
                            rewrap_count += 1;
                        }
                    }
                    los_sum += los_f64;
                    if los_f64 < los_min {
                        los_min = los_f64;
                    }
                    if los_f64 > los_max {
                        los_max = los_f64;
                    }
                    let g_idx = (gr as u64) * (width as u64) + (gc as u64);
                    if g_idx.is_multiple_of(sample_stride) {
                        los_samples.push(los_f64 as f32);
                    }
                }
            }

            // Audit vertical tile-seam boundary jumps across adjacent core columns.
            for tc in 0..n_tx.saturating_sub(1) {
                let c_left = tiles[tr * n_tx + tc].core_c1.saturating_sub(1);
                let c_right = c_left + 1;
                if c_right < width
                    && row_cc[c_left] == 1
                    && row_cc[c_right] == 1
                    && row_unw[c_left].is_finite()
                    && row_unw[c_right].is_finite()
                    && wrap_row[c_left].is_finite()
                    && wrap_row[c_right].is_finite()
                    && (coh_row[c_left] as f64) >= cfg.seam_coherence_min
                    && (coh_row[c_right] as f64) >= cfg.seam_coherence_min
                {
                    let du = (row_unw[c_right] as f64) - (row_unw[c_left] as f64);
                    let dw = wrap_principal((wrap_row[c_right] as f64) - (wrap_row[c_left] as f64));
                    let jump = (du - dw).abs();
                    if jump > seam_max_phase_jump_rad {
                        seam_max_phase_jump_rad = jump;
                    }
                }
            }

            // Audit horizontal tile-seam boundary jump at the first row of tile-row `tr > 0`.
            if tr > 0 && gr == row_r0 && prev_row_unw.len() == width {
                for gc in 0..width {
                    if prev_row_cc[gc] == 1
                        && row_cc[gc] == 1
                        && prev_row_unw[gc].is_finite()
                        && row_unw[gc].is_finite()
                        && prev_row_wrap[gc].is_finite()
                        && wrap_row[gc].is_finite()
                        && (prev_row_coh[gc] as f64) >= cfg.seam_coherence_min
                        && (coh_row[gc] as f64) >= cfg.seam_coherence_min
                    {
                        let du = (row_unw[gc] as f64) - (prev_row_unw[gc] as f64);
                        let dw = wrap_principal((wrap_row[gc] as f64) - (prev_row_wrap[gc] as f64));
                        let jump = (du - dw).abs();
                        if jump > seam_max_phase_jump_rad {
                            seam_max_phase_jump_rad = jump;
                        }
                    }
                }
            }

            unw_writer.write_f32_rows(&row_unw)?;
            los_writer.write_f32_rows(&row_los)?;
            cc_writer.write_u8_rows(&row_cc)?;

            if gr + 1 == row_r1 && tr + 1 < n_ty {
                prev_row_unw.clone_from(&row_unw);
                prev_row_wrap = wrap_row;
                prev_row_coh = coh_row;
                prev_row_cc.clone_from(&row_cc);
            }
        }
    }

    let s_unw = unw_writer.finish()?;
    let s_los = los_writer.finish()?;
    let s_cc = cc_writer.finish()?;
    let any_bigtiff = s_unw.is_bigtiff || s_los.is_bigtiff || s_cc.is_bigtiff;

    let re_wrapped_rmse_rad = if rewrap_count > 0 {
        (rewrap_sq_sum / (rewrap_count as f64)).sqrt()
    } else {
        0.0
    };
    let unwrapped_valid_ratio = if orig_valid_count > 0 {
        (unw_valid_count as f64) / (orig_valid_count as f64)
    } else {
        0.0
    };
    let main_component_ratio = if orig_valid_count > 0 {
        (main_comp_count as f64) / (orig_valid_count as f64)
    } else {
        0.0
    };
    let residue_density = if total_valid_2x2 > 0 {
        (total_residues as f64) / (total_valid_2x2 as f64)
    } else {
        0.0
    };
    let (los_min_mm, los_max_mm, los_mean_mm, los_p98_abs_mm) = if unw_valid_count == 0 {
        (0.0, 0.0, 0.0, 0.0)
    } else {
        let mut abs_vals: Vec<f32> = los_samples.iter().map(|v| v.abs()).collect();
        abs_vals.sort_by(|a, b| a.total_cmp(b));
        let p98 = if abs_vals.is_empty() {
            0.0
        } else {
            let idx = (((abs_vals.len() - 1) as f64) * 0.98).round() as usize;
            abs_vals[idx.min(abs_vals.len() - 1)] as f64
        };
        (los_min, los_max, los_sum / (unw_valid_count as f64), p98)
    };
    let los_robust_clip_abs_mm = estimate_los_robust_clip_abs_mm(&los_samples);

    let rx = ov.origin_x + (ref_pixel[1] as f64 + 0.5) * pixel_scale_m[0];
    let ry = ov.origin_y - (ref_pixel[0] as f64 + 0.5) * pixel_scale_m[1];
    let (ref_lat, ref_lon) = utm_to_wgs84(ov.epsg, rx, ry)?;

    let effective_method = if any_qgff_fallback {
        UnwrapMethod::QualityGuided
    } else {
        cfg.unwrap.method
    };
    let unwrapper_name = if any_qgff_fallback {
        "rust_quality_guided_flood_fill".to_string()
    } else {
        tile_metas
            .first()
            .map(|tm| tm.manifest.unwrapper_used.clone())
            .unwrap_or_else(|| backend.backend_id().to_string())
    };

    let unwrap_qc = UnwrapQcReport {
        unwrapper: unwrapper_name,
        unwrap_method: effective_method,
        unwrapped_valid_ratio,
        residue_count: total_residues,
        residue_density,
        connected_components: global_cc.distinct_components,
        main_component_ratio,
        re_wrapped_rmse_rad,
        reference_pixel: ref_pixel,
        reference_latlon: [ref_lat, ref_lon],
        reference_wrapped_phase_rad: ref_wrapped_phase_rad,
        los_min_mm,
        los_max_mm,
        los_mean_mm,
        los_p98_abs_mm,
        los_robust_clip_abs_mm,
    };

    if cleanup_checkpoints_on_success {
        if let Ok(md) = fs::symlink_metadata(checkpoint_dir) {
            if !md.file_type().is_symlink() && md.is_dir() {
                let _ = fs::remove_dir_all(checkpoint_dir);
            }
        }
    }

    Ok(TiledUnwrapSummary {
        unwrap_qc,
        tile_grid,
        tile_size: cfg.tile_size,
        tile_overlap: cfg.tile_overlap,
        unwrapper_backend: backend.backend_id().to_string(),
        seam_closure_loops_checked: seam_sol.loops_checked,
        seam_closure_residuals: seam_sol.closure_residuals,
        seam_max_phase_jump_rad,
        tiles_resumed,
        tiles_computed,
        warnings,
        any_bigtiff,
    })
}

/// Overlap link between two non-primary or cross-labeled local connected components
/// `(tile_u, u_cc)` and `(tile_v, v_cc)` across an adjacent tile overlap strip.
#[derive(Debug, Clone)]
struct ComponentSeamLink {
    u_key: (usize, u8),
    v_key: (usize, u8),
    k_u_to_v: i64,
    weight: f64,
}

struct OverlapExtraction {
    primary_seam: Option<SeamEdge>,
    component_links: Vec<ComponentSeamLink>,
}

struct GlobalComponentMap {
    labels: BTreeMap<(usize, u8), u8>,
    cycle_offsets: BTreeMap<(usize, u8), i64>,
    distinct_components: usize,
}

impl GlobalComponentMap {
    fn label_for(&self, tile_id: usize, local_cc: u8) -> u8 {
        self.labels.get(&(tile_id, local_cc)).copied().unwrap_or(0)
    }

    fn cycle_offset_for(&self, tile_id: usize, local_cc: u8) -> i64 {
        self.cycle_offsets
            .get(&(tile_id, local_cc))
            .copied()
            .unwrap_or(0)
    }
}

/// Builds globally unique `conncomp` labels (`1..=255`) and exact per-component `2*pi`
/// integer shifts across `(tile_id, local_cc)` pairs.
///
/// Guarantees:
/// 1. Only tiles connected to `root_tile` via strictly primary (`u_cc == 1 && v_cc == 1`)
///    seams receive global `out_cc = 1`.
/// 2. Secondary islands spanning a tile seam (e.g., `(tile 0, cc = 2)` overlapping
///    `(tile 1, cc = 1)` where tile 1 is disconnected from the mainland) are stitched into
///    one shared non-`1` component ID with continuous integer `2*pi` offset.
/// 3. Unrelated disconnected islands in different tiles receive distinct global IDs
///    (never colliding on `2`, clamping >255 to `255`), and `distinct_components` reports
///    the true count of distinct global components present in tile cores.
fn build_global_component_map(
    ckpt_dir: &Path,
    tiles: &[TileBounds],
    root_tile: usize,
    seam_sol: &SeamSolveResult,
    comp_links: &[ComponentSeamLink],
) -> Result<GlobalComponentMap, BurstL2Error> {
    let mut core_counts: BTreeMap<(usize, u8), u64> = BTreeMap::new();
    for t in tiles {
        let paths = tile_checkpoint_paths(ckpt_dir, t.tr, t.tc);
        let lr0 = t.core_r0 - t.pad_r0;
        let lr1 = t.core_r1 - t.pad_r0;
        let lc0 = t.core_c0 - t.pad_c0;
        let lc1 = t.core_c1 - t.pad_c0;
        let core_cc = read_tile_u8_subrect(&paths.cc_bin, t.pad_width(), lr0, lr1, lc0, lc1)?;
        for &cc in &core_cc {
            if cc > 0 {
                *core_counts.entry((t.tile_id, cc)).or_insert(0) += 1;
            }
        }
    }

    let mut key_to_idx: BTreeMap<(usize, u8), usize> = BTreeMap::new();
    let mut idx_to_key: Vec<(usize, u8)> = Vec::new();
    let mut intern = |k: (usize, u8)| -> usize {
        if let Some(&id) = key_to_idx.get(&k) {
            id
        } else {
            let id = idx_to_key.len();
            key_to_idx.insert(k, id);
            idx_to_key.push(k);
            id
        }
    };

    for &k in core_counts.keys() {
        intern(k);
    }
    for link in comp_links {
        intern(link.u_key);
        intern(link.v_key);
    }
    for t in tiles {
        if seam_sol.tile_component_ids.get(t.tile_id).copied() == Some(0)
            && core_counts.contains_key(&(t.tile_id, 1))
        {
            intern((t.tile_id, 1));
        }
    }
    let root_primary_key = (root_tile, 1u8);
    let root_primary_idx = key_to_idx.get(&root_primary_key).copied();

    let n_nodes = idx_to_key.len();
    let mut uf = UnionFind::new(n_nodes);

    // 1. Identify strictly primary root-connected `(tile_id, 1)` nodes.
    let mut is_root_primary_node = vec![false; n_nodes];
    if let Some(root_idx) = root_primary_idx {
        is_root_primary_node[root_idx] = true;
        for t in tiles {
            if seam_sol.tile_component_ids.get(t.tile_id).copied() == Some(0) {
                if let Some(&ni) = key_to_idx.get(&(t.tile_id, 1)) {
                    uf.union(root_idx, ni);
                    is_root_primary_node[ni] = true;
                }
            }
        }
    }

    // 2. Union secondary / non-root components connected across overlap strips via Kruskal MWST,
    //    strictly prohibiting any merge into the root primary mainland component!
    let mut link_order: Vec<usize> = (0..comp_links.len()).collect();
    link_order.sort_by(|&a, &b| {
        comp_links[b]
            .weight
            .total_cmp(&comp_links[a].weight)
            .then_with(|| comp_links[a].u_key.cmp(&comp_links[b].u_key))
            .then_with(|| comp_links[a].v_key.cmp(&comp_links[b].v_key))
    });
    let mut sec_tree_adj: Vec<Vec<(usize, i64)>> = vec![Vec::new(); n_nodes];
    for &li in &link_order {
        let link = &comp_links[li];
        let (Some(&ui), Some(&vi)) = (key_to_idx.get(&link.u_key), key_to_idx.get(&link.v_key))
        else {
            continue;
        };
        if is_root_primary_node[ui] || is_root_primary_node[vi] {
            continue;
        }
        if uf.union(ui, vi) {
            sec_tree_adj[ui].push((vi, link.k_u_to_v));
            sec_tree_adj[vi].push((ui, -link.k_u_to_v));
        }
    }

    // 3. Group all core-present nodes by their Union-Find representative.
    let root_rep = root_primary_idx.map(|ri| uf.find(ri));
    let mut group_members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut group_core_px: BTreeMap<usize, u64> = BTreeMap::new();
    for (idx, &key) in idx_to_key.iter().enumerate() {
        let rep = uf.find(idx);
        group_members.entry(rep).or_default().push(idx);
        if let Some(&cnt) = core_counts.get(&key) {
            *group_core_px.entry(rep).or_insert(0) += cnt;
        }
    }

    let mut non_root_groups: Vec<(usize, u64, (usize, u8))> = Vec::new();
    for (&rep, &px) in &group_core_px {
        if px == 0 || Some(rep) == root_rep {
            continue;
        }
        let min_key = group_members
            .get(&rep)
            .and_then(|m| m.iter().map(|&i| idx_to_key[i]).min())
            .unwrap_or((usize::MAX, u8::MAX));
        non_root_groups.push((rep, px, min_key));
    }
    non_root_groups.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));

    let mut labels: BTreeMap<(usize, u8), u8> = BTreeMap::new();
    let mut cycle_offsets: BTreeMap<(usize, u8), i64> = BTreeMap::new();
    let mut distinct_components = 0usize;

    // Assign global label `1` and exact primary MWST/L1 cycle shifts to root primary group.
    if let Some(rrep) = root_rep {
        if group_core_px.get(&rrep).copied().unwrap_or(0) > 0 {
            distinct_components += 1;
            if let Some(members) = group_members.get(&rrep) {
                for &mi in members {
                    let key = idx_to_key[mi];
                    labels.insert(key, 1u8);
                    let k_off = seam_sol.tile_cycle_offsets.get(key.0).copied().unwrap_or(0);
                    cycle_offsets.insert(key, k_off);
                }
            }
        }
    }

    // Assign globally unique labels `2..=255` and BFS-propagated exact 2*pi shifts to each
    // secondary / disconnected component equivalence class.
    for (rank, (rep, _px, _min_key)) in non_root_groups.into_iter().enumerate() {
        distinct_components += 1;
        let label = (rank + 2).min(255) as u8;
        let Some(members) = group_members.get(&rep) else {
            continue;
        };
        let mut sorted_members = members.clone();
        sorted_members.sort_by_key(|&i| idx_to_key[i]);
        let mut visited = BTreeMap::new();
        for &anchor in &sorted_members {
            if visited.contains_key(&anchor) {
                continue;
            }
            visited.insert(anchor, 0i64);
            let mut q = VecDeque::new();
            q.push_back(anchor);
            while let Some(u) = q.pop_front() {
                let ku = visited.get(&u).copied().unwrap_or(0);
                for &(v, k_uv) in &sec_tree_adj[u] {
                    if let std::collections::btree_map::Entry::Vacant(e) = visited.entry(v) {
                        e.insert(ku.saturating_add(k_uv));
                        q.push_back(v);
                    }
                }
            }
        }
        for (&mi, &k_off) in &visited {
            let key = idx_to_key[mi];
            labels.insert(key, label);
            cycle_offsets.insert(key, k_off);
        }
    }

    Ok(GlobalComponentMap {
        labels,
        cycle_offsets,
        distinct_components,
    })
}

#[allow(clippy::too_many_arguments)]
fn extract_overlap_seam_and_links(
    ckpt_dir: &Path,
    coh_reader: &mut ProjectedGeoTiffReader,
    tu: &TileBounds,
    tv: &TileBounds,
    ov_r0: usize,
    ov_r1: usize,
    ov_c0: usize,
    ov_c1: usize,
    cfg: &TiledUnwrapConfig,
) -> Result<OverlapExtraction, BurstL2Error> {
    if ov_r0 >= ov_r1 || ov_c0 >= ov_c1 {
        return Ok(OverlapExtraction {
            primary_seam: None,
            component_links: Vec::new(),
        });
    }
    let pu = tile_checkpoint_paths(ckpt_dir, tu.tr, tu.tc);
    let pv = tile_checkpoint_paths(ckpt_dir, tv.tr, tv.tc);
    let u_unw = read_tile_f32_subrect(
        &pu.unw_bin,
        tu.pad_width(),
        ov_r0 - tu.pad_r0,
        ov_r1 - tu.pad_r0,
        ov_c0 - tu.pad_c0,
        ov_c1 - tu.pad_c0,
    )?;
    let u_cc = read_tile_u8_subrect(
        &pu.cc_bin,
        tu.pad_width(),
        ov_r0 - tu.pad_r0,
        ov_r1 - tu.pad_r0,
        ov_c0 - tu.pad_c0,
        ov_c1 - tu.pad_c0,
    )?;
    let v_unw = read_tile_f32_subrect(
        &pv.unw_bin,
        tv.pad_width(),
        ov_r0 - tv.pad_r0,
        ov_r1 - tv.pad_r0,
        ov_c0 - tv.pad_c0,
        ov_c1 - tv.pad_c0,
    )?;
    let v_cc = read_tile_u8_subrect(
        &pv.cc_bin,
        tv.pad_width(),
        ov_r0 - tv.pad_r0,
        ov_r1 - tv.pad_r0,
        ov_c0 - tv.pad_c0,
        ov_c1 - tv.pad_c0,
    )?;
    let coh = coh_reader.read_f32_window(ov_r0, ov_r1, ov_c0, ov_c1)?;

    // Strictly separate primary `(1, 1)` seam observations from non-primary `(u_cc, v_cc)` pairs.
    let mut primary_obs: Vec<(f64, f64)> = Vec::new();
    let mut secondary_obs: BTreeMap<(u8, u8), Vec<(f64, f64)>> = BTreeMap::new();
    for i in 0..coh.len() {
        let g = coh[i] as f64;
        if !g.is_finite() || g < cfg.seam_coherence_min {
            continue;
        }
        let phi_u = u_unw[i];
        let phi_v = v_unw[i];
        if !phi_u.is_finite() || !phi_v.is_finite() {
            continue;
        }
        let uc = u_cc[i];
        let vc = v_cc[i];
        if uc == 0 || vc == 0 {
            continue;
        }
        let delta = (phi_u as f64) - (phi_v as f64);
        let w = (g * g).max(1e-6);
        if uc == 1 && vc == 1 {
            primary_obs.push((delta, w));
        } else {
            secondary_obs.entry((uc, vc)).or_default().push((delta, w));
        }
    }

    let primary_seam = if let Some(med_delta) = weighted_median_f64(primary_obs.clone()) {
        let k_u_to_v = (med_delta / TWO_PI).round() as i64;
        let target_shift = (k_u_to_v as f64) * TWO_PI;
        let mut inlier_count = 0usize;
        let mut w_raw = 0.0f64;
        let mut residuals: Vec<(f64, f64)> = Vec::with_capacity(primary_obs.len());
        for &(delta, w) in &primary_obs {
            let r = (delta - target_shift).abs();
            residuals.push((r, w));
            if r < cfg.seam_inlier_threshold_rad {
                inlier_count += 1;
                w_raw += w;
            }
        }
        let total_obs = primary_obs.len();
        let inlier_fraction = (inlier_count as f64) / (total_obs.max(1) as f64);
        let strong = inlier_count >= cfg.seam_min_inlier_count
            && inlier_fraction >= cfg.seam_min_inlier_fraction;
        let weight = if strong {
            w_raw.max(1e-6)
        } else {
            (w_raw * 1e-3).max(1e-9)
        };
        let median_residual_rad = weighted_median_f64(residuals).unwrap_or(0.0);
        Some(SeamEdge {
            u: tu.tile_id,
            v: tv.tile_id,
            u_tile: [tu.tr, tu.tc],
            v_tile: [tv.tr, tv.tc],
            k_u_to_v,
            weight,
            inlier_count,
            total_obs,
            inlier_fraction,
            strong,
            median_residual_rad,
        })
    } else {
        None
    };

    let min_sec_inliers = cfg.seam_min_inlier_count.clamp(4, 16);
    let mut component_links = Vec::new();
    for ((uc, vc), obs) in secondary_obs {
        let Some(med_delta) = weighted_median_f64(obs.clone()) else {
            continue;
        };
        let k_u_to_v = (med_delta / TWO_PI).round() as i64;
        let target_shift = (k_u_to_v as f64) * TWO_PI;
        let mut inlier_count = 0usize;
        let mut w_raw = 0.0f64;
        for &(delta, w) in &obs {
            if (delta - target_shift).abs() < cfg.seam_inlier_threshold_rad {
                inlier_count += 1;
                w_raw += w;
            }
        }
        let inlier_fraction = (inlier_count as f64) / (obs.len().max(1) as f64);
        if inlier_count >= min_sec_inliers && inlier_fraction >= cfg.seam_min_inlier_fraction {
            component_links.push(ComponentSeamLink {
                u_key: (tu.tile_id, uc),
                v_key: (tv.tile_id, vc),
                k_u_to_v,
                weight: w_raw.max(1e-6),
            });
        }
    }

    Ok(OverlapExtraction {
        primary_seam,
        component_links,
    })
}

fn select_global_reference_pixel(
    ckpt_dir: &Path,
    coh_reader: &mut ProjectedGeoTiffReader,
    tiles: &[TileBounds],
    explicit_ref: Option<[usize; 2]>,
    width: usize,
    height: usize,
) -> Result<(usize, [usize; 2], f64), BurstL2Error> {
    if let Some([rr, rc]) = explicit_ref {
        if rr < height && rc < width {
            if let Some(t) = tiles
                .iter()
                .find(|t| rr >= t.core_r0 && rr < t.core_r1 && rc >= t.core_c0 && rc < t.core_c1)
            {
                let p = tile_checkpoint_paths(ckpt_dir, t.tr, t.tc);
                let lr = rr - t.pad_r0;
                let lc = rc - t.pad_c0;
                let cc = read_tile_u8_subrect(&p.cc_bin, t.pad_width(), lr, lr + 1, lc, lc + 1)?;
                let unw = read_tile_f32_subrect(&p.unw_bin, t.pad_width(), lr, lr + 1, lc, lc + 1)?;
                if cc.first().copied() == Some(1) && unw.first().is_some_and(|v| v.is_finite()) {
                    return Ok((t.tile_id, [rr, rc], unw[0] as f64));
                }
            }
        }
    }

    // Scan each tile's core to pick the highest-coherence interior cc==1 pixel deterministically.
    let mut best: Option<(f64, bool, usize, [usize; 2], f64)> = None;
    for t in tiles {
        let p = tile_checkpoint_paths(ckpt_dir, t.tr, t.tc);
        let lr0 = t.core_r0 - t.pad_r0;
        let lr1 = t.core_r1 - t.pad_r0;
        let lc0 = t.core_c0 - t.pad_c0;
        let lc1 = t.core_c1 - t.pad_c0;
        let cw = t.core_width();
        let ch = t.core_height();
        let cc = read_tile_u8_subrect(&p.cc_bin, t.pad_width(), lr0, lr1, lc0, lc1)?;
        let unw = read_tile_f32_subrect(&p.unw_bin, t.pad_width(), lr0, lr1, lc0, lc1)?;
        let coh = coh_reader.read_f32_window(t.core_r0, t.core_r1, t.core_c0, t.core_c1)?;
        for r in 0..ch {
            let gr = t.core_r0 + r;
            let row = r * cw;
            for c in 0..cw {
                let idx = row + c;
                if cc[idx] != 1 || !unw[idx].is_finite() || !coh[idx].is_finite() {
                    continue;
                }
                let gc = t.core_c0 + c;
                let g = (coh[idx] as f64).clamp(0.0, 1.0);
                let interior = gr > 0 && gr + 1 < height && gc > 0 && gc + 1 < width;
                let take = match best {
                    None => true,
                    Some((bg, bi, _, [br, bc], _)) => {
                        g > bg + 1e-9
                            || ((g - bg).abs() <= 1e-9 && interior && !bi)
                            || ((g - bg).abs() <= 1e-9 && interior == bi && (gr, gc) < (br, bc))
                    }
                };
                if take {
                    best = Some((g, interior, t.tile_id, [gr, gc], unw[idx] as f64));
                }
            }
        }
    }
    if let Some((_, _, tid, px, val)) = best {
        Ok((tid, px, val))
    } else {
        Ok((0, [0, 0], 0.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nisar_gslc::NISAR_L_BAND_DEFAULT_WAVELENGTH_M;
    use crate::tiff_out::{write_projected_float32_geotiff, StreamingTiffOptions};

    fn tmp_dir(tag: &str) -> PathBuf {
        let n = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("eostage_tiled_unw_{tag}_{n}"));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn dummy_overlap(w: usize, h: usize) -> GslcOverlapWindow {
        GslcOverlapWindow {
            epsg: 32_645,
            origin_x: 500_000.0,
            origin_y: 3_400_000.0,
            dx: 20.0,
            dy_abs: 20.0,
            width: w,
            height: h,
            master_col_offset: 0,
            master_row_offset: 0,
            secondary_col_offset: 0,
            secondary_row_offset: 0,
            overlap_ratio: 1.0,
        }
    }

    fn make_synthetic_ramp(w: usize, h: usize) -> (Vec<f64>, Vec<f32>, Vec<f32>) {
        let mut phi_true = Vec::with_capacity(w * h);
        let mut wph = Vec::with_capacity(w * h);
        let mut coh = Vec::with_capacity(w * h);
        for r in 0..h {
            for c in 0..w {
                // Multi-fringe ramp + smooth Gaussian dome (~6 fringes across scene).
                let dr = (r as f64 - 0.5 * h as f64) / (0.25 * h as f64);
                let dc = (c as f64 - 0.5 * w as f64) / (0.25 * w as f64);
                let pt = 0.14 * (r as f64) + 0.11 * (c as f64) + 4.5 * (-(dr * dr + dc * dc)).exp();
                phi_true.push(pt);
                wph.push(wrap_principal(pt) as f32);
                coh.push(0.92f32);
            }
        }
        (phi_true, wph, coh)
    }

    #[test]
    fn tiled_unwrap_2x2_and_3x3_synthetic_ramp_recovers_phase_under_0_05_rad_and_zero_seam_jump() {
        for (label, w, h, tile_size, overlap, expected_grid) in [
            (
                "2x2",
                128usize,
                128usize,
                64usize,
                16usize,
                [2usize, 2usize],
            ),
            ("3x3", 192, 192, 64, 16, [3, 3]),
        ] {
            let tmp = tmp_dir(label);
            let (phi_true, wph, coh) = make_synthetic_ramp(w, h);
            let phase_tif = tmp.join("wrapped.tif");
            let coh_tif = tmp.join("coh.tif");
            write_projected_float32_geotiff(
                &phase_tif,
                w,
                h,
                &wph,
                32_645,
                500_000.0,
                3_400_000.0,
                20.0,
                20.0,
            )
            .unwrap();
            write_projected_float32_geotiff(
                &coh_tif,
                w,
                h,
                &coh,
                32_645,
                500_000.0,
                3_400_000.0,
                20.0,
                20.0,
            )
            .unwrap();

            let mut cfg = TiledUnwrapConfig::for_small_grid_test(tile_size, overlap);
            cfg.unwrap.min_component_pixels = 32;
            let ckpt_dir = tmp.join(TILE_CHECKPOINT_DIR_NAME);
            let unw_tif = tmp.join("unw.tif");
            let los_tif = tmp.join("los.tif");
            let cc_tif = tmp.join("cc.tif");
            let summary = run_tiled_unwrap_to_geotiffs(
                &phase_tif,
                &coh_tif,
                dummy_overlap(w, h),
                [20.0, 20.0],
                NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
                &cfg,
                &RustMcfTileBackend,
                &ckpt_dir,
                "fp_test_v1",
                &TiledUnwrapOutputPaths {
                    unwrapped_phase_tif: &unw_tif,
                    los_displacement_tif: &los_tif,
                    conncomp_tif: &cc_tif,
                },
                StreamingTiffOptions::default(),
                true,
                None,
            )
            .unwrap();

            assert_eq!(summary.tile_grid, expected_grid);
            assert_eq!(summary.seam_closure_residuals, 0);
            assert!(
                summary.seam_closure_loops_checked >= 1,
                "{label}: expected >= 1 closure loop checked"
            );
            assert!(
                summary.seam_max_phase_jump_rad < 1e-4,
                "{label}: seam jump {:.3e} rad",
                summary.seam_max_phase_jump_rad
            );
            assert!(
                summary.unwrap_qc.re_wrapped_rmse_rad < 1e-6,
                "{label}: rewrap RMSE {:.3e} rad",
                summary.unwrap_qc.re_wrapped_rmse_rad
            );
            assert!(
                !ckpt_dir.exists(),
                "checkpoint dir must be cleaned up on completion"
            );

            let mut r_unw = ProjectedGeoTiffReader::open(&unw_tif).unwrap();
            let got_unw = r_unw.read_f32_window(0, h, 0, w).unwrap();
            let valid: Vec<usize> = (0..w * h).filter(|&i| got_unw[i].is_finite()).collect();
            assert_eq!(valid.len(), w * h);
            let mean_off = valid
                .iter()
                .map(|&i| (got_unw[i] as f64) - phi_true[i])
                .sum::<f64>()
                / (valid.len() as f64);
            let rmse = (valid
                .iter()
                .map(|&i| ((got_unw[i] as f64) - (phi_true[i] + mean_off)).powi(2))
                .sum::<f64>()
                / (valid.len() as f64))
                .sqrt();
            assert!(rmse < 0.05, "{label}: phase RMSE {rmse:.5} rad >= 0.05");

            let _ = fs::remove_dir_all(&tmp);
        }
    }

    #[test]
    fn forced_cycle_closure_loop_mismatch_reconciles_l1_and_emits_warning() {
        // 2x2 tile graph with a deliberate +1 cycle curl around the 4-tile loop:
        // (0)->(1): 0 (strong w=1000), (1)->(3): 0 (strong w=1000),
        // (0)->(2): 0 (strong w=1000), (2)->(3): +1 (weak fault seam w=2.0).
        let edges = vec![
            SeamEdge {
                u: 0,
                v: 1,
                u_tile: [0, 0],
                v_tile: [0, 1],
                k_u_to_v: 0,
                weight: 1000.0,
                inlier_count: 500,
                total_obs: 500,
                inlier_fraction: 1.0,
                strong: true,
                median_residual_rad: 0.01,
            },
            SeamEdge {
                u: 1,
                v: 3,
                u_tile: [0, 1],
                v_tile: [1, 1],
                k_u_to_v: 0,
                weight: 1000.0,
                inlier_count: 500,
                total_obs: 500,
                inlier_fraction: 1.0,
                strong: true,
                median_residual_rad: 0.01,
            },
            SeamEdge {
                u: 0,
                v: 2,
                u_tile: [0, 0],
                v_tile: [1, 0],
                k_u_to_v: 0,
                weight: 1000.0,
                inlier_count: 500,
                total_obs: 500,
                inlier_fraction: 1.0,
                strong: true,
                median_residual_rad: 0.01,
            },
            SeamEdge {
                u: 2,
                v: 3,
                u_tile: [1, 0],
                v_tile: [1, 1],
                k_u_to_v: 1,
                weight: 2.0,
                inlier_count: 40,
                total_obs: 100,
                inlier_fraction: 0.4,
                strong: false,
                median_residual_rad: 0.30,
            },
        ];
        let sol = solve_seam_graph(4, 0, &edges);
        assert_eq!(sol.loops_checked, 1);
        assert_eq!(sol.closure_residuals, 1);
        assert_eq!(sol.tile_cycle_offsets, vec![0, 0, 0, 0]);
        assert!(
            sol.warnings
                .iter()
                .any(|w| w.contains(TILE_SEAM_CLOSURE_RESIDUAL_WARNING)),
            "expected TILE_SEAM_CLOSURE_RESIDUAL warning, got {:?}",
            sol.warnings
        );
    }

    #[test]
    fn mid_run_cancel_and_checkpoint_resume_skips_valid_tiles_and_recomputes_corrupted() {
        let tmp = tmp_dir("ckpt_resume");
        let (w, h) = (128usize, 128usize);
        let (_phi_true, wph, coh) = make_synthetic_ramp(w, h);
        let phase_tif = tmp.join("wrapped.tif");
        let coh_tif = tmp.join("coh.tif");
        write_projected_float32_geotiff(
            &phase_tif,
            w,
            h,
            &wph,
            32_645,
            500_000.0,
            3_400_000.0,
            20.0,
            20.0,
        )
        .unwrap();
        write_projected_float32_geotiff(
            &coh_tif,
            w,
            h,
            &coh,
            32_645,
            500_000.0,
            3_400_000.0,
            20.0,
            20.0,
        )
        .unwrap();

        let ckpt_dir = tmp.join(TILE_CHECKPOINT_DIR_NAME);
        let mut cfg = TiledUnwrapConfig::for_small_grid_test(64, 16);
        cfg.ram_budget_mb = 512; // 1 worker -> deterministic tile-by-tile order
        cfg.unwrap.min_component_pixels = 32;

        // Custom backend wrapper that cancels immediately after completing 2 tiles.
        struct CancelAfterTwoBackend {
            done: AtomicUsize,
            cancel: AtomicBool,
        }
        impl TiledUnwrapperBackend for CancelAfterTwoBackend {
            fn backend_id(&self) -> &'static str {
                "rust_mcf_tile"
            }
            fn unwrap_tile(
                &self,
                tile: &TileBounds,
                wrapped_phase: &[f32],
                coherence: &[f32],
                wavelength_m: f64,
                cfg: &UnwrapConfig,
            ) -> Result<TileUnwrapOutput, BurstL2Error> {
                let res = RustMcfTileBackend.unwrap_tile(
                    tile,
                    wrapped_phase,
                    coherence,
                    wavelength_m,
                    cfg,
                )?;
                if self.done.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                    self.cancel.store(true, Ordering::SeqCst);
                }
                Ok(res)
            }
        }

        let cancel_backend = CancelAfterTwoBackend {
            done: AtomicUsize::new(0),
            cancel: AtomicBool::new(false),
        };
        let out_paths = TiledUnwrapOutputPaths {
            unwrapped_phase_tif: &tmp.join("unw.tif"),
            los_displacement_tif: &tmp.join("los.tif"),
            conncomp_tif: &tmp.join("cc.tif"),
        };

        // Run 1: aborts mid-run after 1-2 tiles saved to checkpoint_dir.
        let err = run_tiled_unwrap_to_geotiffs(
            &phase_tif,
            &coh_tif,
            dummy_overlap(w, h),
            [20.0, 20.0],
            NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
            &cfg,
            &cancel_backend,
            &ckpt_dir,
            "fp_resume_1",
            &out_paths,
            StreamingTiffOptions::default(),
            false,
            Some(&cancel_backend.cancel),
        )
        .unwrap_err();
        assert!(err.to_string().contains("NISAR_GSLC_CANCELLED"));
        assert!(ckpt_dir.is_dir());

        // Count how many valid checkpoints were committed before cancellation.
        let (_, tiles) = build_tile_grid(w, h, 64, 16).unwrap();
        let valid_before: Vec<TileBounds> = tiles
            .iter()
            .copied()
            .filter(|t| {
                validate_tile_checkpoint(&ckpt_dir, t, "fp_resume_1")
                    .unwrap()
                    .is_some()
            })
            .collect();
        assert!(
            !valid_before.is_empty() && valid_before.len() < 4,
            "expected partial checkpoint progress, got {} of 4",
            valid_before.len()
        );

        // Corrupt the first saved checkpoint's unw.bin by flipping a byte so resume MUST recompute it!
        let corrupted_tile = valid_before[0];
        let corr_paths = tile_checkpoint_paths(&ckpt_dir, corrupted_tile.tr, corrupted_tile.tc);
        let mut raw = fs::read(&corr_paths.unw_bin).unwrap();
        raw[0] ^= 0xFF;
        fs::write(&corr_paths.unw_bin, &raw).unwrap();
        assert!(
            validate_tile_checkpoint(&ckpt_dir, &corrupted_tile, "fp_resume_1")
                .unwrap()
                .is_none(),
            "corrupted tile checkpoint must fail SHA-256 check"
        );

        // Run 2: resume with clean cancel flag. Should skip (valid_before.len() - 1) valid tiles
        // and recompute the corrupted + remaining tiles, then clean up checkpoints on completion!
        let expected_resumed = valid_before.len() - 1;
        let expected_computed = 4 - expected_resumed;
        let summary = run_tiled_unwrap_to_geotiffs(
            &phase_tif,
            &coh_tif,
            dummy_overlap(w, h),
            [20.0, 20.0],
            NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
            &cfg,
            &RustMcfTileBackend,
            &ckpt_dir,
            "fp_resume_1",
            &out_paths,
            StreamingTiffOptions::default(),
            true,
            None,
        )
        .unwrap();
        assert_eq!(summary.tiles_resumed, expected_resumed);
        assert_eq!(summary.tiles_computed, expected_computed);
        assert_eq!(summary.seam_closure_residuals, 0);
        assert!(summary.unwrap_qc.re_wrapped_rmse_rad < 1e-6);
        assert!(!ckpt_dir.exists(), "checkpoint dir cleaned after commit");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn coastal_mainland_offshore_island_and_distant_island_never_merge_or_collide() {
        let tmp = tmp_dir("coastal_islands");
        let (w, h) = (128usize, 128usize);
        let mut wph = vec![f32::NAN; w * h];
        let mut coh = vec![0.05f32; w * h];

        for r in 0..h {
            for c in 0..w {
                let idx = r * w + c;
                // 1. Coastal mainland spanning tile [0,0] and tile [1,0] (r=2..120, c=2..36).
                if (2..120).contains(&r) && (2..36).contains(&c) {
                    wph[idx] = wrap_principal(0.02 * (r as f64) + 0.01 * (c as f64)) as f32;
                    coh[idx] = 0.95;
                }
                // 2. Offshore island straddling tile [0,0] (local cc=2) and tile [0,1] (local cc=1),
                //    separated from mainland by water channel c=36..52.
                if (10..48).contains(&r) && (52..118).contains(&c) {
                    wph[idx] = wrap_principal(0.04 * (c as f64)) as f32;
                    coh[idx] = 0.90;
                }
                // 3. Distant southern island strictly inside tile [1,0] (local cc=2).
                if (84..120).contains(&r) && (42..60).contains(&c) {
                    wph[idx] = wrap_principal(-0.03 * (r as f64)) as f32;
                    coh[idx] = 0.85;
                }
                // 4. Separate southeastern island strictly inside tile [1,1] (local cc=1).
                if (84..120).contains(&r) && (80..120).contains(&c) {
                    wph[idx] = wrap_principal(0.05 * (r as f64)) as f32;
                    coh[idx] = 0.85;
                }
            }
        }

        let phase_tif = tmp.join("wrapped.tif");
        let coh_tif = tmp.join("coh.tif");
        write_projected_float32_geotiff(
            &phase_tif,
            w,
            h,
            &wph,
            32_645,
            500_000.0,
            3_400_000.0,
            20.0,
            20.0,
        )
        .unwrap();
        write_projected_float32_geotiff(
            &coh_tif,
            w,
            h,
            &coh,
            32_645,
            500_000.0,
            3_400_000.0,
            20.0,
            20.0,
        )
        .unwrap();

        let mut cfg = TiledUnwrapConfig::for_small_grid_test(64, 16);
        cfg.unwrap.min_component_pixels = 32;
        cfg.unwrap.reference_pixel = Some([20, 20]); // Anchored on mainland in tile [0, 0]
        let ckpt_dir = tmp.join(TILE_CHECKPOINT_DIR_NAME);
        let unw_tif = tmp.join("unw.tif");
        let los_tif = tmp.join("los.tif");
        let cc_tif = tmp.join("cc.tif");
        let summary = run_tiled_unwrap_to_geotiffs(
            &phase_tif,
            &coh_tif,
            dummy_overlap(w, h),
            [20.0, 20.0],
            NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
            &cfg,
            &RustMcfTileBackend,
            &ckpt_dir,
            "fp_coastal",
            &TiledUnwrapOutputPaths {
                unwrapped_phase_tif: &unw_tif,
                los_displacement_tif: &los_tif,
                conncomp_tif: &cc_tif,
            },
            StreamingTiffOptions::default(),
            true,
            None,
        )
        .unwrap();

        assert_eq!(summary.unwrap_qc.connected_components, 4);
        let mut r_cc = ProjectedGeoTiffReader::open(&cc_tif).unwrap();
        let cc = r_cc.read_u8_window(0, h, 0, w).unwrap();

        // Mainland pixels across tile [0,0] and tile [1,0] share global label 1.
        assert_eq!(cc[20 * w + 20], 1);
        assert_eq!(cc[90 * w + 20], 1);

        // Offshore island western tip (tile [0,0] local cc=2) and eastern body (tile [0,1] local cc=1)
        // MUST share one non-1 global label and NEVER be merged into mainland out_cc=1!
        let offshore_west = cc[25 * w + 56];
        let offshore_east = cc[25 * w + 90];
        assert!(
            offshore_west >= 2,
            "offshore west must not be 1 or 0: {offshore_west}"
        );
        assert_eq!(
            offshore_west, offshore_east,
            "offshore island must share one stitched global label across tile seam"
        );

        // Distant southern island (tile [1,0] local cc=2) and southeastern island (tile [1,1] local cc=1)
        // MUST NOT collide with offshore island or each other!
        let south_island = cc[100 * w + 50];
        let se_island = cc[100 * w + 100];
        assert!(south_island >= 2 && se_island >= 2);
        assert_ne!(south_island, offshore_west);
        assert_ne!(se_island, offshore_west);
        assert_ne!(south_island, se_island);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resumed_partial_mcf_fallback_preserves_warning_and_unwrapper_metadata() {
        let tmp = tmp_dir("resume_fallback_meta");
        let (w, h) = (128usize, 64usize);
        let (_phi_true, wph, coh) = make_synthetic_ramp(w, h);
        let phase_tif = tmp.join("wrapped.tif");
        let coh_tif = tmp.join("coh.tif");
        write_projected_float32_geotiff(
            &phase_tif,
            w,
            h,
            &wph,
            32_645,
            500_000.0,
            3_400_000.0,
            20.0,
            20.0,
        )
        .unwrap();
        write_projected_float32_geotiff(
            &coh_tif,
            w,
            h,
            &coh,
            32_645,
            500_000.0,
            3_400_000.0,
            20.0,
            20.0,
        )
        .unwrap();

        struct PartialFallbackBackend;
        impl TiledUnwrapperBackend for PartialFallbackBackend {
            fn backend_id(&self) -> &'static str {
                "rust_mcf_tile"
            }
            fn unwrap_tile(
                &self,
                tile: &TileBounds,
                wrapped_phase: &[f32],
                coherence: &[f32],
                wavelength_m: f64,
                cfg: &UnwrapConfig,
            ) -> Result<TileUnwrapOutput, BurstL2Error> {
                let mut out = RustMcfTileBackend.unwrap_tile(
                    tile,
                    wrapped_phase,
                    coherence,
                    wavelength_m,
                    cfg,
                )?;
                // Tile [0,0] stays MCF; tile [0,1] simulates an MCF->QGFF budget fallback.
                if tile.tc == 1 {
                    out.unwrapper_used = "rust_quality_guided_flood_fill".to_string();
                    out.warning = Some(MCF_FALLBACK_WARNING.to_string());
                }
                Ok(out)
            }
        }

        let mut cfg = TiledUnwrapConfig::for_small_grid_test(64, 16);
        cfg.unwrap.method = UnwrapMethod::Mcf;
        cfg.unwrap.min_component_pixels = 32;
        let ckpt_dir = tmp.join(TILE_CHECKPOINT_DIR_NAME);
        let out_paths = TiledUnwrapOutputPaths {
            unwrapped_phase_tif: &tmp.join("unw.tif"),
            los_displacement_tif: &tmp.join("los.tif"),
            conncomp_tif: &tmp.join("cc.tif"),
        };

        // Run 1 (fresh): keep checkpoints to exercise resume.
        let s1 = run_tiled_unwrap_to_geotiffs(
            &phase_tif,
            &coh_tif,
            dummy_overlap(w, h),
            [20.0, 20.0],
            NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
            &cfg,
            &PartialFallbackBackend,
            &ckpt_dir,
            "fp_fb_v1",
            &out_paths,
            StreamingTiffOptions::default(),
            false,
            None,
        )
        .unwrap();
        assert_eq!(s1.tiles_computed, 2);
        assert!(s1.warnings.iter().any(|w| w == MCF_FALLBACK_WARNING));
        assert_eq!(s1.unwrap_qc.unwrap_method, UnwrapMethod::QualityGuided);
        assert_eq!(s1.unwrap_qc.unwrapper, "rust_quality_guided_flood_fill");

        // Run 2 (full resume): ALL 2 tiles resumed from checkpoints -> warning & unwrapper MUST persist!
        let s2 = run_tiled_unwrap_to_geotiffs(
            &phase_tif,
            &coh_tif,
            dummy_overlap(w, h),
            [20.0, 20.0],
            NISAR_L_BAND_DEFAULT_WAVELENGTH_M,
            &cfg,
            &PartialFallbackBackend,
            &ckpt_dir,
            "fp_fb_v1",
            &out_paths,
            StreamingTiffOptions::default(),
            true,
            None,
        )
        .unwrap();
        assert_eq!(s2.tiles_resumed, 2);
        assert_eq!(s2.tiles_computed, 0);
        assert!(s2.warnings.iter().any(|w| w == MCF_FALLBACK_WARNING));
        assert_eq!(s2.unwrap_qc.unwrap_method, UnwrapMethod::QualityGuided);
        assert_eq!(s2.unwrap_qc.unwrapper, "rust_quality_guided_flood_fill");

        let _ = fs::remove_dir_all(&tmp);
    }
}
