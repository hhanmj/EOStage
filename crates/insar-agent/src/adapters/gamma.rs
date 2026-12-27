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
use crate::remote_transport::RemoteTransportExecutor as Tx;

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
    "geocode_back",
];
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

fn detect_license_failure(exit_code: i32, stdout: &str, stderr: &str) -> Option<String> {
    let combined = format!("{stdout}\n{stderr}");
    let lower = combined.to_ascii_lowercase();
    if let Some(m) = LICENSE_ERR_MARKERS.iter().find(|m| lower.contains(*m)) {
        return Some(format!("GAMMA license probe failed (detected '{m}')"));
    }
    if exit_code == 126 || exit_code == 127 || (exit_code != 0 && combined.trim().is_empty()) {
        return Some(format!(
            "GAMMA multi_look license probe failed (exit={exit_code})"
        ));
    }
    None
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GammaAdapter;

impl GammaAdapter {
    pub fn new() -> Self {
        Self
    }

    fn render_mintpy_cfg(p: &GammaParams, work_dir: &str) -> (String, Vec<String>) {
        let (uw, downgraded) = p.effective_unwrap_error();
        let qc_w = downgraded
            .then(|| BRIDGING_WARN.to_owned())
            .into_iter()
            .collect();
        let cfg = format!(
            "mintpy.load.processor         = gamma\n\
             mintpy.load.unwFile           = {work_dir}/interferograms/*/*.diff.unw\n\
             mintpy.load.corFile           = {work_dir}/interferograms/*/*.cc\n\
             mintpy.load.demFile           = {work_dir}/geom_reference/sim_*.rdc.dem\n\
             mintpy.load.lookupYFile       = {work_dir}/geom_reference/sim_*.lt_fine\n\
             mintpy.load.lookupXFile       = {work_dir}/geom_reference/sim_*.lt_fine\n\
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
        if let Some(gh) = p.gamma_home.as_deref() {
            let root = gh.trim_end_matches('/');
            for &bin in REQUIRED_GAMMA_BINARIES {
                if det.contains_key(bin) {
                    continue;
                }
                for sub in GAMMA_BIN_SUBDIRS {
                    let cand = format!("{root}/{sub}/{bin}");
                    if run_probe(tx, &["test", "-x", &cand], c)?.exit_code == 0 {
                        det.insert(bin.to_owned(), cand);
                        break;
                    }
                }
            }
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
            let cmd = if ml.ends_with("/multi_look") && vpath(&ml, "ml").is_ok() {
                ml.as_str()
            } else {
                "multi_look"
            };
            let out = run_probe(tx, &[cmd], c)?;
            if let Some(reason) = detect_license_failure(out.exit_code, &out.stdout, &out.stderr) {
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
        } else {
            blk.push("GAMMA license cannot be verified because multi_look is missing".into());
            (LicenseProbeStatus::MissingOrExpired, None)
        };
        if s.run_remote_mintpy {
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
        let (uw, downgraded) = p.effective_unwrap_error();
        let mut guardrails = vec![
            format!("GAMMA CLI chain {rlks}rlks_{azlks}alks adf={alpha:.2}/{nfft}"),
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
            let b = format!(
                "\nmkdir -p -- {}\ncd -- {}\nsmallbaselineApp.py {}\n",
                q(&mdir),
                q(&mdir),
                q(&mcfg)
            );
            (b, Some(mdir))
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
        let extra_env = match infer_gamma_home(p.gamma_home.as_deref(), &pre.detected_binaries) {
            Some(gh) if vpath(&gh, "gamma_home").is_ok() => {
                guardrails.push(format!("GAMMA_HOME={gh}"));
                format!("export GAMMA_HOME={}\n", q(&gh))
            }
            _ => String::new(),
        };
        let preamble = render_sbatch_preamble(
            s,
            pre,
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
             mkdir -p -- \"$WORK_DIR/slc\" \"$WORK_DIR/rslc\" \"$WORK_DIR/interferograms\" \"$WORK_DIR/geom_reference\"\n\
             cd -- \"$WORK_DIR\"\n\
             mapfile -t zip_files < <(find \"$SLC_RO_DIR\" -maxdepth 2 -type f -name '*.zip' | LC_ALL=C sort)\n\
             if [ \"${{#zip_files[@]}}\" -lt 2 ]; then echo \"Expected >= 2 S1 .zip SLCs\" >&2; exit 1; fi\n\
             dates=()\n\
             for zf in \"${{zip_files[@]}}\"; do\n\
               base=$(basename \"$zf\" .zip)\n\
               dt=$(printf '%s' \"$base\" | grep -oE '[0-9]{{8}}' | head -n 1 || printf '%s' \"$base\")\n\
               dates+=(\"$dt\"); mkdir -p -- \"$WORK_DIR/slc/$dt\"\n\
               ScanSAR_burst_tab \"$zf\" \"$WORK_DIR/slc/$dt/burst_tab\" $AOI_SNWE\n\
               S1_import_SLC_from_zip \"$zf\" \"$WORK_DIR/slc/$dt/$dt\" 0 1 \"$WORK_DIR/slc/$dt/burst_tab\"\n\
               SLC_mosaic_S1_TOPS \"$WORK_DIR/slc/$dt/slc_tab\" \"$WORK_DIR/slc/$dt/$dt.slc\" \"$WORK_DIR/slc/$dt/$dt.slc.par\" {rlks} {azlks}\n\
             done\n\
             REF_DATE=\"${{dates[0]}}\"\n\
             multi_look \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc\" \"$WORK_DIR/slc/$REF_DATE/$REF_DATE.slc.par\" \"$WORK_DIR/rslc/$REF_DATE.mli\" \"$WORK_DIR/rslc/$REF_DATE.mli.par\" {rlks} {azlks}\n\
             gc_map \"$WORK_DIR/rslc/$REF_DATE.mli.par\" - \"$DEM_RO_PATH\" \"$WORK_DIR/geom_reference/dem.par\" \"$WORK_DIR/geom_reference/sim_${{REF_DATE}}.dem\" \"$WORK_DIR/geom_reference/sim_${{REF_DATE}}.lt_fine\" 1 1 \"$WORK_DIR/geom_reference/sim_${{REF_DATE}}.rdc.dem\"\n\
             for ((i=1; i<${{#dates[@]}}; i++)); do\n\
               SEC_DATE=\"${{dates[$i]}}\"; PAIR_DIR=\"$WORK_DIR/interferograms/${{REF_DATE}}_${{SEC_DATE}}\"; mkdir -p -- \"$PAIR_DIR\"\n\
               S1_coreg_TOPS \"$WORK_DIR/slc/$REF_DATE/slc_tab\" \"$REF_DATE\" \"$WORK_DIR/slc/$SEC_DATE/slc_tab\" \"$SEC_DATE\" \"$WORK_DIR/rslc/$SEC_DATE.rslc_tab\" \"$WORK_DIR/geom_reference/sim_${{REF_DATE}}.rdc.dem\" {rlks} {azlks}\n\
               multi_look \"$WORK_DIR/rslc/$SEC_DATE.rslc\" \"$WORK_DIR/rslc/$SEC_DATE.rslc.par\" \"$WORK_DIR/rslc/$SEC_DATE.mli\" \"$WORK_DIR/rslc/$SEC_DATE.mli.par\" {rlks} {azlks}\n\
               WIDTH=$(awk '/^range_samples:/ {{print $2}}' \"$WORK_DIR/rslc/$REF_DATE.mli.par\")\n\
               cc_wave \"$PAIR_DIR/pair.int\" \"$WORK_DIR/rslc/$REF_DATE.mli\" \"$WORK_DIR/rslc/$SEC_DATE.mli\" \"$PAIR_DIR/pair.cc\" \"$WIDTH\" {bx} {by} 0\n\
               adf \"$PAIR_DIR/pair.int\" \"$PAIR_DIR/pair.adf.int\" \"$PAIR_DIR/pair.cc\" \"$WIDTH\" {alpha:.2} {nfft} {ov:.2}\n\
               rascc_mask \"$PAIR_DIR/pair.cc\" \"$WORK_DIR/rslc/$REF_DATE.mli\" \"$WIDTH\" 1 1 0 1 1 0.25 0.0 0.1 0.9 1.0 0.35 1 \"$PAIR_DIR/pair.mask.bmp\"\n\
               mcf \"$PAIR_DIR/pair.adf.int\" \"$PAIR_DIR/pair.cc\" \"$PAIR_DIR/pair.mask.bmp\" \"$PAIR_DIR/pair.diff.unw\" \"$WIDTH\" 1\n\
               geocode_back \"$PAIR_DIR/pair.diff.unw\" \"$WIDTH\" \"$WORK_DIR/geom_reference/sim_${{REF_DATE}}.lt_fine\" \"$PAIR_DIR/pair.geo.unw\" \"$WIDTH\" 0 0 0\n\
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

    #[test]
    fn gamma_preflight_valid_vs_expired_license_and_missing_binary_blocks_submit() {
        let (_d1, mock, _c1) = setup_mock_ctrl("gamma_ok");
        let c = Arc::new(AtomicBool::new(false));
        let ad = GammaAdapter::new();
        let mut spec = spec_with(G, "S1", r#"{"gamma_home":"/opt/gamma"}"#);
        spec.run_remote_mintpy = true;
        for b in REQUIRED_GAMMA_BINARIES {
            mock.push_exec_stdout(format!("/opt/gamma/ISP/bin/{b}\n"));
        }
        mock.push_exec_stdout("*** Multi-look processing (GAMMA v20240620) ***\n");
        mock.push_exec_stdout("/opt/mamba/envs/mintpy/bin/smallbaselineApp.py\n");
        push_zones(&mock);
        let pre = ad.preflight(&spec, mock.as_ref(), &c).unwrap();
        assert!(pre.passed && pre.license_status == LicenseProbeStatus::ValidExternal);
        assert!(pre.detected_binaries.contains_key("smallbaselineApp.py"));

        // Expired license -> MissingOrExpired & blocks plan_and_generate_scripts.
        let (_d2, mock_exp, _c2) = setup_mock_ctrl("gamma_exp");
        let s_exp = spec_with(G, "S1", "{}");
        for b in REQUIRED_GAMMA_BINARIES {
            mock_exp.push_exec_stdout(format!("/opt/gamma/ISP/bin/{b}\n"));
        }
        mock_exp.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: "ERROR: GAMMA license expired on 2025-12-31\n".into(),
            duration_ms: 2,
            transport_used: ComputeTargetKind::SlurmHpc,
        }));
        push_zones(&mock_exp);
        let pre_exp = ad.preflight(&s_exp, mock_exp.as_ref(), &c).unwrap();
        assert!(!pre_exp.passed && pre_exp.license_status == LicenseProbeStatus::MissingOrExpired);
        assert!(matches!(
            ad.plan_and_generate_scripts(&s_exp, &pre_exp),
            Err(Err::PreflightBlocked(_))
        ));

        // Missing binaries -> MissingOrExpired.
        let (_d3, mock_m, _c3) = setup_mock_ctrl("gamma_miss");
        for _ in REQUIRED_GAMMA_BINARIES {
            push_fail(&mock_m);
        }
        push_zones(&mock_m);
        let pre_m = ad.preflight(&s_exp, mock_m.as_ref(), &c).unwrap();
        assert!(!pre_m.passed && pre_m.license_status == LicenseProbeStatus::MissingOrExpired);
    }

    #[test]
    fn gamma_golden_10_step_script_forbids_bridging_and_builds_mintpy_bridge() {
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
                "export PATH='/opt/gamma/ISP/bin:/opt/mamba/envs/mintpy/bin:/usr/local/bin:/usr/bin:/bin'",
                "export GAMMA_HOME='/opt/gamma'",
                "test -r '/gpfs/sar/slc'",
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
                "geocode_back",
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
                "mintpy.load.unwFile",
                "mintpy.load.corFile",
                "mintpy.load.demFile",
                "mintpy.load.lookupYFile",
                "mintpy.load.lookupXFile",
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
        assert!(matches!(
            ad.plan_and_generate_scripts(&spec_with(G, "S1", r#"{"adf_nfft":128}"#), &pre),
            Err(Err::InvalidEngineParams(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
