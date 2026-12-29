---
name: spatial-data-preflight
description: "Read-only pre-execution verification protocol using geo_inspect before running geo_compute writes or spatial workflows: CRS and axis-order checks, strict 0.0 vs NoData separation, scale/offset radiometry, SAR linear-vs-dB domain checks, AOI geometry validation, and Zone-R read-only immutability."
license: GPL-3.0-or-later
compatibility: Works offline with EOStage built-in geo_inspect and geo_compute primitives; no external network access required.
allowed-tools:
  - geo_inspect
  - geo_compute
  - workspace_fs
metadata:
  author: EOStage
  version: "1.0.0"
---

# Spatial Data Preflight Protocol

Run this read-only preflight protocol via `geo_inspect` before executing any `geo_compute` script that modifies, resamples, stacks, clips, or summarizes geospatial rasters, vectors, or tabular coordinates.

## Trigger Conditions

Activate whenever a workflow:
- Reads one or more local rasters (GeoTIFF, NetCDF, HDF5, Zarr) or vector layers (GeoPackage, GeoJSON, Shapefile, Parquet) mounted in `Zone-R` or stored in `Zone-W`.
- Combines multi-sensor or multi-epoch products (e.g., InSAR deformation + DEM + optical reflectance + land cover).
- Computes spatial gradients, areas, distances, zonal statistics, or spectral/SAR indices.

## Mandatory 6-Point Read-Only Preflight Checklist

1. **CRS & Axis-Order Integrity (Fail Closed on Missing CRS)**
   - Inspect explicit EPSG/WKT CRS, horizontal units (degrees vs meters), and axis order (Lon/Lat vs Lat/Lon).
   - **Never silently assume `EPSG:4326` (WGS84)** when CRS is missing, `None`, or empty. Stop and request authoritative CRS confirmation from the user.
   - Reject planar metric operations (slope, curvature, buffer in meters, area, variogram lag) on geographic degree coordinates until reprojected to an appropriate local projected or equal-area CRS.
   - Verify vertical datum alignment (ellipsoidal WGS84 vs EGM96/EGM2008 orthometric) before differencing DEMs or using a DEM for InSAR topographic phase removal.

2. **Strict `0.0 != NoData` Separation**
   - Record declared band `nodata`, `dtype`, `valid_fraction`, `min`, `max`, and finite-pixel counts.
   - Never substitute `0.0` for missing data or mask `0.0` as `NoData` unless `nodata == 0.0` is explicitly declared in metadata and scientifically valid for that variable. Zero elevation, zero displacement, and zero reflectance are physically valid observations.
   - Check integer storage masks (`uint8`/`uint16` fill codes such as `255` or `65535`) before casting to float.

3. **Sensor Radiometric Scale, Offset & Baseline Harmonization**
   - Check `scale_factor`, `add_offset`, and processing baseline metadata prior to computing indices or cross-date differences:
     - Landsat Collection 2 Level-2 SR: `SR = DN * 0.0000275 - 0.2`; ST (Kelvin): `ST = DN * 0.00341802 + 149.0`.
     - Sentinel-2 L2A across Processing Baseline 04.00 (2022-01-25): account for `BOA_ADD_OFFSET = -1000` before comparing pre-2022 and post-2022 reflectance.
   - Never mix unscaled DN values with physical reflectance or radiance across dates.

4. **SAR Physical Domain Check (Linear Power vs Decibel `dB`)**
   - Determine whether SAR backscatter rasters are stored in linear intensity (`sigma0`/`gamma0` positive linear) or logarithmic decibels (`10 * log10(linear)`).
   - Never compute spatial/temporal averages, speckle filters, or ratio indices directly in `dB` space; convert `dB` to linear power (`10**(db / 10)`), process, and convert back to `dB` only for visualization or reporting.
   - Keep ascending and descending orbits and distinct polarizations (`VV`, `VH`, `HH`, `HV`) separated unless performing explicit multi-geometry decomposition.

5. **AOI Intersection, Grid Alignment & Geometry Validity**
   - Confirm non-empty spatial intersection between the study AOI and every input layer in a common CRS before cropping or stacking.
   - Verify vector geometries are topologically valid (closed rings, zero self-intersections, explicit antimeridian handling).
   - For multi-raster stacking, check pixel resolution, origin alignment (`transform`), and resampling kernel: use `nearest` for categorical/QA masks and `bilinear`/`cubic` for continuous physical fields.

6. **Zone-R Read-Only Immutability**
   - Treat all mounted source directories (`Zone-R`) as strictly immutable. Never overwrite, patch headers in place, or write temporary `.aux.xml` / sidecar files into `Zone-R`.
   - Direct every derived raster, table, figure, and provenance receipt to `Zone-W` with deterministic filenames.

## Decision & Stop Criteria

- **Stop immediately** if: CRS is missing, AOI intersection is empty, `valid_fraction == 0.0`, vertical datums disagree on an elevation-difference task, or a script attempts to write into `Zone-R`.
- Emit a structured preflight summary table (`file`, `crs`, `units`, `dtype`, `nodata`, `valid_fraction`, `scale_offset_status`, `domain_notes`) before proceeding to `geo_compute`.

## Known Limitations

- Metadata headers in third-party or legacy GeoTIFF/Shapefile inputs may omit `scale_factor`, `add_offset`, or vertical datum tags, requiring user or mission-documentation verification beyond file-header inspection.
- `geo_inspect` summary statistics may sample overviews on very large rasters, so rare isolated NaN or sentinel spikes can still appear during full-resolution `geo_compute` reads.
- Preflight cannot infer whether an unlabelled local coordinate grid uses a local datum shift (e.g., CGCS2000 vs Beijing54) without explicit WKT/EPSG metadata.

## Boundaries

- **Auth prerequisites**: No credentials or network access are required; preflight inspection operates strictly read-only on local files via `geo_inspect`.
- **Out of scope**: Do not use to mutate files in `Zone-R`, to silently guess missing CRS definitions, or to download remote satellite archives.
