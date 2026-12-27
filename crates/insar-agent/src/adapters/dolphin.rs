//! Concrete `opera-adt/dolphin` adapter with EarthScope 2026 empirical guardrails
//! for cropped NISAR L2 GSLC and OPERA Sentinel-1 CSLC stacks.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{atomic::AtomicBool, Arc};

use serde::{Deserialize, Serialize};

use crate::compute_target::{shell_single_quote as q, validate_abs_posix_path as vpath};
use crate::insar_engine_adapter::{
    finalize_mintpy_bridge, finalize_plan, finalize_preflight, parse_params, probe_bins,
    probe_line, probe_python_pkg, render_post_qc_script, render_sbatch_preamble,
    AdapterError as Err, AdapterPreflightReport as Pre, GeneratedEnginePlan as Plan,
    GeneratedScriptFile, InsarEngineAdapter, InsarRemoteEngineKind as Kind,
    InsarStackJobSpec as Spec, MintpyBridgeOutput as Bridge, SubmittedJobHandle as Hdl,
};
use crate::remote_transport::RemoteTransportExecutor as Tx;

pub const SHORT_STACK_EPOCH_THRESHOLD: u32 = 12;
pub const SHORT_STACK_AMP_DISPERSION: f64 = 0.05;
pub const LONG_STACK_DEFAULT_AMP_DISPERSION: f64 = 0.25;
type Res<T> = Result<T, Err>;
type Flag = Arc<AtomicBool>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NisarBandwidthMode {
    #[default]
    Nisar40Mhz,
    Nisar20Mhz,
    OperaS1Cslc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DolphinUnwrapMethod {
    #[default]
    Whirlwind,
    Spurt,
    Snaphu,
}

impl DolphinUnwrapMethod {
    pub fn as_cli_flag(self) -> &'static str {
        match self {
            Self::Whirlwind => "whirlwind",
            Self::Spurt => "spurt",
            Self::Snaphu => "snaphu",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DolphinParams {
    #[serde(default)]
    pub bandwidth_mode: NisarBandwidthMode,
    pub epoch_count: Option<u32>,
    pub polarization: Option<String>,
    pub subdataset: Option<String>,
    pub stride_y: Option<u32>,
    pub stride_x: Option<u32>,
    pub half_window_y: Option<u32>,
    pub half_window_x: Option<u32>,
    pub amp_dispersion_threshold: Option<f64>,
    #[serde(default)]
    pub unwrap_method: DolphinUnwrapMethod,
    pub write_closure_phase: Option<bool>,
    pub nearest_n_coherence: Option<u32>,
    pub conda_env_dir: Option<String>,
}

impl DolphinParams {
    pub fn from_spec(s: &Spec) -> Res<Self> {
        let p: Self = parse_params(s)?;
        let pol = p.polarization.as_deref().unwrap_or("HH");
        let z = [
            p.stride_y,
            p.stride_x,
            p.half_window_y,
            p.half_window_x,
            p.nearest_n_coherence,
        ];
        let bad_amp = p
            .amp_dispersion_threshold
            .is_some_and(|v| !v.is_finite() || v <= 0.0 || v >= 1.0);
        if p.epoch_count.is_some_and(|n| n < 2) || z.contains(&Some(0)) || bad_amp {
            return Err(Err::InvalidEngineParams("invalid Dolphin param".into()));
        }
        if !matches!(pol, "HH" | "HV" | "VH" | "VV") {
            return Err(Err::SecurityRejected(format!("invalid pol '{pol}'")));
        }
        if let Some(sub) = p.subdataset.as_deref() {
            vpath(sub, "subdataset").map_err(|e| Err::SecurityRejected(e.to_string()))?;
        }
        if let Some(env_dir) = p.conda_env_dir.as_deref() {
            vpath(env_dir, "conda_env_dir").map_err(|e| Err::SecurityRejected(e.to_string()))?;
        }
        Ok(p)
    }

    pub fn resolved_subdataset(&self) -> String {
        if let Some(sub) = self.subdataset.as_deref() {
            return sub.to_owned();
        }
        let pol = self.polarization.as_deref().unwrap_or("HH");
        match self.bandwidth_mode {
            NisarBandwidthMode::OperaS1Cslc => format!("/data/{pol}"),
            _ => format!("/science/LSAR/GSLC/grids/frequencyA/{pol}"),
        }
    }

    fn is_short_stack(&self) -> bool {
        self.epoch_count
            .is_some_and(|n| n <= SHORT_STACK_EPOCH_THRESHOLD)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DolphinAdapter;

impl DolphinAdapter {
    pub fn new() -> Self {
        Self
    }

    fn render_mintpy_cfg(s: &Spec, p: &DolphinParams, work_dir: &str) -> (String, Vec<String>) {
        let mut qc_w = Vec::new();
        let mask_cfg = if p.is_short_stack() {
            qc_w.push(
                "Short stack (N <= 12): temporal_coherence saturates > 0.99; use similarity_*.tif / avgSpatialCoh >= 0.2."
                    .into(),
            );
            "mintpy.networkInversion.minTempCoh    = 0.0\n\
             mintpy.networkInversion.maskDataset   = coherence\n\
             mintpy.networkInversion.maskThreshold = 0.20\n"
        } else {
            "mintpy.networkInversion.minTempCoh    = 0.70\n"
        };
        let real_pol = p.polarization.as_deref().unwrap_or("HH");
        let is_nisar = p.bandwidth_mode != NisarBandwidthMode::OperaS1Cslc
            || s.sensor.to_ascii_uppercase().starts_with("NISAR");
        let (platform, wavelength) = if is_nisar {
            ("NISAR", "0.23840355")
        } else {
            ("Sen", "0.05546576")
        };
        let cfg = format!(
            "mintpy.load.processor         = hyp3\n\
             mintpy.load.unwFile           = {work_dir}/mintpy_export/*_unw_phase.tif\n\
             mintpy.load.corFile           = {work_dir}/mintpy_export/*_corr.tif\n\
             mintpy.load.demFile           = {work_dir}/mintpy_export/*_dem.tif\n\
             PLATFORM                      = {platform}\n\
             WAVELENGTH                    = {wavelength}\n\
             POLARIZATION                  = {real_pol}\n\
             {mask_cfg}"
        );
        (cfg, qc_w)
    }
}

impl InsarEngineAdapter for DolphinAdapter {
    fn engine_id(&self) -> Kind {
        Kind::OperaDolphin
    }

    fn preflight(&self, s: &Spec, tx: &dyn Tx, c: &Flag) -> Res<Pre> {
        s.validate_common()?;
        let _ = DolphinParams::from_spec(s)?;
        tx.ensure_connected(c)?;
        let (mut det, mut w, mut blk) = (BTreeMap::new(), Vec::new(), Vec::new());
        probe_bins(tx, c, &["dolphin"], &mut det)?;
        if !det.contains_key("dolphin") {
            blk.push("dolphin CLI not found in remote PATH".into());
        }
        let ver = match probe_line(tx, &["dolphin", "--version"], c)? {
            Some(v) => Some(v),
            None => probe_python_pkg(tx, "dolphin", c)?,
        };
        if let Some(v) = probe_python_pkg(tx, "whirlwind", c)? {
            det.insert("whirlwind".into(), format!("python:whirlwind:{v}"));
        } else {
            w.push(
                "WHIRLWIND (python pkg 'whirlwind') unavailable; will fall back to spurt/snaphu"
                    .into(),
            );
        }
        if let Some(v) = probe_python_pkg(tx, "spurt", c)? {
            det.insert("spurt".into(), format!("python:spurt:{v}"));
        }
        if let Some(v) = probe_python_pkg(tx, "snaphu", c)? {
            det.insert("snaphu".into(), format!("python:snaphu:{v}"));
        } else {
            probe_bins(tx, c, &["snaphu"], &mut det)?;
        }
        if !["whirlwind", "spurt", "snaphu"]
            .iter()
            .any(|k| det.contains_key(*k))
        {
            blk.push("no supported Dolphin unwrapper found".into());
        }
        if s.run_remote_mintpy {
            probe_bins(tx, c, &["smallbaselineApp.py"], &mut det)?;
            if !det.contains_key("smallbaselineApp.py") {
                blk.push(
                    "smallbaselineApp.py not found in remote PATH (required when run_remote_mintpy=true)"
                        .into(),
                );
            }
        }
        finalize_preflight(s, tx, c, s.gpus > 0, (ver, det, w, blk))
    }

    fn plan_and_generate_scripts(&self, s: &Spec, pre: &Pre) -> Res<Plan> {
        use DolphinUnwrapMethod as U;
        s.validate_common()?;
        if !pre.passed {
            return Err(Err::PreflightBlocked(pre.blockers.clone()));
        }
        let p = DolphinParams::from_spec(s)?;
        let (dsy, dsx, dhwy, dhwx) = match p.bandwidth_mode {
            NisarBandwidthMode::Nisar40Mhz => (4, 4, 7, 7),
            NisarBandwidthMode::Nisar20Mhz | NisarBandwidthMode::OperaS1Cslc => (4, 2, 7, 5),
        };
        let (sy, sx) = (p.stride_y.unwrap_or(dsy), p.stride_x.unwrap_or(dsx));
        let (hwy, hwx) = (
            p.half_window_y.unwrap_or(dhwy),
            p.half_window_x.unwrap_or(dhwx),
        );
        let mut guardrails = vec![format!(
            "EarthScope 2026: --sy {sy} --sx {sx}, hw=({hwy},{hwx})"
        )];
        let mut warnings = pre.warnings.clone();

        let (amp, closure_on, near_n) = if let Some(epochs) = p.epoch_count {
            if epochs <= SHORT_STACK_EPOCH_THRESHOLD {
                guardrails.push(format!(
                    "Short-stack (N={epochs}<=12): amp_disp=0.05, closure, nearest=1"
                ));
                warnings.push(
                    "Short stack (N <= 12): temporal_coherence saturates > 0.99; MintPy/QC must use similarity_*.tif / avgSpatialCoh >= 0.2."
                        .into(),
                );
                (SHORT_STACK_AMP_DISPERSION, true, 1u32)
            } else {
                (
                    p.amp_dispersion_threshold
                        .unwrap_or(LONG_STACK_DEFAULT_AMP_DISPERSION),
                    p.write_closure_phase.unwrap_or(true),
                    p.nearest_n_coherence.unwrap_or(1),
                )
            }
        } else {
            warnings.push(
                "epoch_count not specified; using long-stack amp_dispersion_threshold default (0.25) instead of short-stack guardrail."
                    .into(),
            );
            (
                p.amp_dispersion_threshold
                    .unwrap_or(LONG_STACK_DEFAULT_AMP_DISPERSION),
                p.write_closure_phase.unwrap_or(true),
                p.nearest_n_coherence.unwrap_or(1),
            )
        };

        let has = |k: &str| pre.detected_binaries.contains_key(k);
        let unw = match p.unwrap_method {
            U::Whirlwind if has("whirlwind") => U::Whirlwind,
            U::Whirlwind if has("spurt") => {
                warnings.push("WHIRLWIND unavailable; falling back to spurt".into());
                U::Spurt
            }
            U::Whirlwind if has("snaphu") => {
                warnings.push("WHIRLWIND unavailable; falling back to snaphu".into());
                U::Snaphu
            }
            U::Spurt if has("spurt") => U::Spurt,
            U::Snaphu if has("snaphu") => U::Snaphu,
            r => {
                return Err(Err::PreflightBlocked(vec![format!(
                    "unwrapper '{}' unavailable",
                    r.as_cli_flag()
                )]))
            }
        };
        guardrails.push(format!("Dolphin unwrapper={}", unw.as_cli_flag()));

        let zw = &s.zone_w_run_dir;
        let work = format!("{zw}/work");
        let cfg = format!("{zw}/scripts/dolphin_config.yaml");
        let slc_list = format!("{zw}/scripts/slc_files.txt");
        let post_qc_path = format!("{zw}/scripts/eostage_post_qc.py");
        let entry = format!("{zw}/scripts/eostage_dolphin.sbatch");

        let slc_dir_q = q(s.zone_r_slc_dir.trim_end_matches('/'));
        let slc_list_q = q(&slc_list);
        let at_slc_list_q = q(&format!("@{slc_list}"));
        let (sub_q, unw_q) = (q(&p.resolved_subdataset()), q(unw.as_cli_flag()));
        let (work_q, cfg_q, post_qc_q) = (q(&work), q(&cfg), q(&post_qc_path));
        let bounds_wsen = s.formatted_bbox_wsen();
        let cl = if closure_on {
            " --phase-linking.write-closure-phase"
        } else {
            ""
        };
        let gpu_flag = if s.gpus > 0 && pre.gpu_available {
            " --enable-gpu"
        } else {
            ""
        };
        let threads = s.cpus_per_task;

        let mut files = Vec::new();
        let (mintpy_block, mintpy_dir_opt) = if s.run_remote_mintpy {
            let mintpy_dir = format!("{work}/mintpy");
            let mintpy_cfg_path = format!("{zw}/scripts/smallbaselineApp.cfg");
            let (mintpy_cfg, _) = Self::render_mintpy_cfg(s, &p, &work);
            files.push(GeneratedScriptFile::new(
                mintpy_cfg_path.clone(),
                mintpy_cfg,
                0o640,
            ));
            let block = format!(
                "\npython3 {post_qc_q}\nmkdir -p -- {}\ncd -- {}\nsmallbaselineApp.py {}\n",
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
            Some((p.polarization.as_deref().unwrap_or("HH"), sx, sy)),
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
            "",
            &format!("eo_{}", s.run_id),
            "dolphin",
        )?;
        let batch = format!(
            "{preamble}\ncd -- {work_q}\n\
             find {slc_dir_q} -maxdepth 3 -type f -name '*.h5' | LC_ALL=C sort > {slc_list_q}\n\
             slc_count=$(wc -l < {slc_list_q})\n\
             if [ \"$slc_count\" -lt 2 ]; then\n  echo \"Expected >= 2 .h5 SLC files under {slc_dir_q}, found $slc_count\" >&2\n  exit 1\nfi\n\
             dolphin config --slc-files {at_slc_list_q} --subdataset {sub_q} --output-bounds {bounds_wsen} --output-bounds-epsg 4326 --sy {sy} --sx {sx} --phase-linking.half-window.y {hwy} --phase-linking.half-window.x {hwx} --ps-options.amp-dispersion-threshold {amp:.2}{cl} --phase-linking.nearest-n-coherence {near_n} --unwrap-options.unwrap-method {unw_q}{gpu_flag} --threads-per-worker {threads} --work-directory {work_q} --outfile {cfg_q}\n\
             dolphin run {cfg_q}\n{mintpy_block}python3 {post_qc_q}\n"
        );
        files.push(GeneratedScriptFile::new(entry.clone(), batch, 0o750));
        finalize_plan(s, entry, files, (1, 60.0, guardrails, warnings))
    }

    fn collect_mintpy_compatible_outputs(
        &self,
        h: &Hdl,
        s: &Spec,
        tx: &dyn Tx,
        d: &Path,
        c: &Flag,
    ) -> Res<Bridge> {
        let p = DolphinParams::from_spec(s)?;
        let w = format!("{}/work", h.zone_w_run_dir);
        let (cfg, qc_w) = Self::render_mintpy_cfg(s, &p, &w);
        finalize_mintpy_bridge(self.engine_id(), h, s, tx, d, c, ("hyp3", cfg, qc_w))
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
    use Kind::OperaDolphin as D;

    #[test]
    fn golden_dolphin_40mhz_vs_20mhz_wsen_bounds_short_vs_unknown_epochs_and_snaphu_fallback() {
        let ad = DolphinAdapter::new();
        let b = [
            ("dolphin", "/opt/mamba/envs/dolphin/bin/dolphin"),
            ("whirlwind", "python:whirlwind:0.3.1"),
            ("snaphu", "python:snaphu:0.4.0"),
            (
                "smallbaselineApp.py",
                "/opt/mamba/envs/mintpy/bin/smallbaselineApp.py",
            ),
        ];
        let pre_ww = preflight_ok(D, &b, true);
        let j40 =
            r#"{"bandwidth_mode":"nisar40_mhz","epoch_count":8,"amp_dispersion_threshold":0.42}"#;
        let mut s40 = spec_with(D, "NISAR", j40);
        s40.aoi_bbox_snwe = [19.2, 19.6, -99.3, -98.9];
        s40.run_remote_mintpy = true;
        let p40 = ad.plan_and_generate_scripts(&s40, &pre_ww).unwrap();
        let entry = p40
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == p40.entry_sbatch_path)
            .unwrap();
        assert_has(
            &entry.content,
            &[
                "#SBATCH --export=NONE",
                "export PATH='/opt/mamba/envs/dolphin/bin:/opt/mamba/envs/mintpy/bin:/usr/local/bin:/usr/bin:/bin'",
                "find '/gpfs/sar/slc' -maxdepth 3 -type f -name '*.h5' | LC_ALL=C sort > '/gpfs/scratch/proj_insar/run_01/scripts/slc_files.txt'",
                "--slc-files '@/gpfs/scratch/proj_insar/run_01/scripts/slc_files.txt'",
                "--output-bounds -99.300000 19.200000 -98.900000 19.600000 --output-bounds-epsg 4326",
                "--sy 4 --sx 4 --phase-linking.half-window.y 7 --phase-linking.half-window.x 7 --ps-options.amp-dispersion-threshold 0.05 --phase-linking.write-closure-phase --phase-linking.nearest-n-coherence 1 --unwrap-options.unwrap-method 'whirlwind' --enable-gpu --threads-per-worker 16",
                "dolphin run '/gpfs/scratch/proj_insar/run_01/scripts/dolphin_config.yaml'",
                "smallbaselineApp.py '/gpfs/scratch/proj_insar/run_01/scripts/smallbaselineApp.cfg'",
                "python3 '/gpfs/scratch/proj_insar/run_01/scripts/eostage_post_qc.py'",
            ],
        );
        assert!(p40
            .warnings
            .iter()
            .any(|w| w.contains("similarity_*.tif") && w.contains("0.99")));

        // P1-1: Omitted epoch_count must NOT silently trigger short-stack 0.05 threshold!
        let s_unknown = spec_with(
            D,
            "S1",
            r#"{"bandwidth_mode":"opera_s1_cslc","polarization":"VV"}"#,
        );
        let p_unk = ad.plan_and_generate_scripts(&s_unknown, &pre_ww).unwrap();
        let u_entry = p_unk
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == p_unk.entry_sbatch_path)
            .unwrap();
        assert_has(
            &u_entry.content,
            &[
                "--sy 4 --sx 2 --phase-linking.half-window.y 7 --phase-linking.half-window.x 5 --ps-options.amp-dispersion-threshold 0.25",
            ],
        );
        assert!(!p_unk.warnings.iter().any(|w| w.contains("0.99")));

        // Fallback to snaphu when WHIRLWIND is unavailable.
        let pre_sn = preflight_ok(
            D,
            &[
                ("dolphin", "/opt/dolphin/bin/dolphin"),
                ("snaphu", "python:snaphu:0.4.0"),
            ],
            false,
        );
        let pfb = ad.plan_and_generate_scripts(&s_unknown, &pre_sn).unwrap();
        let fb_entry = pfb
            .files_to_upload
            .iter()
            .find(|f| f.remote_abs_path == pfb.entry_sbatch_path)
            .unwrap();
        assert!(fb_entry
            .content
            .contains("--unwrap-options.unwrap-method 'snaphu'"));
        assert!(!fb_entry.content.contains("--enable-gpu"));
        assert!(pfb
            .warnings
            .iter()
            .any(|w| w.contains("falling back to snaphu")));
    }

    #[test]
    fn p0_6_dolphin_preflight_probes_python_pkgs_and_mintpy_bridge_uses_valid_hyp3_config() {
        let (dir, mock, ctrl) = setup_mock_ctrl("dolphin_life");
        let c = Arc::new(AtomicBool::new(false));
        let ad = DolphinAdapter::new();
        let mut spec = spec_with(
            D,
            "S1",
            r#"{"bandwidth_mode":"opera_s1_cslc","epoch_count":10,"polarization":"VV"}"#,
        );
        spec.run_remote_mintpy = true;
        // which dolphin, dolphin --version, python whirlwind, python spurt (fail), python snaphu, which smallbaselineApp.py
        push_outs(
            &mock,
            &[
                "/opt/mamba/envs/dolphin/bin/dolphin\n",
                "0.31.0\n",
                "0.3.1\n",
            ],
        );
        push_fail(&mock);
        push_outs(&mock, &["0.4.0\n", "/opt/mintpy/bin/smallbaselineApp.py\n"]);
        // 4 Zone-R paths (slc, dem, aux, orbit): test -r (0), test -w (1)
        for _ in 0..4 {
            push_outs(&mock, &[""]);
            push_fail(&mock);
        }
        // Zone-W ancestor: run_01 exists (0), test -w (0), df, nvidia-smi
        let df = "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 1000000000 1000 524288000 1% /gpfs\n";
        push_outs(&mock, &["", "", df, "NVIDIA A100, 81920 MiB\n"]);

        let pre = ad.preflight(&spec, mock.as_ref(), &c).unwrap();
        assert!(pre.passed);
        assert_eq!(pre.engine_version.as_deref(), Some("0.31.0"));
        assert_eq!(
            pre.detected_binaries.get("whirlwind").map(String::as_str),
            Some("python:whirlwind:0.3.1")
        );
        assert!(pre.detected_binaries.contains_key("smallbaselineApp.py"));

        let plan = ad.plan_and_generate_scripts(&spec, &pre).unwrap();
        push_outs(&mock, &["", "920001\n"]);
        let h = ad.submit(&spec, &plan, mock.as_ref(), &ctrl, &c).unwrap();

        mock.push_exec_stdout("920001|RUNNING|00:08:00|None\n");
        assert_eq!(
            ad.poll_status(&h, &ctrl, &c).unwrap().state,
            ComputeJobState::Running
        );
        mock.push_exec_stdout("");
        assert_eq!(
            ad.cancel(&h, &ctrl, &c).unwrap().cancelled_job_ids,
            vec!["920001"]
        );

        seed_pullback_qc(&mock, &spec.zone_w_run_dir, br#"{"avg_spatial_coh":0.41}"#);
        let br = ad
            .collect_mintpy_compatible_outputs(&h, &spec, mock.as_ref(), &dir, &c)
            .unwrap();
        assert_eq!(br.mintpy_load_processor, "hyp3");
        assert_has(
            &br.recommended_mintpy_cfg,
            &[
                "mintpy.load.processor         = hyp3",
                "mintpy_export/*_unw_phase.tif",
                "mintpy_export/*_corr.tif",
                "mintpy_export/*_dem.tif",
                "mintpy.networkInversion.maskDataset   = coherence",
                "mintpy.networkInversion.maskThreshold = 0.20",
            ],
        );
        assert!(!br
            .recommended_mintpy_cfg
            .contains("/gpfs/dem/cop30_wgs84.dem"));
        assert!(!br.recommended_mintpy_cfg.contains("= opera"));
        assert!(!br.recommended_mintpy_cfg.contains("mintpy.mask.threshold"));
        assert!(br
            .qc_warnings
            .iter()
            .any(|w| w.contains("similarity_*.tif")));

        let b1 = spec_with(D, "NISAR", r#"{"subdataset":"/science/$(id)"}"#);
        let b2 = spec_with(D, "NISAR", r#"{"polarization":"HH;id"}"#);
        assert_sec(ad.plan_and_generate_scripts(&b1, &pre));
        assert_sec(ad.plan_and_generate_scripts(&b2, &pre));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn r2_p0_1_and_p0_3_dolphin_hyp3_export_matches_int_cor_emits_sidecar_and_preflight_blocks_missing_mintpy(
    ) {
        // R2-P0-3: preflight blocks when run_remote_mintpy=true and smallbaselineApp.py is missing.
        let (_d0, mock, _ctrl) = setup_mock_ctrl("dolphin_nomintpy");
        let c = Arc::new(AtomicBool::new(false));
        let ad = DolphinAdapter::new();
        let mut s_nm = spec_with(D, "NISAR", r#"{"epoch_count":8}"#);
        s_nm.run_remote_mintpy = true;
        push_outs(
            &mock,
            &["/opt/dolphin/bin/dolphin\n", "0.31.0\n", "0.3.1\n"],
        );
        push_fail(&mock); // spurt
        push_outs(&mock, &["0.4.0\n"]); // snaphu
        push_fail(&mock); // smallbaselineApp.py missing
        for _ in 0..4 {
            push_outs(&mock, &[""]);
            push_fail(&mock);
        }
        let df = "FS 1024-blocks Used Available Cap Mounted\n/dev/gpfs 1000000000 1000 524288000 1% /gpfs\n";
        push_outs(&mock, &["", "", df, "NVIDIA A100, 81920 MiB\n"]);
        let pre_nm = ad.preflight(&s_nm, mock.as_ref(), &c).unwrap();
        assert!(!pre_nm.passed);
        assert!(pre_nm
            .blockers
            .iter()
            .any(|b| b.contains("smallbaselineApp.py")));

        // RF-P0-1: verify cross-platform MintPy MACRO_CASE extra_metadata overrides for NISAR L-band vs S1 C-band.
        let p_nisar = DolphinParams::from_spec(&s_nm).unwrap();
        let (cfg_nisar, _) = DolphinAdapter::render_mintpy_cfg(&s_nm, &p_nisar, "/gpfs/work");
        assert_has(
            &cfg_nisar,
            &[
                "PLATFORM                      = NISAR",
                "WAVELENGTH                    = 0.23840355",
                "POLARIZATION                  = HH",
            ],
        );
        let s_s1 = spec_with(
            D,
            "S1",
            r#"{"bandwidth_mode":"opera_s1_cslc","polarization":"VV"}"#,
        );
        let p_s1 = DolphinParams::from_spec(&s_s1).unwrap();
        let (cfg_s1, _) = DolphinAdapter::render_mintpy_cfg(&s_s1, &p_s1, "/gpfs/work");
        assert_has(
            &cfg_s1,
            &[
                "PLATFORM                      = Sen",
                "WAVELENGTH                    = 0.05546576",
                "POLARIZATION                  = VV",
            ],
        );

        // RF-P1-1: guard local python3 execution with #[cfg(unix)] for Windows CI parity.
        #[cfg(unix)]
        {
            // R2-P0-1 + RF-P0-1: execute generated eostage_post_qc.py on mock Dolphin outputs (.int.cor.tif + .unw.tif + similarity_*.tif).
            let root = std::env::temp_dir().join(format!("eostage_r2_p0_1_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let zw = root.join("run_01");
            let work = zw.join("work");
            std::fs::create_dir_all(work.join("unwrapped")).unwrap();
            std::fs::create_dir_all(work.join("interferograms")).unwrap();
            std::fs::write(
                work.join("unwrapped/20210606_20210618.unw.tif"),
                b"mock_unw",
            )
            .unwrap();
            std::fs::write(
                work.join("interferograms/20210606_20210618.int.cor.tif"),
                b"mock_cor",
            )
            .unwrap();
            std::fs::write(
                work.join("interferograms/similarity_20210606.tif"),
                b"mock_sim",
            )
            .unwrap();

            let mut spec = spec_with(D, "NISAR", r#"{"epoch_count":8,"polarization":"HH"}"#);
            spec.zone_w_run_dir = zw.to_string_lossy().into_owned();
            let pre = preflight_ok(
                D,
                &[
                    ("dolphin", "/opt/dolphin/bin/dolphin"),
                    ("whirlwind", "python:whirlwind:0.3.1"),
                ],
                true,
            );
            let plan = ad.plan_and_generate_scripts(&spec, &pre).unwrap();
            let post_qc = plan
                .files_to_upload
                .iter()
                .find(|f| f.remote_abs_path.ends_with("/scripts/eostage_post_qc.py"))
                .unwrap();
            let script_path = root.join("eostage_post_qc.py");
            std::fs::write(&script_path, &post_qc.content).unwrap();

            let out = std::process::Command::new("python3")
                .arg(&script_path)
                .output()
                .expect("python3 must run dolphin eostage_post_qc.py");
            assert!(
                out.status.success(),
                "dolphin post_qc failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );

            let exp_dir = work.join("mintpy_export");
            let job_id = "S1AA_20210606T000000_20210618T000000_HHO001_INT20_G_ueF_0001";
            assert!(exp_dir.join(format!("{job_id}_unw_phase.tif")).exists());
            assert!(exp_dir.join(format!("{job_id}_corr.tif")).exists());
            assert!(exp_dir.join(format!("{job_id}_dem.tif")).exists());
            let sidecar_path = exp_dir.join(format!("{job_id}.txt"));
            let sidecar = std::fs::read_to_string(&sidecar_path).unwrap();

            // Verify exact upstream mintpy/prep_hyp3.py regex and space-stripped key:value parsing.
            let check_py = r#"
import re, sys
job_id, sidecar_path = sys.argv[1], sys.argv[2]
pat = r'S1[ABCD]{2}(_\d{8}T\d{6}){2}_(VV|HH)[PRO]\d{3,4}_INT\d{2}_G_[uw][ec][123F]_[0-9A-F]{4}'
assert re.fullmatch(pat, job_id), f'job_id regex mismatch: {job_id}'
kv = {}
for line in open(sidecar_path, encoding='utf-8'):
    k, v = line.split(':', 1)
    kv[k.replace(' ', '')] = v.strip()
required = [
    'ReferenceGranule', 'SecondaryGranule', 'ReferenceOrbitNumber', 'SecondaryOrbitNumber',
    'Azimuthlooks', 'Rangelooks', 'Unwrappingtype', 'UTCtime', 'Baseline', 'Heading',
    'Spacecraftheight', 'Earthradiusatnadir', 'Slantrangenear',
]
missing = [k for k in required if not kv.get(k)]
assert not missing, f'missing prep_hyp3 keys: {missing}'
assert kv['Rangelooks'] == '4' and kv['Azimuthlooks'] == '4', kv
assert kv['Unwrappingtype'] == 'snaphu_mcf', kv
"#;
            let chk = std::process::Command::new("python3")
                .args(["-c", check_py, job_id])
                .arg(&sidecar_path)
                .output()
                .expect("python3 must verify prep_hyp3 contract");
            assert!(
                chk.status.success(),
                "prep_hyp3 contract check failed: {}",
                String::from_utf8_lossy(&chk.stderr)
            );
            assert_has(
                &sidecar,
                &[
                    "Reference Granule: S1A_IW_SLC__1SDH_20210606T000000_20210606T000030_000001_000001_0001",
                    "Secondary Granule: S1A_IW_SLC__1SDH_20210618T000000_20210618T000030_000001_000001_0001",
                ],
            );
            let metrics: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(zw.join("qc/qc_metrics.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(metrics["paired_hyp3_count"], 1);
            assert_eq!(metrics["similarity_count"], 1);
            assert_eq!(
                metrics["dem_export_mode"],
                "zero_elevation_placeholder_no_gdalwarp"
            );
            let _ = std::fs::remove_dir_all(&root);
        }
    }
}
