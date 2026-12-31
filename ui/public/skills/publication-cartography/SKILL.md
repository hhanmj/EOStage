---
name: publication-cartography
description: "Offline Nature/GRL/RSE-grade scientific cartography and plotting engine with exact journal column presets, perceptually uniform colormaps (banning rainbow/jet), neutral gray NoData legend patches, projected-CRS-only metric scalebars, uncertainty ribbons, headless Agg PNG/SVG export, and lineage sidecar emission."
license: GPL-3.0-or-later
compatibility: Requires Python 3.9+ (stdlib core validates journal presets, colormaps, CRS scalebar guards, and metadata; matplotlib optional for Agg PNG/SVG rendering; cmcrameri optional for Crameri scientific ramps) inside geo_compute.
allowed-tools:
  - geo_inspect
  - geo_compute
  - skill_read
metadata:
  author: EOStage
  version: "1.0.0"
---

# Publication Cartography & Scientific Plotting

Render Nature, GRL, and RSE-compliant figures completely offline inside `geo_compute` with exact physical dimensions, perceptually uniform colorblind-safe colormaps, projected-CRS metric scalebars, and vector-editable SVG/PDF export.

## Trigger Conditions

Activate whenever a user wants to:
- Create publication-ready geospatial maps, deformation fields, spectral change figures, or uncertainty-banded time series at exact Nature (`89`/`120`/`183 mm`) or GRL (`85`/`170 mm`) widths.
- Enforce perceptually uniform colormaps (`cmcrameri`, `viridis`, `cividis`, `plasma`, `RdBu_r`, `coolwarm`) while blocking `jet`, `rainbow`, and other perceptually distorted ramps.
- Apply `references/nature_grl.mplstyle` with headless Agg rendering and record full figure metadata alongside `.eostage_lineage_sidecar.json`.

## Execution Protocol (`scripts/pub_carto.py`)

In packaged EOStage builds, bundled skill scripts are embedded inside the application binary rather than unpacked on disk. To materialize and run `scripts/pub_carto.py` atomically inside the offline `geo_compute` sandbox:
1. Call `skill_read` on `publication-cartography` for `scripts/pub_carto.py` (and `references/nature_grl.mplstyle`).
2. Call `geo_compute(workspace_id=..., script_rel_path="scripts/pub_carto.py", script_content=<verbatim source from skill_read>, args=[...])`.
3. Write all deliverables into `Zone-W` (e.g., `Zone-W/figure_run`):

```bash
# Render a signed deformation/change map from a JSON/CSV grid or NumPy array
python3 scripts/pub_carto.py map \
  --input Zone-R/velocity_grid.json \
  --preset nature_double \
  --cmap RdBu_r \
  --diverging \
  --crs EPSG:32650 \
  --pixel-size-m 30 \
  --unit "mm/yr" \
  --title "LOS Velocity" \
  --out-dir Zone-W/figure_run

# Render a time series with 95% confidence ribbon / error bars
python3 scripts/pub_carto.py timeseries \
  --input Zone-R/gnss_timeseries.csv \
  --x-col decimal_year \
  --y-col disp_mm \
  --err-col sigma_mm \
  --preset nature_single \
  --ylabel "Displacement (mm)" \
  --out-dir Zone-W/ts_figure
```

## Scientific & Cartographic Guardrails

1. **Perceptually Uniform Colormaps Only**
   - Approved defaults: `viridis`, `cividis`, `plasma`, `inferno`, `magma`, `RdBu_r`, `coolwarm`, `BrBG`, `PuOr`, plus `cmcrameri` (`cmc.vik`, `cmc.roma`, `cmc.batlow`, `cmc.lipari`, `cmc.bamako`, `cmc.devon`) when installed.
   - Explicitly **rejects** `jet`, `rainbow`, `hsv`, `gist_rainbow`, `nipy_spectral`, `spectral`, and `turbo` (unless `--allow-legacy-cmap` is set for historical reproduction).

2. **Exact Journal Physical Layout (`references/nature_grl.mplstyle`)**
   - `nature_single`: `89 mm` (`3.504 in`)
   - `nature_1p5`: `120 mm` (`4.724 in`)
   - `nature_double`: `183 mm` (`7.205 in`)
   - `grl_single`: `85 mm` (`3.346 in`)
   - `grl_double`: `170 mm` (`6.693 in`)
   - Offline-safe sans-serif stack (`DejaVu Sans`, `Arial`, `Helvetica`, `Liberation Sans`), `pdf.fonttype = 42`, `svg.fonttype = none`, headless `Agg` backend only.

3. **Projected-CRS-Only Metric Scalebar (`PHY-CRS-001`)**
   - Refuses to draw a metric scalebar on geographic degree CRS (`EPSG:4326`, `CRS84`, etc.).
   - Automatically selects clean rounded scalebar lengths (`100 m`, `500 m`, `1 km`, `5 km`, `10 km`, etc.) targeting ~20-25% of map width.

4. **Honest `NoData` & Uncertainty Representation**
   - Renders `NoData`/`NaN` pixels in neutral gray (`#D9D9D9`) with an explicit legend patch — never mapped to the colormap minimum or zero color.
   - Supports symmetric `TwoSlopeNorm(vcenter=0)` for diverging deformation/change fields and first-class error bars / shaded CI ribbons.

5. **Offline & Provenance Contract**
   - Zero network font or basemap downloads.
   - Emits `<stem>.png` (300 DPI), `<stem>.svg`, `<stem>_figure_meta.json`, and `.eostage_lineage_sidecar.json`.

## Known Limitations

- Rendering `.png` and `.svg` output files requires `matplotlib` in the active compute environment; preset validation, colormap auditing, scalebar geometry, and figure metadata generation work with stdlib alone.
- `cmcrameri` colormaps are used automatically when installed and fall back cleanly to built-in Matplotlib perceptually uniform equivalents (`viridis` / `RdBu_r`) when absent.
- Complex cartographic coastlines or shaded-relief basemaps require locally staged Natural Earth / DEM files in `Zone-R` (`cartopy` optional).

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; executes strictly offline using local fonts and staged data in `Zone-R`.
- **Out of scope**: Do not fetch online web basemap tiles, download fonts at runtime, or draw metric scalebars on unprojected degree axes.
