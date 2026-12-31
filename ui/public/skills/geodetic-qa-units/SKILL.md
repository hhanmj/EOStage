---
name: geodetic-qa-units
description: "Offline geodetic and physical QA validator: WGS84 ellipsoidal vs EGM2008/EGM96 geoid separation checks (PHY-VDATUM-001/002), InSAR LOS-to-Vertical and dual-track East-Up decomposition conditioning checks (PHY-SAR-001), cos(lat) pixel-area weighting correction (PHY-CRS-002), and SI unit normalization (rad to mm via lambda/(4*pi), m, mm/yr)."
license: GPL-3.0-or-later
compatibility: Requires Python 3.9+ (pure stdlib + optional NumPy; pyproj and rasterio optional for direct CRS/GeoTIFF inspection) inside geo_compute.
allowed-tools:
  - geo_inspect
  - geo_compute
  - skill_read
metadata:
  author: EOStage
  version: "1.0.0"
---

# Geodetic Reference Frames, Physical Units & QA Validation

Validate vertical datums, InSAR line-of-sight geometry, latitude-dependent pixel-area weighting, and physical unit conversions completely offline inside `geo_compute`, producing structured findings mapped 1:1 to EOStage `PHY-*` rule IDs.

## Trigger Conditions

Activate whenever a user wants to:
- Verify compatibility between WGS84 ellipsoidal heights (`EPSG:4979`) and EGM2008 (`EPSG:3855`) / EGM96 (`EPSG:5773`) orthometric DEM heights using `h = H + N`.
- Convert InSAR unwrapped phase (`rad`) to displacement (`mm`) using radar wavelength `lambda / (4 * pi)`, project single-track LOS to vertical with horizontal-bias sensitivity, or check dual-track ascending + descending 2D `(d_E, d_U)` conditioning.
- Correct spatial mean bias on geographic lat/lon grids (`EPSG:4326`) using `cos(lat)` pixel-area weighting (`PHY-CRS-002`) or detect dB vs linear-power arithmetic errors (`PHY-SAR-003`).

## Execution Protocol (`scripts/geodetic_qa.py`)

In packaged EOStage builds, bundled skill scripts are embedded inside the application binary rather than unpacked on disk. To materialize and run `scripts/geodetic_qa.py` atomically inside the offline `geo_compute` sandbox:
1. Call `skill_read` on `geodetic-qa-units` for `scripts/geodetic_qa.py`.
2. Call `geo_compute(workspace_id=..., script_rel_path="scripts/geodetic_qa.py", script_content=<verbatim source from skill_read>, args=[...])`.
3. Write all deliverables into `Zone-W` (e.g., `Zone-W/qa_run`):

```bash
# Audit a JSON geodetic specification and emit geodetic_qa_report.json
python3 scripts/geodetic_qa.py audit \
  --spec Zone-R/workflow_qa_spec.json \
  --out-dir Zone-W/qa_run

# Convert unwrapped phase (rad) to LOS displacement (mm) for C-band Sentinel-1
python3 scripts/geodetic_qa.py convert-phase \
  --rad 3.14159265 \
  --wavelength-m 0.05546576 \
  --direction toward_sensor
```

## Scientific & Geodetic Guardrails

1. **Vertical Datum Compatibility (`PHY-VDATUM-001` & `PHY-VDATUM-002`)**
   - Enforces the exact sign convention `h_ellipsoidal = H_orthometric + N_geoid` (`WGS84` vs `EGM2008` / `EGM96`).
   - Flags mixing ellipsoidal heights (e.g., GNSS / SAR orbit heights, `EPSG:4979`) with geoid-referenced DEMs (`EPSG:3855` / `EPSG:5773`) without explicit geoid-separation conversion.
   - Refuses `PROJ_NETWORK=ON` (`PHY-VDATUM-003`) so geoid grids are never fetched silently.

2. **InSAR LOS Geometry & 2D Decomposition (`PHY-SAR-001`)**
   - Single-track projection check: `d_U ≈ d_LOS / cos(theta)`, propagated uncertainty `sigma_U = sigma_LOS / cos(theta)`, and explicit horizontal-bias sensitivity bound `delta_d_U = -tan(theta) * cos(alpha) * d_E + tan(theta) * sin(alpha) * d_N`.
   - Dual-track Ascending + Descending 2D decomposition solves the `2x2` linear system `A * [d_E, d_U]^T = [d_LOS_a, d_LOS_d]^T`, reports matrix condition number `kappa(A)`, and blocks ill-conditioned geometry (`kappa > 20`) or naive LOS averaging.

3. **Latitude-Weighted Spatial Means (`PHY-CRS-002`)**
   - Computes normalized `cos(phi)` cell-area weights on geographic lat/lon grids and compares weighted vs unweighted means, flagging bias when `|lat|` is high or latitude span is wide.

4. **Unit Normalization & Radar Scale Check (`PHY-SAR-003`)**
   - Converts `rad -> mm` via `d_mm = (phase_rad * wavelength_m * 1000) / (4 * pi)` (with explicit sign convention), plus `m <-> mm`, `m/yr <-> mm/yr`, `cm/yr <-> mm/yr`, and `dB <-> linear_power`.
   - Rejects direct arithmetic averaging of logarithmic `dB` values instead of converting to linear power first.

5. **Offline & Provenance Contract**
   - Runs strictly offline with pure Python stdlib core.
   - Emits `geodetic_qa_report.json` and `.eostage_lineage_sidecar.json`.

## Known Limitations

- Verifying actual embedded PROJ geoid grid files (`us_nga_egm08_25.tif` / `us_nga_egm96_15.tif`) on disk requires `pyproj`; metadata sign and datum-mismatch checks run unconditionally in pure stdlib.
- Dual-track 2D `(d_E, d_U)` decomposition assumes negligible north-south displacement (`d_N = 0`); polar-orbiting SAR geometry is weakly sensitive to `d_N`.
- Spherical `cos(phi)` weighting is accurate to ~0.3% for global area budgets; use ellipsoidal authalic latitude weights when sub-permille geodetic precision is required.

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; executes strictly offline using local metadata and numeric specs in `Zone-R`.
- **Out of scope**: Do not enable `PROJ_NETWORK=ON`, download geoid grids at runtime, or modify input datasets in `Zone-R`.
