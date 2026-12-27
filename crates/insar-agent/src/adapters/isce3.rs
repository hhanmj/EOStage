//! Official ISCE3 / COMPASS / NISAR HPC orchestrator (`Isce3Adapter`).
//! Zero `hdf5-sys` and zero custom NISAR L1 RSLC focusing/RFI/coregistration code;
//! generates official YAML runconfigs and runs pre-installed `insar.py` or `s1_cslc.py`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{Deserialize, Serialize};

use crate::compute_target::{shell_single_quote as q, validate_abs_posix_path as vpath};
use crate::insar_engine_adapter::{
    finalize_mintpy_bridge, finalize_plan, finalize_preflight, parse_params, probe_bins,
    probe_python_pkg, render_post_qc_script_with_nisar_qc, render_sbatch_preamble,
    AdapterError as Err, AdapterPreflightReport as Pre, GeneratedEnginePlan as Plan,
    GeneratedScriptFile, InsarEngineAdapter, InsarRemoteEngineKind as Kind,
    InsarStackJobSpec as Spec, MintpyBridgeOutput as Bridge, SubmittedJobHandle as Hdl,
};
use crate::remote_transport::RemoteTransportExecutor as Tx;

pub const EARTHSCOPE_IONO_UNCERTAINTY_THRESHOLD_RAD: f64 = 1.5;

