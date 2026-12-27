//! Concrete ISCE2 adapter supporting Sentinel-1 `topsStack` (`stackSentinel.py`)
//! and ALOS-2 (`alosStack` / `stripmapStack`) with single-token SLURM stage execution.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{Deserialize, Serialize};

use crate::compute_target::{shell_single_quote as q, validate_abs_posix_path as vpath};
use crate::insar_engine_adapter::{
    finalize_mintpy_bridge, finalize_plan, finalize_preflight, parse_params, probe_bins,
    probe_python_pkg, render_post_qc_script, render_sbatch_preamble, AdapterError as Err,
    AdapterPreflightReport as Pre, GeneratedEnginePlan as Plan, GeneratedScriptFile,
    InsarEngineAdapter, InsarRemoteEngineKind as Kind, InsarStackJobSpec as Spec,
    MintpyBridgeOutput as Bridge, SubmittedJobHandle as Hdl,
};
use crate::remote_transport::RemoteTransportExecutor as Tx;

type Res<T> = Result<T, Err>;
type Flag = Arc<AtomicBool>;

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Isce2Params {
    pub workflow: Option<String>,
    pub coregistration: Option<String>,
    pub esd_coherence_threshold: Option<f64>,
    pub num_connections: Option<String>,
    pub range_looks: Option<u32>,
    pub azimuth_looks: Option<u32>,
    pub filter_strength: Option<f64>,
    pub unw_method: Option<String>,
    #[serde(default)]
    pub use_gpu: bool,
    pub ion_param_file: Option<String>,
    pub alos_mode: Option<String>,
    pub enable_ionosphere: Option<bool>,
    pub ion_gauss_kernel: Option<u32>,
    pub ion_gauss_sigma: Option<u32>,
    pub ion_gauss_iter: Option<u32>,
    pub ion_coherence_threshold: Option<f64>,
    #[serde(default)]
    pub do_rubbersheeting_azimuth: bool,
    pub conda_env_dir: Option<String>,
}

