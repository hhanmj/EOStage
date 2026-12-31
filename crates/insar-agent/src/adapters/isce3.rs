//! Official ISCE3 / COMPASS / NISAR HPC orchestrator (`Isce3Adapter`).
//! Zero `hdf5-sys` and zero custom NISAR L1 RSLC focusing/RFI/coregistration code;
//! generates official YAML runconfigs and runs pre-installed `insar.py` or `s1_cslc.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{Deserialize, Serialize};

use crate::compute_target::{
    shell_single_quote as q, validate_abs_posix_path as vpath, ComputeTargetKind, LocalWsl2Target,
    NetworkPolicy,
};
use crate::insar_engine_adapter::{
    compute_engine_plan_digest, finalize_mintpy_bridge, finalize_plan, finalize_preflight,
    parse_params, posix_dirname, probe_bins, probe_python_pkg, render_post_qc_script_with_nisar_qc,
    render_sbatch_preamble, verify_engine_plan_digest, AdapterError as Err,
    AdapterPreflightReport as Pre, GeneratedEnginePlan as Plan, GeneratedScriptFile,
    InsarEngineAdapter, InsarRemoteEngineKind as Kind, InsarStackJobSpec as Spec,
    MintpyBridgeOutput as Bridge, SubmittedJobHandle as Hdl, PREFLIGHT_TIMEOUT,
};
use crate::remote_transport::{
    AllowedRemoteCommand as Cmd, RemoteTransportExecutor as Tx, TransportError,
};
use crate::wsl2_target::{
    build_bwrap_sandbox_argv, paths_overlap as wsl2_paths_overlap, validate_bwrap_zone_r_source,
    validate_ext4_dir_path, BwrapSandboxSpec, BwrapZoneRMount, DEFAULT_WSL2_USER,
};

pub const WSL2_SANDBOX_ENFORCEMENT_BWRAP: &str = "bwrap_ro_enforced";
pub const WSL2_SANDBOX_ENFORCEMENT_UNCONFINED: &str = "wsl2_unconfined_warning";
pub const WSL2_SANDBOX_UNAVAILABLE_CODE: &str = "WSL2_SANDBOX_UNAVAILABLE";

pub const EARTHSCOPE_IONO_UNCERTAINTY_THRESHOLD_RAD: f64 = 1.5;
const COMPASS_MINTPY_BLOCK: &str = "COMPASS s1_cslc.py produces L2 coregistered CSLC stacks \
     (not unwrapped interferograms); chain outputs into OperaDolphin before running MintPy L3.";

// Must remain free of single quotes so it embeds verbatim inside bash `python3 -c '...'`.
const ORBIT_MATCH_PY_FN: &str = r#"import json,os,pathlib,re,sys
def orb_prec(fn):
 u=fn.upper()
 if "_POEORB_" in u or "_POE_" in u: return 4
 if "_NOE_" in u: return 3
 if "_MOE_" in u: return 2
 if "_RESORB_" in u: return 1
 return 0
def find_orb(odir,dt,exts,sat="",sc=""):
 if not odir or not os.path.isdir(odir): return None
 cands=[]; bd=odir.rstrip(os.sep).count(os.sep)
 for r,dirs,files in os.walk(odir):
  if r.rstrip(os.sep).count(os.sep)-bd>=1: dirs[:]=[]
  else: dirs.sort()
  for fn in sorted(files):
   if fn.lower().endswith(exts): cands.append(os.path.join(r,fn))
 ts=re.findall(r"\d{8}T\d{6}",os.path.basename(sc)) if sc else []
 s0=ts[0] if ts else ""
 s1=ts[1] if len(ts)>1 and ts[1]>=s0 else s0
 win_hits=[]; fb_hits=[]
 for p in sorted(cands):
  fn=os.path.basename(p)
  if sat and not fn.upper().startswith(sat): continue
  pr=orb_prec(fn)
  ws=re.findall(r"(?=V?(\d{8}T\d{6})_(\d{8}T\d{6}))",fn)
  if ws:
   w0,w1=ws[-1]
   if ts:
    if w0<=s0 and s1<=w1: win_hits.append(((pr,int(w0[:8]<s0[:8] and s1[:8]<w1[:8]),fn),p))
   elif dt and w0[:8]<=dt<=w1[:8]:
    win_hits.append(((int(w0[:8]<dt<w1[:8]),pr,fn),p))
  elif dt and dt in fn:
   fb_hits.append(((pr,fn),p))
 if win_hits: return max(win_hits)[1]
 if fb_hits: return max(fb_hits)[1]
 return None
"#;

const NISAR_RC_TAIL_PY: &str = r#"t=pathlib.Path(sys.argv[1]).read_text()
ro=find_orb(sys.argv[5],sys.argv[6],(".xml",".eof"),"",sys.argv[2])
so=find_orb(sys.argv[5],sys.argv[7],(".xml",".eof"),"",sys.argv[3])
t=(t.replace("\"__EOSTAGE_REF_RSLC__\"",json.dumps(sys.argv[2]))
 .replace("\"__EOSTAGE_SEC_RSLC__\"",json.dumps(sys.argv[3]))
 .replace("\"__EOSTAGE_SAS_OUT__\"",json.dumps(sys.argv[4]))
 .replace("\"__EOSTAGE_REF_ORBIT__\"",json.dumps(ro or None))
 .replace("\"__EOSTAGE_SEC_ORBIT__\"",json.dumps(so or None)))
pathlib.Path(sys.argv[8]).write_text(t)"#;

const COMPASS_RC_TAIL_PY: &str = r#"sc,odir,dt,sas_out=sys.argv[2],sys.argv[3],sys.argv[4],sys.argv[5]
m=re.match(r"^(S1[ABCD])(?:[^A-Z0-9]|$)",os.path.basename(sc).upper())
sat=m.group(1) if m else ""
orb=find_orb(odir,dt,(".eof",),sat,sc)
if not orb:
 sat_lbl=sat or "any"
 sys.stderr.write(f"ERROR: No covering Sentinel-1 .EOF orbit in {odir} for date={dt} sat={sat_lbl}\n")
 sys.exit(1)
t=pathlib.Path(sys.argv[1]).read_text()
t=(t.replace("\"__EOSTAGE_SAFE_FILE__\"",json.dumps(sc))
 .replace("\"__EOSTAGE_ORBIT_FILE__\"",json.dumps(orb))
 .replace("\"__EOSTAGE_SAS_OUT__\"",json.dumps(sas_out)))
