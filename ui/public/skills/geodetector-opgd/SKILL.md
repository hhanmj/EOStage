---
name: geodetector-opgd
description: "Clean-room Optimal Parameter Geodetector (OPGD) for tabular and raster-sampled spatial heterogeneity: optimal discretization (equal, quantile, natural breaks, geometric interval, sd) with single-sample stratum guard, factor detector q and non-central F p-value, interaction detector, Welch risk detector with optional BH FDR, explicit ecological detector, 3-panel publication figures (PNG/SVG), and SHA-256 lineage sidecar."
license: GPL-3.0-or-later
compatibility: Requires Python 3.9+ (stdlib-only core; NumPy/SciPy optional for accelerated CDFs; rasterio optional for direct GeoTIFF stack sampling; matplotlib optional for 3-panel PNG/SVG summary plots) inside geo_compute.
allowed-tools:
  - geo_inspect
  - geo_compute
  - skill_read
metadata:
  author: EOStage
  version: "2.0.0"
---

# Optimal Parameter Geodetector (OPGD)

Quantify spatial stratified heterogeneity and multi-factor interactions (e.g., environmental, geological, and anthropogenic drivers of InSAR subsidence or landslide susceptibility) using a clean-room Optimal Parameter Geodetector (Wang et al., 2010, 2016; Song et al., 2020) implementation in `geo_compute`.

## Trigger Conditions

