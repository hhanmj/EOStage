---
name: geodetector-opgd
description: "Clean-room pure NumPy/SciPy tabular and raster-sampled Optimal Parameter Geodetector (OPGD): optimal discretization (quantile, equal, natural breaks, sd) with single-sample stratum guard, factor detector q and non-central F p-value, interaction detector, Welch risk detector, explicit ecological detector, and JSON provenance manifest."
license: GPL-3.0-or-later
compatibility: Requires Python 3.9+ with NumPy (SciPy optional for fast CDF acceleration; pure-Python non-central F / t / F fallback included; rasterio optional for direct raster stack sampling) inside geo_compute.
allowed-tools:
  - geo_inspect
  - geo_compute
  - skill_read
metadata:
  author: EOStage
  version: "1.0.0"
---

# Optimal Parameter Geodetector (OPGD)

Quantify spatial stratified heterogeneity and multi-factor interactions (e.g., environmental, geological, and anthropogenic drivers of InSAR subsidence or landslide susceptibility) using a clean-room Optimal Parameter Geodetector implementation in `geo_compute`.

## Trigger Conditions

Activate whenever a user wants to:
- Rank spatial driving factors (`q` statistic and non-central `F` significance) from a CSV/GeoJSON attribute table or sampled multi-raster GeoTIFF stack.
- Optimize continuous-factor discretization across classification methods (`quantile`, `equal`, `natural`, `sd`) and class counts (`k = 3..8`) instead of choosing arbitrary breaks.
- Evaluate pairwise factor interactions (`nonlinear-enhance`, `bi-enhance`, `independent`, `uni-weaken`, `nonlinear-weaken`), stratum risk differences, and ecological dominance.

## Execution Protocol (`scripts/opgd_analysis.py`)

In packaged EOStage builds, bundled skill scripts are embedded inside the application binary rather than unpacked on disk. To materialize and run `scripts/opgd_analysis.py` atomically inside the offline `geo_compute` sandbox:
1. Call `skill_read` on `geodetector-opgd` for `scripts/opgd_analysis.py`.
2. Call `geo_compute(workspace_id=..., script_rel_path="scripts/opgd_analysis.py", script_content=<verbatim source from skill_read>, args=[...])` directly — `geo_compute` atomically writes the script into the active workspace's `Zone-W` `scripts/` directory and executes it offline.
3. Write all deliverables into `Zone-W` (e.g., `Zone-W/opgd_run` or `scratch/outputs/opgd_run`):

```bash
# Equivalent CLI arguments passed via geo_compute args=[...]
python3 scripts/opgd_analysis.py \
  --input Zone-R/subsidence_samples.csv \
  --target velocity_mm_yr \
  --factors elevation,slope,groundwater_drop,fault_dist \
  --discrete-factors lithology \
  --k-min 3 --k-max 8 \
  --min-stratum-size 2 \
  --ecological-method wang_ssw_ratio \
  --alpha 0.05 \
  --confirm-clean \
  --out-dir Zone-W/opgd_run
```

For multi-raster GeoTIFF stacks (requires `rasterio`), sample aligned rasters onto valid non-NoData grid/point coordinates first with `--raster-target` and `--raster-factors name=path,...` (running `spatial-data-preflight` first to verify CRS and `0.0 != NoData`).

## Scientific & Statistical Guardrails

1. **Pre-Flight Data Quality & Explicit Confirmation Gate**
   - Inspect missing rows, constant columns, high-cardinality discrete factors (`groups > N / 2`), and sample size (`min_rows = 30`, deterministic `seed = 42` cap `max_rows = 10000`).
   - If rows contain missing values or exceed `max_rows`, the script refuses to silently drop or subsample without `--confirm-clean`, printing a preflight quality report first.

2. **Single-Sample Stratum Guard (`min_stratum_size >= 2`)**
   - Any candidate discretization `(method, k)` producing a stratum with `n_h < min_stratum_size` is **strictly rejected**. Singleton strata have zero within-stratum variance (`SSW_h = 0`) and artificially inflate `q`.

3. **Exact Four-Detector Definitions**
   - **Factor Detector**: Computes $q = 1 - \text{SSW}/\text{SST} \in [0, 1]$ and Wang et al. (2016) non-central $F$ `p_value` with non-centrality parameter $\lambda$.
   - **Interaction Detector**: Evaluates joint strata $X_1 \cap X_2$ and classifies all 5 canonical types (`nonlinear-weaken`, `uni-weaken`, `bi-enhance`, `independent`, `nonlinear-enhance`), flagging if joint stratification creates singleton strata.
   - **Risk Detector**: Computes per-stratum `count`, `mean`, `std (ddof=1)`, and pairwise **Welch's t-test** (unequal variances, Welch-Satterthwaite `df`) at `alpha`.
   - **Ecological Detector**: Requires an explicit `--ecological-method` (`wang_ssw_ratio` default, or `gd_q_ratio`) and always reports `method`, `df1`, `df2`, `f_stat`, `p_value`, and `alpha` without silent two-sided doubling quirks.

4. **Lineage & Reproducibility**
   - Always emits `opgd_results.json` and `opgd_manifest.json` in `Zone-W` recording `input_sha256`, `seed`, raw vs analyzed row counts, discretization candidates, stratum counts, and library versions.

## Known Limitations

- The Geodetector `q` statistic measures spatial stratified heterogeneity (association across strata), not causal intervention; collinear driving factors can both exhibit high `q` values and require domain-knowledge or VIF screening.
- Results are sensitive to the Modifiable Areal Unit Problem (MAUP): changing sampling grid spacing, study boundary, or raster resolution alters both optimal breaks and `q`.
- Pairwise interaction detection over finely stratified factors ($k_1 \times k_2$ joint strata) can produce sparse or singleton joint cells that inflate $q(X_1 \cap X_2)$; inspect `singleton_joint_strata` in the JSON output before interpreting `nonlinear-enhance`.
- Sampling dense multi-gigabyte rasters without subsampling can exceed local sandbox memory budgets; always honor `max_rows` with a fixed random seed.

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; OPGD runs completely offline on local tabular or raster-sampled datasets in `geo_compute`.
- **Out of scope**: Do not use for causal inference, for spatially non-stationary local regression coefficients (use `spatial-statistics` MGWR/GWR instead), or for modifying input files in `Zone-R`.
