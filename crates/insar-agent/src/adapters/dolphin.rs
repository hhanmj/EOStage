//! Concrete `opera-adt/dolphin` adapter with EarthScope 2026 empirical guardrails
//! for cropped NISAR L2 GSLC and OPERA Sentinel-1 CSLC stacks.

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
            Self::Whirlwind => "WHIRLWIND",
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
        if p.epoch_count.unwrap_or(10) < 2 || z.contains(&Some(0)) || bad_amp {
            return Err(Err::InvalidEngineParams("invalid Dolphin param".into()));
        }
        if !matches!(pol, "HH" | "HV" | "VH" | "VV") {
            return Err(Err::SecurityRejected(format!("invalid pol '{pol}'")));
        }
        if let Some(sub) = p.subdataset.as_deref() {
            vpath(sub, "subdataset").map_err(|e| Err::SecurityRejected(e.to_string()))?;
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
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DolphinAdapter;

impl DolphinAdapter {
    pub fn new() -> Self {
        Self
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
        let ver = probe_line(tx, &["python3", "-m", "dolphin", "--version"], c)?;
        if let Some(v) = probe_line(tx, &["python3", "-m", "tophu", "--version"], c)? {
            det.insert("whirlwind".into(), format!("tophu:{v}"));
        } else {
            w.push("WHIRLWIND (tophu) unavailable; will fall back to spurt/snaphu".into());
        }
        probe_bins(tx, c, &["spurt", "snaphu"], &mut det)?;
        if !["whirlwind", "spurt", "snaphu"]
            .iter()
            .any(|k| det.contains_key(*k))
        {
            blk.push("no supported Dolphin unwrapper found".into());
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
        let epochs = p.epoch_count.unwrap_or(10);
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

        let (amp, closure_on, near_n) = if epochs <= SHORT_STACK_EPOCH_THRESHOLD {
            guardrails.push(format!(
                "Short-stack (N={epochs}<=12): amp_disp=0.05, closure, nearest=1"
            ));
            warnings.push("Short stack (N <= 12): temporal_coherence saturates > 0.99; MintPy/QC must use similarity_*.tif / avgSpatialCoh >= 0.2.".into());
            (SHORT_STACK_AMP_DISPERSION, true, 1u32)
        } else {
            let a = p
                .amp_dispersion_threshold
                .unwrap_or(LONG_STACK_DEFAULT_AMP_DISPERSION);
            (
                a,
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
        let (work, cfg) = (
            format!("{zw}/work"),
            format!("{zw}/scripts/dolphin_config.yaml"),
        );
        let entry = format!("{zw}/scripts/eostage_dolphin.sbatch");
        let slc_q = q(&format!("{}/*.h5", s.zone_r_slc_dir.trim_end_matches('/')));
        let (sub_q, unw_q) = (q(&p.resolved_subdataset()), q(unw.as_cli_flag()));
        let (work_q, cfg_q) = (q(&work), q(&cfg));
        let cl = if closure_on {
            " --phase-linking.write-closure-phase"
        } else {
            ""
        };
        let preamble = render_sbatch_preamble(s, &format!("eo_{}", s.run_id), "dolphin");
        let batch = format!(
            "{preamble}\n\ncd -- {work_q}\n\
             dolphin config --slc-files {slc_q} --subdataset {sub_q} --sy {sy} --sx {sx} --phase-linking.half-window.y {hwy} --phase-linking.half-window.x {hwx} --ps-options.amp-dispersion-threshold {amp:.2}{cl} --phase-linking.nearest-n-coherence {near_n} --unwrap-options.unwrap-method {unw_q} --work-directory {work_q} --outfile {cfg_q}\n\
             dolphin run {cfg_q}\n"
        );
        let f = vec![GeneratedScriptFile::new(entry.clone(), batch, 0o750)];
        finalize_plan(s, entry, f, (1, 60.0, guardrails, warnings))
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
        let mut qc_w = Vec::new();
        let mask_cfg = if p.epoch_count.unwrap_or(10) <= SHORT_STACK_EPOCH_THRESHOLD {
            qc_w.push("Short stack (N <= 12): temporal_coherence saturates > 0.99; use similarity_*.tif / avgSpatialCoh >= 0.2.".into());
            "mintpy.networkInversion.minTempCoh = 0.0\nmintpy.mask.threshold              = 0.20\n"
        } else {
            "mintpy.networkInversion.minTempCoh = 0.70\n"
        };
        let cfg = format!(
            "mintpy.load.processor         = opera\nmintpy.load.unwFile           = {w}/unwrapped/*.unw.tif\n\
             mintpy.load.corFile           = {w}/interferograms/stitched/tcorr.tif\nmintpy.load.connCompFile      = {w}/unwrapped/*.unw.conncomp.tif\n\
             mintpy.load.demFile           = {}\n{mask_cfg}",
            s.zone_r_dem_path
        );
        finalize_mintpy_bridge(h, s, tx, d, c, ("opera", cfg, qc_w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute_target::ComputeJobState;
    use crate::insar_engine_adapter::test_support::{
        assert_has, assert_sec, preflight_ok, push_outs, seed_pullback_qc, setup_mock_ctrl,
        spec_with,
    };
    use Kind::OperaDolphin as D;

    #[test]
    fn golden_dolphin_40mhz_vs_20mhz_short_vs_long_stack_and_snaphu_fallback() {
        let ad = DolphinAdapter::new();
        let b = [
            ("dolphin", "/bin/dolphin"),
            ("whirlwind", "tophu:0.2"),
            ("snaphu", "/bin/snaphu"),
        ];
        let pre_ww = preflight_ok(D, &b, true);
        let j40 =
            r#"{"bandwidth_mode":"nisar40_mhz","epoch_count":8,"amp_dispersion_threshold":0.42}"#;
        let p40 = ad
            .plan_and_generate_scripts(&spec_with(D, "NISAR", j40), &pre_ww)
            .unwrap();
        let c40 = "dolphin config --slc-files '/gpfs/sar/slc/*.h5' --subdataset '/science/LSAR/GSLC/grids/frequencyA/HH' --sy 4 --sx 4 --phase-linking.half-window.y 7 --phase-linking.half-window.x 7 --ps-options.amp-dispersion-threshold 0.05 --phase-linking.write-closure-phase --phase-linking.nearest-n-coherence 1 --unwrap-options.unwrap-method 'WHIRLWIND'";
        assert_has(
            &p40.files_to_upload[0].content,
            &[
                "#SBATCH --export=NONE",
                c40,
                "dolphin run '/gpfs/scratch/proj_insar/run_01/scripts/dolphin_config.yaml'",
            ],
        );
        assert!(p40
            .warnings
            .iter()
            .any(|w| w.contains("similarity_*.tif") && w.contains("0.99")));

        let s20 = spec_with(
            D,
            "NISAR",
            r#"{"bandwidth_mode":"nisar20_mhz","epoch_count":24,"polarization":"VV"}"#,
        );
        let p20 = ad.plan_and_generate_scripts(&s20, &pre_ww).unwrap();
        let c20 = "--sy 4 --sx 2 --phase-linking.half-window.y 7 --phase-linking.half-window.x 5 --ps-options.amp-dispersion-threshold 0.25";
        assert_has(&p20.files_to_upload[0].content, &[c20]);
        assert!(!p20.warnings.iter().any(|w| w.contains("0.99")));

        let pre_sn = preflight_ok(
            D,
            &[("dolphin", "/bin/dolphin"), ("snaphu", "/bin/snaphu")],
            false,
        );
        let pfb = ad.plan_and_generate_scripts(&s20, &pre_sn).unwrap();
        assert!(pfb.files_to_upload[0]
            .content
            .contains("--unwrap-options.unwrap-method 'snaphu'"));
        assert!(pfb
            .warnings
            .iter()
            .any(|w| w.contains("falling back to snaphu")));
    }

    #[test]
    fn dolphin_lifecycle_mintpy_bridge_and_injection_defense() {
        let (dir, mock, ctrl) = setup_mock_ctrl("dolphin_life");
        let c = Arc::new(AtomicBool::new(false));
        let ad = DolphinAdapter::new();
        let spec = spec_with(
            D,
            "S1",
            r#"{"bandwidth_mode":"opera_s1_cslc","epoch_count":10,"polarization":"VV"}"#,
        );
        let pre = preflight_ok(
            D,
            &[("dolphin", "/bin/dolphin"), ("whirlwind", "tophu:0.2")],
            true,
        );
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
        assert_eq!(br.mintpy_load_processor, "opera");
        assert!(br
            .recommended_mintpy_cfg
            .contains("mintpy.mask.threshold              = 0.20"));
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
}
