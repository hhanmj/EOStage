//! External commercial GAMMA Software CLI orchestrator (`GammaAdapter`).
//! Zero GAMMA source/headers/binaries are bundled; strictly probes and orchestrates
//! the user's pre-installed licensed remote GAMMA CLI over SLURM.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{Deserialize, Serialize};

use crate::compute_target::{shell_single_quote as q, validate_abs_posix_path as vpath};
use crate::insar_engine_adapter::{
    finalize_mintpy_bridge, finalize_plan, finalize_preflight, parse_params, paths_overlap,
    posix_dirname, probe_bins, render_post_qc_script, render_sbatch_preamble, run_probe,
    AdapterError as Err, AdapterPreflightReport as Pre, GeneratedEnginePlan as Plan,
    GeneratedScriptFile, InsarEngineAdapter, InsarRemoteEngineKind as Kind,
    InsarStackJobSpec as Spec, LicenseProbeStatus, MintpyBridgeOutput as Bridge,
    SubmittedJobHandle as Hdl,
};
use crate::remote_transport::{is_untrusted_temp_posix_path, RemoteTransportExecutor as Tx};

pub const REQUIRED_GAMMA_BINARIES: &[&str] = &[
    "ScanSAR_burst_tab",
    "S1_import_SLC_from_zip",
    "SLC_mosaic_S1_TOPS",
    "S1_coreg_TOPS",
    "multi_look",
    "cc_wave",
    "adf",
    "rascc_mask",
    "mcf",
    "gc_map",
    "geocode",
    "geocode_back",
    "create_offset",
    "phase_sim_orb",
    "SLC_diff_intf",
    "create_diff_par",
];
pub const MINTPY_GAMMA_BINARIES: &[&str] = &["base_orbit", "base_perp", "SLC_corners"];
const GAMMA_BIN_SUBDIRS: &[&str] = &["ISP/bin", "DIFF/bin", "DISP/bin", "LAT/bin", "bin"];
const LICENSE_ERR_MARKERS: &[&str] = &[
    "license expired",
    "invalid license",
    "no valid license",
    "license error",
    "license file",
    "cannot find license",
    "not licensed",
    "unlicensed",
    "flexlm",
    "hasp",
    "expired",
    "sentinel",
    "codemeter",
    "wibu",
    "dongle",
    "shared libraries",
    "cannot open shared object",
    "command not found",
    "segmentation fault",
];
const BRIDGING_WARN: &str = "GAMMA mcf does not emit SNAPHU connected components (conncomp); \
     mintpy.unwrapError.method='bridging' is unsupported and downgraded to 'phase_closure'.";

type Res<T> = Result<T, Err>;
type Flag = Arc<AtomicBool>;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GammaParams {
    pub rlks: Option<u32>,
    pub azlks: Option<u32>,
    pub adf_alpha: Option<f64>,
    pub adf_nfft: Option<u32>,
    pub adf_overlap: Option<f64>,
    pub cc_bx: Option<u32>,
    pub cc_by: Option<u32>,
    pub unwrap_error_method: Option<String>,
    pub gamma_home: Option<String>,
    pub conda_env_dir: Option<String>,
}

impl GammaParams {
    pub fn from_spec(s: &Spec) -> Res<Self> {
        let p: Self = parse_params(s)?;
        let (rlks, azlks) = (p.rlks.unwrap_or(10), p.azlks.unwrap_or(2));
        let (alpha, nfft, ov) = (
            p.adf_alpha.unwrap_or(0.5),
            p.adf_nfft.unwrap_or(32),
            p.adf_overlap.unwrap_or(0.75),
        );
        let (bx, by) = (p.cc_bx.unwrap_or(5), p.cc_by.unwrap_or(5));
        if rlks == 0
            || azlks == 0
            || bx == 0
            || by == 0
            || !alpha.is_finite()
            || !(0.2..=0.8).contains(&alpha)
            || !matches!(nfft, 32 | 64)
            || !ov.is_finite()
            || ov <= 0.0
            || ov >= 1.0
        {
            return Err(Err::InvalidEngineParams("invalid GAMMA parameter".into()));
        }
        if let Some(m) = p.unwrap_error_method.as_deref() {
            if !matches!(m, "phase_closure" | "no" | "bridging") {
                return Err(Err::InvalidEngineParams(format!(
                    "unsupported GAMMA unwrap_error_method '{m}'"
                )));
            }
        }
        if let Some(gh) = p.gamma_home.as_deref() {
            vpath(gh, "gamma_home").map_err(|e| Err::SecurityRejected(e.to_string()))?;
            if is_untrusted_temp_posix_path(gh) {
                return Err(Err::SecurityRejected(
                    "gamma_home disallowed under /tmp, /var/tmp, or /dev/shm".into(),
                ));
            }
            if paths_overlap(&s.zone_w_run_dir, gh) {
                return Err(Err::SecurityRejected("zone_w overlaps gamma_home".into()));
            }
        }
        if let Some(env_dir) = p.conda_env_dir.as_deref() {
            vpath(env_dir, "conda_env_dir").map_err(|e| Err::SecurityRejected(e.to_string()))?;
        }
        Ok(p)
    }

