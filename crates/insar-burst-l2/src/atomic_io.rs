use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use insar_s1_safe::tiff_io::parse_tiff_metadata;
use sha2::{Digest, Sha256};

use crate::dem::GeoTiffDem;
use crate::error::BurstL2Error;
use crate::types::{ArtifactEntry, BurstIfgRequest, PreflightPlan, SincWindow};
use crate::xml_meta::{parse_burst_xml_file, parse_esa_pod_eof_full_file, BurstPhysicsMeta};

static STAGING_NONCE: AtomicU64 = AtomicU64::new(0);

/// Internal validated context returned alongside `PreflightPlan`.
pub(crate) struct ValidatedInputs {
    pub plan: PreflightPlan,
    pub master_meta: BurstPhysicsMeta,
    pub secondary_meta: BurstPhysicsMeta,
    pub dem: Option<GeoTiffDem>,
    pub coh_win_rg: usize,
    pub coh_win_az: usize,
}

/// Strictly read-only preflight validation. Never creates directories or writes files.
pub fn preflight_burst_pair(req: &BurstIfgRequest) -> Result<PreflightPlan, BurstL2Error> {
    Ok(validate_inputs(req)?.plan)
}

pub(crate) fn validate_inputs(req: &BurstIfgRequest) -> Result<ValidatedInputs, BurstL2Error> {
    if req.multilook_range == 0 || req.multilook_azimuth == 0 {
        return Err(BurstL2Error::InvalidRequest(
            "multilook_range and multilook_azimuth must be >= 1".to_string(),
        ));
    }
    let coh_win_rg = req.coherence_window_range.unwrap_or(req.multilook_range);
    let coh_win_az = req
        .coherence_window_azimuth
        .unwrap_or(req.multilook_azimuth);
    if coh_win_rg == 0 || coh_win_az == 0 {
        return Err(BurstL2Error::InvalidRequest(
            "coherence window dimensions must be >= 1".to_string(),
        ));
    }
    validate_sinc_window(req.sinc_window)?;
    req.goldstein.validate()?;
    req.unwrap.validate()?;
    req.geocode.validate()?;

    if req.output_dir.as_os_str().is_empty() {
        return Err(BurstL2Error::InvalidRequest(
            "output_dir must not be empty".to_string(),
        ));
    }
    if req.write_rslc && req.rslc_output_dir.is_none() {
        return Err(BurstL2Error::InvalidRequest(
            "write_rslc=true requires rslc_output_dir to be specified".to_string(),
        ));
    }
    if let Some(ref rslc_dir) = req.rslc_output_dir {
        if rslc_dir.as_os_str().is_empty() {
            return Err(BurstL2Error::InvalidRequest(
                "rslc_output_dir must not be empty".to_string(),
            ));
        }
    }

    // Ensure all required inputs exist, are regular files, and are non-empty.
    for (label, path) in [
        ("master_tiff", req.master_tiff.as_path()),
        ("master_xml", req.master_xml.as_path()),
        ("secondary_tiff", req.secondary_tiff.as_path()),
        ("secondary_xml", req.secondary_xml.as_path()),
    ] {
        ensure_nonempty_file(path, label)?;
    }
    if let Some(ref p) = req.master_eof {
        ensure_nonempty_file(p, "master_eof")?;
    }
    if let Some(ref p) = req.secondary_eof {
        ensure_nonempty_file(p, "secondary_eof")?;
    }
    if let Some(ref p) = req.dem_path {
        ensure_nonempty_file(p, "dem_path")?;
    }

    // Check existing targets using symlink_metadata so dangling symlinks are always detected.
    check_output_target(&req.output_dir, "output_dir", req.overwrite)?;
    if let Some(ref rslc_dir) = req.rslc_output_dir {
        check_output_target(rslc_dir, "rslc_output_dir", req.overwrite)?;
    }

    // Build canonical list of ALL input files (including DEM and EOF orbits).
    let mut input_paths = vec![
        req.master_tiff.as_path(),
        req.master_xml.as_path(),
        req.secondary_tiff.as_path(),
        req.secondary_xml.as_path(),
    ];
    if let Some(ref p) = req.master_eof {
        input_paths.push(p.as_path());
    }
    if let Some(ref p) = req.secondary_eof {
        input_paths.push(p.as_path());
    }
    if let Some(ref p) = req.dem_path {
        input_paths.push(p.as_path());
    }
    let input_canon: Vec<PathBuf> = input_paths
        .into_iter()
        .filter_map(|p| fs::canonicalize(p).ok())
        .collect();

    let out_norm = normalize_target_path(&req.output_dir);
    check_no_overlap_with_inputs(&out_norm, "output_dir", &input_canon)?;

    if let Some(ref rslc_dir) = req.rslc_output_dir {
        let rslc_norm = normalize_target_path(rslc_dir);
        check_no_overlap_with_inputs(&rslc_norm, "rslc_output_dir", &input_canon)?;
        if out_norm == rslc_norm
            || out_norm.starts_with(&rslc_norm)
            || rslc_norm.starts_with(&out_norm)
        {
            return Err(BurstL2Error::InvalidRequest(
                "rslc_output_dir and output_dir must be disjoint directories".to_string(),
            ));
        }
    }

    // Parse XML metadata and apply optional ESA POD .EOF orbit overrides with platform check.
    let mut master_meta = parse_burst_xml_file(
        &req.master_xml,
        Some(&req.master_tiff),
        req.master_burst_selector.as_ref(),
    )?;
    let mut secondary_meta = parse_burst_xml_file(
        &req.secondary_xml,
        Some(&req.secondary_tiff),
        req.secondary_burst_selector.as_ref(),
    )?;

    if let Some(ref eof_path) = req.master_eof {
        let eof = parse_esa_pod_eof_full_file(eof_path)?;
        if let Some(mission) = eof.mission {
            if mission != master_meta.platform {
                return Err(BurstL2Error::IncompatiblePair {
                    field: "master_eof_mission".to_string(),
                    master: master_meta.platform.to_string(),
                    secondary: mission.to_string(),
                });
            }
        }
        master_meta = master_meta.with_orbit_vectors(eof.vectors, "esa_pod_eof");
    }
    if let Some(ref eof_path) = req.secondary_eof {
        let eof = parse_esa_pod_eof_full_file(eof_path)?;
        if let Some(mission) = eof.mission {
            if mission != secondary_meta.platform {
                return Err(BurstL2Error::IncompatiblePair {
                    field: "secondary_eof_mission".to_string(),
                    master: secondary_meta.platform.to_string(),
                    secondary: mission.to_string(),
                });
            }
        }
        secondary_meta = secondary_meta.with_orbit_vectors(eof.vectors, "esa_pod_eof");
    }

    // Validate TIFF headers match XML linesPerBurst x samplesPerBurst.
    validate_tiff_dims(&req.master_tiff, &master_meta, "master")?;
    validate_tiff_dims(&req.secondary_tiff, &secondary_meta, "secondary")?;

    // Compatibility checks between master and secondary bursts.
    if master_meta.subswath != secondary_meta.subswath {
        return Err(BurstL2Error::IncompatiblePair {
            field: "subswath".to_string(),
            master: master_meta.subswath.to_string(),
            secondary: secondary_meta.subswath.to_string(),
        });
    }
    if master_meta.polarization != secondary_meta.polarization {
        return Err(BurstL2Error::IncompatiblePair {
            field: "polarization".to_string(),
            master: master_meta.polarization.to_string(),
            secondary: secondary_meta.polarization.to_string(),
        });
    }
    if master_meta.pass_direction != secondary_meta.pass_direction {
        return Err(BurstL2Error::IncompatiblePair {
            field: "pass_direction".to_string(),
            master: master_meta.pass_direction.to_string(),
            secondary: secondary_meta.pass_direction.to_string(),
        });
    }
    if let (Some(m_rid), Some(s_rid)) = (
        master_meta.relative_burst_id,
        secondary_meta.relative_burst_id,
    ) {
        if m_rid != s_rid {
            return Err(BurstL2Error::IncompatiblePair {
                field: "relative_burst_id".to_string(),
                master: m_rid.to_string(),
                secondary: s_rid.to_string(),
            });
        }
    }
    let (m_bbox, _) = master_meta
        .geogrid
        .burst_bounds(master_meta.lines_per_burst, master_meta.samples_per_burst);
    let (s_bbox, _) = secondary_meta.geogrid.burst_bounds(
        secondary_meta.lines_per_burst,
        secondary_meta.samples_per_burst,
    );
    if !bboxes_overlap(m_bbox, s_bbox) {
        return Err(BurstL2Error::IncompatiblePair {
            field: "geographic_overlap".to_string(),
            master: format!("{m_bbox:?}"),
            secondary: format!("{s_bbox:?}"),
        });
    }
    if req.geocode.enabled {
        let _ = req.geocode.validate_grid_bounds(m_bbox)?;
    }

    // Guard against accidental self-interferometry unless explicitly allowed.
    let same_file = matches!(
        (
            fs::canonicalize(&req.master_tiff),
            fs::canonicalize(&req.secondary_tiff)
        ),
        (Ok(a), Ok(b)) if a == b
    );
    let dt_s = secondary_meta
        .burst_start_time
        .seconds_since(master_meta.burst_start_time);
    if (same_file || dt_s.abs() < 1e-3) && !req.allow_zero_temporal_baseline {
        return Err(BurstL2Error::InvalidRequest(
            "zero temporal baseline / identical master and secondary burst (set allow_zero_temporal_baseline=true to override)".to_string(),
        ));
    }

    // Validate orbit count and strict burst time coverage (never extrapolate).
    validate_orbit_coverage(&master_meta, "master")?;
    validate_orbit_coverage(&secondary_meta, "secondary")?;

    let out_h = master_meta.lines_per_burst / req.multilook_azimuth;
    let out_w = master_meta.samples_per_burst / req.multilook_range;
    if out_h == 0 || out_w == 0 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "multilook ({}x{}) exceeds burst dimensions ({}x{})",
            req.multilook_azimuth,
            req.multilook_range,
            master_meta.lines_per_burst,
            master_meta.samples_per_burst
        )));
    }

    // Validate optional external DEM CRS and overlap ratio.
    let mut warnings = Vec::new();
    let (dem, dem_source, dem_coverage_estimate) = if let Some(ref dem_path) = req.dem_path {
        let dem = GeoTiffDem::open(dem_path)?;
        let mut sample_pts = Vec::with_capacity(289);
        let l_max = master_meta.lines_per_burst.saturating_sub(1) as f64;
        let s_max = master_meta.samples_per_burst.saturating_sub(1) as f64;
        for il in 0..=16 {
            let l = l_max * (il as f64 / 16.0);
            for is in 0..=16 {
                let s = s_max * (is as f64 / 16.0);
                let (lat, lon, _, _) = master_meta.geogrid.interpolate(l, s);
                sample_pts.push((lat, lon));
            }
        }
        let cov = dem.estimate_coverage_ratio(&sample_pts)?;
        if cov < 0.01 {
            return Err(BurstL2Error::DemNoOverlap {
                coverage_ratio: cov,
            });
        }
        if cov < 0.99 {
            warnings.push("PARTIAL_DEM_COVERAGE".to_string());
        }
        (Some(dem), "external_geotiff".to_string(), cov)
    } else {
        warnings.push("NO_EXTERNAL_DEM_TOPO_PHASE_UNREMOVED".to_string());
        (None, "xml_geogrid_fallback".to_string(), 0.0)
    };

    let plan = PreflightPlan {
        master_burst_id: master_meta.burst_id.clone(),
        secondary_burst_id: secondary_meta.burst_id.clone(),
        platform: master_meta.platform,
        subswath: master_meta.subswath,
        polarization: master_meta.polarization,
        pass_direction: master_meta.pass_direction,
        master_lines: master_meta.lines_per_burst,
        master_samples: master_meta.samples_per_burst,
        secondary_lines: secondary_meta.lines_per_burst,
        secondary_samples: secondary_meta.samples_per_burst,
        output_height: out_h,
        output_width: out_w,
        temporal_baseline_days: dt_s / 86_400.0,
        master_orbit_source: master_meta.orbit_source.clone(),
        secondary_orbit_source: secondary_meta.orbit_source.clone(),
        dem_source,
        dem_coverage_estimate,
        warnings,
    };

    Ok(ValidatedInputs {
        plan,
        master_meta,
        secondary_meta,
        dem,
        coh_win_rg,
        coh_win_az,
    })
}