type Res<T> = Result<T, Err>;
type Flag = Arc<AtomicBool>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Isce3WorkflowKind {
    #[default]
    NisarInsar,
    CompassS1Cslc,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Isce3Params {
    #[serde(default)]
    pub workflow: Isce3WorkflowKind,
    pub frequency: Option<String>,
    pub polarizations: Option<Vec<String>>,
    pub gpu_enabled: Option<bool>,
    pub ionosphere_method: Option<String>,
    pub conda_env_dir: Option<String>,
}

impl Isce3Params {
    pub fn from_spec(s: &Spec) -> Res<Self> {
        let p: Self = parse_params(s)?;
        if !matches!(p.frequency.as_deref().unwrap_or("A"), "A" | "B") {
            return Err(Err::InvalidEngineParams(
                "frequency must be 'A' or 'B'".into(),
            ));
        }
        if let Some(pols) = p.polarizations.as_ref() {
            if pols.is_empty() || pols.len() > 4 {
                return Err(Err::InvalidEngineParams(
                    "polarizations must have 1..=4 items".into(),
                ));
            }
            for pol in pols {
                if !matches!(pol.as_str(), "HH" | "HV" | "VH" | "VV") {
                    return Err(Err::SecurityRejected(format!(
                        "invalid polarization '{pol}'"
                    )));
                }
            }
        }
        if let Some(iono) = p.ionosphere_method.as_deref() {
            if !matches!(iono, "split_main_band" | "split_side_band" | "none") {
                return Err(Err::InvalidEngineParams(format!(
                    "invalid ionosphere_method '{iono}'"
                )));
            }
        }
        if let Some(env_dir) = p.conda_env_dir.as_deref() {
            vpath(env_dir, "conda_env_dir").map_err(|e| Err::SecurityRejected(e.to_string()))?;
        }
        Ok(p)
    }

    fn freq(&self) -> &str {
        self.frequency.as_deref().unwrap_or("A")
    }

    fn pols(&self) -> Vec<&str> {
        match self.polarizations.as_ref() {
            Some(v) => v.iter().map(String::as_str).collect(),
            None if self.workflow == Isce3WorkflowKind::CompassS1Cslc => vec!["VV"],
            None => vec!["HH"],
        }
    }

    fn iono(&self) -> &str {
        self.ionosphere_method
            .as_deref()
            .unwrap_or(match self.workflow {
                Isce3WorkflowKind::NisarInsar => "split_main_band",
                Isce3WorkflowKind::CompassS1Cslc => "none",
            })
    }
}

/// Strictly double-quotes a YAML scalar, escaping backslashes, quotes,
/// newlines, carriage returns, tabs, and control characters against injection.
pub(crate) fn yaml_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Isce3Adapter;

impl Isce3Adapter {
    pub fn new() -> Self {
        Self
    }

    fn render_runconfig_yaml(s: &Spec, p: &Isce3Params, use_gpu: bool, work_dir: &str) -> String {
        let (slc_q, dem_q, scratch_q, out_q) = (
            yaml_quote(&s.zone_r_slc_dir),
            yaml_quote(&s.zone_r_dem_path),
            yaml_quote(work_dir),
            yaml_quote(&format!("{}/outputs", s.zone_w_run_dir)),
        );
        let pols_yaml = p
            .pols()
            .into_iter()
            .map(yaml_quote)
            .collect::<Vec<_>>()
            .join(", ");
        let gpu = if use_gpu { "true" } else { "false" };
        match p.workflow {
            Isce3WorkflowKind::NisarInsar => {
                let (freq, iono) = (p.freq(), p.iono());
                let iono_on = if iono == "none" { "false" } else { "true" };
                let gunw_q = yaml_quote(&format!("{}/outputs/NISAR_L2_GUNW.h5", s.zone_w_run_dir));
                let orb = s.zone_r_orbit_dir.as_deref().map_or(String::new(), |o| {
                    format!("      orbit_files: {}\n", yaml_quote(o))
                });
                format!(
                    "runconfig:\n  name: nisar_insar_runconfig\n  groups:\n\
                     \x20   pge_name_group:\n      pge_name: INSAR_L2_PGE\n\
                     \x20   input_file_group:\n      reference_rslc_dir: {slc_q}\n      secondary_rslc_dir: {slc_q}\n{orb}\
                     \x20   dynamic_ancillary_file_group:\n      dem_file: {dem_q}\n\
                     \x20   product_path_group:\n      product_path: {out_q}\n      scratch_path: {scratch_q}\n      sas_output_file: {gunw_q}\n\
                     \x20   processing:\n      input_subset:\n        list_of_frequencies:\n          {freq}: [{pols_yaml}]\n\
                     \x20     ionosphere_phase_correction:\n        enabled: {iono_on}\n        spectral_diversity: {}\n\
                     \x20   worker:\n      gpu_enabled: {gpu}\n",
                    yaml_quote(iono)
                )
            }
            Isce3WorkflowKind::CompassS1Cslc => {
                let pol_q = yaml_quote(p.pols().first().copied().unwrap_or("VV"));
                let orb_q = yaml_quote(s.zone_r_orbit_dir.as_deref().unwrap_or(&s.zone_r_slc_dir));
                format!(
                    "runconfig:\n  name: compass_s1_cslc_runconfig\n  groups:\n\
                     \x20   pge_name_group:\n      pge_name: CSLC_S1_PGE\n\
                     \x20   input_file_group:\n      safe_file_path: [{slc_q}]\n      orbit_file_path: [{orb_q}]\n\
                     \x20   dynamic_ancillary_file_group:\n      dem_file: {dem_q}\n\
                     \x20   product_path_group:\n      product_path: {out_q}\n      scratch_path: {scratch_q}\n\
                     \x20   processing:\n      polarization: {pol_q}\n      polarizations: [{pols_yaml}]\n\
                     \x20   worker:\n      gpu_enabled: {gpu}\n"
                )
            }
        }
    }

    fn render_mintpy_cfg(p: &Isce3Params, zw: &str) -> (&'static str, String) {
        match p.workflow {
            Isce3WorkflowKind::NisarInsar => {
                let (freq, pol) = (p.freq(), p.pols().first().copied().unwrap_or("HH"));
                let mut cfg = format!(
                    "mintpy.load.processor         = nisar\n\
                     mintpy.load.unwFile           = {zw}/outputs/*GUNW*.h5\n\
                     mintpy.load.corFile           = {zw}/outputs/*GUNW*.h5\n\
                     mintpy.load.connCompFile      = {zw}/outputs/*GUNW*.h5\n\
                     mintpy.load.demFile           = {zw}/outputs/*GUNW*.h5\n\
                     mintpy.load.incAngleFile      = {zw}/outputs/*GUNW*.h5\n\
                     mintpy.load.azAngleFile       = {zw}/outputs/*GUNW*.h5\n\
                     mintpy.load.frequency         = {freq}\n\
                     mintpy.load.polarization      = {pol}\n"
                );
                if p.iono() != "none" {
                    cfg.push_str(
                        "mintpy.ionosphericDelay.method = split_spectrum\n\
                         mintpy.load.ionUnwFile        = auto\n",
                    );
                }
                ("nisar", cfg)
            }
            Isce3WorkflowKind::CompassS1Cslc => (
                "compass",
                format!(
                    "mintpy.load.processor         = compass\n\
                     mintpy.load.slcFile           = {zw}/outputs/*CSLC*.h5\n\
                     mintpy.load.demFile           = {zw}/outputs/*STATIC*.h5\n\
                     mintpy.load.polarization      = {}\n",
                    p.pols().first().copied().unwrap_or("VV")
                ),
            ),
        }
    }
}

impl InsarEngineAdapter for Isce3Adapter {
    fn engine_id(&self) -> Kind {
        Kind::Isce3CompassNisar
    }

    fn preflight(&self, s: &Spec, tx: &dyn Tx, c: &Flag) -> Res<Pre> {
        s.validate_common()?;
        let p = Isce3Params::from_spec(s)?;
        tx.ensure_connected(c)?;
        let (mut det, mut w, mut blk) = (BTreeMap::new(), Vec::new(), Vec::new());
        let ver = probe_python_pkg(tx, "isce3", c)?;
        if let Some(ref v) = ver {
            det.insert("isce3".into(), format!("python:isce3:{v}"));
        } else {
            blk.push("python package 'isce3' not found in remote environment".into());
        }
        let (pkg, cli) = match p.workflow {
            Isce3WorkflowKind::NisarInsar => ("nisar", "insar.py"),
            Isce3WorkflowKind::CompassS1Cslc => ("compass", "s1_cslc.py"),
        };
        if let Some(v) = probe_python_pkg(tx, pkg, c)? {
            det.insert(pkg.into(), format!("python:{pkg}:{v}"));
        } else {
            w.push(format!(
                "python package '{pkg}' probe empty; relying on '{cli}'"
            ));
        }
        probe_bins(tx, c, &[cli], &mut det)?;
        if !det.contains_key(cli) {
            blk.push(format!("{cli} not found in remote PATH"));
        }
        if s.run_remote_mintpy {
            probe_bins(tx, c, &["smallbaselineApp.py"], &mut det)?;
            if !det.contains_key("smallbaselineApp.py") {
                blk.push("smallbaselineApp.py not found in remote PATH".into());
            }
        }
        let want_gpu = (s.gpus > 0 || p.gpu_enabled == Some(true)) && p.gpu_enabled != Some(false);
        let mut rep = finalize_preflight(s, tx, c, want_gpu, (ver, det, w, blk))?;
        if want_gpu && !rep.gpu_available {
            rep.warnings.push(
                "GPU requested (gpus > 0) but unavailable; gracefully falling back to CPU mode."
                    .into(),
            );
        }
        Ok(rep)
    }

    fn plan_and_generate_scripts(&self, s: &Spec, pre: &Pre) -> Res<Plan> {
        s.validate_common()?;
        if !pre.passed {
            return Err(Err::PreflightBlocked(pre.blockers.clone()));
        }
        let p = Isce3Params::from_spec(s)?;
        let want_gpu = (s.gpus > 0 || p.gpu_enabled == Some(true)) && p.gpu_enabled != Some(false);
        let use_gpu = want_gpu && pre.gpu_available;
        let mut warnings = pre.warnings.clone();
        if want_gpu && !use_gpu && !warnings.iter().any(|w| w.contains("CPU mode")) {
            warnings.push(
                "GPU unavailable on target node; falling back to CPU mode (gpu_enabled: false)."
                    .into(),
            );
        }
        let (rc_name, cli) = match p.workflow {
            Isce3WorkflowKind::NisarInsar => ("nisar_insar_runconfig.yaml", "insar.py"),
            Isce3WorkflowKind::CompassS1Cslc => ("compass_cslc_runconfig.yaml", "s1_cslc.py"),
        };
        let mut guardrails = vec![format!(
            "ISCE3 {cli} freq={} pols={:?} iono={} gpu={use_gpu}",
            p.freq(),
            p.pols(),
            p.iono()
        )];
        if p.workflow == Isce3WorkflowKind::NisarInsar {
            guardrails.push(
                "EarthScope 2026 NISAR QC: median ionospherePhaseScreenUncertainty > 1.5 rad check"
                    .into(),
            );
        }

        let zw = &s.zone_w_run_dir;
        let work = format!("{zw}/work");
        let rc_path = format!("{zw}/scripts/{rc_name}");
        let post_qc_path = format!("{zw}/scripts/eostage_post_qc.py");
        let entry = format!("{zw}/scripts/eostage_isce3.sbatch");
        let mut files = vec![GeneratedScriptFile::new(
            rc_path.clone(),
            Self::render_runconfig_yaml(s, &p, use_gpu, &work),
            0o640,
        )];
        let (mintpy_block, mintpy_dir_opt) = if s.run_remote_mintpy {
            let mdir = format!("{work}/mintpy");
            let mcfg = format!("{zw}/scripts/smallbaselineApp.cfg");
            files.push(GeneratedScriptFile::new(
                mcfg.clone(),
                Self::render_mintpy_cfg(&p, zw).1,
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
        let nisar_freq = (p.workflow == Isce3WorkflowKind::NisarInsar).then_some(p.freq());
        files.push(GeneratedScriptFile::new(
            post_qc_path.clone(),
            render_post_qc_script_with_nisar_qc(
                s,
                &self.engine_id().to_string(),
                &work,
                None,
                mintpy_dir_opt.as_deref(),
                nisar_freq,
            ),
            0o750,
        ));
        let mut sb_spec = s.clone();
        if !use_gpu {
            sb_spec.gpus = 0;
        }
        let preamble = render_sbatch_preamble(
            &sb_spec,
            pre,
            p.conda_env_dir.as_deref(),
            "",
            &format!("eo_{}", s.run_id),
            "isce3",
        )?;
        let batch = format!(
            "{preamble}\ncd -- {}\n{cli} {}\n{mintpy_block}python3 {}\n",
            q(&work),
            q(&rc_path),
            q(&post_qc_path)
        );
        files.push(GeneratedScriptFile::new(entry.clone(), batch, 0o750));
        finalize_plan(s, entry, files, (1, 100.0, guardrails, warnings))
    }

    fn collect_mintpy_compatible_outputs(
        &self,
        h: &Hdl,
        s: &Spec,
        tx: &dyn Tx,
        d: &Path,
        c: &Flag,
    ) -> Res<Bridge> {
        let p = Isce3Params::from_spec(s)?;
        let (proc_name, cfg) = Self::render_mintpy_cfg(&p, &h.zone_w_run_dir);
        let mut br =
            finalize_mintpy_bridge(self.engine_id(), h, s, tx, d, c, (proc_name, cfg, vec![]))?;
        if let Some(u) = br
            .qc_metrics
            .get("median_ionosphere_uncertainty_rad")
            .and_then(|v| v.as_f64())
        {
            if u > EARTHSCOPE_IONO_UNCERTAINTY_THRESHOLD_RAD {
                br.qc_warnings.push(format!(
                    "EarthScope 2026 NISAR QC: median ionospherePhaseScreenUncertainty = {u:.3} rad > {EARTHSCOPE_IONO_UNCERTAINTY_THRESHOLD_RAD:.1} rad."
                ));
            }
        }
        if br
            .qc_metrics
            .get("range_banding_detected")
            .and_then(|v| v.as_bool())
            == Some(true)
        {
            let sc = br
                .qc_metrics
                .get("range_banding_score")
                .and_then(|v| v.as_f64())
                .map_or_else(|| "n/a".into(), |v| format!("{v:.2}"));
            br.qc_warnings.push(format!(
                "EarthScope 2026 NISAR QC: range-banding anomaly detected in GUNW phase/ionosphere screen (score={sc})."
            ));
        }
        Ok(br)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insar_engine_adapter::test_support::{
        assert_has, assert_sec, preflight_ok, push_fail, push_outs, seed_pullback_qc,
        setup_mock_ctrl, spec_with,
    };
    use Kind::Isce3CompassNisar as I3;

    #[test]
    fn isce3_preflight_gpu_degrades_gracefully_to_cpu_without_blocking() {
        let (_dir, mock, _ctrl) = setup_mock_ctrl("isce3_gpu_cpu");
        let c = Arc::new(AtomicBool::new(false));
        let ad = Isce3Adapter::new();
        let mut spec = spec_with(
            I3,
            "NISAR",
            r#"{"workflow":"nisar_insar","frequency":"A","polarizations":["HH"],"ionosphere_method":"split_main_band"}"#,
        );
        spec.gpus = 1;
        spec.run_remote_mintpy = true;
        push_outs(
            &mock,
            &[
                "0.23.0\n",
                "0.14.0\n",
                "/opt/mamba/envs/isce3/bin/insar.py\n",
                "/opt/mamba/envs/mintpy/bin/smallbaselineApp.py\n",
            ],
        );
        for _ in 0..4 {
            push_outs(&mock, &[""]);
            push_fail(&mock);
        }
        push_outs(&mock, &["", "", "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 1000000000 1000 524288000 1% /gpfs\n"]);
        push_fail(&mock); // nvidia-smi unavailable
        let pre = ad.preflight(&spec, mock.as_ref(), &c).unwrap();
        assert!(
            pre.passed && !pre.gpu_available && pre.warnings.iter().any(|w| w.contains("CPU mode"))
        );

        let plan = ad.plan_and_generate_scripts(&spec, &pre).unwrap();
        let entry = plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == plan.entry_sbatch_path)
            .unwrap();
        assert!(!entry.content.contains("#SBATCH --gres=gpu:"));
        assert_has(&entry.content, &[
            "#SBATCH --export=NONE",
            "insar.py '/gpfs/scratch/proj_insar/run_01/scripts/nisar_insar_runconfig.yaml'",
            "smallbaselineApp.py '/gpfs/scratch/proj_insar/run_01/scripts/smallbaselineApp.cfg'",
            "python3 '/gpfs/scratch/proj_insar/run_01/scripts/eostage_post_qc.py'",
        ]);
        let yaml = plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("nisar_insar_runconfig.yaml"))
            .unwrap();
        assert_has(
            &yaml.content,
            &[
                "gpu_enabled: false",
                "A: [\"HH\"]",
                "spectral_diversity: \"split_main_band\"",
            ],
        );
    }

    #[test]
    fn isce3_compass_vs_nisar_golden_scripts_and_yaml_injection_escaping() {
        let ad = Isce3Adapter::new();
        let pre_c = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("compass", "python:compass:0.5.4"),
                ("s1_cslc.py", "/opt/mamba/envs/compass/bin/s1_cslc.py"),
            ],
            true,
        );
        let p_comp = ad.plan_and_generate_scripts(&spec_with(I3, "S1", r#"{"workflow":"compass_s1_cslc","polarizations":["VV"],"conda_env_dir":"/opt/mamba/envs/compass"}"#), &pre_c).unwrap();
        let entry = p_comp
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == p_comp.entry_sbatch_path)
            .unwrap();
        assert_has(
            &entry.content,
            &[
                "#SBATCH --gres=gpu:1",
                "s1_cslc.py '/gpfs/scratch/proj_insar/run_01/scripts/compass_cslc_runconfig.yaml'",
            ],
        );
        let yaml = p_comp
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("compass_cslc_runconfig.yaml"))
            .unwrap();
        assert_has(
            &yaml.content,
            &[
                "pge_name: CSLC_S1_PGE",
                "polarization: \"VV\"",
                "gpu_enabled: true",
            ],
        );

        let escaped = yaml_quote("safe: value\ninjected: \"evil\"\r\t\x07");
        assert_eq!(
            escaped,
            "\"safe: value\\ninjected: \\\"evil\\\"\\r\\t\\u0007\""
        );
        assert_sec(ad.plan_and_generate_scripts(
            &spec_with(I3, "NISAR", r#"{"polarizations":["HH;id"]}"#),
            &pre_c,
        ));
        assert!(matches!(
            ad.plan_and_generate_scripts(&spec_with(I3, "NISAR", r#"{"frequency":"C"}"#), &pre_c),
            Err(Err::InvalidEngineParams(_))
        ));
    }

    #[test]
    fn isce3_collect_outputs_triggers_earthscope_iono_uncertainty_and_banding_warnings() {
        let (dir, mock, ctrl) = setup_mock_ctrl("isce3_qc_warn");
        let c = Arc::new(AtomicBool::new(false));
        let ad = Isce3Adapter::new();
        let spec = spec_with(
            I3,
            "NISAR",
            r#"{"workflow":"nisar_insar","frequency":"A","polarizations":["HH"]}"#,
        );
        let pre = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("nisar", "python:nisar:0.14.0"),
                ("insar.py", "/opt/isce3/bin/insar.py"),
            ],
            true,
        );
        let plan = ad.plan_and_generate_scripts(&spec, &pre).unwrap();
        push_outs(&mock, &["", "940001\n"]);
        let h = ad.submit(&spec, &plan, mock.as_ref(), &ctrl, &c).unwrap();
        seed_pullback_qc(&mock, &spec.zone_w_run_dir, br#"{"median_ionosphere_uncertainty_rad":2.35,"range_banding_score":3.8,"range_banding_detected":true}"#);
        let br = ad
            .collect_mintpy_compatible_outputs(&h, &spec, mock.as_ref(), &dir, &c)
            .unwrap();
        assert_eq!(br.mintpy_load_processor, "nisar");
        assert_has(
            &br.recommended_mintpy_cfg,
            &[
                "mintpy.load.processor         = nisar",
                "mintpy.load.frequency         = A",
                "mintpy.ionosphericDelay.method = split_spectrum",
            ],
        );
        assert!(br
            .qc_warnings
            .iter()
            .any(|w| w.contains("ionospherePhaseScreenUncertainty") && w.contains("2.350")));
        assert!(br
            .qc_warnings
            .iter()
            .any(|w| w.contains("range-banding") && w.contains("3.80")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn isce3_post_qc_script_parses_gunw_and_flags_high_iono_uncertainty_and_banding() {
        let root = std::env::temp_dir().join(format!("eostage_isce3_qc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (zw, work, outputs, fake_py) = (
            root.join("run_01"),
            root.join("run_01/work"),
            root.join("run_01/outputs"),
            root.join("fake_py"),
        );
        for d in [&work, &outputs, &fake_py] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(outputs.join("NISAR_L2_GUNW_mock.h5"), b"mock_h5").unwrap();
        std::fs::write(fake_py.join("h5py.py"), "class _D:\n def __init__(s,d): s._d=d\n def __getitem__(s,_): return s._d\nclass File:\n def __init__(s,*a):\n  p=[[0.0,5.0,0.0,5.0]]*6\n  g={'unwrappedPhase':_D(p),'coherenceMagnitude':_D([[0.8]*4]*4),'connectedComponents':_D([[1]*4]*4),'ionospherePhaseScreen':_D(p),'ionospherePhaseScreenUncertainty':_D([[2.1,2.2,2.3,2.4]]*4)}\n  s._m={'science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram':{'HH':g}}\n def __enter__(s): return s\n def __exit__(s,*a): return False\n def __contains__(s,k): return k in s._m\n def __getitem__(s,k): return s._m[k]\n").unwrap();
        std::fs::write(fake_py.join("numpy.py"), "import math,statistics\nclass _A:\n def __init__(s,d): s.d=d; s.ndim=2 if d and isinstance(d[0],list) else 1; s.shape=(len(d),len(d[0])) if s.ndim==2 else (len(d),); s.f=[float(x) for r in d for x in r] if s.ndim==2 else [float(x) for x in d]; s.size=len(s.f)\n def __gt__(s,v): return [x>v for x in s.f]\n def __getitem__(s,m): return _A([x for x,k in zip(s.f,m) if k])\nclass _M(list):\n def __and__(s,o): return [a and b for a,b in zip(s,o)]\ndef asarray(x,dtype=float): return _A(x)\ndef isfinite(x): return _M([math.isfinite(v) for v in x.f]) if isinstance(x,_A) else math.isfinite(float(x))\ndef median(x): return statistics.median(x.f if isinstance(x,_A) else x)\ndef nanmedian(a,axis=0): return [statistics.median([a.d[r][c] for r in range(a.shape[0])]) for c in range(a.shape[1])] if axis==0 else [statistics.median(r) for r in a.d]\ndef nanstd(v): return statistics.pstdev(v)\ndef max(v): return __builtins__['max'](v) if isinstance(__builtins__,dict) else __builtins__.max(v)\n").unwrap();

        let mut spec = spec_with(
            I3,
            "NISAR",
            r#"{"workflow":"nisar_insar","frequency":"A","polarizations":["HH"]}"#,
        );
        spec.zone_w_run_dir = zw.to_string_lossy().into_owned();
        let pre = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("insar.py", "/opt/isce3/bin/insar.py"),
            ],
            false,
        );
        let plan = Isce3Adapter::new()
            .plan_and_generate_scripts(&spec, &pre)
            .unwrap();
        let post_qc = plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("/scripts/eostage_post_qc.py"))
            .unwrap();
        let sp = root.join("eostage_post_qc.py");
        std::fs::write(&sp, &post_qc.content).unwrap();
        let out = std::process::Command::new("python3")
            .env("PYTHONPATH", &fake_py)
            .arg(&sp)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "isce3 post_qc failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let metrics: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(zw.join("qc/qc_metrics.json")).unwrap())
                .unwrap();
        assert_eq!(metrics["nisar_gunw_h5_count"], 1);
        assert_eq!(metrics["earthscope_iono_uncertainty_warning"], true);
        assert_eq!(metrics["range_banding_detected"], true);
        assert!(metrics["median_ionosphere_uncertainty_rad"]
            .as_f64()
            .is_some_and(|v| (v - 2.25).abs() < 1e-6));
        let _ = std::fs::remove_dir_all(&root);
    }
}