    fn effective_unwrap_error(&self) -> (&'static str, bool) {
        match self.unwrap_error_method.as_deref() {
            Some("no") => ("no", false),
            Some("bridging") => ("phase_closure", true),
            _ => ("phase_closure", false),
        }
    }
}

fn infer_gamma_home(explicit: Option<&str>, det: &BTreeMap<String, String>) -> Option<String> {
    if let Some(gh) = explicit {
        return Some(gh.trim_end_matches('/').to_owned());
    }
    let parent = posix_dirname(posix_dirname(det.get("multi_look")?)?)?;
    if ["ISP", "DIFF", "DISP", "LAT"]
        .iter()
        .any(|s| parent.ends_with(&format!("/{s}")))
    {
        posix_dirname(parent).map(str::to_owned)
    } else {
        Some(parent.to_owned())
    }
}

/// Fail-closed GAMMA license probe verifier: rejects known error/missing-library
/// strings AND requires a positive GAMMA `multi_look` banner/usage fingerprint.
fn detect_license_failure(exit_code: i32, stdout: &str, stderr: &str) -> Option<String> {
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if let Some(m) = LICENSE_ERR_MARKERS.iter().find(|m| lower.contains(*m)) {
        return Some(format!("GAMMA license probe failed (detected '{m}')"));
    }
    if exit_code == 126 || exit_code == 127 || combined.trim().is_empty() {
        return Some(format!(
            "GAMMA multi_look license probe failed (exit={exit_code})"
        ));
    }
    let has_banner = (lower.contains("multi_look") || lower.contains("multi-look"))
        && (lower.contains("usage:")
            || lower.contains("gamma remote sensing")
            || lower.contains("mli"));
    if !has_banner {
        return Some(format!(
            "GAMMA multi_look probe output missing expected GAMMA banner/usage (exit={exit_code})"
        ));
    }
    None
}