pathlib.Path(sys.argv[6]).write_text(t)"#;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub esd_enabled: Option<bool>,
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
        if p.workflow == Isce3WorkflowKind::CompassS1Cslc {
            p.compass_pol_mode()?;
        }
        if let Some(iono) = p.ionosphere_method.as_deref() {
            if !matches!(
                iono,
                "split_main_band"
                    | "main_diff_low_high_subband"
                    | "split_side_band"
                    | "main_side_band"
                    | "main_diff_ms_band"
                    | "none"
            ) {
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

    fn compass_pol_mode(&self) -> Res<&'static str> {
        match self.polarizations.as_deref() {
            Some(v) => compass_polarization_mode(v),
            None => Ok("co-pol"),
        }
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

    /// Maps user-facing ionosphere mode to official ISCE3 `insar.yaml` schema values.
    fn iono_schema(&self) -> (bool, &'static str) {
        let raw = self
            .ionosphere_method
            .as_deref()
            .unwrap_or(match self.workflow {
                Isce3WorkflowKind::NisarInsar => "main_diff_low_high_subband",
                Isce3WorkflowKind::CompassS1Cslc => "none",
            });
        match raw {
            "none" => (false, "main_diff_low_high_subband"),
            "split_side_band" | "main_side_band" => (true, "main_side_band"),
            "main_diff_ms_band" => (true, "main_diff_ms_band"),
            _ => (true, "main_diff_low_high_subband"),
        }
    }
}

/// Strictly double-quotes a YAML scalar, escaping backslashes, quotes,
/// newlines, carriage returns, tabs, control chars, and YAML 1.1 line separators.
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
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{FEFF}') => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Translates Sentinel-1 polarization lists into COMPASS v0.5.4 `s1_cslc_geo.yaml` enum values.
pub(crate) fn compass_polarization_mode(pols: &[String]) -> Res<&'static str> {
    let set: BTreeSet<String> = pols
        .iter()
        .map(|p| p.trim().to_ascii_uppercase())
        .filter(|p| !p.is_empty())
        .collect();
    let refs: Vec<&str> = set.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["VV"] | ["HH"] => Ok("co-pol"),
        ["VH"] | ["HV"] => Ok("cross-pol"),
        ["VH", "VV"] | ["HH", "HV"] => Ok("dual-pol"),
        _ => Err(Err::InvalidEngineParams(format!(
            "COMPASS processing.polarization requires co-pol ([VV]/[HH]), cross-pol ([VH]/[HV]), or dual-pol ([VV,VH]/[HH,HV]); got {pols:?}"
        ))),
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Isce3Adapter;

impl Isce3Adapter {
    pub fn new() -> Self {
        Self
    }

    fn render_runconfig_yaml(
        s: &Spec,
        p: &Isce3Params,
        use_gpu: bool,
        work_dir: &str,
    ) -> Res<String> {
        let (dem_q, scratch_q, out_q) = (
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
                let (iono_on, spec_div) = p.iono_schema();
                let orb_block = if s.zone_r_orbit_dir.is_some() {
                    "      orbit_files:\n        reference_orbit_file: \"__EOSTAGE_REF_ORBIT__\"\n        secondary_orbit_file: \"__EOSTAGE_SEC_ORBIT__\"\n"
                } else {
                    ""
                };
                Ok(format!(
                    "runconfig:\n  name: nisar_insar_runconfig\n  groups:\n\
                     \x20   pge_name_group:\n      pge_name: INSAR_L_PGE\n\
                     \x20   primary_executable:\n      product_type: RIFG_RUNW_GUNW\n\
                     \x20   input_file_group:\n      reference_rslc_file: \"__EOSTAGE_REF_RSLC__\"\n      secondary_rslc_file: \"__EOSTAGE_SEC_RSLC__\"\n\
                     \x20   dynamic_ancillary_file_group:\n      dem_file: {dem_q}\n{orb_block}\
                     \x20   product_path_group:\n      product_path: {out_q}\n      scratch_path: {scratch_q}\n      sas_output_file: \"__EOSTAGE_SAS_OUT__\"\n\
                     \x20   processing:\n      input_subset:\n        list_of_frequencies:\n          {}: [{pols_yaml}]\n\
                     \x20     ionosphere_phase_correction:\n        enabled: {iono_on}\n        spectral_diversity: {}\n\
                     \x20   worker:\n      gpu_enabled: {gpu}\n",
                    p.freq(),
                    yaml_quote(spec_div)
                ))
            }
            Isce3WorkflowKind::CompassS1Cslc => {
                let pol_mode_q = yaml_quote(p.compass_pol_mode()?);
                let esd_block = match p.esd_enabled {
                    Some(enabled) => format!("      esd_correction:\n        enabled: {enabled}\n"),
                    None => String::new(),
                };
                Ok(format!(
                    "runconfig:\n  name: compass_s1_cslc_runconfig\n  groups:\n\
                     \x20   pge_name_group:\n      pge_name: CSLC_S1_PGE\n\
                     \x20   primary_executable:\n      product_type: CSLC_S1\n\
                     \x20   input_file_group:\n      safe_file_path: [\"__EOSTAGE_SAFE_FILE__\"]\n      orbit_file_path: [\"__EOSTAGE_ORBIT_FILE__\"]\n\
                     \x20   dynamic_ancillary_file_group:\n      dem_file: {dem_q}\n\
                     \x20   static_ancillary_file_group: {{}}\n\
                     \x20   product_path_group:\n      product_path: {out_q}\n      scratch_path: {scratch_q}\n      sas_output_file: \"__EOSTAGE_SAS_OUT__\"\n\
                     \x20   processing:\n      polarization: {pol_mode_q}\n{esd_block}\
                     \x20   worker:\n      internet_access: false\n      gpu_enabled: {gpu}\n"
                ))
            }
        }
    }

    fn render_mintpy_cfg(
        s: &Spec,
        p: &Isce3Params,
        zw: &str,
    ) -> (&'static str, String, Vec<String>) {
        match p.workflow {
            Isce3WorkflowKind::NisarInsar => {
                let mut cfg = format!(
                    "mintpy.load.processor         = nisar\n\
                     mintpy.load.unwFile           = {zw}/outputs/GUNW_*.h5\n\
                     mintpy.load.corFile           = auto\n\
                     mintpy.load.connCompFile      = auto\n\
                     mintpy.load.demFile           = {}\n\
                     mintpy.load.incAngleFile      = auto\n\
                     mintpy.load.azAngleFile       = auto\n\
                     mintpy.load.waterMaskFile     = auto\n\
                     mintpy.load.frequency         = {}\n",
                    s.zone_r_dem_path,
                    p.freq()
                );
                if p.iono_schema().0 {
                    cfg.push_str("mintpy.ionosphericDelay.method = split_spectrum\n");
                }
                ("nisar", cfg, vec![])
            }
            Isce3WorkflowKind::CompassS1Cslc => (
                "none",
                format!(
                    "# COMPASS s1_cslc.py produces L2 coregistered CSLC stacks under {zw}/outputs.\n\
                     # Upstream MintPy does not ingest raw L2 CSLC stacks directly.\n\
                     # Next step: run OperaDolphin on {zw}/outputs/*CSLC*.h5 before MintPy L3.\n"
                ),
                vec![COMPASS_MINTPY_BLOCK.to_owned()],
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
        }
        probe_bins(tx, c, &[cli], &mut det)?;
        match p.workflow {
            Isce3WorkflowKind::NisarInsar => {
                if !det.contains_key("insar.py") && !det.contains_key("nisar") {
                    blk.push("neither insar.py nor python package 'nisar' found remotely".into());
                } else if !det.contains_key("insar.py") {
                    w.push(
                        "insar.py not in PATH; will invoke 'python3 -m nisar.workflows.insar'"
                            .into(),
                    );
                }
            }
            Isce3WorkflowKind::CompassS1Cslc => {
                if !det.contains_key("s1_cslc.py") {
                    blk.push("s1_cslc.py not found in remote PATH".into());
                }
            }
        }
        if s.run_remote_mintpy {
            if p.workflow == Isce3WorkflowKind::CompassS1Cslc {
                blk.push(COMPASS_MINTPY_BLOCK.to_owned());
            } else {
                probe_bins(tx, c, &["smallbaselineApp.py"], &mut det)?;
                if !det.contains_key("smallbaselineApp.py") {
                    blk.push("smallbaselineApp.py not found in remote PATH".into());
                }
            }
        }
        if tx.target_kind() == ComputeTargetKind::LocalWsl2 {
            probe_bins(tx, c, &["bwrap"], &mut det)?;
            if !det.contains_key("bwrap") {
                blk.push(format!(
                    "{WSL2_SANDBOX_UNAVAILABLE_CODE}: bubblewrap (bwrap) not found in LocalWsl2 PATH"
                ));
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
        if p.workflow == Isce3WorkflowKind::CompassS1Cslc && s.run_remote_mintpy {
            return Err(Err::InvalidSpec(COMPASS_MINTPY_BLOCK.to_owned()));
        }
        let want_gpu = (s.gpus > 0 || p.gpu_enabled == Some(true)) && p.gpu_enabled != Some(false);
        let use_gpu = want_gpu && pre.gpu_available;
        let mut warnings = pre.warnings.clone();
        if want_gpu && !use_gpu && !warnings.iter().any(|w| w.contains("CPU mode")) {
            warnings.push(
                "GPU unavailable on target node; falling back to CPU mode (gpu_enabled: false)."
                    .into(),
            );
        }
        let (rc_name, runner) = match p.workflow {
            Isce3WorkflowKind::NisarInsar => (
                "nisar_insar_runconfig.yaml",
                if pre.detected_binaries.contains_key("insar.py") {
                    "insar.py"
                } else {
                    "python3 -m nisar.workflows.insar"
                },
            ),
            Isce3WorkflowKind::CompassS1Cslc => ("compass_cslc_runconfig.yaml", "s1_cslc.py"),
        };
        let (iono_on, spec_div) = p.iono_schema();
        let esd_tag = match (p.workflow, p.esd_enabled) {
            (Isce3WorkflowKind::CompassS1Cslc, Some(enabled)) => format!(" esd={enabled}"),
            _ => String::new(),
        };
        if p.workflow == Isce3WorkflowKind::NisarInsar && p.esd_enabled == Some(true) {
            warnings.push(
                "esd_enabled applies only to Sentinel-1 COMPASS workflows and is ignored for NISAR L1 RSLC."
                    .into(),
            );
        }
        let mut guardrails = vec![format!(
            "ISCE3 {runner} freq={} pols={:?} iono={iono_on}/{spec_div} gpu={use_gpu}{esd_tag}",
            p.freq(),
            p.pols()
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
            Self::render_runconfig_yaml(s, &p, use_gpu, &work)?,
            0o640,
        )];
        let (mintpy_block, mintpy_dir_opt) = if s.run_remote_mintpy {
            let mdir = format!("{work}/mintpy");
            let mcfg = format!("{zw}/scripts/smallbaselineApp.cfg");
            files.push(GeneratedScriptFile::new(
                mcfg.clone(),
                Self::render_mintpy_cfg(s, &p, zw).1,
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
        let orb_dir_raw = match p.workflow {
            Isce3WorkflowKind::NisarInsar => s.zone_r_orbit_dir.as_deref().unwrap_or(""),
            Isce3WorkflowKind::CompassS1Cslc => {
                s.zone_r_orbit_dir.as_deref().unwrap_or(&s.zone_r_slc_dir)
            }
        };
        let (slc_q, orb_q, out_q) = (
            q(&s.zone_r_slc_dir),
            q(orb_dir_raw),
            q(&format!("{zw}/outputs")),
        );
        let run_block = match p.workflow {
            Isce3WorkflowKind::NisarInsar => format!(
                "SLC_RO_DIR={slc_q}\nORBIT_RO_DIR={orb_q}\nOUT_DIR={out_q}\nTPL_RC={}\n\
                 mkdir -p -- \"$OUT_DIR\" {work_rc}\n\
                 mapfile -t rslcs < <(find \"$SLC_RO_DIR\" -maxdepth 2 -type f -name '*.h5' | LC_ALL=C sort)\n\
                 if [ \"${{#rslcs[@]}}\" -lt 2 ]; then echo \"Expected >= 2 NISAR RSLC .h5 files\" >&2; exit 1; fi\n\
                 REF_H5=\"${{rslcs[0]}}\"; D1=$(basename \"$REF_H5\" | grep -oE '[0-9]{{8}}' | head -n 1 || echo 'ref')\n\
                 for ((i=1; i<${{#rslcs[@]}}; i++)); do\n\
                   SEC_H5=\"${{rslcs[$i]}}\"; D2=$(basename \"$SEC_H5\" | grep -oE '[0-9]{{8}}' | head -n 1 || printf 'sec%02d' \"$i\")\n\
                   PAIR_RC={work_rc_prefix}/nisar_${{D1}}_${{D2}}.yaml\n\
                   SAS_OUT=\"$OUT_DIR/NISAR_L2_${{D1}}_${{D2}}.h5\"\n\
                   python3 -c '{ORBIT_MATCH_PY_FN}{NISAR_RC_TAIL_PY}' \"$TPL_RC\" \"$REF_H5\" \"$SEC_H5\" \"$SAS_OUT\" \"$ORBIT_RO_DIR\" \"$D1\" \"$D2\" \"$PAIR_RC\"\n\
                   {runner} \"$PAIR_RC\"\n\
                 done\n",
                q(&rc_path),
                work_rc = q(&format!("{work}/runconfigs")),
                work_rc_prefix = q(&format!("{work}/runconfigs")),
            ),
            Isce3WorkflowKind::CompassS1Cslc => format!(
                "SLC_RO_DIR={slc_q}\nORBIT_RO_DIR={orb_q}\nOUT_DIR={out_q}\nTPL_RC={}\n\
                 mkdir -p -- \"$OUT_DIR\" {work_rc}\n\
                 mapfile -t scenes < <(find \"$SLC_RO_DIR\" -maxdepth 2 \\( -type f -name '*.zip' -o -type d -name '*.SAFE' \\) | LC_ALL=C sort)\n\
                 if [ \"${{#scenes[@]}}\" -lt 1 ]; then echo \"Expected >= 1 S1 .zip or .SAFE input\" >&2; exit 1; fi\n\
                 for ((i=0; i<${{#scenes[@]}}; i++)); do\n\
                   SC=\"${{scenes[$i]}}\"; DT=$(basename \"$SC\" | grep -oE '[0-9]{{8}}' | head -n 1 || printf 's%02d' \"$i\")\n\
                   SCENE_RC={work_rc_prefix}/compass_${{DT}}_${{i}}.yaml\n\
                   SAS_OUT=\"$OUT_DIR/cslc_${{DT}}.h5\"\n\
                   python3 -c '{ORBIT_MATCH_PY_FN}{COMPASS_RC_TAIL_PY}' \"$TPL_RC\" \"$SC\" \"$ORBIT_RO_DIR\" \"$DT\" \"$SAS_OUT\" \"$SCENE_RC\"\n\
                   s1_cslc.py --grid geo \"$SCENE_RC\"\n\
                 done\n",
                q(&rc_path),
                work_rc = q(&format!("{work}/runconfigs")),
                work_rc_prefix = q(&format!("{work}/runconfigs")),
            ),
        };
        let batch = format!(
            "{preamble}\ncd -- {}\n{run_block}{mintpy_block}python3 {}\n",
            q(&work),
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
        let (proc_name, cfg, init_w) = Self::render_mintpy_cfg(s, &p, &h.zone_w_run_dir);
        let mut br =
            finalize_mintpy_bridge(self.engine_id(), h, s, tx, d, c, (proc_name, cfg, init_w))?;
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

/// Strips inert `#SBATCH` directive lines from a generated batch script while
/// preserving the `#!/usr/bin/env bash` shebang and all executable commands.
pub fn strip_sbatch_directives(script: &str) -> String {
    let mut out = String::with_capacity(script.len());
    for line in script.lines() {
        if line.trim_start().starts_with("#SBATCH") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn rewrite_exit_sentinel_for_local_wsl2(script: &str) -> String {
    let start_marker = "eostage_write_exit_sentinel() {";
    let end_marker = "\ntrap eostage_write_exit_sentinel EXIT";
    let local_trap = "eostage_write_exit_sentinel() {\n  local rc=$?\n  printf '{\"job_id\":\"%s\",\"target_kind\":\"local_wsl2\",\"exit_code\":%d}\\n' \"$EOSTAGE_RUN_ID\" \"$rc\" > \"${EOSTAGE_LOGS_DIR}/local_${EOSTAGE_RUN_ID}.exit_status.json\"\n}";
    if let Some(start) = script.find(start_marker) {
        if let Some(rel_end) = script[start..].find(end_marker) {
            let mut out = String::with_capacity(script.len());
            out.push_str(&script[..start]);
            out.push_str(local_trap);
            out.push_str(&script[start + rel_end..]);
            return out;
        }
    }
    script.to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalWsl2ExitStatus {
    pub job_id: String,
    pub target_kind: String,
    pub exit_code: i32,
}

pub fn parse_local_wsl2_exit_status(raw: &str) -> Res<LocalWsl2ExitStatus> {
    let parsed: LocalWsl2ExitStatus =
        serde_json::from_str(raw.trim()).map_err(|e| Err::Serde(e.to_string()))?;
    if parsed.target_kind != "local_wsl2" || parsed.job_id.trim().is_empty() {
        return Err(Err::InvalidSpec(
            "invalid LocalWsl2 exit_status sentinel payload".into(),
        ));
    }
    Ok(parsed)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalWsl2Isce3Plan {
    pub engine_plan: Plan,
    pub distro_name: String,
    pub linux_user: String,
    pub sandbox_enforcement: String,
    pub bwrap_argv: Vec<String>,
    pub wsl_exec_argv: Vec<String>,
    pub exit_status_posix_path: String,
    pub pgid_posix_path: String,
    pub zone_r_mounts: Vec<BwrapZoneRMount>,
    pub gpu_enabled: bool,
}

fn posix_under_root(path: &str, root: &str) -> bool {
    let norm_root = root.trim_end_matches('/');
    let norm_path = path.trim_end_matches('/');
    !norm_root.is_empty()
        && (norm_path == norm_root
            || norm_path
                .strip_prefix(norm_root)
                .is_some_and(|rest| rest.starts_with('/')))
}

impl Isce3Adapter {
    /// Generates a Dockerless `LocalWsl2` execution plan reusing `Isce3Adapter`'s
    /// canonical YAML runconfig, `eostage_post_qc.py`, `compute_engine_plan_digest`,
    /// and `MintpyBridgeOutput` contract while stripping `#SBATCH` directives and
    /// wrapping execution inside `bwrap` (`--unshare-net` + kernel-enforced Zone-R RO).
    pub fn plan_for_wsl2(
        &self,
        host_spec: &Spec,
        target: &LocalWsl2Target,
        pre: &Pre,
    ) -> Res<LocalWsl2Isce3Plan> {
        if host_spec.engine != Kind::Isce3CompassNisar {
            return Err(Err::InvalidSpec("adapter engine mismatch".into()));
        }
        host_spec.validate_common()?;
        target
            .validate()
            .map_err(|e| Err::SecurityRejected(e.to_string()))?;
        if target.network_policy != NetworkPolicy::Deny {
            return Err(Err::SecurityRejected(
                "LocalWsl2 ISCE3 execution requires NetworkPolicy::Deny (--unshare-net)".into(),
            ));
        }
        if !pre.passed {
            return Err(Err::PreflightBlocked(pre.blockers.clone()));
        }

        let norm_zw = host_spec.zone_w_run_dir.trim_end_matches('/');
        validate_ext4_dir_path(norm_zw, "zone_w_run_dir")
            .map_err(|e| Err::SecurityRejected(e.to_string()))?;
        if !posix_under_root(norm_zw, &target.work_root_posix) {
            return Err(Err::SecurityRejected(format!(
                "zone_w_run_dir '{}' must reside beneath LocalWsl2 work_root_posix '{}'",
                host_spec.zone_w_run_dir, target.work_root_posix
            )));
        }

        let p = Isce3Params::from_spec(host_spec)?;
        let conda_env_dir = p
            .conda_env_dir
            .clone()
            .unwrap_or_else(|| target.conda_env_dir.clone());
        validate_ext4_dir_path(&conda_env_dir, "conda_env_dir")
            .map_err(|e| Err::SecurityRejected(e.to_string()))?;
        if wsl2_paths_overlap(&conda_env_dir, norm_zw) {
            return Err(Err::SecurityRejected(format!(
                "conda_env_dir '{conda_env_dir}' must not overlap zone_w_run_dir '{norm_zw}'"
            )));
        }

        let mut zone_r_mounts = vec![BwrapZoneRMount {
            mount_id: "slc".to_owned(),
            host_wsl_path: host_spec.zone_r_slc_dir.trim_end_matches('/').to_owned(),
        }];

        let dem_trimmed = host_spec.zone_r_dem_path.trim_end_matches('/');
        let dem_file_name = dem_trimmed
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Err::InvalidSpec("zone_r_dem_path missing filename".into()))?;
        let sandbox_dem_path = if let Some(dem_parent) = posix_dirname(dem_trimmed) {
            if validate_bwrap_zone_r_source(dem_parent).is_ok()
                && !wsl2_paths_overlap(dem_parent, norm_zw)
                && !wsl2_paths_overlap(dem_parent, &conda_env_dir)
            {
                zone_r_mounts.push(BwrapZoneRMount {
                    mount_id: "dem".to_owned(),
                    host_wsl_path: dem_parent.to_owned(),
                });
                format!("/zone_r/dem/{dem_file_name}")
            } else {
                zone_r_mounts.push(BwrapZoneRMount {
                    mount_id: "dem_file".to_owned(),
                    host_wsl_path: dem_trimmed.to_owned(),
                });
                "/zone_r/dem_file".to_owned()
            }
        } else {
            return Err(Err::InvalidSpec("invalid zone_r_dem_path".into()));
        };

        let sandbox_aux_dir = host_spec.zone_r_aux_dir.as_deref().map(|aux| {
            zone_r_mounts.push(BwrapZoneRMount {
                mount_id: "aux".to_owned(),
                host_wsl_path: aux.trim_end_matches('/').to_owned(),
            });
            "/zone_r/aux".to_owned()
        });
        let sandbox_orbit_dir = host_spec.zone_r_orbit_dir.as_deref().map(|orb| {
            zone_r_mounts.push(BwrapZoneRMount {
                mount_id: "orbit".to_owned(),
                host_wsl_path: orb.trim_end_matches('/').to_owned(),
            });
            "/zone_r/orbit".to_owned()
        });

        let mut sandbox_spec = host_spec.clone();
        sandbox_spec.zone_r_slc_dir = "/zone_r/slc".to_owned();
        sandbox_spec.zone_r_dem_path = sandbox_dem_path;
        sandbox_spec.zone_r_aux_dir = sandbox_aux_dir;
        sandbox_spec.zone_r_orbit_dir = sandbox_orbit_dir;
        sandbox_spec.zone_w_run_dir = "/zone_w".to_owned();
        if p.conda_env_dir.is_none() {
            let mut params_obj = match sandbox_spec.engine_params {
                serde_json::Value::Object(map) => map,
                serde_json::Value::Null => serde_json::Map::new(),
                other => {
                    return Err(Err::InvalidEngineParams(format!(
                        "expected object engine_params, got {other}"
                    )));
                }
            };
            params_obj.insert(
                "conda_env_dir".to_owned(),
                serde_json::Value::String(conda_env_dir.clone()),
            );
            sandbox_spec.engine_params = serde_json::Value::Object(params_obj);
        }

        let mut effective_pre = pre.clone();
        if !target.gpu_enabled {
            effective_pre.gpu_available = false;
        }
        let want_gpu =
            (host_spec.gpus > 0 || p.gpu_enabled == Some(true)) && p.gpu_enabled != Some(false);
        let use_gpu = want_gpu && effective_pre.gpu_available && target.gpu_enabled;

        let raw_plan = self.plan_and_generate_scripts(&sandbox_spec, &effective_pre)?;
        let entry_host_path = format!("{norm_zw}/scripts/eostage_isce3.sh");
        let mut host_files = Vec::with_capacity(raw_plan.files_to_upload.len());
        for f in raw_plan.files_to_upload {
            let rel_name = f
                .remote_abs_path
                .strip_prefix("/zone_w/scripts/")
                .ok_or_else(|| {
                    Err::SecurityRejected(format!(
                        "unexpected sandbox script path '{}'",
                        f.remote_abs_path
                    ))
                })?;
            if f.remote_abs_path == raw_plan.entry_sbatch_path {
                let stripped = strip_sbatch_directives(&f.content);
                let local_script = rewrite_exit_sentinel_for_local_wsl2(&stripped);
                host_files.push(GeneratedScriptFile::new(
                    entry_host_path.clone(),
                    local_script,
                    0o750,
                ));
            } else {
                host_files.push(GeneratedScriptFile::new(
                    format!("{norm_zw}/scripts/{rel_name}"),
                    f.content,
                    f.posix_mode,
                ));
            }
        }

        let bwrap_argv = build_bwrap_sandbox_argv(&BwrapSandboxSpec {
            zone_r_mounts: zone_r_mounts.clone(),
            zone_w_ext4_path: norm_zw.to_owned(),
            conda_env_dir,
            work_subdir_rel: "work".to_owned(),
            gpu_enabled: use_gpu,
            network_policy: NetworkPolicy::Deny,
            workspace_scratch_dir: Some("/zone_w/work".to_owned()),
            outputs_dir: Some("/zone_w/outputs".to_owned()),
            mounts_json: None,
            extra_env: BTreeMap::new(),
            command_argv: vec![
                "/bin/bash".to_owned(),
                "/zone_w/scripts/eostage_isce3.sh".to_owned(),
            ],
        })
        .map_err(|e| Err::SecurityRejected(e.to_string()))?;

        let mut wsl_exec_argv = vec![
            "-d".to_owned(),
            target.distro_name.clone(),
            "-u".to_owned(),
            DEFAULT_WSL2_USER.to_owned(),
            "--exec".to_owned(),
        ];
        wsl_exec_argv.extend(bwrap_argv.iter().cloned());

        let plan_digest_sha256 =
            compute_engine_plan_digest(host_spec, &entry_host_path, &host_files)?;
        let mut guardrails = raw_plan.empirical_guardrails_applied;
        guardrails.push(format!(
            "LocalWsl2 bwrap sandbox: {WSL2_SANDBOX_ENFORCEMENT_BWRAP} (--unshare-net, Zone-R RO)"
        ));

        let engine_plan = Plan {
            engine: Kind::Isce3CompassNisar,
            plan_digest_sha256,
            entry_sbatch_path: entry_host_path,
            files_to_upload: host_files,
            slurm_submit_argv: wsl_exec_argv.clone(),
            stage_chain_count: raw_plan.stage_chain_count,
            estimated_disk_gb: raw_plan.estimated_disk_gb,
            empirical_guardrails_applied: guardrails,
            warnings: raw_plan.warnings,
        };

        Ok(LocalWsl2Isce3Plan {
            engine_plan,
            distro_name: target.distro_name.clone(),
            linux_user: DEFAULT_WSL2_USER.to_owned(),
            sandbox_enforcement: WSL2_SANDBOX_ENFORCEMENT_BWRAP.to_owned(),
            bwrap_argv,
            wsl_exec_argv,
            exit_status_posix_path: format!(
                "{norm_zw}/logs/local_{}.exit_status.json",
                host_spec.run_id
            ),
            pgid_posix_path: format!("{norm_zw}/logs/local_{}.pgid", host_spec.run_id),
            zone_r_mounts,
            gpu_enabled: use_gpu,
        })
    }
}

/// Thin `LocalWsl2` execution runner that stages verified `Isce3Adapter` plans
/// over `Wsl2LocalTransport` (or `MockWsl2Transport`) without SLURM `sbatch`/`squeue`
/// and reuses `PullbackValidator` + `MintpyBridgeOutput`.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalWsl2ExecutionRunner;

impl LocalWsl2ExecutionRunner {
    pub fn new() -> Self {
        Self
    }

    pub fn stage_plan(
        &self,
        host_spec: &Spec,
        wsl2_plan: &LocalWsl2Isce3Plan,
        tx: &dyn Tx,
        cancel: &Flag,
    ) -> Res<()> {
        if tx.target_kind() != ComputeTargetKind::LocalWsl2 {
            return Err(Err::InvalidSpec(format!(
                "LocalWsl2ExecutionRunner requires LocalWsl2 transport, got {:?}",
                tx.target_kind()
            )));
        }
        verify_engine_plan_digest(host_spec, &wsl2_plan.engine_plan)?;
        tx.ensure_connected(cancel)?;

        let zw = host_spec.zone_w_run_dir.trim_end_matches('/');
        let mut argv: Vec<String> = ["mkdir", "-p", "--"].map(str::to_owned).into();
        argv.extend(["scripts", "logs", "work", "outputs", "qc"].map(|d| format!("{zw}/{d}")));
        let mk = tx.exec_allowlisted(Cmd::PrepareZoneWRunDir, &argv, PREFLIGHT_TIMEOUT, cancel)?;
        if mk.exit_code != 0 {
            return Err(TransportError::CommandFailed {
                exit_code: mk.exit_code,
                stderr: mk.stderr,
            }
            .into());
        }

        for f in &wsl2_plan.engine_plan.files_to_upload {
            let actual =
                tx.upload_text_file(&f.remote_abs_path, &f.content, f.posix_mode, cancel)?;
            if !actual.eq_ignore_ascii_case(&f.sha256) {
                return Err(Err::PlanDigestMismatch {
                    expected: f.sha256.clone(),
                    actual,
                });
            }
        }
        Ok(())
    }

    pub fn collect_mintpy_compatible_outputs(
        &self,
        handle: &Hdl,
        host_spec: &Spec,
        tx: &dyn Tx,
        local_dest: &Path,
        cancel: &Flag,
    ) -> Res<Bridge> {
        if tx.target_kind() != ComputeTargetKind::LocalWsl2 {
            return Err(Err::InvalidSpec(format!(
                "LocalWsl2ExecutionRunner requires LocalWsl2 transport, got {:?}",
                tx.target_kind()
            )));
        }
        Isce3Adapter::new()
            .collect_mintpy_compatible_outputs(handle, host_spec, tx, local_dest, cancel)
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

    fn push_zones(mock: &crate::remote_transport::MockSshTransport) {
        for _ in 0..4 {
            push_outs(mock, &[""]);
            push_fail(mock);
        }
        push_outs(mock, &["", "", "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 1000000000 1000 524288000 1% /gpfs\n"]);
    }

    #[test]
    fn isce3_preflight_gpu_degrades_to_cpu_and_nisar_allows_python_module_fallback() {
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
        push_outs(&mock, &["0.23.0\n", "0.14.0\n"]);
        push_fail(&mock); // insar.py not in PATH -> falls back to python3 -m nisar.workflows.insar
        push_outs(&mock, &["/opt/mamba/envs/mintpy/bin/smallbaselineApp.py\n"]);
        push_zones(&mock);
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
        assert_has(
            &entry.content,
            &[
                "#SBATCH --export=NONE",
                "python3 -m nisar.workflows.insar \"$PAIR_RC\"",
                "SAS_OUT=\"$OUT_DIR/NISAR_L2_${D1}_${D2}.h5\"",
                "smallbaselineApp.py '/gpfs/scratch/proj_insar/run_01/scripts/smallbaselineApp.cfg'",
                "python3 '/gpfs/scratch/proj_insar/run_01/scripts/eostage_post_qc.py'",
            ],
        );
        assert!(!entry.content.contains("NISAR_L2_GUNW_"));
        let mcfg = plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("smallbaselineApp.cfg"))
            .unwrap();
        assert!(mcfg.content.contains(
            "mintpy.load.unwFile           = /gpfs/scratch/proj_insar/run_01/outputs/GUNW_*.h5"
        ));
        assert!(!mcfg.content.contains("*GUNW*.h5"));
        let yaml = plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("nisar_insar_runconfig.yaml"))
            .unwrap();
        assert_has(
            &yaml.content,
            &[
                "pge_name: INSAR_L_PGE",
                "product_type: RIFG_RUNW_GUNW",
                "reference_rslc_file:",
                "secondary_rslc_file:",
                "orbit_files:",
                "gpu_enabled: false",
                "A: [\"HH\"]",
                "spectral_diversity: \"main_diff_low_high_subband\"",
            ],
        );
    }

    #[test]
    fn isce3_compass_blocks_remote_mintpy_uses_grid_geo_and_yaml_quote_escapes_yaml11() {
        let (dir, mock, ctrl) = setup_mock_ctrl("isce3_compass_r1");
        let c = Arc::new(AtomicBool::new(false));
        let ad = Isce3Adapter::new();
        let mut s_bad = spec_with(
            I3,
            "S1",
            r#"{"workflow":"compass_s1_cslc","polarizations":["VV"]}"#,
        );
        s_bad.run_remote_mintpy = true;
        push_outs(
            &mock,
            &["0.23.0\n", "0.5.4\n", "/opt/compass/bin/s1_cslc.py\n"],
        );
        push_zones(&mock);
        push_outs(&mock, &["NVIDIA A100, 81920 MiB\n"]);
        let pre_bad = ad.preflight(&s_bad, mock.as_ref(), &c).unwrap();
        assert!(!pre_bad.passed && pre_bad.blockers.iter().any(|b| b.contains("OperaDolphin")));

        let pre_c = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("compass", "python:compass:0.5.4"),
                ("s1_cslc.py", "/opt/mamba/envs/compass/bin/s1_cslc.py"),
            ],
            true,
        );
        assert!(matches!(
            ad.plan_and_generate_scripts(&s_bad, &pre_c),
            Err(Err::InvalidSpec(_))
        ));

        let s_ok = spec_with(
            I3,
            "S1",
            r#"{"workflow":"compass_s1_cslc","polarizations":["VV"],"conda_env_dir":"/opt/mamba/envs/compass"}"#,
        );
        let p_comp = ad.plan_and_generate_scripts(&s_ok, &pre_c).unwrap();
        let entry = p_comp
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == p_comp.entry_sbatch_path)
            .unwrap();
        assert_has(
            &entry.content,
            &[
                "#SBATCH --gres=gpu:1",
                "SAS_OUT=\"$OUT_DIR/cslc_${DT}.h5\"",
                "s1_cslc.py --grid geo \"$SCENE_RC\"",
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
                "primary_executable:\n      product_type: CSLC_S1",
                "static_ancillary_file_group: {}",
                "sas_output_file: \"__EOSTAGE_SAS_OUT__\"",
                "polarization: \"co-pol\"",
                "internet_access: false",
                "gpu_enabled: true",
            ],
        );
        assert!(!yaml.content.contains("polarizations:"));
        assert!(!yaml.content.contains("burst_database_file"));

        push_outs(&mock, &["", "940002\n"]);
        let h = ad.submit(&s_ok, &p_comp, mock.as_ref(), &ctrl, &c).unwrap();
        seed_pullback_qc(&mock, &s_ok.zone_w_run_dir, br#"{"status":"ok"}"#);
        let br = ad
            .collect_mintpy_compatible_outputs(&h, &s_ok, mock.as_ref(), &dir, &c)
            .unwrap();
        assert_eq!(br.mintpy_load_processor, "none");
        assert!(!br
            .recommended_mintpy_cfg
            .contains("processor         = compass"));
        assert!(br.qc_warnings.iter().any(|w| w.contains("OperaDolphin")));

        let escaped = yaml_quote("safe: value\ninjected: \"evil\"\r\t\x07\u{2028}\u{2029}\u{FEFF}");
        assert_eq!(
            escaped,
            "\"safe: value\\ninjected: \\\"evil\\\"\\r\\t\\u0007\\u2028\\u2029\\uFEFF\""
        );
        assert_sec(ad.plan_and_generate_scripts(
            &spec_with(I3, "NISAR", r#"{"polarizations":["HH;id"]}"#),
            &pre_c,
        ));
        assert!(matches!(
            ad.plan_and_generate_scripts(&spec_with(I3, "NISAR", r#"{"frequency":"C"}"#), &pre_c),
            Err(Err::InvalidEngineParams(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn isce3_collect_outputs_nisar_prep_contract_and_earthscope_warnings() {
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
                "mintpy.load.unwFile           = /gpfs/scratch/proj_insar/run_01/outputs/GUNW_*.h5",
                "mintpy.load.corFile           = auto",
                "mintpy.load.connCompFile      = auto",
                "mintpy.load.demFile           = /gpfs/dem/cop30_wgs84.dem",
                "mintpy.load.waterMaskFile     = auto",
                "mintpy.load.frequency         = A",
                "mintpy.ionosphericDelay.method = split_spectrum",
            ],
        );
        assert!(!br
            .recommended_mintpy_cfg
            .contains("mintpy.load.polarization"));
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
    fn isce3_post_qc_masks_fill_values_ignores_non_gunw_and_detects_bidirectional_banding() {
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
        // Non-GUNW intermediate files must NOT be counted in nisar_gunw_h5_count.
        std::fs::write(work.join("RIFG.h5"), b"rifg").unwrap();
        std::fs::write(work.join("ifgramStack.h5"), b"stack").unwrap();
        std::fs::write(outputs.join("NISAR_L2_GUNW_mock.h5"), b"gunw").unwrap();
        std::fs::write(
            fake_py.join("h5py.py"),
            "class _D:\n def __init__(s,d,fv=None): s._d=d; s.attrs={'_FillValue':fv} if fv is not None else {}\n def __getitem__(s,_): return s._d\nclass File:\n def __init__(s,p,*a):\n  if 'GUNW' not in str(p): s._m={}; return\n  fv=9.969209968386869e36\n  # Row-wise alternating banding (range-elongated) + fill/cc=0 pixels\n  p_arr=[[0.0,0.0,0.0,0.0],[5.0,5.0,5.0,5.0],[0.0,0.0,0.0,0.0],[5.0,5.0,5.0,5.0]]\n  unc=[[fv,fv,0.4,0.6],[fv,fv,0.5,0.7],[fv,fv,0.4,0.6],[fv,fv,0.5,0.7]]\n  cc=[[0,0,1,1],[0,0,1,1],[0,0,1,1],[0,0,1,1]]\n  g={'unwrappedPhase':_D(p_arr,fv),'coherenceMagnitude':_D([[0.8]*4]*4),'connectedComponents':_D(cc),'ionospherePhaseScreen':_D(p_arr,fv),'ionospherePhaseScreenUncertainty':_D(unc,fv)}\n  s._m={'science/LSAR/GUNW':True,'science/LSAR/GUNW/grids/frequencyA/unwrappedInterferogram':{'HH':g}}\n def __enter__(s): return s\n def __exit__(s,*a): return False\n def __contains__(s,k): return k in s._m\n def __getitem__(s,k): return s._m[k]\n",
        )
        .unwrap();
        std::fs::write(
            fake_py.join("numpy.py"),
            "import math,statistics\nnan=float('nan')\nclass _M(list):\n def __and__(s,o): return _M([a and b for a,b in zip(s,o)])\n def __or__(s,o): return _M([a or b for a,b in zip(s,o)])\n def __invert__(s): return _M([not a for a in s])\nclass _A:\n def __init__(s,d):\n  if isinstance(d,_A): d=[list(r) for r in d.d] if d.ndim==2 else list(d.f)\n  s.ndim=2 if d and isinstance(d[0],list) else 1\n  s.d=[[float(x) for x in r] for r in d] if s.ndim==2 else None\n  s.f=[float(x) for r in d for x in r] if s.ndim==2 else [float(x) for x in d]\n  s.shape=(len(d),len(d[0])) if s.ndim==2 else (len(d),); s.size=len(s.f)\n def __eq__(s,v): return _M([x==v for x in s.f])\n def __gt__(s,v): return _M([x>v for x in s.f])\n def __lt__(s,v): return _M([x<v for x in s.f])\n def __getitem__(s,m): return _A([x for x,k in zip(s.f,m) if k])\n def __setitem__(s,m,v):\n  s.f=[v if k else x for x,k in zip(s.f,m)]\n  if s.ndim==2:\n   cols=s.shape[1]\n   s.d=[s.f[i*cols:(i+1)*cols] for i in range(s.shape[0])]\ndef array(x,dtype=float,copy=True): return _A(x)\ndef asarray(x,dtype=float): return _A(x)\ndef abs(x): return _A([__builtins__['abs'](v) if isinstance(__builtins__,dict) else __builtins__.abs(v) for v in x.f])\ndef isfinite(x): return _M([math.isfinite(v) for v in x.f]) if isinstance(x,_A) else math.isfinite(float(x))\ndef median(x): return statistics.median(x.f if isinstance(x,_A) else x)\ndef nanmedian(a,axis=0):\n if axis==0:\n  out=[]\n  for c in range(a.shape[1]):\n   vs=[a.d[r][c] for r in range(a.shape[0]) if math.isfinite(a.d[r][c])]\n   out.append(statistics.median(vs) if vs else nan)\n  return out\n return [statistics.median([v for v in r if math.isfinite(v)]) if any(math.isfinite(v) for v in r) else nan for r in a.d]\ndef nanstd(v):\n vs=[x for x in v if math.isfinite(x)]\n return statistics.pstdev(vs) if vs else nan\ndef max(v): return __builtins__['max'](v) if isinstance(__builtins__,dict) else __builtins__.max(v)\n",
        )
        .unwrap();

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
        // Fill values (9.969e36) and cc=0 masked out -> median is ~0.55 rad (no false warning!).
        assert_eq!(metrics["earthscope_iono_uncertainty_warning"], false);
        assert!(metrics["median_ionosphere_uncertainty_rad"]
            .as_f64()
            .is_some_and(|v| (v - 0.55).abs() < 1e-6));
        // Row-wise alternating banding detected by bidirectional anisotropy ratio!
        assert_eq!(metrics["range_banding_detected"], true);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn r2_p1_1_orbit_validity_window_matching_nisar_null_fallback_and_compass_fail_closed() {
        let root = std::env::temp_dir().join(format!("eostage_isce3_orb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let s1_orbs = root.join("s1_orbs");
        let nisar_orbs = root.join("nisar_orbs");
        std::fs::create_dir_all(&s1_orbs).unwrap();
        std::fs::create_dir_all(&nisar_orbs).unwrap();

        // 1. Sentinel-1 archive with D-1 boundary-touching POEORB, same-day non-covering RESORB,
        //    and D true covering POEORB for both S1A and S1B.
        let s1a_d_minus_1 =
            "S1A_OPER_AUX_POEORB_OPOD_20230225T081812_V20230204T225942_20230206T005942.EOF";
        let s1a_resorb_short =
            "S1A_OPER_AUX_RESORB_OPOD_20230206T040000_V20230206T000000_20230206T031700.EOF";
        let s1a_eof =
            "S1A_OPER_AUX_POEORB_OPOD_20230226T081812_V20230205T225942_20230207T005942.EOF";
        let s1b_eof =
            "S1B_OPER_AUX_POEORB_OPOD_20230226T081812_V20230205T225942_20230207T005942.EOF";
        for f in [s1a_d_minus_1, s1a_resorb_short, s1a_eof, s1b_eof] {
            std::fs::write(s1_orbs.join(f), b"eof").unwrap();
        }

        let pre_c = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("compass", "python:compass:0.5.4"),
                ("s1_cslc.py", "/opt/mamba/envs/compass/bin/s1_cslc.py"),
            ],
            false,
        );
        let s_comp = spec_with(
            I3,
            "S1",
            r#"{"workflow":"compass_s1_cslc","polarizations":["VV"]}"#,
        );
        let p_comp = Isce3Adapter::new()
            .plan_and_generate_scripts(&s_comp, &pre_c)
            .unwrap();
        let comp_sb = p_comp
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == p_comp.entry_sbatch_path)
            .unwrap();
        assert!(!comp_sb.content.contains("ORB=$(find"));
        assert!(comp_sb.content.contains(ORBIT_MATCH_PY_FN));
        let comp_tpl = root.join("compass_tpl.yaml");
        std::fs::write(
            &comp_tpl,
            &p_comp
                .files_to_upload
                .iter()
                .find(|f| f.remote_abs_path.ends_with("compass_cslc_runconfig.yaml"))
                .unwrap()
                .content,
        )
        .unwrap();

        let comp_py = format!("{ORBIT_MATCH_PY_FN}{COMPASS_RC_TAIL_PY}");
        assert!(!comp_py.contains('\''));
        // Second-level timestamped S1A scene (03:34:45 > D-1 00:59:42 & RESORB 03:17:00) -> day D POEORB.
        let comp_out_a = root.join("compass_s1a.yaml");
        let sas_out_a = "/gpfs/scratch/proj_insar/run_01/outputs/cslc_20230206.h5";
        let run_a = std::process::Command::new("python3")
            .args([
                "-c",
                &comp_py,
                comp_tpl.to_str().unwrap(),
                "/gpfs/slc/S1A_IW_SLC__1SDV_20230206T033445.zip",
                s1_orbs.to_str().unwrap(),
                "20230206",
                sas_out_a,
                comp_out_a.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            run_a.status.success(),
            "compass S1A render failed: {}",
            String::from_utf8_lossy(&run_a.stderr)
        );
        let yaml_a = std::fs::read_to_string(&comp_out_a).unwrap();
        assert!(
            yaml_a.contains(s1a_eof)
                && yaml_a.contains(&format!("sas_output_file: \"{sas_out_a}\""))
                && !yaml_a.contains("__EOSTAGE_SAS_OUT__")
                && !yaml_a.contains(s1a_d_minus_1)
                && !yaml_a.contains(s1a_resorb_short)
                && !yaml_a.contains(s1b_eof)
        );

        // 8-digit-only fallback S1A scene -> interior straddling day D POEORB still beats D-1 & RESORB.
        let comp_out_a8 = root.join("compass_s1a_8digit.yaml");
        let run_a8 = std::process::Command::new("python3")
            .args([
                "-c",
                &comp_py,
                comp_tpl.to_str().unwrap(),
                "/gpfs/slc/S1A_IW_SLC_20230206.zip",
                s1_orbs.to_str().unwrap(),
                "20230206",
                sas_out_a,
                comp_out_a8.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(run_a8.status.success());
        let yaml_a8 = std::fs::read_to_string(&comp_out_a8).unwrap();
        assert!(yaml_a8.contains(s1a_eof) && !yaml_a8.contains(s1a_d_minus_1));

        let comp_out_b = root.join("compass_s1b.yaml");
        let run_b = std::process::Command::new("python3")
            .args([
                "-c",
                &comp_py,
                comp_tpl.to_str().unwrap(),
                "/gpfs/slc/S1B_IW_SLC__1SDV_20230206T033445.zip",
                s1_orbs.to_str().unwrap(),
                "20230206",
                sas_out_a,
                comp_out_b.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(run_b.status.success());
        let yaml_b = std::fs::read_to_string(&comp_out_b).unwrap();
        assert!(yaml_b.contains(s1b_eof) && !yaml_b.contains(s1a_eof));

        // 2. COMPASS missing covering .EOF must fail closed and never emit orbit_file_path: [""].
        let comp_out_miss = root.join("compass_miss.yaml");
        let run_miss = std::process::Command::new("python3")
            .args([
                "-c",
                &comp_py,
                comp_tpl.to_str().unwrap(),
                "/gpfs/slc/S1A_IW_SLC__1SDV_20230226T033445.zip",
                s1_orbs.to_str().unwrap(),
                "20230226",
                "/gpfs/scratch/proj_insar/run_01/outputs/cslc_20230226.h5",
                comp_out_miss.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(!run_miss.status.success());
        let miss_err = String::from_utf8_lossy(&run_miss.stderr);
        assert!(miss_err.contains("No covering Sentinel-1 .EOF") && miss_err.contains("20230226"));
        assert!(!comp_out_miss.exists());

        // 3. NISAR archive with D-1 POE, lower-precision D FOE (newer gen time), and true D POE.
        //    Both second-level timestamped and 8-digit-only scenes select D POE; uncovered D2 -> null.
        let nisar_d_minus_1 =
            "NISAR_ANC_J_PR_POE_20260701T171304_20260615T205942_20260617T025942.xml";
        let nisar_foe = "NISAR_ANC_J_PR_FOE_20260702T180000_20260616T205942_20260618T025942.xml";
        let nisar_poe = "NISAR_ANC_J_PR_POE_20260702T171304_20260616T205942_20260618T025942.xml";
        for f in [nisar_d_minus_1, nisar_foe, nisar_poe] {
            std::fs::write(nisar_orbs.join(f), b"<xml/>").unwrap();
        }
        let pre_n = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("insar.py", "/opt/isce3/bin/insar.py"),
            ],
            false,
        );
        let s_nisar = spec_with(
            I3,
            "NISAR",
            r#"{"workflow":"nisar_insar","frequency":"A","polarizations":["HH"]}"#,
        );
        let p_nisar = Isce3Adapter::new()
            .plan_and_generate_scripts(&s_nisar, &pre_n)
            .unwrap();
        let nisar_sb = p_nisar
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == p_nisar.entry_sbatch_path)
            .unwrap();
        assert!(!nisar_sb.content.contains("REF_ORB=$(find"));
        assert!(nisar_sb.content.contains(ORBIT_MATCH_PY_FN));
        let nisar_tpl = root.join("nisar_tpl.yaml");
        std::fs::write(
            &nisar_tpl,
            &p_nisar
                .files_to_upload
                .iter()
                .find(|f| f.remote_abs_path.ends_with("nisar_insar_runconfig.yaml"))
                .unwrap()
                .content,
        )
        .unwrap();
        let nisar_py = format!("{ORBIT_MATCH_PY_FN}{NISAR_RC_TAIL_PY}");
        assert!(!nisar_py.contains('\''));
        for (tag, ref_rslc) in [
            (
                "ts",
                "/gpfs/slc/NISAR_L1_PR_RSLC_20260617T230235_20260617T230310.h5",
            ),
            ("d8", "/gpfs/slc/NISAR_L1_PR_RSLC_20260617.h5"),
        ] {
            let nisar_out = root.join(format!("nisar_pair_{tag}.yaml"));
            let run_n = std::process::Command::new("python3")
                .args([
                    "-c",
                    &nisar_py,
                    nisar_tpl.to_str().unwrap(),
                    ref_rslc,
                    "/gpfs/slc/NISAR_L1_PR_RSLC_20260629.h5",
                    "/gpfs/out/NISAR_L2_GUNW_20260617_20260629.h5",
                    nisar_orbs.to_str().unwrap(),
                    "20260617",
                    "20260629",
                    nisar_out.to_str().unwrap(),
                ])
                .output()
                .unwrap();
            assert!(
                run_n.status.success(),
                "nisar render ({tag}) failed: {}",
                String::from_utf8_lossy(&run_n.stderr)
            );
            let yaml_n = std::fs::read_to_string(&nisar_out).unwrap();
            assert!(
                yaml_n.contains(nisar_poe)
                    && !yaml_n.contains(nisar_d_minus_1)
                    && !yaml_n.contains(nisar_foe),
                "nisar ({tag}) selected wrong orbit:\n{yaml_n}"
            );
            assert!(yaml_n.contains("secondary_orbit_file: null"));
            assert!(!yaml_n.contains("secondary_orbit_file: \"\""));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn codex_p1_compass_polarization_translation_schema_and_nisar_gunw_glob_isolation() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        // Valid COMPASS v0.5.4 polarization translations (case/whitespace/dedup normalized).
        for (inp, exp) in [
            (s(&["VV"]), "co-pol"),
            (s(&["HH"]), "co-pol"),
            (s(&[" vv ", "VV"]), "co-pol"),
            (s(&["VH"]), "cross-pol"),
            (s(&["HV"]), "cross-pol"),
            (s(&["VV", "VH"]), "dual-pol"),
            (s(&["VH", "VV"]), "dual-pol"),
            (s(&["HH", "HV"]), "dual-pol"),
            (s(&["HV", "HH"]), "dual-pol"),
        ] {
            assert_eq!(compass_polarization_mode(&inp).unwrap(), exp, "inp={inp:?}");
        }
        // Unrepresentable COMPASS polarization combinations must fail with InvalidEngineParams.
        for bad in [
            s(&[]),
            s(&["VV", "HH"]),
            s(&["VV", "HV"]),
            s(&["HH", "VH"]),
            s(&["VV", "VH", "HH"]),
            s(&["XX"]),
        ] {
            assert!(
                matches!(
                    compass_polarization_mode(&bad),
                    Err(Err::InvalidEngineParams(_))
                ),
                "expected InvalidEngineParams for {bad:?}"
            );
        }

        let pre_c = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("compass", "python:compass:0.5.4"),
                ("s1_cslc.py", "/opt/mamba/envs/compass/bin/s1_cslc.py"),
            ],
            false,
        );
        for (json_params, expected_pol) in [
            (r#"{"workflow":"compass_s1_cslc"}"#, "co-pol"),
            (
                r#"{"workflow":"compass_s1_cslc","polarizations":["VH"]}"#,
                "cross-pol",
            ),
            (
                r#"{"workflow":"compass_s1_cslc","polarizations":["VH","VV"]}"#,
                "dual-pol",
            ),
        ] {
            let plan = Isce3Adapter::new()
                .plan_and_generate_scripts(&spec_with(I3, "S1", json_params), &pre_c)
                .unwrap();
            let yaml = plan
                .files_to_upload
                .iter()
                .find(|f| f.remote_abs_path.ends_with("compass_cslc_runconfig.yaml"))
                .unwrap();
            assert_has(
                &yaml.content,
                &[
                    "pge_name: CSLC_S1_PGE",
                    "primary_executable:\n      product_type: CSLC_S1",
                    "static_ancillary_file_group: {}",
                    "sas_output_file: \"__EOSTAGE_SAS_OUT__\"",
                    &format!("polarization: \"{expected_pol}\""),
                    "internet_access: false",
                ],
            );
        }
        for bad_json in [
            r#"{"workflow":"compass_s1_cslc","polarizations":["VV","HH"]}"#,
            r#"{"workflow":"compass_s1_cslc","polarizations":["VV","HV"]}"#,
        ] {
            assert!(matches!(
                Isce3Adapter::new()
                    .plan_and_generate_scripts(&spec_with(I3, "S1", bad_json), &pre_c),
                Err(Err::InvalidEngineParams(_))
            ));
        }

        // Verify ISCE3 h5_prep.py prefix convention: SAS_OUT=NISAR_L2_<D1>_<D2>.h5 produces
        // RIFG_NISAR_L2_..., RUNW_NISAR_L2_..., and GUNW_NISAR_L2_...; MintPy glob `GUNW_*.h5`
        // selects ONLY GUNW_ products and excludes RIFG_/RUNW_ siblings.
        let siblings = [
            "RIFG_NISAR_L2_20260617_20260629.h5",
            "RUNW_NISAR_L2_20260617_20260629.h5",
            "GUNW_NISAR_L2_20260617_20260629.h5",
        ];
        let matched: Vec<&str> = siblings
            .into_iter()
            .filter(|f| f.starts_with("GUNW_") && f.ends_with(".h5"))
            .collect();
        assert_eq!(matched, vec!["GUNW_NISAR_L2_20260617_20260629.h5"]);
    }

    #[test]
    fn isce3_params_esd_enabled_is_backward_compatible_and_rendered_for_compass() {
        // Legacy JSON without esd_enabled deserializes with None.
        let legacy: Isce3Params =
            serde_json::from_str(r#"{"workflow":"compass_s1_cslc","polarizations":["VV"]}"#)
                .unwrap();
        assert_eq!(legacy.esd_enabled, None);

        let pre_c = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("compass", "python:compass:0.5.4"),
                ("s1_cslc.py", "/opt/eostage-env/bin/s1_cslc.py"),
            ],
            false,
        );
        let spec_esd = spec_with(
            I3,
            "S1",
            r#"{"workflow":"compass_s1_cslc","polarizations":["VV"],"esd_enabled":true}"#,
        );
        let plan_esd = Isce3Adapter::new()
            .plan_and_generate_scripts(&spec_esd, &pre_c)
            .unwrap();
        let yaml = plan_esd
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("compass_cslc_runconfig.yaml"))
            .unwrap();
        assert!(yaml
            .content
            .contains("esd_correction:\n        enabled: true"));
        assert!(plan_esd
            .empirical_guardrails_applied
            .iter()
            .any(|g| g.contains("esd=true")));

        // Legacy COMPASS without esd_enabled omits esd_correction block to keep existing digests stable.
        let spec_no_esd = spec_with(
            I3,
            "S1",
            r#"{"workflow":"compass_s1_cslc","polarizations":["VV"]}"#,
        );
        let plan_no_esd = Isce3Adapter::new()
            .plan_and_generate_scripts(&spec_no_esd, &pre_c)
            .unwrap();
        let yaml_legacy = plan_no_esd
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("compass_cslc_runconfig.yaml"))
            .unwrap();
        assert!(!yaml_legacy.content.contains("esd_correction:"));

        // Setting esd_enabled=true on NISAR emits a non-fatal warning.
        let pre_n = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("insar.py", "/opt/eostage-env/bin/insar.py"),
            ],
            false,
        );
        let plan_n = Isce3Adapter::new()
            .plan_and_generate_scripts(
                &spec_with(
                    I3,
                    "NISAR",
                    r#"{"workflow":"nisar_insar","esd_enabled":true}"#,
                ),
                &pre_n,
            )
            .unwrap();
        assert!(plan_n.warnings.iter().any(|w| w.contains("esd_enabled")));
    }

    #[test]
    fn isce3_local_wsl2_plan_bwrap_stage_and_pullback_reuse_adapter_contracts() {
        use crate::remote_transport::RemoteCommandOutput;
        use crate::wsl2_transport::MockWsl2Transport;
        use std::path::PathBuf;

        let target = LocalWsl2Target {
            id: "local_wsl2:EOStage-ISCE3".to_owned(),
            distro_name: "EOStage-ISCE3".to_owned(),
            install_dir_win: PathBuf::from(
                r"C:\Users\alice\AppData\Local\EOStage\wsl2\EOStage-ISCE3",
            ),
            work_root_posix: "/var/eostage".to_owned(),
            conda_env_dir: "/opt/eostage-env".to_owned(),
            gpu_enabled: true,
            network_policy: NetworkPolicy::Deny,
        };

        let mut host_spec = spec_with(
            I3,
            "NISAR",
            r#"{"workflow":"nisar_insar","frequency":"A","polarizations":["HH"],"ionosphere_method":"split_main_band"}"#,
        );
        host_spec.zone_r_slc_dir = "/mnt/d/SAR/NISAR_RSLC".to_owned();
        host_spec.zone_r_dem_path = "/mnt/d/DEM/cop30.tif".to_owned();
        host_spec.zone_r_aux_dir = None;
        host_spec.zone_r_orbit_dir = Some("/mnt/d/ORBITS".to_owned());
        host_spec.zone_w_run_dir = "/var/eostage/runs/run_01".to_owned();
        host_spec.gpus = 1;

        let pre = preflight_ok(
            I3,
            &[
                ("isce3", "python:isce3:0.23.0"),
                ("nisar", "python:nisar:0.14.0"),
                ("insar.py", "/opt/eostage-env/bin/insar.py"),
                ("bwrap", "/usr/bin/bwrap"),
            ],
            true,
        );

        let ad = Isce3Adapter::new();
        let wsl2_plan = ad.plan_for_wsl2(&host_spec, &target, &pre).unwrap();

        // Canonical plan digest verifies cleanly against host_spec.
        verify_engine_plan_digest(&host_spec, &wsl2_plan.engine_plan).unwrap();
        assert_eq!(
            wsl2_plan.engine_plan.entry_sbatch_path,
            "/var/eostage/runs/run_01/scripts/eostage_isce3.sh"
        );
        assert_eq!(
            wsl2_plan.sandbox_enforcement,
            WSL2_SANDBOX_ENFORCEMENT_BWRAP
        );
        assert!(wsl2_plan.gpu_enabled);
        assert!(wsl2_plan.bwrap_argv.contains(&"--unshare-net".to_owned()));
        assert!(wsl2_plan.bwrap_argv.contains(&"--unshare-pid".to_owned()));
        assert!(wsl2_plan.bwrap_argv.contains(&"/dev/dxg".to_owned()));
        assert!(wsl2_plan
            .bwrap_argv
            .contains(&"/usr/lib/wsl/lib".to_owned()));
        assert!(wsl2_plan.bwrap_argv.windows(3).any(|w| {
            w[0] == "--ro-bind" && w[1] == "/mnt/d/SAR/NISAR_RSLC" && w[2] == "/zone_r/slc"
        }));
        assert!(wsl2_plan
            .bwrap_argv
            .windows(3)
            .any(|w| { w[0] == "--ro-bind" && w[1] == "/mnt/d/DEM" && w[2] == "/zone_r/dem" }));
        assert!(wsl2_plan.bwrap_argv.windows(3).any(|w| {
            w[0] == "--bind" && w[1] == "/var/eostage/runs/run_01" && w[2] == "/zone_w"
        }));

        // Entry script strips #SBATCH directives and writes local_<run_id>.exit_status.json.
        let entry = wsl2_plan
            .engine_plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == wsl2_plan.engine_plan.entry_sbatch_path)
            .unwrap();
        assert!(!entry.content.contains("#SBATCH"));
        assert!(entry
            .content
            .contains("local_${EOSTAGE_RUN_ID}.exit_status.json"));
        assert!(entry.content.contains("SLC_RO_DIR='/zone_r/slc'"));
        assert!(!entry.content.contains("/mnt/d/SAR"));

        // Runconfig inside bwrap references sandboxed /zone_r/dem/cop30.tif and /zone_w/outputs.
        let rc = wsl2_plan
            .engine_plan
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("nisar_insar_runconfig.yaml"))
            .unwrap();
        assert!(rc.content.contains("dem_file: \"/zone_r/dem/cop30.tif\""));
        assert!(rc.content.contains("product_path: \"/zone_w/outputs\""));
        assert!(rc.content.contains("gpu_enabled: true"));

        // AllowLocalhost MUST fail closed!
        let mut bad_target = target.clone();
        bad_target.network_policy = NetworkPolicy::AllowLocalhost;
        assert_sec(ad.plan_for_wsl2(&host_spec, &bad_target, &pre));

        // Zone-W outside work_root_posix MUST fail closed!
        let mut bad_zw = host_spec.clone();
        bad_zw.zone_w_run_dir = "/mnt/d/not_ext4/run_01".to_owned();
        assert_sec(ad.plan_for_wsl2(&bad_zw, &target, &pre));

        // Stage via LocalWsl2ExecutionRunner + MockWsl2Transport and pull back validated QC!
        let mock = Arc::new(MockWsl2Transport::new(
            "local_wsl2:EOStage-ISCE3",
            "EOStage-ISCE3",
        ));
        mock.push_exec_result(Ok(RemoteCommandOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 2,
            transport_used: ComputeTargetKind::LocalWsl2,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let runner = LocalWsl2ExecutionRunner::new();
        runner
            .stage_plan(&host_spec, &wsl2_plan, mock.as_ref(), &cancel)
            .unwrap();
        let uploaded = mock.uploaded_files();
        assert_eq!(uploaded.len(), wsl2_plan.engine_plan.files_to_upload.len());
        assert!(uploaded.contains_key("/var/eostage/runs/run_01/scripts/eostage_isce3.sh"));
        assert!(uploaded.contains_key("/var/eostage/runs/run_01/scripts/eostage_post_qc.py"));

        // Pull back validated QC via MockWsl2Transport & PullbackValidator!
        let qc_metrics =
            br#"{"median_ionosphere_uncertainty_rad":1.95,"range_banding_detected":false}"#;
        let qc_sha = crate::remote_transport::sha256_hex(qc_metrics);
        let manifest = format!(
            r#"{{"schema_version":1,"run_id":"run_01","files":[{{"rel_path":"qc_metrics.json","byte_size":{},"sha256":"{qc_sha}","is_quicklook_png":false,"allow_derived_h5":false}}]}}"#,
            qc_metrics.len()
        );
        mock.seed_remote_file(
            "/var/eostage/runs/run_01/qc/pullback_manifest.v1.json",
            manifest.into_bytes(),
        );
        mock.seed_remote_file(
            "/var/eostage/runs/run_01/qc/qc_metrics.json",
            qc_metrics.to_vec(),
        );

        let local_dest =
            std::env::temp_dir().join(format!("eostage_isce3_wsl2_pb_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&local_dest);
        std::fs::create_dir_all(&local_dest).unwrap();
        let handle = Hdl {
            engine: Kind::Isce3CompassNisar,
            project_id: host_spec.project_id.clone(),
            run_id: host_spec.run_id.clone(),
            plan_digest_sha256: wsl2_plan.engine_plan.plan_digest_sha256.clone(),
            client_submission_token: "wsl2tok12345".to_owned(),
            slurm_job_id: "wsl2:run_01".to_owned(),
            slurm_job_name: "eo_wsl2_run_01".to_owned(),
            dependent_job_ids: vec![],
            zone_w_run_dir: host_spec.zone_w_run_dir.clone(),
            reused_existing_job: false,
        };
        let bridge = runner
            .collect_mintpy_compatible_outputs(
                &handle,
                &host_spec,
                mock.as_ref(),
                &local_dest,
                &cancel,
            )
            .unwrap();
        assert_eq!(bridge.mintpy_load_processor, "nisar");
        assert!(bridge
            .qc_warnings
            .iter()
            .any(|w| w.contains("ionospherePhaseScreenUncertainty") && w.contains("1.950")));

        // Parse local exit sentinel.
        let parsed = parse_local_wsl2_exit_status(
            r#"{"job_id":"run_01","target_kind":"local_wsl2","exit_code":0}"#,
        )
        .unwrap();
        assert_eq!(parsed.exit_code, 0);
        assert!(parse_local_wsl2_exit_status(
            r#"{"job_id":"","target_kind":"local_wsl2","exit_code":0}"#
        )
        .is_err());

        let _ = std::fs::remove_dir_all(&local_dest);
    }
}
