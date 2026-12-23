# Publication Cartography, Interactive Artifacts & Local Handoff Standards

This card standardizes visual symbology, interactive exploration, reproducible scripts, and cloud-to-local delivery for EOStage Phase 2–3 Earth Engine outputs.

## 1. Perceptually Uniform & Colorblind-Friendly Palettes

Select ramps that preserve value perception in both color and grayscale print:

| Variable Type | Recommended Palette | Notes |
| --- | --- | --- |
| Sequential positive (NDVI, FVC, elevation, density) | `Viridis`, `Inferno`, `Blues`, `Terrain` | Avoid rainbow ramps that introduce artificial contour boundaries. |
| Diverging anomalies (dNDVI, dNBR, LST anomaly, delta VV) | `RdBu`, `BrBG`, `RdYlGn` | Center zero explicitly on the neutral midpoint. |
| Exploratory multi-band contrast | `Turbo` | Use only for continuous physical quantities with explicit min/max units. |
| Discrete land-cover or severity classes | Categorical legend with fixed class colors | **Never** render discrete class IDs with a continuous gradient or compute `.mean()` on class codes. |

## 2. Interactive Restyle, Pixel Probe & Multi-Temporal Animation

- **Dynamic restyle (`gee_restyle_layer`)**: Reuse the cached `expression_dag` to adjust palette, opacity, and 2%–98% stretch without re-running `reduceRegion`.
- **Cloud pixel probe (`gee_probe_pixel`)**: Query single-point physical band values, QA semantics, and optional multi-year time-series curves directly from visible cloud layers.
- **Multi-temporal animation & swipe**: Pair a locked baseline frame (pre-event or baseline year) on the left with animated time-series frames on the right across both 2D and 3D map canvases, and export timestamped GIF/MP4 animations with colorbar legends when requested.
- **Interactive charts**: Provide line/confidence-band plots, histograms, bar charts, and transition matrices with 300 DPI PNG, SVG, and CSV export.

## 3. Journal Figure Layout Checklist

When delivering publication-ready single-column (85 mm), double-column (175 mm), or multi-panel `(a) (b) (c)` comparison figures at **300 DPI or 600 DPI** (PNG / SVG / PDF):

1. Include an accurate latitude-aware metric scale bar, north arrow, and outer graticule ticks (`lon/lat`).
2. Label every colorbar with exact physical quantity and unit (for example `NDVI (unitless)`, `LST (deg C)`, `sigma0 (dB)`), or provide a discrete class legend with km2 shares.
3. State source collection IDs, compositing dates, pixel-level mask method, nominal scale, and CRS in the figure footnote.
4. Keep vector text and grid ticks sharp by overlaying SVG annotations onto high-resolution map snapshots.

## 4. Reproducible Scripts & Cloud-to-Local Handoff

- **Read-only provenance script (`reproducible_script`)**: Every declarative cloud analysis emits an equivalent read-only `earthengine-api` Python script (`ee.py`) documenting dataset IDs, cloud mask rules, radiometric scaling factors, and parameters for peer-review supplementary material.
- **Direct chunked download (`gee_chunked_download`)**: When `gee_export_preflight` marks a request `tile_safe` and `<= 64` chunks, fetch Float32 GeoTIFF or Cloud-Optimized GeoTIFF (COG) directly without requiring Google Drive, mount it in the local workspace, and optionally generate a QGIS `.qgs` project.
- **Oversized or `tile_unsafe` exports**: For `> 64` chunks or global-domain algorithms (such as `pca_rsei`, `connected_components`, or model training), refuse silent downsampling or local chunk stitching and route to guided external batch export or a smaller AOI.
