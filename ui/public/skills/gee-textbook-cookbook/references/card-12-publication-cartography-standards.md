# Publication Cartography, Visualization & Local Handoff Standards

This card standardizes visual symbology, reproducible provenance notes, and cloud-to-local raster delivery for Earth Engine analysis outputs.

## 1. Perceptually Uniform & Colorblind-Friendly Palettes

Select ramps that preserve value perception in both color and grayscale print:

| Variable Type | Recommended Palette | Notes |
| --- | --- | --- |
| Sequential positive (NDVI, FVC, elevation, density) | `Viridis`, `Inferno`, `Blues`, `Terrain` | Avoid rainbow ramps that introduce artificial contour boundaries. |
| Diverging anomalies (dNDVI, dNBR, LST anomaly, delta VV) | `RdBu`, `BrBG`, `RdYlGn` | Center zero explicitly on the neutral midpoint. |
| Exploratory multi-band contrast | `Turbo` | Use only for continuous physical quantities with explicit min/max units. |
| Discrete land-cover or severity classes | Categorical legend with fixed class colors | **Never** render discrete class IDs with a continuous gradient or compute `.mean()` on class codes. |

## 2. Visualization Stretch, Point Inspection & Time-Series Review

- **Explicit stretch & palette metadata**: Record `min`, `max`, `palette`, and percentile stretch basis (such as 2%–98%) alongside every exported preview or legend.
- **Point validation**: Spot-check representative pixels across land-cover types to confirm physical value ranges and QA masking before summarizing area means.
- **Consistent multi-temporal scales**: Lock identical color limits and legend units across pre/post or multi-year comparison frames so visual change reflects real signal rather than shifting stretches.
- **Tabular & figure summaries**: Report count, mean, standard deviation, and area shares with explicit units alongside plots or histograms.

## 3. Journal Figure Layout Checklist

When delivering publication-ready single-column (85 mm), double-column (175 mm), or multi-panel `(a) (b) (c)` comparison figures at **300 DPI or 600 DPI** (PNG / SVG / PDF):

1. Include an accurate latitude-aware metric scale bar, north arrow, and outer graticule ticks (`lon/lat`).
2. Label every colorbar with exact physical quantity and unit (for example `NDVI (unitless)`, `LST (deg C)`, `sigma0 (dB)`), or provide a discrete class legend with km2 shares.
3. State source collection IDs, compositing dates, pixel-level mask method, nominal scale, and CRS in the figure footnote.
4. Keep vector text and grid ticks sharp by overlaying SVG annotations onto high-resolution map snapshots.

## 4. Reproducible Provenance & Cloud-to-Local Handoff

- **Reproducible Python record**: When delivering a custom or verified Earth Engine workflow, include the exact dataset IDs, cloud mask rules, radiometric scaling factors, and parameters used (reviewed via `gee_script_inspect`).
- **Direct chunked download (`gee_chunked_download`)**: When `gee_export_preflight` marks a request `tile_safe` and `<= 64` chunks, download uncompressed Float32 GeoTIFF chunks stitched locally without requiring Google Drive, then use local GDAL/QGIS tools if COG conversion or layout styling is needed.
- **Oversized or `tile_unsafe` exports**: For `> 64` chunks or global-domain algorithms (such as `pca_rsei`, `connected_components`, or model training), refuse silent downsampling or local chunk stitching and route to guided external batch export or a smaller AOI.