fn probe_gamma_home_fallbacks(
    tx: &dyn Tx,
    c: &Flag,
    gamma_home: &str,
    bins: &[&str],
    det: &mut BTreeMap<String, String>,
) -> Res<bool> {
    let root = gamma_home.trim_end_matches('/');
    let mut ml_from_gh = false;
    for &bin in bins {
        if det.contains_key(bin) {
            continue;
        }
        for sub in GAMMA_BIN_SUBDIRS {
            let cand = format!("{root}/{sub}/{bin}");
            if run_probe(tx, &["test", "-x", &cand], c)?.exit_code == 0 {
                det.insert(bin.to_owned(), cand);
                if bin == "multi_look" {
                    ml_from_gh = true;
                }
                break;
            }
        }
    }
    Ok(ml_from_gh)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GammaAdapter;

impl GammaAdapter {
    pub fn new() -> Self {
        Self
    }

    fn render_mintpy_cfg(p: &GammaParams, work_dir: &str) -> (String, Vec<String>) {
        let rlks = p.rlks.unwrap_or(10);
        let (uw, downgraded) = p.effective_unwrap_error();
        let qc_w = downgraded
            .then(|| BRIDGING_WARN.to_owned())
            .into_iter()
            .collect();
        let cfg = format!(
            "mintpy.load.processor         = gamma\n\
             mintpy.load.unwFile           = {work_dir}/interferograms/*/diff_*_{rlks}rlks.unw\n\
             mintpy.load.corFile           = {work_dir}/interferograms/*/filt_*_{rlks}rlks.cor\n\
             mintpy.load.demFile           = {work_dir}/geom_reference/sim_*_{rlks}rlks.rdc.dem\n\
             mintpy.load.lookupYFile       = {work_dir}/geom_reference/sim_*_{rlks}rlks.UTM_TO_RDC\n\
             mintpy.load.lookupXFile       = {work_dir}/geom_reference/sim_*_{rlks}rlks.UTM_TO_RDC\n\
             mintpy.unwrapError.method     = {uw}\n"
        );
        (cfg, qc_w)
    }
}

impl InsarEngineAdapter for GammaAdapter {
    fn engine_id(&self) -> Kind {
        Kind::GammaCommercial
    }

    fn preflight(&self, s: &Spec, tx: &dyn Tx, c: &Flag) -> Res<Pre> {
        s.validate_common()?;
        let p = GammaParams::from_spec(s)?;
        tx.ensure_connected(c)?;
        let (mut det, mut w, mut blk) = (BTreeMap::new(), Vec::new(), Vec::new());
        if p.effective_unwrap_error().1 {
            w.push(BRIDGING_WARN.to_owned());
        }
        probe_bins(tx, c, REQUIRED_GAMMA_BINARIES, &mut det)?;
        let mut ml_from_gh = false;
        if let Some(gh) = p.gamma_home.as_deref() {
            ml_from_gh = probe_gamma_home_fallbacks(tx, c, gh, REQUIRED_GAMMA_BINARIES, &mut det)?;
        }
        let missing: Vec<&str> = REQUIRED_GAMMA_BINARIES
            .iter()
            .copied()
            .filter(|b| !det.contains_key(*b))
            .collect();
        if !missing.is_empty() {
            blk.push(format!(
                "missing required GAMMA binaries: {}",
                missing.join(", ")
            ));
        }
        let (lic_status, ver) = if let Some(ml) = det.get("multi_look").cloned() {
            let mut blocked_path = false;
            if ml.starts_with('/')
                && (is_untrusted_temp_posix_path(&ml) || paths_overlap(&s.zone_w_run_dir, &ml))
            {
                blk.push(format!(
                    "refusing to execute untrusted multi_look candidate '{ml}'"
                ));
                blocked_path = true;
            } else if ml_from_gh {
                let bin_w = run_probe(tx, &["test", "-w", &ml], c)?.exit_code == 0;
                let dir_w = posix_dirname(&ml)
                    .map(|d| run_probe(tx, &["test", "-w", d], c).map(|o| o.exit_code == 0))
                    .transpose()?
                    .unwrap_or(false);
                if bin_w || dir_w {
                    blk.push(format!(
                        "refusing to execute writable gamma_home multi_look candidate '{ml}'"
                    ));
                    blocked_path = true;
                }
            }
            if blocked_path {
                (LicenseProbeStatus::MissingOrExpired, None)
            } else {
                let cmd = if ml.ends_with("/multi_look") && vpath(&ml, "ml").is_ok() {
                    ml.as_str()
                } else {
                    "multi_look"
                };
                let out = run_probe(tx, &[cmd], c)?;
                if let Some(reason) =
                    detect_license_failure(out.exit_code, &out.stdout, &out.stderr)
                {
                    blk.push(reason);
                    (LicenseProbeStatus::MissingOrExpired, None)
                } else if !missing.is_empty() {
                    (LicenseProbeStatus::MissingOrExpired, None)
                } else {
                    let v = out
                        .stdout
                        .lines()
                        .chain(out.stderr.lines())
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .map(str::to_owned);
                    (LicenseProbeStatus::ValidExternal, v)
                }
            }
        } else {
            blk.push("GAMMA license cannot be verified because multi_look is missing".into());
            (LicenseProbeStatus::MissingOrExpired, None)
        };
        if s.run_remote_mintpy {
            probe_bins(tx, c, MINTPY_GAMMA_BINARIES, &mut det)?;
            if let Some(gh) = p.gamma_home.as_deref() {
                let _ = probe_gamma_home_fallbacks(tx, c, gh, MINTPY_GAMMA_BINARIES, &mut det)?;
            }
            let miss_mp: Vec<&str> = MINTPY_GAMMA_BINARIES
                .iter()
                .copied()
                .filter(|b| !det.contains_key(*b))
                .collect();
            if !miss_mp.is_empty() {
                blk.push(format!(
                    "missing GAMMA binaries required by MintPy prep_gamma: {}",
                    miss_mp.join(", ")
                ));
            }
            probe_bins(tx, c, &["smallbaselineApp.py"], &mut det)?;
            if !det.contains_key("smallbaselineApp.py") {
                blk.push("smallbaselineApp.py not found in remote PATH".into());
            }
        }
        let mut rep = finalize_preflight(s, tx, c, false, (ver, det, w, blk))?;
        rep.license_status = lic_status;
        rep.passed = rep.blockers.is_empty() && lic_status == LicenseProbeStatus::ValidExternal;
        Ok(rep)
    }

    fn plan_and_generate_scripts(&self, s: &Spec, pre: &Pre) -> Res<Plan> {
        s.validate_common()?;
        if !pre.passed || pre.license_status != LicenseProbeStatus::ValidExternal {
            let mut blk = pre.blockers.clone();
            if pre.license_status != LicenseProbeStatus::ValidExternal {
                blk.push("GAMMA commercial license status is not ValidExternal".into());
            }
            return Err(Err::PreflightBlocked(blk));
        }
        let p = GammaParams::from_spec(s)?;
        let (rlks, azlks) = (p.rlks.unwrap_or(10), p.azlks.unwrap_or(2));
        let (alpha, nfft, ov) = (
            p.adf_alpha.unwrap_or(0.5),
            p.adf_nfft.unwrap_or(32),
            p.adf_overlap.unwrap_or(0.75),
        );
        let (bx, by) = (p.cc_bx.unwrap_or(5), p.cc_by.unwrap_or(5));
        let cc_win: u32 = 5;
        let adf_step: u32 = ((nfft as f64) * (1.0 - ov)).round().max(1.0) as u32;
        let (uw, downgraded) = p.effective_unwrap_error();
        let mut guardrails = vec![
            format!("GAMMA CLI chain {rlks}rlks_{azlks}alks adf={alpha:.2}/{nfft}/win{cc_win}/step{adf_step}"),
            format!("GAMMA MintPy unwrapError.method={uw} (no SNAPHU conncomp)"),
        ];
        let mut warnings = pre.warnings.clone();
        if downgraded && !warnings.iter().any(|w| w.contains("bridging")) {
            warnings.push(BRIDGING_WARN.to_owned());
        }

        let zw = &s.zone_w_run_dir;
        let work = format!("{zw}/work");
        let entry = format!("{zw}/scripts/eostage_gamma.sbatch");
        let post_qc_path = format!("{zw}/scripts/eostage_post_qc.py");
        let mut files = Vec::new();
        let (mintpy_block, mintpy_dir_opt) = if s.run_remote_mintpy {
            let mdir = format!("{work}/mintpy");
            let mcfg = format!("{zw}/scripts/smallbaselineApp.cfg");
            files.push(GeneratedScriptFile::new(
                mcfg.clone(),
                Self::render_mintpy_cfg(&p, &work).0,
                0o640,
            ));
            (
                format!(
                    "\nmkdir -p -- {}\ncd -- {}\nsmallbaselineApp.py {}\n",
                    q(&mdir),
                    q(&mdir),
                    q(&mcfg)
                ),
                Some(mdir),
            )
        } else {
            (String::new(), None)
        };
        files.push(GeneratedScriptFile::new(
            post_qc_path.clone(),
            render_post_qc_script(
                s,
                &self.engine_id().to_string(),
                &work,
                None,
                mintpy_dir_opt.as_deref(),
            ),
            0o750,
        ));
        let mut pre_env = pre.clone();
        let extra_env = match infer_gamma_home(p.gamma_home.as_deref(), &pre.detected_binaries) {
            Some(gh) if vpath(&gh, "gamma_home").is_ok() && !is_untrusted_temp_posix_path(&gh) => {
                guardrails.push(format!("GAMMA_HOME={gh}"));
                for (i, sub) in GAMMA_BIN_SUBDIRS.iter().enumerate() {
                    pre_env
                        .detected_binaries
                        .insert(format!("_gamma_dir_{i}"), format!("{gh}/{sub}/_dir"));
                }
                let lib_q = q(&format!("{gh}/lib"));
                format!(
                    "export GAMMA_HOME={}\nexport LD_LIBRARY_PATH={lib_q}\"${{LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}}\"\n",
                    q(&gh)
                )
            }
            _ => String::new(),
        };
        let preamble = render_sbatch_preamble(
            s,
            &pre_env,
            p.conda_env_dir.as_deref(),
            &extra_env,
            &format!("eo_{}", s.run_id),
            "gamma",
        )?;
        let (slc_q, dem_q, work_q, bbox_q) = (
            q(&s.zone_r_slc_dir),
            q(&s.zone_r_dem_path),
            q(&work),
            q(&s.formatted_bbox_snwe()),
        );
        let body = format!(
            "{preamble}\nWORK_DIR={work_q}\nSLC_RO_DIR={slc_q}\nDEM_RO_PATH={dem_q}\nAOI_SNWE={bbox_q}\n\
             read -r AOI_S AOI_N AOI_W AOI_E <<< \"$AOI_SNWE\"\n\
             mkdir -p -- \"$WORK_DIR/slc\" \"$WORK_DIR/rslc\" \"$WORK_DIR/interferograms\" \"$WORK_DIR/geom_reference\"\n\
             cd -- \"$WORK_DIR\"\n\
             mapfile -t zip_files < <(find \"$SLC_RO_DIR\" -maxdepth 2 -type f -name '*.zip' | LC_ALL=C sort)\n\
             if [ \"${{#zip_files[@]}}\" -lt 2 ]; then echo \"Expected >= 2 S1 .zip SLCs\" >&2; exit 1; fi\n\
             raw_dates=()\n\
             for zf in \"${{zip_files[@]}}\"; do\n\
               base=$(basename \"$zf\" .zip)\n\
               dt=$(printf '%s' \"$base\" | grep -oE '[0-9]{{8}}' | head -n 1 || printf '%s' \"$base\")\n\
               raw_dates+=(\"$dt\"); mkdir -p -- \"$WORK_DIR/slc/$dt\"\n\
               ScanSAR_burst_tab \"$zf\" \"$WORK_DIR/slc/$dt/burst_tab\" \"$AOI_S\" \"$AOI_N\" \"$AOI_W\" \"$AOI_E\"\n\
               S1_import_SLC_from_zip \"$zf\" \"$WORK_DIR/slc/$dt/$dt\" 0 1 \"$WORK_DIR/slc/$dt/burst_tab\"\n\
             done\n\
             mapfile -t dates < <(printf '%s\\n' \"${{raw_dates[@]}}\" | LC_ALL=C sort -u)\n\
             if [ \"${{#dates[@]}}\" -lt 2 ]; then echo \"Expected >= 2 unique acquisition dates\" >&2; exit 1; fi\n\
             for dt in \"${{dates[@]}}\"; do\n\
               SLCTAB=\"$WORK_DIR/slc/$dt/slc_tab\"; : > \"$SLCTAB\"\n\
               while IFS= read -r sw; do\n\
                 printf '%s %s.par %s.tops_par\\n' \"$sw\" \"$sw\" \"$sw\" >> \"$SLCTAB\"\n\
               done < <(find \"$WORK_DIR/slc/$dt\" -maxdepth 1 -type f -name \"${{dt}}*.iw*.slc\" | LC_ALL=C sort)\n\
               if [ ! -s \"$SLCTAB\" ]; then printf '%s %s.par %s.tops_par\\n' \"$WORK_DIR/slc/$dt/$dt.slc\" \"$WORK_DIR/slc/$dt/$dt.slc\" \"$WORK_DIR/slc/$dt/$dt.slc\" > \"$SLCTAB\"; fi\n\
               SLC_mosaic_S1_TOPS \"$SLCTAB\" \"$WORK_DIR/slc/$dt/$dt.slc\" \"$WORK_DIR/slc/$dt/$dt.slc.par\" {rlks} {azlks}\n\
             done\n\
             REF_DATE=\"${{dates[0]}}\"\n\
             REF_MLI=\"$WORK_DIR/rslc/${{REF_DATE}}_{rlks}rlks.mli\"\n\
             REF_MLI_PAR=\"${{REF_MLI}}.par\"\n\
             multi_look \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc\" \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc.par\" \"$REF_MLI\" \"$REF_MLI_PAR\" {rlks} {azlks}\n\
             if [ -r \"${{DEM_RO_PATH}}.par\" ]; then\n\
               DEM_IN=\"$DEM_RO_PATH\"; DEM_PAR_IN=\"${{DEM_RO_PATH}}.par\"\n\
             else\n\
               DEM_IN=\"$WORK_DIR/geom_reference/input.dem\"; DEM_PAR_IN=\"$WORK_DIR/geom_reference/input.dem.par\"\n\
               if command -v dem_import >/dev/null 2>&1; then dem_import \"$DEM_RO_PATH\" \"$DEM_IN\" \"$DEM_PAR_IN\"; else srtm2dem \"$DEM_RO_PATH\" \"$DEM_IN\" \"$DEM_PAR_IN\"; fi\n\
             fi\n\
             GEOM_PFX=\"$WORK_DIR/geom_reference/sim_${{REF_DATE}}_{rlks}rlks\"\n\
             gc_map \"$REF_MLI_PAR\" - \"$DEM_PAR_IN\" \"$DEM_IN\" \"${{GEOM_PFX}}.utm.dem.par\" \"${{GEOM_PFX}}.utm.dem\" \"${{GEOM_PFX}}.UTM_TO_RDC\" 1 1\n\
             DEM_WIDTH=$(awk '/^width:/ {{print $2}}' \"${{GEOM_PFX}}.utm.dem.par\")\n\
             MLI_WIDTH=$(awk '/^range_samples:/ {{print $2}}' \"$REF_MLI_PAR\")\n\
             MLI_NLINES=$(awk '/^azimuth_lines:/ {{print $2}}' \"$REF_MLI_PAR\")\n\
             create_diff_par \"$REF_MLI_PAR\" - \"${{GEOM_PFX}}.diff_par\" 1 0\n\
             geocode \"${{GEOM_PFX}}.UTM_TO_RDC\" \"${{GEOM_PFX}}.utm.dem\" \"$DEM_WIDTH\" \"${{GEOM_PFX}}.rdc.dem\" \"$MLI_WIDTH\" \"$MLI_NLINES\" 2 0\n\
             for ((i=1; i<${{#dates[@]}}; i++)); do\n\
               SEC_DATE=\"${{dates[$i]}}\"; PAIR=\"${{REF_DATE}}_${{SEC_DATE}}\"; PAIR_DIR=\"$WORK_DIR/interferograms/$PAIR\"; mkdir -p -- \"$PAIR_DIR\"\n\
               (cd -- \"$WORK_DIR/rslc\" && S1_coreg_TOPS \"$WORK_DIR/slc/$REF_DATE/slc_tab\" \"$REF_DATE\" \"$WORK_DIR/slc/$SEC_DATE/slc_tab\" \"$SEC_DATE\" \"$WORK_DIR/rslc/$SEC_DATE.rslc_tab\" \"${{GEOM_PFX}}.rdc.dem\" {rlks} {azlks})\n\
               SEC_MLI=\"$WORK_DIR/rslc/${{SEC_DATE}}_{rlks}rlks.mli\"; SEC_MLI_PAR=\"${{SEC_MLI}}.par\"\n\
               multi_look \"$WORK_DIR/rslc/$SEC_DATE.rslc\" \"$WORK_DIR/rslc/$SEC_DATE.rslc.par\" \"$SEC_MLI\" \"$SEC_MLI_PAR\" {rlks} {azlks}\n\
               ln -sf \"$REF_MLI_PAR\" \"$PAIR_DIR/${{REF_DATE}}_{rlks}rlks.mli.par\"\n\
               ln -sf \"$SEC_MLI_PAR\" \"$PAIR_DIR/${{SEC_DATE}}_{rlks}rlks.mli.par\"\n\
               create_offset \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc.par\" \"$WORK_DIR/rslc/$SEC_DATE.rslc.par\" \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.off\" 1 {rlks} {azlks} 0\n\
               phase_sim_orb \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc.par\" \"$WORK_DIR/rslc/$SEC_DATE.rslc.par\" \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.off\" \"${{GEOM_PFX}}.rdc.dem\" \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.sim_unw\" \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc.par\" - - 1 1\n\
               SLC_diff_intf \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc\" \"$WORK_DIR/rslc/$SEC_DATE.rslc\" \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc.par\" \"$WORK_DIR/rslc/$SEC_DATE.rslc.par\" \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.off\" \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.sim_unw\" \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.int\" {rlks} {azlks} 0 0 0.2 1 1\n\
               cc_wave \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.int\" \"$REF_MLI\" \"$SEC_MLI\" \"$PAIR_DIR/filt_${{PAIR}}_{rlks}rlks.cor\" \"$MLI_WIDTH\" {bx} {by} 0\n\
               adf \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.int\" \"$PAIR_DIR/filt_${{PAIR}}_{rlks}rlks.int\" \"$PAIR_DIR/filt_${{PAIR}}_{rlks}rlks.cor\" \"$MLI_WIDTH\" {alpha:.2} {nfft} {cc_win} {adf_step}\n\
               rascc_mask \"$PAIR_DIR/filt_${{PAIR}}_{rlks}rlks.cor\" \"$REF_MLI\" \"$MLI_WIDTH\" 1 1 0 1 1 0.25 0.0 0.1 0.9 1.0 0.35 1 \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.mask.bmp\"\n\
               mcf \"$PAIR_DIR/filt_${{PAIR}}_{rlks}rlks.int\" \"$PAIR_DIR/filt_${{PAIR}}_{rlks}rlks.cor\" \"$PAIR_DIR/${{PAIR}}_{rlks}rlks.mask.bmp\" \"$PAIR_DIR/diff_${{PAIR}}_{rlks}rlks.unw\" \"$MLI_WIDTH\" 1\n\
               geocode_back \"$PAIR_DIR/diff_${{PAIR}}_{rlks}rlks.unw\" \"$MLI_WIDTH\" \"${{GEOM_PFX}}.UTM_TO_RDC\" \"$PAIR_DIR/geo_${{PAIR}}_{rlks}rlks.unw\" \"$DEM_WIDTH\" 0 0 0\n\
             done\n{mintpy_block}python3 {}\n",
            q(&post_qc_path)
        );
        files.push(GeneratedScriptFile::new(entry.clone(), body, 0o750));
        finalize_plan(s, entry, files, (10, 120.0, guardrails, warnings))
    }

    fn collect_mintpy_compatible_outputs(
        &self,
        h: &Hdl,
        s: &Spec,
        tx: &dyn Tx,
        d: &Path,
        c: &Flag,
    ) -> Res<Bridge> {
        let p = GammaParams::from_spec(s)?;
        let (cfg, qc_w) = Self::render_mintpy_cfg(&p, &format!("{}/work", h.zone_w_run_dir));
        finalize_mintpy_bridge(self.engine_id(), h, s, tx, d, c, ("gamma", cfg, qc_w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute_target::ComputeTargetKind;
    use crate::insar_engine_adapter::test_support::{
        assert_has, assert_sec, push_fail, push_outs, seed_pullback_qc, setup_mock_ctrl, spec_with,
    };
    use crate::remote_transport::{MockSshTransport, RemoteCommandOutput};
    use Kind::GammaCommercial as G;

    fn gamma_pre_ok() -> Pre {
        let mut bins: BTreeMap<String, String> = REQUIRED_GAMMA_BINARIES
            .iter()
            .chain(MINTPY_GAMMA_BINARIES.iter())
            .map(|b| ((*b).to_owned(), format!("/opt/gamma/ISP/bin/{b}")))
            .collect();
        bins.insert(
            "smallbaselineApp.py".into(),
            "/opt/mamba/envs/mintpy/bin/smallbaselineApp.py".into(),
        );
        Pre {
            engine: G,
            passed: true,
            engine_version: Some("GAMMA v20240620".into()),
            detected_binaries: bins,
            gpu_available: false,
            gpu_model: None,
            zone_r_readonly_verified: true,
            zone_w_free_gb: 500.0,
            license_status: LicenseProbeStatus::ValidExternal,
            warnings: vec![],
            blockers: vec![],
        }
    }

    fn push_zones(mock: &MockSshTransport) {
        for _ in 0..4 {
            push_outs(mock, &[""]);
            push_fail(mock);
        }
        push_outs(mock, &["", "", "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 1000000000 1000 524288000 1% /gpfs\n"]);
    }

    fn out_with(code: i32, stdout: &str, stderr: &str) -> RemoteCommandOutput {
        RemoteCommandOutput {
            exit_code: code,
            stdout: stdout.into(),
            stderr: stderr.into(),
            duration_ms: 2,
            transport_used: ComputeTargetKind::SlurmHpc,
        }
    }

    #[test]
    fn gamma_preflight_valid_exit_255_vs_fail_closed_missing_lib_or_banner_and_writable_guard() {
        let (_d1, mock, _c1) = setup_mock_ctrl("gamma_ok_255");
        let c = Arc::new(AtomicBool::new(false));
        let ad = GammaAdapter::new();
        let mut spec = spec_with(G, "S1", r#"{"gamma_home":"/opt/gamma"}"#);
        spec.run_remote_mintpy = true;
        for b in REQUIRED_GAMMA_BINARIES {
            mock.push_exec_stdout(format!("/opt/gamma/ISP/bin/{b}\n"));
        }
        // Real GAMMA multi_look prints usage banner and exits -1 (255).
        mock.push_exec_result(Ok(out_with(
            255,
            "*** Multi-look processing (GAMMA Remote Sensing v20240620) ***\nusage: multi_look <SLC> <SLC_par> <MLI> <MLI_par> <rlks> <azlks>\n",
            "",
        )));
        for b in MINTPY_GAMMA_BINARIES {
            mock.push_exec_stdout(format!("/opt/gamma/ISP/bin/{b}\n"));
        }
        mock.push_exec_stdout("/opt/mamba/envs/mintpy/bin/smallbaselineApp.py\n");
        push_zones(&mock);
        let pre = ad.preflight(&spec, mock.as_ref(), &c).unwrap();
        assert!(pre.passed && pre.license_status == LicenseProbeStatus::ValidExternal);
        assert!(pre.detected_binaries.contains_key("base_perp"));
        assert!(pre.detected_binaries.contains_key("smallbaselineApp.py"));

        // Fail-closed: exit 1 with missing shared library or missing banner -> MissingOrExpired.
        for (tag, code, stdout, stderr) in [
            (
                "gamma_lib",
                1,
                "",
                "multi_look: error while loading shared libraries: libfftw3f.so.3: cannot open shared object file\n",
            ),
            (
                "gamma_nobanner",
                1,
                "ERROR: protection key check failed\n",
                "",
            ),
            (
                "gamma_exp",
                1,
                "",
                "ERROR: GAMMA software evaluation expired\n",
            ),
        ] {
            let (_d, m, _c) = setup_mock_ctrl(tag);
            let s = spec_with(G, "S1", "{}");
            for b in REQUIRED_GAMMA_BINARIES {
                m.push_exec_stdout(format!("/opt/gamma/ISP/bin/{b}\n"));
            }
            m.push_exec_result(Ok(out_with(code, stdout, stderr)));
            push_zones(&m);
            let p = ad.preflight(&s, m.as_ref(), &c).unwrap();
            assert!(
                !p.passed && p.license_status == LicenseProbeStatus::MissingOrExpired,
                "case {tag} must fail closed"
            );
            assert!(matches!(
                ad.plan_and_generate_scripts(&s, &p),
                Err(Err::PreflightBlocked(_))
            ));
        }

        // P1-1: gamma_home under /tmp, /var/tmp, /dev/shm rejected immediately.
        for bad_gh in ["/tmp/evil_gamma", "/var/tmp/gamma", "/dev/shm/gamma"] {
            assert_sec(ad.preflight(
                &spec_with(G, "S1", &format!(r#"{{"gamma_home":"{bad_gh}"}}"#)),
                mock.as_ref(),
                &c,
            ));
        }

        // P1-1: writable gamma_home multi_look candidate is blocked before execution.
        let (_dw, mw, _cw) = setup_mock_ctrl("gamma_writable");
        let sw = spec_with(G, "S1", r#"{"gamma_home":"/opt/untrusted_gamma"}"#);
        for b in REQUIRED_GAMMA_BINARIES {
            if *b == "multi_look" {
                push_fail(&mw); // not in PATH -> falls back to gamma_home
            } else {
                mw.push_exec_stdout(format!("/opt/gamma/ISP/bin/{b}\n"));
            }
        }
        mw.push_exec_stdout(""); // test -x /opt/untrusted_gamma/ISP/bin/multi_look -> ok
        mw.push_exec_stdout(""); // test -w multi_look -> writable!
        push_fail(&mw); // test -w parent dir -> not writable
        push_zones(&mw);
        let pw = ad.preflight(&sw, mw.as_ref(), &c).unwrap();
        assert!(!pw.passed && pw.license_status == LicenseProbeStatus::MissingOrExpired);
        assert!(pw
            .blockers
            .iter()
            .any(|b| b.contains("writable gamma_home")));
        assert!(!mw.recorded_calls().iter().any(|call| call
            .argv
            .first()
            .is_some_and(|a| a.ends_with("/multi_look"))));
    }

    #[test]
    fn gamma_golden_10_step_script_prep_gamma_contract_and_forbids_bridging() {
        let (dir, mock, ctrl) = setup_mock_ctrl("gamma_gold");
        let c = Arc::new(AtomicBool::new(false));
        let ad = GammaAdapter::new();
        let mut spec = spec_with(
            G,
            "S1",
            r#"{"rlks":12,"azlks":3,"adf_alpha":0.6,"adf_nfft":64,"adf_overlap":0.75,"cc_bx":7,"cc_by":7,"unwrap_error_method":"bridging","gamma_home":"/opt/gamma"}"#,
        );
        spec.run_remote_mintpy = true;
        let pre = gamma_pre_ok();
        let plan = ad.plan_and_generate_scripts(&spec, &pre).unwrap();
        let entry = plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == plan.entry_sbatch_path)
            .unwrap();
        assert_has(
            &entry.content,
            &[
                "#SBATCH --export=NONE",
                "/opt/gamma/ISP/bin",
                "/opt/gamma/DIFF/bin",
                "/opt/gamma/DISP/bin",
                "/opt/gamma/LAT/bin",
                "export GAMMA_HOME='/opt/gamma'",
                "export LD_LIBRARY_PATH='/opt/gamma/lib'",
                "test -r '/gpfs/sar/slc'",
                "LC_ALL=C sort -u",
                "ScanSAR_burst_tab",
                "S1_import_SLC_from_zip",
                "SLC_mosaic_S1_TOPS",
                "dem_import",
                "gc_map \"$REF_MLI_PAR\" - \"$DEM_PAR_IN\" \"$DEM_IN\" \"${GEOM_PFX}.utm.dem.par\" \"${GEOM_PFX}.utm.dem\" \"${GEOM_PFX}.UTM_TO_RDC\" 1 1",
                "create_diff_par \"$REF_MLI_PAR\" - \"${GEOM_PFX}.diff_par\" 1 0",
                "geocode \"${GEOM_PFX}.UTM_TO_RDC\" \"${GEOM_PFX}.utm.dem\" \"$DEM_WIDTH\" \"${GEOM_PFX}.rdc.dem\" \"$MLI_WIDTH\" \"$MLI_NLINES\" 2 0",
                "cd -- \"$WORK_DIR/rslc\" && S1_coreg_TOPS",
                "create_offset",
                "phase_sim_orb",
                "SLC_diff_intf",
                "cc_wave \"$PAIR_DIR/${PAIR}_12rlks.int\"",
                "adf \"$PAIR_DIR/${PAIR}_12rlks.int\" \"$PAIR_DIR/filt_${PAIR}_12rlks.int\" \"$PAIR_DIR/filt_${PAIR}_12rlks.cor\" \"$MLI_WIDTH\" 0.60 64 5 16",
                "rascc_mask",
                "mcf \"$PAIR_DIR/filt_${PAIR}_12rlks.int\" \"$PAIR_DIR/filt_${PAIR}_12rlks.cor\" \"$PAIR_DIR/${PAIR}_12rlks.mask.bmp\" \"$PAIR_DIR/diff_${PAIR}_12rlks.unw\"",
                "geocode_back \"$PAIR_DIR/diff_${PAIR}_12rlks.unw\" \"$MLI_WIDTH\" \"${GEOM_PFX}.UTM_TO_RDC\" \"$PAIR_DIR/geo_${PAIR}_12rlks.unw\" \"$DEM_WIDTH\" 0 0 0",
                "smallbaselineApp.py '/gpfs/scratch/proj_insar/run_01/scripts/smallbaselineApp.cfg'",
                "python3 '/gpfs/scratch/proj_insar/run_01/scripts/eostage_post_qc.py'",
            ],
        );
        assert!(plan
            .warnings
            .iter()
            .any(|w| w.contains("bridging") && w.contains("phase_closure")));

        push_outs(&mock, &["", "930001\n"]);
        let h = ad.submit(&spec, &plan, mock.as_ref(), &ctrl, &c).unwrap();
        seed_pullback_qc(&mock, &spec.zone_w_run_dir, br#"{"unw_count":4}"#);
        let br = ad
            .collect_mintpy_compatible_outputs(&h, &spec, mock.as_ref(), &dir, &c)
            .unwrap();
        assert_eq!(br.mintpy_load_processor, "gamma");
        assert_has(
            &br.recommended_mintpy_cfg,
            &[
                "mintpy.load.processor         = gamma",
                "interferograms/*/diff_*_12rlks.unw",
                "interferograms/*/filt_*_12rlks.cor",
                "geom_reference/sim_*_12rlks.rdc.dem",
                "geom_reference/sim_*_12rlks.UTM_TO_RDC",
                "mintpy.unwrapError.method     = phase_closure",
            ],
        );
        assert!(!br.recommended_mintpy_cfg.contains("= bridging"));
        assert!(br.qc_warnings.iter().any(|w| w.contains("conncomp")));

        assert_sec(ad.plan_and_generate_scripts(
            &spec_with(G, "S1", r#"{"gamma_home":"/opt/gamma;id"}"#),
            &pre,
        ));
        assert!(matches!(
            ad.plan_and_generate_scripts(&spec_with(G, "S1", r#"{"adf_alpha":0.95}"#), &pre),
            Err(Err::InvalidEngineParams(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
