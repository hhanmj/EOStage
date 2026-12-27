//! Concrete ISCE2 adapter supporting Sentinel-1 `topsStack` (`stackSentinel.py`)
//! and ALOS-2 (`alosStack` / `stripmapStack`) with multi-stage SLURM chaining.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{Deserialize, Serialize};

use crate::compute_target::{shell_single_quote as q, validate_abs_posix_path as vpath};
use crate::insar_engine_adapter::{
    finalize_mintpy_bridge, finalize_plan, finalize_preflight, parse_params, probe_bins,
    probe_line, render_sbatch_preamble, AdapterError as Err, AdapterPreflightReport as Pre,
    GeneratedEnginePlan as Plan, GeneratedScriptFile, InsarEngineAdapter,
    InsarRemoteEngineKind as Kind, InsarStackJobSpec as Spec, MintpyBridgeOutput as Bridge,
    SubmittedJobHandle as Hdl,
};
use crate::remote_transport::RemoteTransportExecutor as Tx;

type Res<T> = Result<T, Err>;
type Flag = Arc<AtomicBool>;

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
        if let Some(ion) = p.ion_param_file.as_deref() {
            vpath(ion, "ion_param_file").map_err(|e| Err::SecurityRejected(e.to_string()))?;
        }
        Ok(p)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Isce2Adapter {
    kind: Kind,
}

impl Isce2Adapter {
    pub fn tops_stack() -> Self {
        Self {
            kind: Kind::Isce2TopsStack,
        }
    }
    pub fn alos_stack() -> Self {
        Self {
            kind: Kind::Isce2AlosStack,
        }
    }
}

impl InsarEngineAdapter for Isce2Adapter {
    fn engine_id(&self) -> Kind {
        self.kind
    }

