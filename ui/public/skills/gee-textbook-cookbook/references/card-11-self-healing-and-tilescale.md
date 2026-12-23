# Self-Healing Earth Engine Execution & `tileScale` Escalation

EOStage Phase 2–3 wraps Earth Engine REST v1 computation and chunked raster downloads in a deterministic self-healing state machine so transient memory limits, timeouts, narrow empty collections, and HTTP 429 throttling recover transparently without silently altering scientific resolution.

## 1. Error Classification & Deterministic Recovery Ladder

| Error Class | Signature | Recovery Ladder | Provenance Record (`healing_log`) |
| --- | --- | --- | --- |
| `MemoryLimit` | `User memory limit exceeded`, `Computed value is too large` | 1. Preserve native `scale_m`, escalate `tileScale` (`1 -> 2 -> 4 -> 8 -> 16`).<br>2. If `tileScale=16` still overflows, execute quadtree spatial chunked reduction (`2x2` or `4x4` sub-boxes merged via `Reducer.count`-weighted mean).<br>3. Use `bestEffort: true` only when the user explicitly approved exploratory downsampling. | `escalate_tile_scale` or `spatial_chunked_reduce` |
| `Timeout` | `Computation timed out`, `Deadline exceeded`, HTTP 504 | Reduce batch concurrency (`4 -> 2`), extend per-request timeout (`60s -> 120s`), escalate `tileScale`, or cap redundant cloudy scenes when `> 80` scenes match (disclosing kept vs dropped counts). | `limit_cloudy_scenes` or `escalate_tile_scale` |
| `EmptyCollection` | `GEE_EMPTY_COLLECTION`, empty `Collection.first()` | 1. Check `known_asset_spatial_bounds` first (never retry out-of-bounds regional assets such as CLCD outside mainland China).<br>2. If scenes exist before cloud filtering, relax `max_cloud` (`20% -> 40% -> 65% -> 85%`) with pixel-level Cloud Score+ masking.<br>3. If zero raw scenes match, symmetrically expand date window (`+-7d -> +-15d -> +-30d`).<br>4. If still empty, return an honest empty result and suggest sensor alternatives (for example `COPERNICUS/S1_GRD` during persistent cloud cover). | `relax_cloud_threshold` or `expand_date_window` |
| `RateLimit` | HTTP 429, `Too Many Requests` | Adaptive token bucket halves chunk concurrency (`16 -> 8 -> 4 -> 2 -> 1`) with exponential backoff plus jitter (`1.5s -> 3s -> 6s -> 12s`, max 4 retries) instead of aborting the whole mosaic. | `throttle_concurrency` |
| `CrsScaleMismatch` | `Projection mismatch`, `Geometry has no CRS` | Bind geometries explicitly to `EPSG:4326` (`geodesic: false`) and pass target `crs` and `scale_m` once at the top-level reduction/export node rather than inserting intermediate `.reproject()` calls. | `harmonize_crs_scale` |

## 2. Hard Prohibitions During Recovery

- **Never fabricate or zero-fill statistics** when `scene_count == 0`.
- **Never silently downsample** requested `scale_m` to hide a memory limit error.
- **Never bypass the search circuit breaker** by looping indefinitely on deterministic empty collections (such as out-of-bounds regional datasets or unprompted land Sentinel-1 `HH` requests).

## 3. Community 150 EECU-Hours/Month Quota Communication

Before launching large cloud reductions, report the pre-job EECU estimate alongside the local usage ledger status (Community baseline: **150 EECU-hours/month**):

- `< 180 EECU-s` (`< 0.05 h`): proceed directly with concise cost logging.
- `180-1800 EECU-s` (`0.05-0.5 h`) or `>= 70%` monthly usage: display the warning budget bar and allow user execution.
- `> 1800 EECU-s` (`> 0.5 h`) or `>= 85%` monthly usage: require explicit confirmation before execution and offer reduced AOI, shorter date range, or coarser `scale_m` alternatives.

Always distinguish **estimated ledger totals** from live Google Cloud billing dashboards, and never invent remaining quota numbers.
