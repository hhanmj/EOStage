---
name: vector-zonal-analysis
description: "Offline CRS-safe vector geometry operations, topology-checked spatial joins, and windowed raster-to-polygon zonal statistics with strict 0.0 vs NoData/NaN separation, automatic metric projection checks (PHY-CRS-001), categorical mode mode-switching (PHY-CRS-005), and lineage sidecar emission."
license: GPL-3.0-or-later
compatibility: Requires Python 3.9+ (stdlib + optional NumPy for core checks and JSON zonal stats; geopandas, shapely>=2.0, pyproj, and rasterio optional for GeoPackage/Shapefile/GeoTIFF I/O) inside geo_compute.
allowed-tools:
  - geo_inspect
  - geo_compute
  - skill_read
metadata:
  author: EOStage
  version: "1.0.0"
---

# Vector & Zonal Geospatial Analysis

Run offline CRS-safe vector buffering, area/length calculations, topology-validated spatial joins, and raster-to-polygon zonal statistics inside `geo_compute`.

## Trigger Conditions

Activate whenever a user wants to:
- Compute polygon areas, line lengths, or metric buffers safely without geographic-degree distortion (`EPSG:4326` / `CRS84`).
- Perform spatial joins between vector layers with invalid-geometry repair counts and join-cardinality diagnostics (`1:1`, `1:N`, `unmatched_left`).
- Summarize continuous or categorical raster layers inside polygon zones while strictly preserving valid physical `0.0` values and excluding `NoData`/`NaN`/`Inf`.

## Execution Protocol (`scripts/vector_zonal.py`)

In packaged EOStage builds, bundled skill scripts are embedded inside the application binary rather than unpacked on disk. To materialize and run `scripts/vector_zonal.py` atomically inside the offline `geo_compute` sandbox:
1. Call `skill_read` on `vector-zonal-analysis` for `scripts/vector_zonal.py`.
2. Call `geo_compute(workspace_id=..., script_rel_path="scripts/vector_zonal.py", script_content=<verbatim source from skill_read>, args=[...])`.
3. Write all deliverables into `Zone-W` (e.g., `Zone-W/zonal_run`):

```bash
# CRS-safe polygon zonal statistics (continuous raster)
python3 scripts/vector_zonal.py zonal \
  --zones Zone-R/basins.geojson \
  --raster Zone-R/subsidence_mm_yr.tif \
  --zone-id-field basin_id \
  --unit mm/yr \
  --out-dir Zone-W/zonal_run

# Categorical land-cover zonal proportions (PHY-CRS-005 mode/proportion stats)
python3 scripts/vector_zonal.py zonal \
  --zones Zone-R/basins.geojson \
  --raster Zone-R/landcover_class.tif \
  --categorical \
  --out-dir Zone-W/zonal_cat

# Metric buffer with automatic projection guard (refuses degree CRS unless --auto-reproject)
python3 scripts/vector_zonal.py buffer \
  --input Zone-R/faults.geojson \
  --distance-m 500 \
  --auto-reproject \
  --out-dir Zone-W/buffer_run

# Topology-checked spatial join
python3 scripts/vector_zonal.py sjoin \
  --left Zone-R/stations.geojson \
  --right Zone-R/districts.geojson \
  --predicate intersects \
  --repair-invalid \
  --out-dir Zone-W/sjoin_run
```

## Scientific & Statistical Guardrails

1. **Metric CRS Guard (`PHY-CRS-001` & `PHY-CRS-003`)**
   - Rejects missing/empty CRS definitions on geospatial inputs and outputs.
   - Blocks metric operations (`area`, `length`, `buffer`, `distance`) on geographic degree CRS (`EPSG:4326`, `EPSG:4269`, `EPSG:4490`, `CRS84`, or degree-unit definitions).
   - With `--auto-reproject`, deterministically selects UTM (`EPSG:326xx`/`327xx`), Polar Stereographic (`EPSG:3413` for `lat >= 84`, `EPSG:3031` for `lat <= -80`), or equal-area (`EPSG:6933` for `lon_span > 12 deg`), matching EOStage physics rules.

2. **Strict `0.0` vs `NoData`/`NaN` Separation (`PHY-OPT-002` & `PHY-OPT-003`)**
   - Explicit `nodata`, `NaN`, and `±Inf` values are masked out before computing `count`, `valid_fraction`, `mean`, `std`, `median`, `p5`, `p95`, `min`, `max`, and `sum`.
   - Physical `0.0` (e.g., zero deformation or zero rainfall) is **always preserved** as a valid sample and reported separately via `zero_count`.
   - Zones with zero valid pixels return `null` statistics and `status: "all_nodata"` rather than silent `0.0`.

3. **Categorical Raster Mode Guard (`PHY-CRS-005`)**
   - When `--categorical` is enabled, continuous moments (`mean`, `std`, `sum`) are suppressed and replaced by `mode`, `class_counts`, and `class_fractions`.

4. **Topology & Join Cardinality Diagnostics**
   - Reports invalid geometry counts before and after optional `make_valid` repair.
   - Emits `join_cardinality` counts (`unmatched_left`, `one_to_one`, `one_to_many`, `row_expansion_ratio`) to catch silent many-to-many multiplication.

5. **Offline & Provenance Contract**
   - Runs strictly offline (`PROJ_NETWORK=OFF`; rejects `/vsi*` and remote URLs).
   - Emits structured JSON outputs, optional CSV/GeoPackage/GeoJSON artifacts, and `.eostage_lineage_sidecar.json` (delegating to `_eostage_common.LineageRecorder` when present on `PYTHONPATH`, with standalone stdlib fallback otherwise).

## Known Limitations

- Pure-stdlib GeoJSON point-in-polygon and metric CRS checks work without optional GIS libraries; reading/writing GeoPackage, Shapefile, arbitrary CRS transforms, or GeoTIFF rasters requires `geopandas`, `shapely>=2.0`, `pyproj`, and `rasterio` in the active compute environment.
- Planar UTM/equal-area projection introduces minor area/distance distortion near zone edges or across extreme continental extents; choose a regional equal-area projection for continental budgets.
- Windowed raster masking assumes polygon extents fit comfortably in memory after chunking; very complex multi-part polygons may benefit from simplifying or splitting by watershed tile.

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; all operations execute strictly offline on local staged inputs in `Zone-R`.
- **Out of scope**: Do not use for remote STAC/WFS/PostGIS queries, modifying input files in `Zone-R`, or computing continuous averages over categorical class codes.