impl Isce2Params {
    pub fn from_spec(s: &Spec) -> Res<Self> {
        let p: Self = parse_params(s)?;
        let wf = p.workflow.as_deref().unwrap_or("interferogram");
        let cg = p.coregistration.as_deref().unwrap_or("NESD");
        let uw = p.unw_method.as_deref().unwrap_or("snaphu");
        let mode = p.alos_mode.as_deref().unwrap_or("scansar");
        let conn = p.num_connections.as_deref().unwrap_or("3");
        let in01 = |v: f64, lo: f64| v.is_finite() && (lo..=1.0).contains(&v);
        let z = [
            p.range_looks,
            p.azimuth_looks,
            p.ion_gauss_kernel,
            p.ion_gauss_sigma,
            p.ion_gauss_iter,
        ];
        let ok = matches!(wf, "interferogram" | "slc" | "correlation" | "offset")
            && matches!(cg, "NESD" | "nesd" | "geometry")
            && matches!(uw, "snaphu" | "icu")
            && matches!(mode, "scansar" | "stripmap")
            && in01(p.esd_coherence_threshold.unwrap_or(0.85), 0.001)
            && in01(p.filter_strength.unwrap_or(0.5), 0.0)
            && in01(p.ion_coherence_threshold.unwrap_or(0.6), 0.001)
            && !z.contains(&Some(0))
            && (conn == "all" || conn.parse::<u32>().is_ok_and(|v| (1..=50).contains(&v)));
        if !ok {
            return Err(Err::InvalidEngineParams("invalid ISCE2 param".into()));
        }
        if cg == "geometry" && p.ion_param_file.is_some() {
            return Err(Err::InvalidEngineParams(
                "topsStack --param_ion requires coregistration='NESD' (incompatible with 'geometry')"
                    .into(),
            ));
        }
        if let Some(ion) = p.ion_param_file.as_deref() {
            vpath(ion, "ion_param_file").map_err(|e| Err::SecurityRejected(e.to_string()))?;
        }
        if let Some(env_dir) = p.conda_env_dir.as_deref() {
            vpath(env_dir, "conda_env_dir").map_err(|e| Err::SecurityRejected(e.to_string()))?;
        }
        Ok(p)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Isce2Variant {
    TopsStack,
    AlosStack,
}

#[derive(Debug, Clone, Copy)]
pub struct Isce2Adapter {
    variant: Isce2Variant,
}

impl Isce2Adapter {
    pub fn tops_stack() -> Self {
        Self {
            variant: Isce2Variant::TopsStack,
        }
    }
    pub fn alos_stack() -> Self {
        Self {
            variant: Isce2Variant::AlosStack,
        }
    }

    fn render_mintpy_cfg(&self, s: &Spec, p: &Isce2Params, work_dir: &str) -> String {
        match self.variant {
            Isce2Variant::TopsStack => {
                let mut cfg = format!(
                    "mintpy.load.processor         = isce\n\
                     mintpy.load.metaFile          = {work_dir}/reference/IW*.xml\n\
                     mintpy.load.baselineDir       = {work_dir}/baselines\n\
                     mintpy.load.unwFile           = {work_dir}/merged/interferograms/*/filt_fine.unw\n\
                     mintpy.load.corFile           = {work_dir}/merged/interferograms/*/filt_fine.cor\n\
                     mintpy.load.connCompFile      = {work_dir}/merged/interferograms/*/filt_fine.unw.conncomp\n\
                     mintpy.load.demFile           = {work_dir}/merged/geom_reference/hgt.rdr\n\
                     mintpy.load.lookupYFile       = {work_dir}/merged/geom_reference/lat.rdr\n\
                     mintpy.load.lookupXFile       = {work_dir}/merged/geom_reference/lon.rdr\n\
                     mintpy.load.incAngleFile      = {work_dir}/merged/geom_reference/los.rdr\n\
                     mintpy.load.azAngleFile       = {work_dir}/merged/geom_reference/los.rdr\n\
                     mintpy.load.shadowMaskFile    = {work_dir}/merged/geom_reference/shadowMask.rdr\n"
                );
                if p.ion_param_file.is_some() {
                    cfg.push_str(&format!(
                        "mintpy.load.ionUnwFile        = {work_dir}/ion/*/ion_cal/filt.ion\n\
                         mintpy.load.ionCorFile        = {work_dir}/ion/*/ion_cal/filt.ion.cor\n\
                         mintpy.ionosphericDelay.method = split_spectrum\n"
                    ));
                }
                cfg
            }
            Isce2Variant::AlosStack if p.alos_mode.as_deref() == Some("stripmap") => format!(
                "mintpy.load.processor         = isce\n\
                 mintpy.load.metaFile          = {work_dir}/merged/SLC/*/referenceShelve/data.dat\n\
                 mintpy.load.baselineDir       = {work_dir}/baselines\n\
                 mintpy.load.unwFile           = {work_dir}/Igrams/*/filt_*.unw\n\
                 mintpy.load.corFile           = {work_dir}/Igrams/*/filt_*.cor\n\
                 mintpy.load.connCompFile      = {work_dir}/Igrams/*/filt_*.unw.conncomp\n\
                 mintpy.load.demFile           = {work_dir}/geom_reference/hgt.rdr\n\
                 mintpy.load.lookupYFile       = {work_dir}/geom_reference/lat.rdr\n\
                 mintpy.load.lookupXFile       = {work_dir}/geom_reference/lon.rdr\n\
                 mintpy.load.incAngleFile      = {work_dir}/geom_reference/los.rdr\n\
                 mintpy.load.azAngleFile       = {work_dir}/geom_reference/los.rdr\n\
                 mintpy.load.shadowMaskFile    = {work_dir}/geom_reference/shadowMask.rdr\n"
            ),
            Isce2Variant::AlosStack => {
                let rlks = p.range_looks.unwrap_or(5);
                let alks = p.azimuth_looks.unwrap_or(28);
                let tag = format!("{rlks}rlks_{alks}alks");
                let mut cfg = format!(
                    "mintpy.load.processor         = isce\n\
                     mintpy.load.metaFile          = {work_dir}/dates_resampled/*/*.track.xml\n\
                     mintpy.load.baselineDir       = {work_dir}/baseline\n\
                     mintpy.load.unwFile           = {work_dir}/pairs/*-*/insar/filt_*-*_{tag}.unw\n\
                     mintpy.load.corFile           = {work_dir}/pairs/*-*/insar/*-*_{tag}.cor\n\
                     mintpy.load.connCompFile      = {work_dir}/pairs/*-*/insar/filt_*-*_{tag}.unw.conncomp\n\
                     mintpy.load.demFile           = {work_dir}/dates_resampled/*/insar/*_{tag}.hgt\n\
                     mintpy.load.lookupYFile       = {work_dir}/dates_resampled/*/insar/*_{tag}.lat\n\
                     mintpy.load.lookupXFile       = {work_dir}/dates_resampled/*/insar/*_{tag}.lon\n\
                     mintpy.load.incAngleFile      = {work_dir}/dates_resampled/*/insar/*_{tag}.los\n\
                     mintpy.load.azAngleFile       = {work_dir}/dates_resampled/*/insar/*_{tag}.los\n\
                     mintpy.load.waterMaskFile     = {work_dir}/dates_resampled/*/insar/*_{tag}.wbd\n"
                );
                if p.enable_ionosphere.unwrap_or(true) {
                    cfg.push_str(&format!(
                        "mintpy.load.ionUnwFile        = {work_dir}/pairs/*-*/ion/ion_cal/filt_ion_{tag}.ion\n\
                         mintpy.load.ionCorFile        = {work_dir}/pairs/*-*/ion/ion_cal/filt_ion_{tag}.ion.cor\n\
                         mintpy.ionosphericDelay.method = split_spectrum\n"
                    ));
                }
                let _ = s;
                cfg
            }
        }
    }
}

impl InsarEngineAdapter for Isce2Adapter {
    fn engine_id(&self) -> Kind {
        match self.variant {
            Isce2Variant::TopsStack => Kind::Isce2TopsStack,
            Isce2Variant::AlosStack => Kind::Isce2AlosStack,
        }
    }

    fn preflight(&self, s: &Spec, tx: &dyn Tx, c: &Flag) -> Res<Pre> {
        s.validate_common()?;
        let p = Isce2Params::from_spec(s)?;
        tx.ensure_connected(c)?;
        let (mut det, mut blk) = (BTreeMap::new(), Vec::new());
        let bin = match self.variant {
            Isce2Variant::TopsStack => {
                if s.zone_r_aux_dir.is_none() {
                    blk.push("zone_r_aux_dir is required for ISCE2 topsStack".into());
                }
                if s.zone_r_orbit_dir.is_none() {
                    blk.push("zone_r_orbit_dir is required for ISCE2 topsStack".into());
                }
                "stackSentinel.py"
            }
            Isce2Variant::AlosStack if p.alos_mode.as_deref() == Some("stripmap") => {
                "stackStripMap.py"
            }
            Isce2Variant::AlosStack => "create_cmds.py",
        };
        probe_bins(tx, c, &[bin], &mut det)?;
        if !det.contains_key(bin) {
            blk.push(format!("{bin} not found in remote PATH"));
        }
        let ver = probe_python_pkg(tx, "isce", c)?;
        probe_bins(tx, c, &["snaphu", "icu"], &mut det)?;
        let unw = p.unw_method.as_deref().unwrap_or("snaphu");
        if !det.contains_key(unw) {
            blk.push(format!("unwrapper '{unw}' not found"));
        }
        let w = vec![
            "Verify Zone-R DEM uses WGS84 ellipsoidal heights (not EGM96/EGM2008 geoid).".into(),
        ];
        finalize_preflight(s, tx, c, s.gpus > 0 || p.use_gpu, (ver, det, w, blk))
    }

    fn plan_and_generate_scripts(&self, s: &Spec, pre: &Pre) -> Res<Plan> {
        s.validate_common()?;
        if !pre.passed {
            return Err(Err::PreflightBlocked(pre.blockers.clone()));
        }
        let p = Isce2Params::from_spec(s)?;
        let wf = p.workflow.as_deref().unwrap_or("interferogram");
        let cg = if p.coregistration.as_deref() == Some("geometry") {
            "geometry"
        } else {
            "NESD"
        };
        let uw = p.unw_method.as_deref().unwrap_or("snaphu");
        let zw = &s.zone_w_run_dir;
        let work = format!("{zw}/work");
        let entry = format!("{zw}/scripts/eostage_isce2_orchestrator.sbatch");
        let post_qc_path = format!("{zw}/scripts/eostage_post_qc.py");
        let (slc_q, dem_q, work_q) = (q(&s.zone_r_slc_dir), q(&s.zone_r_dem_path), q(&work));
        let f_s = format!("{:.2}", p.filter_strength.unwrap_or(0.5));
        let (bbox_q, wf_q, f_q, u_q) = (q(&s.formatted_bbox_snwe()), q(wf), q(&f_s), q(uw));
        let (mut files, mut guardrails, mut warnings) =
            (Vec::new(), Vec::new(), pre.warnings.clone());

        let (prepare_cmd, exec_stages_block, stages) = match self.variant {
            Isce2Variant::TopsStack => {
                let aux = s
                    .zone_r_aux_dir
                    .as_deref()
                    .ok_or_else(|| Err::InvalidSpec("zone_r_aux_dir required".into()))?;
                let orb = s
                    .zone_r_orbit_dir
                    .as_deref()
                    .ok_or_else(|| Err::InvalidSpec("zone_r_orbit_dir required".into()))?;
                let (rlks, alks) = (p.range_looks.unwrap_or(9), p.azimuth_looks.unwrap_or(3));
                let esd = q(&format!("{:.2}", p.esd_coherence_threshold.unwrap_or(0.85)));
                let conn = q(p.num_connections.as_deref().unwrap_or("3"));
                let (a_q, o_q, cg_q) = (q(aux), q(orb), q(cg));
                let mut cmd = format!(
                    "stackSentinel.py -s {slc_q} -d {dem_q} -a {a_q} -o {o_q} -w {work_q} \
                     -b {bbox_q} -W {wf_q} -C {cg_q} -e {esd} -c {conn} -r '{rlks}' -z '{alks}' \
                     -f {f_q} -u {u_q}"
                );
                if p.use_gpu && pre.gpu_available {
                    cmd.push_str(" --useGPU");
                } else if p.use_gpu {
                    warnings.push("Omitted --useGPU: no GPU detected".into());
                }
                if let Some(ion) = p.ion_param_file.as_deref() {
                    cmd.push_str(&format!(" --param_ion {}", q(ion)));
                }
                guardrails.push(format!("ISCE2 topsStack {rlks}rlks_{alks}alks {cg}"));
                let run_block = format!(
                    "mapfile -t stage_files < <(find {work_q}/run_files -maxdepth 1 -type f -name 'run_*' | LC_ALL=C sort -V)\n\
                     if [ \"${{#stage_files[@]}}\" -eq 0 ]; then\n  echo 'No ISCE2 run_files/run_* stage scripts generated' >&2\n  exit 1\nfi\n\
                     for stage_file in \"${{stage_files[@]}}\"; do\n\
                       grep -v '^[[:space:]]*$' \"$stage_file\" | grep -v '^[[:space:]]*#' | xargs -r -d '\\n' -P \"${{SLURM_CPUS_PER_TASK:-1}}\" -I '{{}}' bash -euo pipefail -c '{{}}'\n\
                     done"
                );
                (cmd, run_block, 16u32)
            }
            Isce2Variant::AlosStack if p.alos_mode.as_deref() == Some("stripmap") => {
                let (rlks, alks) = (p.range_looks.unwrap_or(4), p.azimuth_looks.unwrap_or(8));
                let cmd = format!(
                    "stackStripMap.py -s {slc_q} -d {dem_q} -w {work_q} --bbox {bbox_q} \
                     -W {wf_q} -r '{rlks}' -a '{alks}' -f {f_q} -u {u_q}"
                );
                guardrails.push(format!("ALOS-2 stripmapStack {rlks}rlks_{alks}alks"));
                let run_block = format!(
                    "mapfile -t stage_files < <(find {work_q}/run_files -maxdepth 1 -type f -name 'run_*' | LC_ALL=C sort -V)\n\
                     if [ \"${{#stage_files[@]}}\" -eq 0 ]; then\n  echo 'No stripmapStack run_files/run_* stage scripts generated' >&2\n  exit 1\nfi\n\
                     for stage_file in \"${{stage_files[@]}}\"; do\n\
                       grep -v '^[[:space:]]*$' \"$stage_file\" | grep -v '^[[:space:]]*#' | xargs -r -d '\\n' -P \"${{SLURM_CPUS_PER_TASK:-1}}\" -I '{{}}' bash -euo pipefail -c '{{}}'\n\
                     done"
                );
                (cmd, run_block, 12u32)
            }
            Isce2Variant::AlosStack => {
                let (rlks, alks) = (p.range_looks.unwrap_or(5), p.azimuth_looks.unwrap_or(28));
                let enable_ion = p.enable_ionosphere.unwrap_or(true);
                let k = p.ion_gauss_kernel.unwrap_or(800);
                let sg = p.ion_gauss_sigma.unwrap_or(100);
                let it = p.ion_gauss_iter.unwrap_or(5);
                let coh = p.ion_coherence_threshold.unwrap_or(0.6);
                let xml_path = format!("{zw}/scripts/alosStack.xml");
                let slc_xml = xml_escape(&s.zone_r_slc_dir);
                let dem_xml = xml_escape(&s.zone_r_dem_path);
                let ion_py = if enable_ion { "True" } else { "False" };
                let rs_py = if p.do_rubbersheeting_azimuth {
                    "True"
                } else {
                    "False"
                };
                let xml_body = format!(
                    "<alosStack>\n  <component name=\"alosStack\">\n\
                     \x20   <property name=\"data directory\">{slc_xml}</property>\n\
                     \x20   <property name=\"dem for coregistration\">{dem_xml}</property>\n\
                     \x20   <property name=\"dem for geocoding\">{dem_xml}</property>\n\
                     \x20   <property name=\"number of range looks1\">{rlks}</property>\n\
                     \x20   <property name=\"number of azimuth looks1\">{alks}</property>\n\
                     \x20   <property name=\"filter strength\">{f_s}</property>\n\
                     \x20   <property name=\"do ionospheric phase estimation\">{ion_py}</property>\n\
                     \x20   <property name=\"size of gaussian window for filtering ionosphere\">{k}</property>\n\
                     \x20   <property name=\"standard deviation of gaussian window for filtering ionosphere\">{sg}</property>\n\
                     \x20   <property name=\"number of iterations for filtering ionosphere\">{it}</property>\n\
                     \x20   <property name=\"coherence threshold for ionosphere\">{coh:.2}</property>\n\
                     \x20   <property name=\"do rubbersheetingAzimuth\">{rs_py}</property>\n\
                     \x20 </component>\n</alosStack>\n"
                );
                files.push(GeneratedScriptFile::new(xml_path.clone(), xml_body, 0o640));
                if enable_ion {
                    guardrails.push(format!(
                        "ALOS-2 alosStack iono {k}x{k}, sigma={sg}, iter={it}, coh={coh:.2}"
                    ));
                }
                guardrails.push(format!("ALOS-2 alosStack {rlks}rlks_{alks}alks"));
                let cmd = format!("create_cmds.py -stack_par {}", q(&xml_path));
                let run_block = format!(
                    "mapfile -t stage_files < <(find {work_q} -maxdepth 1 -type f -name 'cmd_*.sh' | LC_ALL=C sort -V)\n\
                     if [ \"${{#stage_files[@]}}\" -eq 0 ]; then\n  echo 'No alosStack cmd_*.sh stage scripts generated' >&2\n  exit 1\nfi\n\
                     for stage_file in \"${{stage_files[@]}}\"; do\n\
                       bash -euo pipefail \"$stage_file\"\n\
                     done"
                );
                (cmd, run_block, 4u32)
            }
        };

        let (mintpy_block, mintpy_dir_opt) = if s.run_remote_mintpy {
            let mintpy_dir = format!("{work}/mintpy");
            let mintpy_cfg_path = format!("{zw}/scripts/smallbaselineApp.cfg");
            let mintpy_cfg = self.render_mintpy_cfg(s, &p, &work);
            files.push(GeneratedScriptFile::new(
                mintpy_cfg_path.clone(),
                mintpy_cfg,
                0o640,
            ));
            let block = format!(
                "\nmkdir -p -- {}\ncd -- {}\nsmallbaselineApp.py {}\n",
                q(&mintpy_dir),
                q(&mintpy_dir),
                q(&mintpy_cfg_path)
            );
            (block, Some(mintpy_dir))
        } else {
            (String::new(), None)
        };

        let post_qc_body = render_post_qc_script(
            s,
            &self.engine_id().to_string(),
            &work,
            false,
            mintpy_dir_opt.as_deref(),
        );
        files.push(GeneratedScriptFile::new(
            post_qc_path.clone(),
            post_qc_body,
            0o750,
        ));

        let preamble = render_sbatch_preamble(
            s,
            pre,
            p.conda_env_dir.as_deref(),
            &format!("eo_{}", s.run_id),
            "isce2",
        )?;
        let orch = format!(
            "{preamble}\ncd -- {work_q}\n{prepare_cmd}\n\n{exec_stages_block}\n{mintpy_block}\npython3 {}\n",
            q(&post_qc_path)
        );
        files.push(GeneratedScriptFile::new(entry.clone(), orch, 0o750));
        finalize_plan(s, entry, files, (stages, 150.0, guardrails, warnings))
    }

    fn collect_mintpy_compatible_outputs(
        &self,
        h: &Hdl,
        s: &Spec,
        tx: &dyn Tx,
        d: &Path,
        c: &Flag,
    ) -> Res<Bridge> {
        let p = Isce2Params::from_spec(s)?;
        let work_dir = format!("{}/work", h.zone_w_run_dir);
        let cfg = self.render_mintpy_cfg(s, &p, &work_dir);
        finalize_mintpy_bridge(self.engine_id(), h, s, tx, d, c, ("isce", cfg, vec![]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute_target::ComputeJobState;
    use crate::insar_engine_adapter::test_support::{
        assert_has, assert_sec, preflight_ok, push_fail, push_outs, seed_pullback_qc,
        setup_mock_ctrl, spec_with,
    };
    use crate::slurm_controller::ReconcileSource;
    use Kind::{Isce2AlosStack as Alos, Isce2TopsStack as Tops};

    #[test]
    fn golden_isce2_tops_alos_scansar_xml_and_stripmap_cli_and_single_token_execution() {
        let j = r#"{"esd_coherence_threshold":0.40,"num_connections":"4","range_looks":15,"azimuth_looks":5,"filter_strength":0.4,"use_gpu":true,"ion_param_file":"/gpfs/aux/s1_ion.cfg","conda_env_dir":"/opt/mamba/envs/isce2"}"#;
        let pre = preflight_ok(
            Tops,
            &[
                ("stackSentinel.py", "/opt/isce2/bin/stackSentinel.py"),
                ("snaphu", "/opt/isce2/bin/snaphu"),
            ],
            true,
        );
        let mut s_tops = spec_with(Tops, "S1", j);
        s_tops.run_remote_mintpy = true;
        let p = Isce2Adapter::tops_stack()
            .plan_and_generate_scripts(&s_tops, &pre)
            .unwrap();
        let entry = p
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == p.entry_sbatch_path)
            .unwrap();
        let exp = "stackSentinel.py -s '/gpfs/sar/slc' -d '/gpfs/dem/cop30_wgs84.dem' -a '/gpfs/aux/cal' -o '/gpfs/aux/poeorb' -w '/gpfs/scratch/proj_insar/run_01/work' -b '36.500000 38.000000 36.000000 38.200000' -W 'interferogram' -C 'NESD' -e '0.40' -c '4' -r '15' -z '5' -f '0.40' -u 'snaphu' --useGPU --param_ion '/gpfs/aux/s1_ion.cfg'";
        assert_has(
            &entry.content,
            &[
                "#SBATCH --export=NONE",
                "export PATH='/opt/mamba/envs/isce2/bin:/opt/isce2/bin:/usr/local/bin:/usr/bin:/bin'",
                "test -r '/gpfs/sar/slc'",
                "test -r '/gpfs/aux/poeorb'",
                exp,
                "LC_ALL=C sort -V",
                "xargs -r -d '\\n' -P \"${SLURM_CPUS_PER_TASK:-1}\"",
                "smallbaselineApp.py '/gpfs/scratch/proj_insar/run_01/scripts/smallbaselineApp.cfg'",
                "python3 '/gpfs/scratch/proj_insar/run_01/scripts/eostage_post_qc.py'",
            ],
        );
        assert!(!entry.content.contains("sbatch --parsable"));
        assert!(p
            .files_to_upload
            .iter()
            .any(|f| f.remote_abs_path.ends_with("/scripts/eostage_post_qc.py")));

        // P2-1: coregistration='geometry' with ion_param_file must be rejected up front.
        assert!(matches!(
            Isce2Adapter::tops_stack().plan_and_generate_scripts(
                &spec_with(
                    Tops,
                    "S1",
                    r#"{"coregistration":"geometry","ion_param_file":"/gpfs/aux/ion.cfg"}"#
                ),
                &pre
            ),
            Err(Err::InvalidEngineParams(_))
        ));

        // P0-4: ALOS-2 ScanSAR generates alosStack.xml and invokes create_cmds.py -> cmd_*.sh
        let aj = r#"{"alos_mode":"scansar","do_rubbersheeting_azimuth":true}"#;
        let apre = preflight_ok(
            Alos,
            &[
                (
                    "create_cmds.py",
                    "/opt/isce2/contrib/stack/alosStack/create_cmds.py",
                ),
                ("snaphu", "/usr/bin/snaphu"),
            ],
            false,
        );
        let ap = Isce2Adapter::alos_stack()
            .plan_and_generate_scripts(&spec_with(Alos, "ALOS2", aj), &apre)
            .unwrap();
        let xml = ap
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path.ends_with("/scripts/alosStack.xml"))
            .unwrap();
        assert_has(
            &xml.content,
            &[
                "<property name=\"number of range looks1\">5</property>",
                "<property name=\"number of azimuth looks1\">28</property>",
                "<property name=\"do ionospheric phase estimation\">True</property>",
                "<property name=\"size of gaussian window for filtering ionosphere\">800</property>",
                "<property name=\"do rubbersheetingAzimuth\">True</property>",
            ],
        );
        let a_entry = ap
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == ap.entry_sbatch_path)
            .unwrap();
        assert_has(
            &a_entry.content,
            &[
                "create_cmds.py -stack_par '/gpfs/scratch/proj_insar/run_01/scripts/alosStack.xml'",
                "cmd_*.sh",
            ],
        );
        assert!(!a_entry.content.contains("alos2App.py"));

        // P0-4: ALOS-2 Stripmap uses --bbox and -a (never -b for bbox, never -z, never --param_ion).
        let spre = preflight_ok(
            Alos,
            &[
                ("stackStripMap.py", "/opt/isce2/bin/stackStripMap.py"),
                ("snaphu", "/usr/bin/snaphu"),
            ],
            false,
        );
        let sp = Isce2Adapter::alos_stack()
            .plan_and_generate_scripts(
                &spec_with(Alos, "ALOS2", r#"{"alos_mode":"stripmap"}"#),
                &spre,
            )
            .unwrap();
        let s_entry = sp
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == sp.entry_sbatch_path)
            .unwrap();
        assert_has(
            &s_entry.content,
            &[
                "stackStripMap.py",
                "--bbox '36.500000 38.000000 36.000000 38.200000'",
                "-r '4' -a '8'",
            ],
        );
        assert!(!s_entry.content.contains(" -b '36.500000"));
        assert!(!s_entry.content.contains(" -z "));
        assert!(!s_entry.content.contains("--param_ion"));
    }

    #[test]
    fn mock_ssh_preflight_slurm_lifecycle_pullback_and_injection_defense() {
        let (dir, mock, ctrl) = setup_mock_ctrl("isce2_life");
        let c = Arc::new(AtomicBool::new(false));
        let ad = Isce2Adapter::tops_stack();
        let spec = spec_with(Tops, "S1", r#"{"ion_param_file":"/gpfs/aux/ion.cfg"}"#);
        // which stackSentinel.py, python3 -c <probe> isce, which snaphu, which icu (fail)
        push_outs(
            &mock,
            &[
                "/opt/isce2/bin/stackSentinel.py\n",
                "2.6.3\n",
                "/usr/bin/snaphu\n",
            ],
        );
        push_fail(&mock);
        // 4 Zone-R paths (slc, dem, aux, orbit): test -r (0), test -w (1)
        for _ in 0..4 {
            push_outs(&mock, &[""]);
            push_fail(&mock);
        }
        // Zone-W ancestor: /gpfs/scratch/proj_insar/run_01 missing (1), /gpfs/scratch/proj_insar exists (0), test -w (0), df, nvidia-smi
        push_fail(&mock);
        push_outs(&mock, &["", ""]);
        let df = "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 1000000000 1000 524288000 1% /gpfs\n";
        push_outs(&mock, &[df, "NVIDIA A100, 81920 MiB\n"]);

        let pre = ad.preflight(&spec, mock.as_ref(), &c).unwrap();
        assert!(
            pre.passed
                && pre.zone_r_readonly_verified
                && pre.gpu_available
                && pre.warnings.iter().any(|w| w.contains("WGS84 ellipsoidal"))
        );
        let plan = ad.plan_and_generate_scripts(&spec, &pre).unwrap();
        push_outs(&mock, &["", "910001\n"]);
        let h = ad.submit(&spec, &plan, mock.as_ref(), &ctrl, &c).unwrap();
        assert_eq!(h.slurm_job_id, "910001");

        let sent = r#"{"job_id":"run_01","slurm_job_id":"910001","exit_code":0}"#;
        push_outs(&mock, &["", "910001|COMPLETED|0:0|01:20:00\n", sent]);
        let st = ad.poll_status(&h, &ctrl, &c).unwrap();
        assert_eq!(
            (st.state, st.source),
            (
                ComputeJobState::Succeeded,
                ReconcileSource::ExitStatusSentinel
            )
        );
        assert!(ad.cancel(&h, &ctrl, &c).unwrap().already_terminal);

        seed_pullback_qc(&mock, &spec.zone_w_run_dir, br#"{"mean_coherence":0.72}"#);
        let br = ad
            .collect_mintpy_compatible_outputs(&h, &spec, mock.as_ref(), &dir, &c)
            .unwrap();
        assert_has(
            &br.recommended_mintpy_cfg,
            &[
                "mintpy.load.processor         = isce",
                "mintpy.load.ionUnwFile",
                "mintpy.ionosphericDelay.method = split_spectrum",
            ],
        );

        // ALOS-2 ScanSAR MintPy paths align with upstream alosStack dir_structure.
        let alos_spec = spec_with(Alos, "ALOS2", r#"{"alos_mode":"scansar"}"#);
        let alos_h = Hdl {
            engine: Alos,
            ..h.clone()
        };
        let alos_br = Isce2Adapter::alos_stack()
            .collect_mintpy_compatible_outputs(&alos_h, &alos_spec, mock.as_ref(), &dir, &c)
            .unwrap();
        assert_has(
            &alos_br.recommended_mintpy_cfg,
            &[
                "dates_resampled/*/*.track.xml",
                "pairs/*-*/insar/filt_*-*_5rlks_28alks.unw",
                "mintpy.ionosphericDelay.method = split_spectrum",
            ],
        );

        assert_sec(ad.plan_and_generate_scripts(
            &spec_with(Tops, "S1", r#"{"ion_param_file":"/gpfs/ion.cfg;id"}"#),
            &pre,
        ));
        assert!(matches!(
            ad.plan_and_generate_scripts(
                &spec_with(Tops, "S1", r#"{"num_connections":"3;id"}"#),
                &pre
            ),
            Err(Err::InvalidEngineParams(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
