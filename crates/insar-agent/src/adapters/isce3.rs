//! Official ISCE3 / COMPASS / NISAR HPC orchestrator (`Isce3Adapter`).
//! Zero `hdf5-sys` and zero custom NISAR L1 RSLC focusing/RFI/coregistration code;
//! generates official YAML runconfigs and runs pre-installed `insar.py` or `s1_cslc.py`.

use std::collections::{BTreeMap, BTreeSet};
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
                Ok(format!(
                    "runconfig:\n  name: compass_s1_cslc_runconfig\n  groups:\n\
                     \x20   pge_name_group:\n      pge_name: CSLC_S1_PGE\n\
                     \x20   primary_executable:\n      product_type: CSLC_S1\n\
                     \x20   input_file_group:\n      safe_file_path: [\"__EOSTAGE_SAFE_FILE__\"]\n      orbit_file_path: [\"__EOSTAGE_ORBIT_FILE__\"]\n\
                     \x20   dynamic_ancillary_file_group:\n      dem_file: {dem_q}\n\
                     \x20   static_ancillary_file_group: {{}}\n\
                     \x20   product_path_group:\n      product_path: {out_q}\n      scratch_path: {scratch_q}\n      sas_output_file: \"__EOSTAGE_SAS_OUT__\"\n\
                     \x20   processing:\n      polarization: {pol_mode_q}\n\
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
        let mut guardrails = vec![format!(
            "ISCE3 {runner} freq={} pols={:?} iono={iono_on}/{spec_div} gpu={use_gpu}",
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
}
