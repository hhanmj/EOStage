---
name: uncertainty-and-units
description: "SI unit discipline, analytical and Monte Carlo error propagation for geospatial/InSAR calculations, and an offline Nature/GRL-style publication matplotlib template (references/publication.mplstyle) for geo_compute figures."
license: GPL-3.0-or-later
compatibility: Works offline in geo_compute with Python 3.10+, NumPy, and Matplotlib (optional Pint/SciPy); zero external font downloads required.
allowed-tools:
  - geo_compute
  - workspace_fs
metadata:
  author: EOStage
  version: "1.0.0"
---

# Uncertainty, SI Units & Publication Style

Enforce strict physical unit consistency, honest error propagation, and offline publication-grade figure styling across EOStage `geo_compute` scripts and scientific deliverables.

## Trigger Conditions

Activate whenever a workflow:
- Converts physical units (Kelvin/Celsius, degrees/radians, mm/yr vs m/yr, linear SAR intensity vs `dB`, Pa vs hPa) or combines multi-sensor quantities.
- Computes derived geophysical metrics requiring uncertainty bars or confidence intervals (InSAR LOS-to-vertical velocity, volume change, spectral index differences, regression slopes).
- Renders publication figures with Matplotlib/Cartopy for journal manuscripts or technical reports.

## 1. SI Unit & Dimensional Discipline

- **Explicit Units Everywhere**: Every script variable, CSV column header, JSON manifest field, and figure colorbar/axis label MUST declare its physical unit (e.g., `velocity_los_mm_yr`, `elevation_m_wgs84`, `t2m_K`, `incidence_deg`).
- **Affine Temperature Offset Trap**: Never multiply or scale Celsius directly in radiative/thermodynamic equations. Convert absolute temperature to Kelvin (`T_K = T_C + 273.15`) while noting that temperature *differences* satisfy `dT_K == dT_C`.
- **Angle Units**: Convert degrees to radians explicitly (`np.deg2rad(theta_deg)`) before every trigonometric call (`sin`, `cos`, `tan`). Never pass raw degree arrays into NumPy trig functions.
- **SAR Logarithmic vs Linear Domain**:
  - `sigma_db = 10 * log10(sigma_lin)` and `sigma_lin = 10**(sigma_db / 10)`.
  - Never add, average, or linearly propagate Gaussian standard errors directly in `dB` when physical noise is multiplicative in linear intensity; propagate via the exact derivative `d(sigma_db)/d(sigma_lin) = 10 / (ln(10) * sigma_lin)` or Monte Carlo in linear power space.

## 2. Analytical vs Monte Carlo Error Propagation

Choose the propagation method by linearity and correlation structure:

1. **Analytical First-Order Propagation (Linear / Mildly Nonlinear Models)**
   - For $y = f(x_1, \dots, x_k)$ with covariance matrix $\Sigma_x$:
     $$\sigma_y^2 \approx J \, \Sigma_x \, J^T$$
   - Include off-diagonal covariance terms whenever inputs share common noise (e.g., InSAR ascending/descending atmospheric residuals or correlated DEM slope errors).
   - **InSAR LOS-to-Vertical Decomposition Check**:
     - Projecting single-track LOS velocity to vertical ($v_U \approx v_{\text{LOS}} / \cos\theta$) amplifies formal uncertainty by $1 / \cos\theta$ ($\sigma_{v_U} = \sigma_{v_{\text{LOS}}} / \cos\theta$) **only under the assumption of zero horizontal motion**. Always state that unmodeled East-West motion biases single-track vertical projections by $\tan\theta \cdot v_E$.

2. **Monte Carlo Propagation (Nonlinear Ratios, Thresholds, or Truncated Domains)**
   - Use for ratios (`NDVI`, `NDWI`), logarithmic transforms (`dB`), Fisher-Jenks/threshold areas, or coherence-to-phase Cramér-Rao bounds.
   - Always fix the random seed (`rng = np.random.default_rng(42)`), run at least `N = 10_000` draws (or verify convergence of median and 95% interval), and report median + `[P2.5, P97.5]` alongside `mean +/- 1sigma`.

3. **Honest Reporting & Significant Figures**
   - Match decimal precision of the reported estimate to the leading 1–2 significant digits of its uncertainty (e.g., `-14.2 +/- 1.8 mm/yr`, never `-14.238471 +/- 1.8123 mm/yr`).
   - Clearly separate **formal statistical uncertainty** (e.g., MintPy `vstd`, regression standard error) from **unmodeled systematic error** (orbital ramps, stratified troposphere, reference-point drift, vertical datum mismatch).

## 3. Offline Publication Matplotlib Template

Load the bundled offline style sheet `references/publication.mplstyle` inside `geo_compute` before plotting:

```python
import matplotlib.pyplot as plt

plt.style.use("references/publication.mplstyle")
# Single-column Nature/GRL width: 89 mm (3.50 in); double-column: 183 mm (7.20 in)
fig, ax = plt.subplots(figsize=(3.50, 2.60))
```

Style guarantees:
- Offline-safe sans-serif fallback stack (`DejaVu Sans`, `Arial`, `Helvetica`) with zero network font requests.
- Vector-friendly TrueType embedding (`pdf.fonttype = 42`, `ps.fonttype = 42`, `svg.fonttype = none`) so journal editors can edit labels cleanly.
- Outward ticks, removed top/right spines, crisp 0.6–0.8 pt line weights, 7–9 pt publication typography, and a colorblind-safe Okabe-Ito/Crameri-compatible line cycle.
- Always pair signed scientific rasters with zero-anchored diverging Crameri colormaps (`roma`, `vik`) and explicit physical unit colorbar labels.

## Known Limitations

- First-order analytical error propagation underestimates uncertainty and ignores skewness when relative errors exceed ~20% or when functions are strongly nonlinear (e.g., division near zero or `log10`).
- Assuming independent inputs ($\text{Cov}(x_i, x_j) = 0$) underestimates spatial-average uncertainty in remote sensing because adjacent pixels are strongly spatially autocorrelated; use effective sample size $N_{\text{eff}}$ or variogram-based error integration for areal totals.
- `publication.mplstyle` uses `DejaVu Sans` as its guaranteed offline fallback; strict journal submission proofs requesting proprietary fonts (e.g., Helvetica Neue) may require final font substitution in vector post-processing.

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; unit checks, error propagation, and `.mplstyle` rendering execute fully offline in `geo_compute`.
- **Out of scope**: Do not use for full Bayesian hierarchical MCMC modeling, for formal legal metrology certification, or for downloading remote font packs at runtime.
