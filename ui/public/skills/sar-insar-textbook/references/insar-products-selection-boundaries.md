# InSAR Derived Products vs. On-Demand Processing Selection Boundaries

Use this guide whenever advising on official InSAR / ground-motion products vs. raw SLC interferometric workflows or selecting auxiliary DEMs.

## 1. Raw Stacks & On-Demand Interferograms vs. Pre-Inverted Displacement Products

Do **not** treat all open InSAR catalog datasets as interchangeable inputs for SBAS/MintPy inversion:

| Product / Service | Processing Stage | Spatial Coverage & Cadence | Physical Coordinates & Critical Guardrails |
|---|---|---|---|
| **Sentinel-1 IW `SLC` / `SLC-BURST`** | Raw L1 complex radar | Global, 6 / 12 d | Requires coregistration, interferogram formation, ESD, unwrapping, and orbit/DEM prerequisites before inversion. |
| **ASF HyP3** | **On-demand cloud computation** (NOT a pre-computed archive) | User-triggered (`GAMMA` ISCE-like) | Free/Basic outputs **expire after 14 days**, and submitted HyP3 jobs are publicly discoverable. Plan download/archival promptly. |
| **COMET-LiCSAR** | Pre-produced unwrapped GeoTIFF stack (`*.geo.unw.tif` + `*.geo.cc.tif`) | Tectonic belts & priority frames | Already unwrapped on discrete LiCSAR frames; ingest directly into LiCSBAS or MintPy without re-running raw SLC interferogram formation. |
| **ARIA S1 GUNW** | Permanent archived NetCDF4 unwrapped interferograms (`S1-GUNW-*.nc`) | Global curated tracks | Mind mixed layer resolutions: primary unwrapped/coherence layers (~90 m) vs. ionosphere (~1 km), solid Earth tides ($0.1^\circ$), and HRRR troposphere ($0.05^\circ$). |
| **OPERA DISP-S1** | **Level-3 pre-inverted LOS displacement time series** (`OPERA_L3_DISP-S1_*.h5` / `.nc` / Zarr) | North America & surroundings, 30 m | **Already inverted** line-of-sight (LOS) surface displacement time series. Do **not** re-run SBAS time-series inversion on DISP-S1. |
| **EGMS** (European Ground Motion Service) | Annual pan-European PSI/DS displacement (`EGMS_L2a_*`, `EGMS_L2b_*`, `EGMS_L3_*`) | Europe, annual updates | **L2A Basic** is valid **only relative to its local processing unit** — never mosaic or compare L2A values across separate units/regions. Use GNSS-calibrated **L2B Calibrated** for cross-region comparison; use **L3 Ortho** (100 m, `EPSG:3035`) directly when pre-decomposed **vertical + east-west** horizontal components are needed. |

### 1.1 ASF Burst to SAFE Local-Processor Boundary

ASF `SLC-BURST` downloads are immutable `primary` GeoTIFF plus `metadata` XML dual assets, not standard ESA SAFE directories. ISCE2, GAMMA, GMTSAR, and SNAP require conversion to SAFE before local processing, and their annotation requirements differ; follow `references/asf-burst-safe-compatibility.md` for non-destructive `local2safe` conversion, then perform the three-way range-width check, atomic `os.replace` XML patch, and GMTSAR `sliceList` normalization only on the generated `*.SAFE/measurement/*.tiff` and `*.SAFE/annotation/*.xml` before local processor execution. Users who want ready-to-invert interferograms or MintPy time series should use ASF HyP3 Cloud (`INSAR_ISCE_BURST` / `INSAR_ISCE_MULTI_BURST`) rather than maintain a local processor stack.

## 2. High-Latitude & Epoch Auxiliary DEM Boundaries

- **SRTMGL1 / NASADEM Latitude & Epoch Ceiling**: Coverage is strictly limited to **$60^\circ\text{N}$ to $56^\circ\text{S}$** and represents year-2000 topography.
- **High-Latitude Rule**: For Scandinavia, Alaska, Canada, Siberia, Patagonia south of $56^\circ\text{S}$, or areas with significant post-2000 topographic change (open-pit mines, landslides, volcanic edifices, glaciers), do **not** plan SRTM/NASADEM — switch to **Copernicus DEM GLO-30** (`EGM2008`) or **ALOS AW3D30**, and convert orthometric heights to WGS84 ellipsoid via `dem-datum-conversion`.

## 3. Line-of-Sight (LOS) Physical Semantics

- Single-track InSAR measures projection along the radar Line-of-Sight vector ($\vec{u}_{\text{LOS}}$), **not pure vertical subsidence**.
- Over strike-slip faults, rotational landslides, or steep slopes where horizontal velocity is comparable to or larger than vertical velocity, never label single-track LOS velocity as "vertical subsidence". Require joint **Ascending + Descending** decomposition (with north-south sensitivity caveat) or external GNSS constraints.