Activate whenever a user wants to:
- Rank spatial driving factors (`q` statistic and non-central `F` significance) from a CSV/GeoJSON attribute table or sampled multi-raster GeoTIFF stack.
- Optimize continuous-factor discretization across classification methods (`equal`, `quantile`, `natural`, `geometric`, `sd`) and class counts (`k = 3..8`) instead of choosing arbitrary breaks.
- Evaluate pairwise factor interactions (`nonlinear-enhance`, `bi-enhance`, `independent`, `uni-weaken`, `nonlinear-weaken`), stratum risk differences (Welch's t-test with optional Benjamini-Hochberg FDR), ecological dominance, and publication-grade 3-panel summary figures (`opgd_summary.png` + `opgd_summary.svg`).

## Execution Protocol (`scripts/opgd_analysis.py` & `scripts/opgd_plot.py`)

In packaged EOStage builds, bundled skill scripts are embedded inside the application binary rather than unpacked on disk. To materialize and run `scripts/opgd_analysis.py` atomically inside the offline `geo_compute` sandbox:
1. Call `skill_read` on `geodetector-opgd` for `scripts/opgd_analysis.py` (and `scripts/opgd_plot.py` if generating standalone figures).
2. Call `geo_compute(workspace_id=..., script_rel_path="scripts/opgd_analysis.py", script_content=<verbatim source from skill_read>, args=[...])` directly — `geo_compute` atomically writes the script into the active workspace's `Zone-W` `scripts/` directory and executes it offline.
3. Write all outputs into a relative subdirectory under `EOSTAGE_OUTPUTS_DIR` (e.g., `--out-dir opgd_run`), passing mounted read-only inputs via their mount alias (e.g., `raw/subsidence_samples.csv`):

```bash
# Equivalent CLI arguments passed via geo_compute args=[...]
python3 scripts/opgd_analysis.py \
  --input raw/subsidence_samples.csv \
  --target velocity_mm_yr \
  --factors elevation,slope,groundwater_drop,fault_dist \
  --discrete-factors lithology \
  --methods equal,quantile,natural,geometric,sd \
  --k-min 3 --k-max 8 \
  --min-stratum-size 2 \
  --ecological-method wang_ssw_ratio \
  --alpha 0.05 \
  --fdr \
  --confirm-clean \
  --out-dir opgd_run
```

For multi-raster GeoTIFF stacks (requires `rasterio`), sample aligned rasters onto valid non-NoData grid/point coordinates first with `--raster-target` and `--raster-factors name=path,...` (running `spatial-data-preflight` first to verify CRS, affine alignment, and `0.0 != NoData`).

To re-render publication figures from an existing `opgd_results.json` without re-running the detectors:

```bash
python3 scripts/opgd_plot.py \
  --results outputs/opgd_run/opgd_results.json \
  --out-dir opgd_run \
  --dpi 300
```

## Scientific & Statistical Guardrails

1. **Pre-Flight Data Quality & Explicit Confirmation Gate**
   - Inspect missing rows, constant columns, high-cardinality discrete factors (`groups > N / 2`), and sample size (`min_rows = 30`, deterministic `seed = 42` cap `max_rows = 10000`).
   - If rows contain missing values or exceed `max_rows`, the script refuses to silently drop or subsample without `--confirm-clean`, printing a preflight quality report first.

2. **Optimal Discretization & Single-Sample Stratum Guard (`min_stratum_size >= 2`)**
   - Evaluates `(method, k)` across `equal`, `quantile`, `natural` (1D Fisher-Jenks DP), `geometric` (log-ratio progression for skewed/exponential drivers), and `sd`.
   - For `geometric` breaks on signed or zero-containing data (`vmin <= 0`), deterministically shifts by `shift = 1.0 - vmin` and records `shift_applied` in the JSON output; pass `--no-geometric-shift` to fail closed on non-positive inputs instead.
   - Any candidate discretization `(method, k)` producing a stratum with `n_h < min_stratum_size` is **strictly rejected** because singleton strata have zero within-stratum variance (`SSW_h = 0`) and artificially inflate `q`.

3. **Exact Four-Detector Definitions**
   - **Factor Detector**: Computes $q = 1 - \text{SSW}/\text{SST} \in [0, 1]$ and Wang et al. (2016) non-central $F$ `p_value` with non-centrality parameter $\lambda$.
   - **Interaction Detector**: Evaluates joint strata $X_1 \cap X_2$ and classifies all 5 canonical types (`nonlinear-weaken`, `uni-weaken`, `bi-enhance`, `independent`, `nonlinear-enhance`), flagging if joint stratification creates singleton strata.
   - **Risk Detector**: Computes per-stratum `count`, `mean`, `std (ddof=1)`, and pairwise **Welch's t-test** (unequal variances, Welch-Satterthwaite `df`) at `alpha`, with optional `--fdr` Benjamini-Hochberg adjusted p-values (`p_adjusted`).
   - **Ecological Detector**: Requires an explicit `--ecological-method` (`wang_ssw_ratio` default, or `gd_q_ratio`) and always reports `method`, `df1`, `df2`, `f_stat`, `p_value`, and `alpha` without silent two-sided doubling quirks.

4. **Publication Figures, Lineage & Reproducibility**
   - Writes atomic strict JSON (`allow_nan=False`) to `opgd_results.json` and `opgd_manifest.json` in `Zone-W`.
   - When `matplotlib` is installed and `--no-plot` is not set, renders a 3-panel headless Agg figure (`opgd_summary.png` at 300 DPI + `opgd_summary.svg`): (a) Factor `q` bars with significance stars and optimal `(method, K)`, (b) Optimal discretization `q(method, K)` curve, and (c) Upper-triangular Interaction Detector heatmap with `NE`/`BE`/`IND`/`UW`/`NW` glyphs. Gracefully skips plotting with a warning if `matplotlib` is absent.
   - When `_eostage_common` is available, atomically writes `.eostage_lineage_sidecar.json` (`eostage.worker-lineage-sidecar.v1`) with SHA-256 digests for all inputs and outputs; falls back cleanly when run standalone.

## Known Limitations

- The Geodetector `q` statistic measures spatial stratified heterogeneity (association across strata), not causal intervention; collinear driving factors can both exhibit high `q` values and require domain-knowledge or VIF screening.
- Results are sensitive to the Modifiable Areal Unit Problem (MAUP): changing sampling grid spacing, study boundary, or raster resolution alters both optimal breaks and `q`.
- Pairwise interaction detection over finely stratified factors ($k_1 \times k_2$ joint strata) can produce sparse or singleton joint cells that inflate $q(X_1 \cap X_2)$; inspect `singleton_joint_strata` in the JSON output before interpreting `nonlinear-enhance`.
- Sampling dense multi-gigabyte rasters without subsampling can exceed local sandbox memory budgets; always honor `max_rows` with a fixed random seed.

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; OPGD runs completely offline on local tabular or raster-sampled datasets in `geo_compute`.
- **Out of scope**: Do not use for causal inference, for spatially non-stationary local regression coefficients (use `spatial-statistics` MGWR/GWR instead), or for modifying input files in `Zone-R`.
