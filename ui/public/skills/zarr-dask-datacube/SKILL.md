---
name: zarr-dask-datacube
description: "Chunk-aware Zarr v2/v3, Xarray, and Dask earth-observation datacube protocol for sandboxed geo_compute: metadata inspection before compute, chunk-axis alignment, bounded memory and thread configuration, explicit rechunking, and streaming Zone-W outputs."
license: GPL-3.0-or-later
compatibility: Requires Python 3.10+ with xarray, zarr, and dask in the local or remote geo_compute environment.
allowed-tools:
  - geo_inspect
  - geo_compute
  - workspace_fs
metadata:
  author: EOStage
  version: "1.0.0"
---

# Zarr & Dask EO Datacube Protocol

Analyze multi-temporal Earth-observation datacubes (e.g., local Zarr v2/v3 stores, Sentinel/NISAR stacks, ERA5/climate archives) safely inside sandboxed `geo_compute` without triggering out-of-memory crashes or catastrophic chunk-read amplification.

## Trigger Conditions

Activate whenever a user or script:
- Opens a `.zarr` store, consolidated Zarr directory, or multi-file NetCDF/GeoTIFF time series as an `xarray.Dataset` backed by `dask.array`.
- Performs temporal reductions (anomalies, trends, rolling windows, climatologies), spatial subsets, or rechunking on multi-gigabyte cubes.

## Core Chunk-Aware Execution Protocol

1. **Inspect Metadata Before Computing Anything**
   - Open lazily (`xr.open_zarr(store, chunks="auto")` or `chunks={}` to preserve native on-disk chunks) and print:
     - `dims`, `sizes`, `dtypes`, `chunks` (and Zarr v3 `shards` if present), `crs` / `grid_mapping`, and `encoding["_FillValue"]`.
     - Coordinate conventions: check whether longitude is `[0, 360)` vs `[-180, 180]` and whether latitude is ascending (`S -> N`) or descending (`N -> S`) before calling `.sel(lat=slice(...), lon=slice(...))`!
   - Never call `.load()`, `.compute()`, or `.values` on a full uncompressed cube without first estimating uncompressed RAM bytes (`nbytes / 1e9`).

2. **Prevent Chunk-Read Amplification**
   - Compute the **chunk footprint** of the planned slice before running:
     - Spatial slices on time-contiguous chunks `(time=1000, lat=16, lon=16)` are cheap for point time series, but expensive for single-timestep global maps.
     - Time-series extraction on global spatial chunks (e.g., `(time=4, lat=1801, lon=3600)`) reads the entire globe for every 4 timesteps — estimate total bytes read and either rechunk once to a Zone-W staging store or warn the user explicitly before running.
   - Target in-memory Dask chunk sizes of **10 MB to 100 MB** per chunk (`< 1 MB` creates huge task-graph overhead; `> 500 MB` risks worker OOM).

3. **Bounded Dask Configuration Inside Sandboxed `geo_compute`**
   - Always run Dask with explicit local bounds rather than spawning unbounded processes:
     ```python
     import dask
     import xarray as xr

     dask.config.set(scheduler="threads", num_workers=4)
     ds = xr.open_zarr(store_path, chunks={})
     ```
   - Prefer `scheduler="threads"` for NumPy/NetCDF/Zarr I/O and array math (avoiding process-spawn memory duplication inside desktop sandboxes).
   - Subset spatially and temporally **before** rechunking or applying reductions:
     ```python
     sub = ds.sel(time=slice("2020-01-01", "2024-12-31"), lat=slice(lat_start, lat_end), lon=slice(lon_min, lon_max))
     rechunked = sub.chunk({"time": -1, "lat": 64, "lon": 64})
     ```

4. **Strict `NoData`, Fill Values & Zarr v2/v3 Compatibility**
   - Never replace missing values with `0.0` (`fillna(0)` is forbidden on physical variables). Keep `np.nan` in floating-point arrays and set explicit `_FillValue` / `nodata` when exporting GeoTIFF or Zarr outputs to `Zone-W`.
   - For Zarr v3 (`zarr >= 3.0`), avoid relying on deprecated v2-only `.zmetadata` assumptions; pass explicit `zarr_format=2` or `zarr_format=3` when writing new stores so downstream readers know the exact format.
   - Write large results streaming directly to disk (`to_zarr(out_path, mode="w")` or block-wise GeoTIFF write via `rioxarray`) instead of materializing the full cube in memory.

## Deliverable & Verification Protocol

- Report: input store format (Zarr v2/v3), native chunk shape, subset dimensions, estimated uncompressed size, rechunked shape (if any), valid-data fraction, and output `Zone-W` artifact path with SHA-256.
- Verify the output file by re-opening lazily and confirming CRS, coordinate ordering, finite value range, and non-zero valid coverage.

## Known Limitations

- Local `geo_compute` runs with network access disabled (`PROJ_NETWORK=OFF`, no outbound sockets), so remote cloud Zarr URLs (`gs://`, `s3://`, `https://`) must be downloaded or staged beforehand or executed on an authorized remote compute target.
- Rechunking large cubes whose native chunk layout is orthogonal to the query axis still requires reading all intersecting source chunks and temporary disk space in `Zone-W`.
- `zarr-python` v2 and v3 have breaking API differences around `consolidated` metadata and codec specifications; scripts must check `zarr.__version__` before writing new archives.

## Boundaries

- **Auth prerequisites**: No credentials are required for local Zarr/NetCDF datacubes in `Zone-R`/`Zone-W`; remote cloud object stores require separate staging or remote target credentials outside the offline `geo_compute` sandbox.
- **Out of scope**: Do not use to manage distributed Kubernetes/Slurm Dask clusters, to bypass offline sandbox network isolation, or to replace EOStage's native HDF5 HTTP Range subsetting for NISAR RSLC archives.
