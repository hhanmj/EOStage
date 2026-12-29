---
name: eo-agent-capability-routing
description: 将自然语言遥感请求拆为可验证的步骤，按当前可用工具、数据语义和返回证据选择调用或降级。
license: Apache-2.0
---

## 核心输入与证据速查

| 输入 | 使用方式 |
|---|---|
| 任务或模型上下文 | 用于“这句话该走哪个工具”“怎样把分析接到助手”及多步遥感请求。提取研究区、时段、目标物理量、产物格式和运行位置；从会话或选择态读取已有参数，只对会改变结果的歧义提问。处理实际请求时以宿主当次提供的工具、输入约束和结果为准。 |

## 科学与工程红线

- 按数据依赖拆步，为每步写明所需能力、输入、返回对象和成功证据。区分检索影像、计算指数、导出栅格、验证落盘。算法知识卡可以提供计算方法；执行仍需有对应引擎、访问条件和可调用入口。当前只能检索时，可交付已找到的候选和后续计算所缺条件。
- 可替代路径要核对产品级别、波段、缩放、掩膜、单位与网格；输出语义改变时先说明差异。失败时保留已完成步骤和中间标识。预览 URL、任务提交回执和经读取的本地文件代表不同进度。
- 答复用户时列出当前已完成、可执行的下一步、所缺条件和验证方式。对于设计请求交付调用契约，对于执行请求以真实工具结果更新进度。

**场景演练**　用户要下载某县 NDVI GeoTIFF，工具清单只有检索和下载原始影像。可选场景并验证红光、近红外和 QA 波段；将指数计算标为缺少执行入口，保留候选影像，不能报告 NDVI 文件已生成。

## 配方路由

| 要解决的问题 | 配方 |
|---|---|
| 逐步核对工具能力和上游产物 | [check-capability-prerequisites.md](references/check-capability-prerequisites.md) |

## Administrative boundary candidate selection

1. Use `admin_boundary_search` for place-name or exact administrative-code lookup. Treat its `candidates` as discoveries, not as a bound AOI.
2. If `selection_required` is `true`, call `ask_user_question` and put each candidate's exact `admin_code` in the option `value`. Show the candidate `display_name`, `level`, `provider`, and `source` so the user can disambiguate.
3. Only after the user's answer, pass the selected exact `admin_code` to `working_aoi_set`. Never guess a code, strip its provider prefix, or bind the first candidate without a user choice.
4. If `parent` is `null`, report the parent as unknown. Do not infer administrative hierarchy from display text.
5. A rejected or unverified code must not trigger another boundary lookup or cache write; call `admin_boundary_search` first and let the user choose when needed.

## Local raster metadata inspection

1. When the user's current message names one local raster file, call `local_raster_inspect` with an empty object. The host resolves the file from the message; never ask for or invent a path.
2. Report only the returned format, byte size, CRS status/value, width, height, band count, band data types, runtime status, and limitations.
3. If `crs.status` is `unknown`, say the CRS is unknown. If `crs.identifier_status` is `withheld`, say a CRS is declared but its identifier cannot be safely shown. If `runtime.status` is `unavailable`, say the native GIS runtime is unavailable; do not describe the file as having no CRS or zero bands.
4. Zero or multiple file paths, remote URLs, VRT, directories, symlinks/reparse points, corrupt files, and unsupported formats must fail without retrying through another tool.
5. This tool is metadata-only and read-only. It does not create outputs, tasks, caches, or converted files.

## Coordinate and CRS conversion

1. Use `coordinate_convert` only with explicit `format`, `source_crs`, `source_axis_order`, `target_crs`, `target_axis_order`, and `requested_precision_m`. Supported CRS values are `EPSG:4326` and `EPSG:4490`; supported formats are `dd` and `dms`.
2. Never infer GCJ-02, BD-09, a projected CRS, a UTM zone, an epoch, or a datum shift. Never strip an axis order or silently swap coordinates.
3. Same-CRS requests may return `identity_same_crs`; do not describe that as a datum transformation.
4. Cross-CRS conversion must return `method: "proj_crs_to_crs"`, `ballpark: false`, `epoch_used: false`, operation name/accuracy, PROJ version, runtime ID, runtime manifest hash, and operation area of use. Numeric output preserves the raw transform result; only `formatted` is rounded for display. Do not claim more precision than `operation_accuracy_m`.
5. `COORDINATE_CRS_UNAVAILABLE` means the runtime lacks a required CRS definition. `TRANSFORMATION_PARAMETERS_REQUIRED` means no non-ballpark operation met the requested precision or local parameters/grids are missing. `COORDINATE_ACCURACY_UNKNOWN` means PROJ did not publish operation accuracy. `GIS_RUNTIME_UNAVAILABLE` means the native runtime is unavailable. `COORDINATE_EPOCH_REQUIRED` means P0 cannot safely perform the operation. `COORDINATE_TRANSFORM_FAILED` means execution failed or returned invalid coordinates. Report these states directly; never substitute an identity result.

## GEE scientific negative guardrails

Before invoking any `gee_*` analysis, export, or `open_geodata_query` call dispatching into `gee_*`, verify these five hard boundaries (enforced deterministically in `guardrails.rs`; read-only `gee_script_inspect` is allowed through so its static linter can report all security and scientific findings):

1. **No unscaled Landsat C2 L2 DN (`GEE_UNSCALED_LANDSAT_DN`)**: Require `SR_B* * 0.0000275 - 0.2` and `ST_B10 * 0.00341802 + 149.0 - 273.15` before physical thresholds, indices, or LST.
2. **No scene-level cloud filter claimed as pixel masking (`GEE_SCENE_CLOUD_ONLY_MASK`)**: `CLOUDY_PIXEL_PERCENTAGE` alone only pre-filters scenes; require Cloud Score+ (`cs_cdf`) or `SCL` + `updateMask()`.
3. **No Sentinel-1 dB-domain linear averaging (`GEE_SAR_DB_LINEAR_AVERAGE`)**: Convert `COPERNICUS/S1_GRD` to linear power `10^(dB/10)` before averaging or mean speckle filtering, or use `COPERNICUS/S1_GRD_FLOAT`.
4. **No silent degradation or fabricated empty statistics (`GEE_EMPTY_OR_SILENT_DEGRADE`)**: Never silently enable `bestEffort` or fabricate metrics when `scene_count == 0`; report empty results honestly or disclose any parameter relaxation explicitly.
5. **No unbounded `getInfo()` or unnecessary Drive export (`GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT`)**: Block mapped/looped or large pixel-array `getInfo()`, and route `tile_safe` `<= 64`-chunk exports through direct `gee_chunked_download` (Float32 GeoTIFF) instead of forcing Google Drive.

## Known Limitations

- Capability routing inspects declared tool contracts and credential readiness, which cannot foresee transient upstream provider outages, rate limits, or per-scene archive gaps before execution.
- Natural-language prompts with ambiguous AOIs, mixed sensor levels, or implicit physical units still require explicit user clarification before committing compute or transfer jobs.
- Routing rules alone do not validate output raster quality; downstream deliverables must still pass `geo_inspect` and physical guardrail checks.

## Boundaries

- **Auth prerequisites**: No credentials are required; this is a planning and capability-matching procedure over the tools the host already exposes.
- **Out of scope**: Do not use for executing raster analysis, for downloading data, or for inventing tools and capabilities the host does not expose.