fn validate_sinc_window(window: SincWindow) -> Result<(), BurstL2Error> {
    match window {
        SincWindow::Knab { nu } => {
            if !nu.is_finite() || !(0.0..=10.0).contains(&nu) {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "Knab window parameter nu must be finite and in [0.0, 10.0], got {nu}"
                )));
            }
        }
        SincWindow::RaisedCosine { alpha } => {
            if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "RaisedCosine roll-off alpha must be finite and in [0.0, 1.0], got {alpha}"
                )));
            }
        }
    }
    Ok(())
}

fn check_output_target(path: &Path, label: &str, overwrite: bool) -> Result<(), BurstL2Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let ft = meta.file_type();
            if ft.is_symlink() {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "{label} '{}' must not be a symlink",
                    path.display()
                )));
            }
            if !overwrite {
                return Err(BurstL2Error::OutputAlreadyExists {
                    path: path.display().to_string(),
                });
            }
            if !ft.is_dir() {
                return Err(BurstL2Error::InvalidRequest(format!(
                    "{label} '{}' is an existing non-directory path",
                    path.display()
                )));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(BurstL2Error::io(
            format!("stat {label} '{}'", path.display()),
            e,
        )),
    }
}

fn normalize_target_path(path: &Path) -> PathBuf {
    if let Ok(c) = fs::canonicalize(path) {
        return c;
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    loop {
        if let Ok(c) = fs::canonicalize(cur) {
            let mut out = c;
            for part in suffix.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (cur.parent(), cur.file_name()) {
            (Some(parent), Some(name)) if parent != cur => {
                suffix.push(name.to_os_string());
                cur = parent;
            }
            _ => {
                return path.to_path_buf();
            }
        }
    }
}

fn check_no_overlap_with_inputs(
    target_norm: &Path,
    label: &str,
    input_canon: &[PathBuf],
) -> Result<(), BurstL2Error> {
    for ip in input_canon {
        if ip.starts_with(target_norm) || target_norm.starts_with(ip) {
            return Err(BurstL2Error::InvalidRequest(format!(
                "{label} '{}' overlaps with input path '{}'",
                target_norm.display(),
                ip.display()
            )));
        }
    }
    Ok(())
}

fn bboxes_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    let lon_overlap = a[0].max(b[0]) < a[2].min(b[2]);
    let lat_overlap = a[1].max(b[1]) < a[3].min(b[3]);
    lon_overlap && lat_overlap
}

fn ensure_nonempty_file(path: &Path, label: &str) -> Result<(), BurstL2Error> {
    let meta = fs::metadata(path).map_err(|e| {
        BurstL2Error::InvalidRequest(format!("missing {label} '{}': {e}", path.display()))
    })?;
    if !meta.is_file() {
        return Err(BurstL2Error::InvalidRequest(format!(
            "{label} '{}' is not a regular file",
            path.display()
        )));
    }
    if meta.len() == 0 {
        return Err(BurstL2Error::InvalidRequest(format!(
            "{label} '{}' is empty",
            path.display()
        )));
    }
    Ok(())
}

fn validate_tiff_dims(
    path: &Path,
    xml_meta: &BurstPhysicsMeta,
    role: &str,
) -> Result<(), BurstL2Error> {
    let mut f = File::open(path)
        .map_err(|e| BurstL2Error::io(format!("open {role} TIFF '{}'", path.display()), e))?;
    let tiff_meta = parse_tiff_metadata(&mut f)?;
    if tiff_meta.height as usize != xml_meta.lines_per_burst
        || tiff_meta.width as usize != xml_meta.samples_per_burst
    {
        return Err(BurstL2Error::InvalidRequest(format!(
            "{role} TIFF dimensions {}x{} do not match XML linesPerBurst x samplesPerBurst ({}x{})",
            tiff_meta.height, tiff_meta.width, xml_meta.lines_per_burst, xml_meta.samples_per_burst
        )));
    }
    Ok(())
}

fn validate_orbit_coverage(meta: &BurstPhysicsMeta, role: &str) -> Result<(), BurstL2Error> {
    let orbit = meta.build_orbit_interpolator()?;
    let stop = meta.burst_stop_time()?;
    if !orbit.covers(meta.burst_start_time) || !orbit.covers(stop) {
        return Err(BurstL2Error::OrbitCoverageInsufficient {
            reason: format!(
                "{role} orbit [{}, {}] does not cover burst [{}, {}]",
                orbit.start_time(),
                orbit.stop_time(),
                meta.burst_start_time,
                stop
            ),
        });
    }
    Ok(())
}

/// RAII staging directory guard that deletes temporary staging output on drop unless committed.
pub(crate) struct StagingDir {
    path: PathBuf,
    committed: bool,
}

impl StagingDir {
    pub fn create_sibling(target: &Path, label: &str) -> Result<Self, BurstL2Error> {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .map_err(|e| BurstL2Error::io(format!("create parent '{}'", parent.display()), e))?;
        let pid = std::process::id();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            ^ (STAGING_NONCE.fetch_add(1, Ordering::Relaxed) as u128);
        let dir_name = format!(".tmp_eostage_{label}_{pid}_{nonce:x}");
        let path = parent.join(dir_name);
        fs::create_dir(&path)
            .map_err(|e| BurstL2Error::io(format!("create staging dir '{}'", path.display()), e))?;
        Ok(Self {
            path,
            committed: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Atomically promotes staging directory into `target` (safe backup swap if `overwrite=true`).
    pub fn commit_to(mut self, target: &Path, overwrite: bool) -> Result<(), BurstL2Error> {
        match fs::symlink_metadata(target) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(BurstL2Error::InvalidRequest(format!(
                        "refusing to overwrite symlink '{}'",
                        target.display()
                    )));
                }
                if !overwrite {
                    return Err(BurstL2Error::OutputAlreadyExists {
                        path: target.display().to_string(),
                    });
                }
                let parent = target
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let backup_name = format!(
                    ".tmp_eostage_bak_{}_{}",
                    std::process::id(),
                    STAGING_NONCE.fetch_add(1, Ordering::Relaxed)
                );
                let backup = parent.join(backup_name);
                fs::rename(target, &backup)
                    .map_err(|e| BurstL2Error::io("move existing output to backup", e))?;
                if let Err(err) = fs::rename(&self.path, target) {
                    let _ = fs::rename(&backup, target);
                    return Err(BurstL2Error::io("rename staging dir to target", err));
                }
                let _ = fs::remove_dir_all(&backup);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::rename(&self.path, target)
                    .map_err(|e| BurstL2Error::io("rename staging dir to target", e))?;
            }
            Err(e) => {
                return Err(BurstL2Error::io(
                    format!("stat target '{}'", target.display()),
                    e,
                ));
            }
        }
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Computes `(size_bytes, sha256_hex)` for a file on disk.
pub fn compute_file_artifact(path: &Path, rel_path: &str) -> Result<ArtifactEntry, BurstL2Error> {
    let mut f = File::open(path)
        .map_err(|e| BurstL2Error::io(format!("hash file '{}'", path.display()), e))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    let mut total = 0u64;
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| BurstL2Error::io(format!("read file '{}'", path.display()), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    Ok(ArtifactEntry {
        rel_path: rel_path.to_string(),
        bytes: total,
        sha256: hex,
    })
}

/// Writes UTF-8 bytes atomically inside a staging dir with `sync_all`.
pub fn write_synced_file(path: &Path, bytes: &[u8]) -> Result<(), BurstL2Error> {
    let mut f = File::create(path)
        .map_err(|e| BurstL2Error::io(format!("create '{}'", path.display()), e))?;
    f.write_all(bytes)
        .map_err(|e| BurstL2Error::io(format!("write '{}'", path.display()), e))?;
    f.sync_all()
        .map_err(|e| BurstL2Error::io(format!("sync '{}'", path.display()), e))?;
    Ok(())
}