    fn preflight(&self, s: &Spec, tx: &dyn Tx, c: &Flag) -> Res<Pre> {
        s.validate_common()?;
        let p = Isce2Params::from_spec(s)?;
        tx.ensure_connected(c)?;
        let (mut det, mut blk) = (BTreeMap::new(), Vec::new());
        let bin = match self.kind {
            Kind::Isce2TopsStack => "stackSentinel.py",
            Kind::Isce2AlosStack if p.alos_mode.as_deref() == Some("stripmap") => {
                "stackStripMap.py"
            }
            Kind::Isce2AlosStack => "alos2App.py",
            _ => unreachable!(),
        };
        probe_bins(tx, c, &[bin], &mut det)?;
        if !det.contains_key(bin) {
            blk.push(format!("{bin} not found in remote PATH"));
        }
        let ver = probe_line(tx, &["python3", "-m", "isce", "--version"], c)?;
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
        let (work, entry) = (
            format!("{zw}/work"),
            format!("{zw}/scripts/eostage_isce2_orchestrator.sbatch"),
        );
        let (slc_q, dem_q, work_q) = (q(&s.zone_r_slc_dir), q(&s.zone_r_dem_path), q(&work));
        let f_s = format!("{:.2}", p.filter_strength.unwrap_or(0.5));
        let (bbox_q, f_q, u_q) = (q(&s.formatted_bbox_snwe()), q(&f_s), q(uw));
        let (mut files, mut guardrails, mut warnings) =
            (Vec::new(), Vec::new(), pre.warnings.clone());

        let (stack_cmd, stages) = match self.kind {
            Kind::Isce2TopsStack => {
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
                let (a_q, o_q, wf_q, cg_q) = (q(aux), q(orb), q(wf), q(cg));
                let mut cmd = format!("stackSentinel.py -s {slc_q} -d {dem_q} -a {a_q} -o {o_q} -w {work_q} -b {bbox_q} -W {wf_q} -C {cg_q} -e {esd} -c {conn} -r '{rlks}' -z '{alks}' -f {f_q} -u {u_q}");
                if p.use_gpu && pre.gpu_available {
                    cmd.push_str(" --useGPU");
                } else if p.use_gpu {
                    warnings.push("Omitted --useGPU: no GPU detected".into());
                }
                if let Some(ion) = p.ion_param_file.as_deref() {
                    cmd.push_str(&format!(" --param_ion {}", q(ion)));
                }
                guardrails.push(format!("ISCE2 topsStack {rlks}rlks_{alks}alks {cg}"));
                (cmd, 16u32)
            }
            Kind::Isce2AlosStack => {
                let strip = p.alos_mode.as_deref() == Some("stripmap");
                let (dr, da, bin) = if strip {
                    (4, 8, "stackStripMap.py")
                } else {
                    (5, 28, "alos2App.py")
                };
                let (rlks, alks) = (p.range_looks.unwrap_or(dr), p.azimuth_looks.unwrap_or(da));
                let enable_ion = p.enable_ionosphere.unwrap_or(true);
                let ion_cfg = format!("{zw}/scripts/alos2_ion.cfg");
                if enable_ion {
                    let k = p.ion_gauss_kernel.unwrap_or(800);
                    let sg = p.ion_gauss_sigma.unwrap_or(100);
                    let it = p.ion_gauss_iter.unwrap_or(5);
                    let c = p.ion_coherence_threshold.unwrap_or(0.6);
                    let mut cfg = format!("ion_gauss_kernel_x = {k}\nion_gauss_kernel_y = {k}\nion_gauss_sigma = {sg}\nion_gauss_iter = {it}\nion_coherence_threshold = {c:.2}\nlooks_tag = {rlks}rlks_{alks}alks\n");
                    if p.do_rubbersheeting_azimuth {
                        cfg.push_str("do rubbersheetingAzimuth = True\n");
                    }
                    files.push(GeneratedScriptFile::new(ion_cfg.clone(), cfg, 0o640));
                    guardrails.push(format!(
                        "ALOS-2 iono {k}x{k}, sigma={sg}, iter={it}, coh={c:.2}"
                    ));
                }
                let mut cmd = format!("{bin} -s {slc_q} -d {dem_q} -w {work_q} -b {bbox_q} -r '{rlks}' -z '{alks}' -f {f_q} -u {u_q}");
                if enable_ion {
                    cmd.push_str(&format!(" --param_ion {}", q(&ion_cfg)));
                }
                if p.do_rubbersheeting_azimuth {
                    cmd.push_str(" --do-rubbersheeting-azimuth");
                }
                guardrails.push(format!("ALOS-2 looks {rlks}rlks_{alks}alks"));
                (cmd, 12u32)
            }
            _ => unreachable!(),
        };

        let preamble = render_sbatch_preamble(s, &format!("eo_{}", s.run_id), "isce2");
        let part_q = q(&s.slurm_partition);
        let orch = format!(
            "{preamble}\n\ncd -- {work_q}\n{stack_cmd}\n\nprev_job_id=''\n\
             for stage_file in {work_q}/run_files/run_*; do\n  [ -f \"$stage_file\" ] || continue\n\
               dep_args=()\n  if [ -n \"$prev_job_id\" ]; then dep_args+=( \"--dependency=afterok:${{prev_job_id}}\" ); fi\n\
               stage_name=$(basename \"$stage_file\")\n\
               prev_job_id=$(sbatch --parsable --export=NONE --partition={part_q} --cpus-per-task={c} --mem={m}G --time={w:02}:00:00 \"${{dep_args[@]}}\" --job-name=\"eo_${{stage_name}}\" --wrap=\"bash $(printf '%q' \"$stage_file\")\")\n\
             done\n",
            c = s.cpus_per_task, m = s.mem_gb, w = s.walltime_hours,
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
        let w = format!("{}/work", h.zone_w_run_dir);
        let cfg = format!(
            "mintpy.load.processor         = isce\nmintpy.load.metaFile          = {w}/reference/IW*.xml\n\
             mintpy.load.baselineDir       = {w}/baselines\nmintpy.load.unwFile           = {w}/merged/interferograms/*/filt_fine.unw\n\
             mintpy.load.corFile           = {w}/merged/interferograms/*/filt_fine.cor\nmintpy.load.connCompFile      = {w}/merged/interferograms/*/filt_fine.unw.conncomp\n\
             mintpy.load.demFile           = {w}/merged/geom_reference/hgt.rdr\nmintpy.load.lookupYFile       = {w}/merged/geom_reference/lat.rdr\n\
             mintpy.load.lookupXFile       = {w}/merged/geom_reference/lon.rdr\nmintpy.load.incAngleFile      = {w}/merged/geom_reference/los.rdr\n\
             mintpy.load.azAngleFile       = {w}/merged/geom_reference/los.rdr\nmintpy.load.shadowMaskFile    = {w}/merged/geom_reference/shadowMask.rdr\n"
        );
        finalize_mintpy_bridge(h, s, tx, d, c, ("isce", cfg, vec![]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute_target::{ComputeJobState, ComputeTargetKind};
    use crate::insar_engine_adapter::test_support::{
        assert_has, assert_sec, preflight_ok, push_outs, seed_pullback_qc, setup_mock_ctrl,
        spec_with,
    };
    use crate::remote_transport::RemoteCommandOutput;
    use crate::slurm_controller::ReconcileSource;
    use Kind::{Isce2AlosStack as Alos, Isce2TopsStack as Tops};

    #[test]
    fn golden_isce2_s1_tops_stack_and_alos2_scansar_ionosphere() {
        let j = r#"{"esd_coherence_threshold":0.40,"num_connections":"4","range_looks":15,"azimuth_looks":5,"filter_strength":0.4,"use_gpu":true,"ion_param_file":"/gpfs/aux/s1_ion.cfg"}"#;
        let pre = preflight_ok(
            Tops,
            &[
                ("stackSentinel.py", "/bin/stackSentinel.py"),
                ("snaphu", "/bin/snaphu"),
            ],
            true,
        );
        let p = Isce2Adapter::tops_stack()
            .plan_and_generate_scripts(&spec_with(Tops, "S1", j), &pre)
            .unwrap();
        let env = "export PROJ_NETWORK=OFF\nexport NO_PROXY='*'\nexport CPL_VSIL_CURL_ALLOWED_EXTENSIONS=NONE";
        let exp = "stackSentinel.py -s '/gpfs/sar/slc' -d '/gpfs/dem/cop30_wgs84.dem' -a '/gpfs/aux/cal' -o '/gpfs/aux/poeorb' -w '/gpfs/scratch/proj_insar/run_01/work' -b '36.500000 38.000000 36.000000 38.200000' -W 'interferogram' -C 'NESD' -e '0.40' -c '4' -r '15' -z '5' -f '0.40' -u 'snaphu' --useGPU --param_ion '/gpfs/aux/s1_ion.cfg'";
        assert_has(
            &p.files_to_upload[0].content,
            &[
                "#SBATCH --export=NONE",
                env,
                "--dependency=afterok:${prev_job_id}",
                exp,
            ],
        );

        let aj = r#"{"alos_mode":"scansar","do_rubbersheeting_azimuth":true}"#;
        let apre = preflight_ok(
            Alos,
            &[
                ("alos2App.py", "/bin/alos2App.py"),
                ("snaphu", "/bin/snaphu"),
            ],
            false,
        );
        let ap = Isce2Adapter::alos_stack()
            .plan_and_generate_scripts(&spec_with(Alos, "ALOS2", aj), &apre)
            .unwrap();
        let ion = "ion_gauss_kernel_x = 800\nion_gauss_kernel_y = 800\nion_gauss_sigma = 100\nion_gauss_iter = 5\nion_coherence_threshold = 0.60\nlooks_tag = 5rlks_28alks\ndo rubbersheetingAzimuth = True\n";
        assert_eq!(ap.files_to_upload[0].content, ion);
        assert_has(&ap.files_to_upload[1].content, &["alos2App.py", "-z '28'"]);
    }

    #[test]
    fn mock_ssh_preflight_slurm_lifecycle_pullback_and_injection_defense() {
        let (dir, mock, ctrl) = setup_mock_ctrl("isce2_life");
        let c = Arc::new(AtomicBool::new(false));
        let ad = Isce2Adapter::tops_stack();
        let spec = spec_with(Tops, "S1", "{}");
        let fail = || {
            let k = ComputeTargetKind::SlurmHpc;
            Ok(RemoteCommandOutput {
                exit_code: 1,
                stdout: "".into(),
                stderr: "".into(),
                duration_ms: 1,
                transport_used: k,
            })
        };
        push_outs(
            &mock,
            &[
                "/opt/isce2/bin/stackSentinel.py\n",
                "2.6.3\n",
                "/usr/bin/snaphu\n",
            ],
        );
        mock.push_exec_result(fail());
        mock.push_exec_stdout("");
        mock.push_exec_result(fail());
        let df = "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 1000000000 1000 524288000 1% /gpfs\n";
        push_outs(&mock, &["", df, "NVIDIA A100, 81920 MiB\n"]);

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
        assert!(
            br.mintpy_load_processor == "isce"
                && br
                    .recommended_mintpy_cfg
                    .contains("mintpy.load.processor         = isce")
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
