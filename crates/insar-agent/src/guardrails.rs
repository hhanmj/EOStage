//! Deterministic search guardrails, volatile-field fingerprinting, and
//! zero-result circuit breaker persisted across run checkpoints.
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Volatile identifiers and timestamps excluded from `Executor::record`
/// `summary_sha256` so repeated polls with changing request IDs or elapsed
/// milliseconds still produce a stable semantic fingerprint.
const VOLATILE_FINGERPRINT_KEYS: &[&str] = &[
    "request_id",
    "batch_id",
    "search_batch_id",
    "elapsed_ms",
    "duration_ms",
    "started_at",
    "updated_at",
    "created_at",
    "observed_at",
];

pub fn strip_volatile_fields(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(strip_volatile_fields).collect()),
        Value::Object(fields) => {
            let mut clean = Map::new();
            for (key, item) in fields {
                if VOLATILE_FINGERPRINT_KEYS.contains(&key.as_str()) {
                    continue;
                }
                clean.insert(key.clone(), strip_volatile_fields(item));
            }
            Value::Object(clean)
        }
        _ => value.clone(),
    }
}

pub fn is_sentinel1_resource(resource_id: &str) -> bool {
    // Tolerate `-`/`_`/`.` separator variants and case: `sentinel-1`, `sentinel_1`,
    // `sentinel1`, `s1_slc`, `science.sentinel-1.standard.v1`.
    let normalized = resource_id
        .trim()
        .to_ascii_lowercase()
        .replace(['_', ' ', '/'], "-");
    normalized.contains("sentinel-1")
        || normalized.contains("sentinel1")
        || normalized.starts_with("s1-")
        || normalized.starts_with("s1.")
}

/// Returns true when `[west, south, east, north]` lies inside a major
/// non-polar continental landmass (`[-55, 60]` latitude band) where Sentinel-1
/// acquires IW DV (`VV` / `VV+VH`) rather than polar/maritime `HH` / `HH+HV`.
pub fn is_continental_non_polar_land(bbox: [f64; 4]) -> bool {
    let [west, south, east, north] = bbox;
    if !west.is_finite()
        || !south.is_finite()
        || !east.is_finite()
        || !north.is_finite()
        || west > east
        || south > north
    {
        return false;
    }
    if south < -55.0 || north > 60.0 {
        return false;
    }
    let lon = 0.5 * (west + east);
    let lat = 0.5 * (south + north);
    // Mainland Asia (including all continental China provinces such as Sichuan)
    let mainland_asia = (60.0..=135.0).contains(&lon) && (18.0..=55.0).contains(&lat);
    // Continental Europe & Middle East
    let europe_me = (-9.5..=60.0).contains(&lon) && (30.0..=58.0).contains(&lat);
    // Continental Africa
    let africa = (-17.0..=51.0).contains(&lon) && (-35.0..=37.0).contains(&lat);
    // Continental North America (non-Arctic)
    let north_america = (-125.0..=-70.0).contains(&lon) && (25.0..=55.0).contains(&lat);
    // Continental South America (non-sub-Antarctic)
    let south_america = (-81.0..=-35.0).contains(&lon) && (-50.0..=12.0).contains(&lat);
    // Continental Australia
    let australia = (113.0..=153.5).contains(&lon) && (-39.5..=-11.0).contains(&lat);

    mainland_asia || europe_me || africa || north_america || south_america || australia
}

/// Detects whether the user explicitly asked for `HH` or `HH+HV` polarization
/// (with ASCII alphabetic word-boundary checks so words like `through` do not match).
pub fn user_explicitly_requested_hh(user_text: &str) -> bool {
    let lower = user_text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    for (idx, _) in lower.match_indices("hh") {
        let prev_alpha = idx > 0 && bytes[idx - 1].is_ascii_alphabetic();
        let end = idx + 2;
        let next_alpha = end < bytes.len() && bytes[end].is_ascii_alphabetic();
        if !prev_alpha && !next_alpha {
            return true;
        }
    }
    false
}

pub fn extract_polarizations(input: &Value) -> Vec<String> {
    let candidates = [
        input.pointer("/filters/polarizations"),
        input.pointer("/filters/sar/polarizations"),
        input.pointer("/sar/polarizations"),
        input.get("polarizations"),
    ];
    let mut out: Vec<String> = candidates
        .into_iter()
        .flatten()
        .find_map(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|pol| pol.trim().to_ascii_uppercase())
                .filter(|pol| !pol.is_empty())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

pub fn is_hh_only_polarizations(polarizations: &[String]) -> bool {
    !polarizations.is_empty()
        && polarizations
            .iter()
            .all(|pol| matches!(pol.as_str(), "HH" | "HH+HV" | "HV"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum S1PolarizationDecision {
    Allow,
    /// User explicitly asked for HH over continental non-polar land: allow one
    /// live verification search, then halt retries immediately if 0 scenes return.
    AllowOnceMarkDeterministic,
    /// Model selected HH/HH+HV on continental land without user asking for HH.
    RefuseUnpromptedLandHh,
}

pub fn evaluate_s1_land_polarization(
    resource_id: &str,
    aoi_bbox: Option<[f64; 4]>,
    input: &Value,
    user_text: &str,
) -> S1PolarizationDecision {
    if !is_sentinel1_resource(resource_id) {
        return S1PolarizationDecision::Allow;
    }
    let Some(bbox) = aoi_bbox else {
        return S1PolarizationDecision::Allow;
    };
    if !is_continental_non_polar_land(bbox) {
        return S1PolarizationDecision::Allow;
    }
    let pols = extract_polarizations(input);
    if !is_hh_only_polarizations(&pols) {
        return S1PolarizationDecision::Allow;
    }
    if user_explicitly_requested_hh(user_text) {
        S1PolarizationDecision::AllowOnceMarkDeterministic
    } else {
        S1PolarizationDecision::RefuseUnpromptedLandHh
    }
}

/// Semantic key for a `search_start` step, deliberately ignoring `time_range`
/// and `cloud_cover_max` tweaks so repeated date-window expansions hit the
/// same zero-result budget.
pub fn semantic_search_bucket_key(input: &Value, resolved_bbox: Option<[f64; 4]>) -> String {
    let resource_id = input
        .get("resource_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let bbox_part = resolved_bbox
        .or_else(|| bbox_from_input_aoi(input))
        .map(|[w, s, e, n]| format!("{w:.2},{s:.2},{e:.2},{n:.2}"))
        .unwrap_or_else(|| "aoi".to_owned());
    let pols = extract_polarizations(input).join("+");
    let beam_modes = [
        input.pointer("/filters/beam_modes"),
        input.pointer("/filters/sar/beam_modes"),
        input.pointer("/sar/beam_modes"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_array)
    .map(|arr| {
        let mut items: Vec<String> = arr
            .iter()
            .filter_map(Value::as_str)
            .map(|s| s.trim().to_ascii_uppercase())
            .collect();
        items.sort();
        items.dedup();
        items.join("+")
    })
    .unwrap_or_default();
    let direction = [
        input.pointer("/filters/flight_direction"),
        input.pointer("/filters/sar/flight_direction"),
        input.pointer("/sar/flight_direction"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_str)
    .unwrap_or("")
    .trim()
    .to_ascii_lowercase();
    format!("{resource_id}|{bbox_part}|{pols}|{beam_modes}|{direction}")
}

fn bbox_from_input_aoi(input: &Value) -> Option<[f64; 4]> {
    let aoi = input.get("aoi")?;
    if let Some(arr) = aoi.get("bbox").and_then(Value::as_array) {
        if arr.len() == 4 {
            return Some([
                arr[0].as_f64()?,
                arr[1].as_f64()?,
                arr[2].as_f64()?,
                arr[3].as_f64()?,
            ]);
        }
    }
    None
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BucketZeroState {
    pub zero_count: u32,
    pub halted: bool,
    #[serde(default)]
    pub deterministic_code: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingBatchMeta {
    pub bucket_key: String,
    #[serde(default)]
    pub deterministic_s1_land_hh: bool,
}

/// Persisted in `RunState` so pause/resume checkpoints retain search retry budgets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchCircuitBreaker {
    #[serde(default)]
    pub buckets: BTreeMap<String, BucketZeroState>,
    #[serde(default)]
    pub batch_meta: BTreeMap<String, PendingBatchMeta>,
    #[serde(default)]
    pub observed_zero_batches: BTreeSet<String>,
    #[serde(default)]
    pub total_zero_searches: u32,
    #[serde(default)]
    pub search_halted: bool,
}

impl SearchCircuitBreaker {
    /// Records a newly started search batch so its later `search_progress`
    /// result can be attributed to the right semantic bucket.
    pub fn register_batch(
        &mut self,
        batch_id: &str,
        bucket_key: String,
        deterministic_s1_land_hh: bool,
    ) {
        if batch_id.is_empty() {
            return;
        }
        self.batch_meta.insert(
            batch_id.to_owned(),
            PendingBatchMeta {
                bucket_key,
                deterministic_s1_land_hh,
            },
        );
    }

    /// Checks whether a proposed `search_start` in `bucket_key` is already
    /// halted by the zero-result circuit breaker. Returns a structured JSON
    /// payload if tripped.
    pub fn check_before_search(&self, bucket_key: &str) -> Option<Value> {
        if let Some(bucket) = self.buckets.get(bucket_key) {
            if bucket.halted {
                let code = bucket
                    .deterministic_code
                    .as_deref()
                    .unwrap_or("ZERO_RESULT_RETRY_EXHAUSTED");
                return Some(json!({
                    "status": "circuit_breaker_tripped",
                    "code": code,
                    "search_halted": true,
                    "retry_budget_remaining": 0,
                    "zero_result_searches": bucket.zero_count,
                    "guidance": Self::halt_guidance(Some(code)),
                }));
            }
        }
        if self.search_halted {
            return Some(json!({
                "status": "circuit_breaker_tripped",
                "code": "ZERO_RESULT_RETRY_EXHAUSTED",
                "search_halted": true,
                "retry_budget_remaining": 0,
                "zero_result_searches": self.total_zero_searches,
                "guidance": Self::halt_guidance(None),
            }));
        }
        None
    }

    /// Inspects a `search_progress` summary and, when a terminal search
    /// finished with `0` items, updates retry budgets and injects
    /// `zero_result_diagnostics` into `summary`.
    pub fn observe_search_progress(&mut self, batch_id: &str, summary: &mut Value) {
        if !is_completed_zero_result_progress(summary) {
            return;
        }
        let key_id = if !batch_id.is_empty() {
            batch_id.to_owned()
        } else {
            summary
                .get("request_id")
                .or_else(|| summary.get("batch_id"))
                .or_else(|| summary.get("search_batch_id"))
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned()
        };
        let meta = self
            .batch_meta
            .get(&key_id)
            .cloned()
            .unwrap_or_else(|| PendingBatchMeta {
                bucket_key: "default".to_owned(),
                deterministic_s1_land_hh: false,
            });
        let first_observation = self.observed_zero_batches.insert(key_id);
        let bucket = self.buckets.entry(meta.bucket_key).or_default();
        if first_observation {
            bucket.zero_count = bucket.zero_count.saturating_add(1);
            self.total_zero_searches = self.total_zero_searches.saturating_add(1);
            if meta.deterministic_s1_land_hh {
                bucket.halted = true;
                bucket.deterministic_code = Some("S1_LAND_HH_UNAVAILABLE".to_owned());
                self.search_halted = true;
            } else if bucket.zero_count >= 2 || self.total_zero_searches >= 2 {
                bucket.halted = true;
                self.search_halted = true;
            }
        }
        let halted = bucket.halted || self.search_halted;
        let retry_remaining = if halted {
            0
        } else {
            2u32.saturating_sub(bucket.zero_count)
        };
        let code = bucket.deterministic_code.as_deref();
        let diagnostics = if code == Some("S1_LAND_HH_UNAVAILABLE") {
            json!({
                "code": "S1_LAND_HH_UNAVAILABLE",
                "deterministic_cause": true,
                "zero_result_searches": bucket.zero_count,
                "retry_budget_remaining": 0,
                "search_halted": true,
                "recommended_polarizations": ["VV", "VV+VH"],
                "guidance": Self::halt_guidance(Some("S1_LAND_HH_UNAVAILABLE")),
            })
        } else if halted {
            json!({
                "code": "ZERO_RESULT_RETRY_EXHAUSTED",
                "deterministic_cause": false,
                "zero_result_searches": bucket.zero_count,
                "retry_budget_remaining": 0,
                "search_halted": true,
                "guidance": Self::halt_guidance(None),
            })
        } else {
            json!({
                "code": "ZERO_RESULTS_FIRST_ATTEMPT",
                "deterministic_cause": false,
                "zero_result_searches": bucket.zero_count,
                "retry_budget_remaining": retry_remaining,
                "search_halted": false,
                "guidance": "0 scenes matched. At most 1 broader retry is permitted if a constraint was overly narrow (for example Sentinel-1 single VV excludes dual-pol VV+VH on ASF, so omit polarizations or include VV+VH); otherwise conclude now and explain why no scenes matched.",
            })
        };
        if let Value::Object(map) = summary {
            map.insert("zero_result_diagnostics".to_owned(), diagnostics);
        }
    }

    fn halt_guidance(code: Option<&str>) -> &'static str {
        match code {
            Some("S1_LAND_HH_UNAVAILABLE") => {
                "Sentinel-1 IW over continental non-polar land acquires VV or VV+VH only; HH and HH+HV are polar and maritime modes. Widening time_range will still return 0 scenes. Stop searching now and explain this clearly to the user or ask whether to search VV / VV+VH instead."
            }
            _ => {
                "Zero-result retry budget is exhausted. Do not propose another search_start; summarize what was checked and offer concrete next options to the user."
            }
        }
    }
}

fn is_completed_zero_result_progress(summary: &Value) -> bool {
    let stage = summary.get("stage").and_then(Value::as_str).unwrap_or("");
    let status = summary
        .get("status")
        .or_else(|| summary.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let completed =
        stage == "done" || matches!(status, "completed" | "complete" | "succeeded" | "done");
    if !completed {
        return false;
    }
    if let Some(total) = summary
        .get("items_kept")
        .or_else(|| summary.get("total_candidates"))
        .or_else(|| summary.get("candidate_count"))
        .or_else(|| summary.get("total"))
        .and_then(Value::as_u64)
    {
        return total == 0;
    }
    if let Some(items) = summary
        .get("items")
        .or_else(|| summary.get("candidates"))
        .and_then(Value::as_array)
    {
        return items.is_empty();
    }
    false
}

pub const CODE_NON_SENTINEL1_BURST_OP: &str = "NON_SENTINEL1_BURST_OPERATION";
pub const CODE_SYNC_SEARCH_ASYNC_PRODUCT: &str = "SYNC_SEARCH_ASYNC_PRODUCT";
pub const CODE_LOCAL_INSPECT_REMOTE_URL: &str = "LOCAL_INSPECT_REMOTE_URL";

/// Scientific negative guardrails for Google Earth Engine tool calls.
pub const CODE_GEE_UNSCALED_LANDSAT_DN: &str = "GEE_UNSCALED_LANDSAT_DN";
pub const CODE_GEE_SCENE_CLOUD_ONLY_MASK: &str = "GEE_SCENE_CLOUD_ONLY_MASK";
pub const CODE_GEE_SAR_DB_LINEAR_AVERAGE: &str = "GEE_SAR_DB_LINEAR_AVERAGE";
pub const CODE_GEE_EMPTY_OR_SILENT_DEGRADE: &str = "GEE_EMPTY_OR_SILENT_DEGRADE";
pub const CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT: &str =
    "GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT";

/// Structured pre-execution rejection returned when a tool invocation violates
/// a declared capability boundary. The scenario text and redirect target come
/// from the catalog declaration the guardrail enforces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardrailRejection {
    pub code: String,
    pub tool_id: String,
    pub violated_scenario: String,
    pub suggested_tool_id: String,
    pub user_message: String,
}

impl GuardrailRejection {
    /// One plain Chinese sentence for the user.
    pub fn message_zh(&self) -> String {
        match self.code.as_str() {
            CODE_NON_SENTINEL1_BURST_OP => {
                "这个数据源不支持 Sentinel-1 突发（burst）级别操作。".to_owned()
            }
            CODE_SYNC_SEARCH_ASYNC_PRODUCT => {
                "这个产品是异步按需交付的，不能用同步目录检索查询。".to_owned()
            }
            CODE_LOCAL_INSPECT_REMOTE_URL => {
                "本地检视工具只能读取本机文件，不能读取远程地址或云存储桶。".to_owned()
            }
            CODE_GEE_UNSCALED_LANDSAT_DN => {
                "Landsat Collection 2 L2 原始 DN 未经过官方缩放与偏移定标，不能直接用于物理阈值、植被指数或地表温度计算。"
                    .to_owned()
            }
            CODE_GEE_SCENE_CLOUD_ONLY_MASK => {
                "Sentinel-2 整景 CLOUDY_PIXEL_PERCENTAGE 过滤只是粗筛条件，不能当作像元级云掩膜。"
                    .to_owned()
            }
            CODE_GEE_SAR_DB_LINEAR_AVERAGE => {
                "Sentinel-1 GRD 分贝（dB）影像不能在 dB 域直接做线性平均或滤波合成。"
                    .to_owned()
            }
            CODE_GEE_EMPTY_OR_SILENT_DEGRADE => {
                "不能在空集合上编造统计数值，也不能未经披露就静默降采样或启用 bestEffort。"
                    .to_owned()
            }
            CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT => {
                "禁止对大像元数组执行无界 getInfo()，也不应在 EOStage 可直接分块下载时强制走 Drive 导出。"
                    .to_owned()
            }
            _ => "这次调用违反了工具声明的能力边界，已拒绝执行。".to_owned(),
        }
    }

    /// How the model can correct the call.
    pub fn hint_zh(&self) -> String {
        match self.code.as_str() {
            CODE_NON_SENTINEL1_BURST_OP => {
                "请改用 Sentinel-1 IW SLC 数据源，或去掉 burst 相关过滤条件。".to_owned()
            }
            CODE_SYNC_SEARCH_ASYNC_PRODUCT => format!(
                "异步交付产品没有同步目录检索或冻结批次，请按 {} 的说明改走手动流程，不要再用 {} 查询。",
                self.suggested_tool_id, self.tool_id
            ),
            CODE_LOCAL_INSPECT_REMOTE_URL => format!(
                "远程地址或云存储桶请改用 {}（GDAL vsicurl 流式读取插件）；本地工具只接受本机路径。",
                self.suggested_tool_id
            ),
            CODE_GEE_UNSCALED_LANDSAT_DN => {
                "请对 SR_B* 应用 * 0.0000275 - 0.2，对 ST_B10 应用 * 0.00341802 + 149.0（减 273.15 转摄氏度），并配合 QA_PIXEL 位掩膜。".to_owned()
            }
            CODE_GEE_SCENE_CLOUD_ONLY_MASK => {
                "请改用 Cloud Score+（linkCollection + cs_cdf >= 0.60）或 SCL + updateMask() 做像元级去云，避免单独依赖 CLOUDY_PIXEL_PERCENTAGE 或 QA60。".to_owned()
            }
            CODE_GEE_SAR_DB_LINEAR_AVERAGE => {
                "请先转换到线性功率域 10^(dB/10) 做均值合成或斑点滤波，再按 10*log10(power) 转回 dB，或改用 COPERNICUS/S1_GRD_FLOAT。".to_owned()
            }
            CODE_GEE_EMPTY_OR_SILENT_DEGRADE => {
                "请先用 gee_check_availability 核查景数，空集合时执行诚实上报或自愈放宽并记录 healing_log；如需降采样必须显式披露并征得用户确认。".to_owned()
            }
            CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT => {
                "请将服务端归约改写为 reduceRegion/map 或受控脚本审查，并在 tile_safe 且不超过 64 块时优先使用 gee_chunked_download 直接分块落盘。".to_owned()
            }
            _ => format!("请改用 {}。", self.suggested_tool_id),
        }
    }

    /// The structured tool result the model receives.
    pub fn result(&self) -> Value {
        json!({
            "ok": false,
            "error": "tool_denied",
            "code": self.code,
            "reason": "guardrail_rejected",
            "tool_id": self.tool_id,
            "violated_scenario": self.violated_scenario,
            "suggested_tool_id": self.suggested_tool_id,
            "user_message": self.user_message,
            "message_zh": self.message_zh(),
            "hint_zh": self.hint_zh(),
        })
    }

    /// The `guardrail_rejection` run-record event payload.
    pub fn event(&self) -> Value {
        json!({
            "reason": "guardrail_rejected",
            "code": self.code,
            "tool_id": self.tool_id,
            "violated_scenario": self.violated_scenario,
            "suggested_tool_id": self.suggested_tool_id,
            "user_message": self.user_message,
        })
    }
}

/// Host inputs that never appear in the model-facing tool arguments but still
/// reach the tool: the raster file the host extracted from the user message,
/// the directory placeholder it owns, and the user's own text.
#[derive(Debug, Clone, Copy, Default)]
pub struct GuardrailContext<'a> {
    pub message_file: Option<&'a std::path::Path>,
    pub message_dir: Option<&'a str>,
    pub user_text: &'a str,
}

/// Resource ids declared in `contracts/v3/resource-registry.v1.json` with a
/// `plan` capability and no `search` capability: they are plan-/import-only, so
/// a synchronous catalog search can never serve them. A test keeps this list in
/// step with the registry contract.
pub const PLAN_ONLY_RESOURCE_IDS: &[&str] =
    &["atmospheric.gacos.ztd.v1", "atmospheric.era5.reanalysis.v1"];

const ASYNC_DELIVERY_KEYWORDS: &[&str] = &[
    "gacos",
    "hyp3",
    "asf_hyp3",
    "insar_gamma",
    "rtc_gamma",
    "autorift",
    "on_demand",
    "async_delivery",
    "era5",
];

/// Keys that name a filesystem location or an opaque tool input. External GIS
/// bridges read `params.input` / `params.data` and QGIS or ArcPy fields such
/// as `INPUT` / `LAYERS`, and local MCP connectors forward arbitrary argument
/// names, so the match is a case-folded exact-or-suffix rule rather than a
/// short allowlist. `-`, `.` and spaces fold to `_` first, so `Directory`,
/// `input-paths`, `params.DATA` and `LAYERS` all hit.
const LOCATION_FILE_KEYS: &[&str] = &[
    "path",
    "paths",
    "file",
    "files",
    "filepath",
    "file_path",
    "filename",
    "filenames",
    "input",
    "inputs",
    "input_path",
    "input_paths",
    "local_path",
    "local_paths",
    "directory",
    "directories",
    "dir",
    "folder",
    "folders",
    "workdir",
    "work_dir",
    "cwd",
    "source",
    "sources",
    "secondary_source",
    "target",
    "targets",
    "target_path",
    "target_paths",
    "data",
    "dataset",
    "datasets",
    "layer",
    "layers",
    "raster",
    "rasters",
    "vector",
    "vectors",
    "cog",
    "cogs",
];

const LOCATION_FILE_SUFFIXES: &[&str] = &[
    "_path",
    "_paths",
    "_file",
    "_files",
    "_filename",
    "_filenames",
    "_dir",
    "_directory",
    "_folder",
    "_folders",
    "_input",
    "_inputs",
    "_source",
    "_sources",
    "_target",
    "_targets",
    "_data",
    "_layer",
    "_layers",
    "_raster",
    "_rasters",
    "_vector",
    "_vectors",
    "_cog",
];

/// Keys that name a URL. Dynamic `mcp__*` connectors are checked on these too:
/// a local stdio connector that takes `url` or `uri` would otherwise be fed a
/// remote file by the model.
const LOCATION_URL_KEYS: &[&str] = &[
    "url",
    "urls",
    "uri",
    "uris",
    "href",
    "link",
    "links",
    "endpoint",
    "endpoints",
];

const LOCATION_URL_SUFFIXES: &[&str] = &[
    "_url",
    "_urls",
    "_uri",
    "_uris",
    "_href",
    "_link",
    "_links",
    "_endpoint",
    "_endpoints",
];

const REMOTE_SCHEME_PREFIXES: &[&str] = &[
    "http://", "https://", "ftp://", "s3://", "gs://", "az://", "abfs://", "abfss://", "wasb://",
    "oss://", "cos://",
];

const REMOTE_VSI_MARKERS: &[&str] = &[
    "/vsicurl/",
    "/vsicurl_streaming/",
    "/vsicurl?",
    "/vsis3/",
    "/vsigs/",
    "/vsioss/",
    "/vsiswift/",
    "/vsiaz/",
    "/vsiadls/",
    "/vsihdfs/",
    "/vsioss/",
];

fn normalize_token(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .replace(['-', ' ', '/', '\\'], "_")
}

fn normalize_key(key: &str) -> String {
    key.trim()
        .to_ascii_lowercase()
        .replace(['-', ' ', '.'], "_")
}

/// Every string scalar inside `value`, recursing through arrays and objects.
fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

/// True when `text` names a remote or cloud-hosted asset that a local tool
/// must never open directly.
pub fn looks_remote_url(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if REMOTE_SCHEME_PREFIXES
        .iter()
        .any(|scheme| lower.starts_with(scheme))
    {
        return true;
    }
    if lower.starts_with("/vsicurl") {
        return true;
    }
    REMOTE_VSI_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

/// A remote location as it may be quoted back: scheme and host only. Paths,
/// query strings and userinfo never leave the host, which also keeps the
/// string safe for the run record and outbound message fence.
fn remote_url_label(url: &str) -> String {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(index) = lower.find("://") {
        let scheme = &lower[..index];
        let rest = &trimmed[index + 3..];
        let authority = rest
            .split(['/', '?', '#', '\\'])
            .next()
            .unwrap_or("")
            .trim();
        let host = authority.rsplit('@').next().unwrap_or(authority);
        if !host.is_empty() {
            return format!("{scheme}://{host}");
        }
        return format!("{scheme} remote location");
    }
    let lower = lower.as_str();
    if lower.contains("vsicurl") {
        "GDAL vsicurl remote path".to_owned()
    } else if lower.contains("vsis3") {
        "GDAL vsis3 cloud bucket path".to_owned()
    } else if lower.contains("vsigs") {
        "GDAL vsigs cloud bucket path".to_owned()
    } else if lower.contains("vsiswift") {
        "GDAL vsiswift cloud bucket path".to_owned()
    } else if lower.contains("vsiaz") || lower.contains("vsiadls") {
        "GDAL vsiaz cloud bucket path".to_owned()
    } else {
        "remote path".to_owned()
    }
}

fn first_remote_url_in_text(text: &str) -> Option<String> {
    for token in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';'
            )
    }) {
        let candidate = token.trim_end_matches(['.', ')', ']', ',', ';']);
        if looks_remote_url(candidate) {
            return Some(candidate.to_owned());
        }
    }
    None
}

fn first_string_at(value: &Value, pointers: &[&str]) -> String {
    for pointer in pointers {
        if let Some(node) = value.pointer(pointer) {
            let mut strings = Vec::new();
            collect_strings(node, &mut strings);
            if let Some(found) = strings
                .into_iter()
                .map(|s| s.trim().to_owned())
                .find(|s| !s.is_empty())
            {
                return found;
            }
        }
    }
    String::new()
}

fn input_requests_burst_operation(input: &Value) -> bool {
    let direct_burst_pointers = [
        "/burst_id",
        "/burst_ids",
        "/filters/burst_id",
        "/filters/burst_ids",
        "/filters/sar/burst_id",
        "/filters/sar/burst_ids",
        "/sar/burst_id",
        "/sar/burst_ids",
        "/filters/subswath",
        "/filters/sar/subswath",
        "/sar/subswath",
        "/subswath",
    ];
    for pointer in direct_burst_pointers {
        if let Some(value) = input.pointer(pointer) {
            let non_empty = match value {
                Value::String(s) => !s.trim().is_empty(),
                Value::Array(arr) => !arr.is_empty(),
                Value::Bool(b) => *b,
                Value::Number(_) => true,
                _ => false,
            };
            if non_empty {
                return true;
            }
        }
    }
    if input
        .pointer("/options/burst_only")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return true;
    }
    // `operation`, `mode`, `product_type` and `processing_levels` may arrive as
    // a bare string or as an array of strings (normalize_optical_filters turns
    // some scalars into arrays), with `-` or `_` separators.
    let burst_text_pointers = [
        "/operation",
        "/mode",
        "/product_type",
        "/product_type_id",
        "/filters/product_type",
        "/filters/product_type_id",
        "/filters/sar/product_type",
        "/sar/product_type",
        "/processing_levels",
        "/filters/processing_levels",
        "/filters/sar/processing_levels",
        "/sar/processing_levels",
    ];
    for pointer in burst_text_pointers {
        let Some(node) = input.pointer(pointer) else {
            continue;
        };
        let mut strings = Vec::new();
        collect_strings(node, &mut strings);
        if strings
            .iter()
            .any(|text| normalize_token(text).contains("burst"))
        {
            return true;
        }
    }
    false
}

/// Rejects non-Sentinel-1 resources routed to Sentinel-1 burst-only operations.
pub fn check_sentinel1_burst_resource(tool_id: &str, input: &Value) -> Option<GuardrailRejection> {
    if !input_requests_burst_operation(input) {
        return None;
    }
    let resource_id = first_string_at(
        input,
        &["/resource_id", "/filters/resource_id", "/sar/resource_id"],
    );
    if resource_id.is_empty() || is_sentinel1_resource(&resource_id) {
        return None;
    }
    let entry = crate::catalog::boundary_scenario(tool_id, CODE_NON_SENTINEL1_BURST_OP)?;
    let reason = entry
        .reason
        .as_deref()
        .unwrap_or(entry.scenario.as_str())
        .trim()
        .to_owned();
    Some(GuardrailRejection {
        code: CODE_NON_SENTINEL1_BURST_OP.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario: entry.scenario.trim().to_owned(),
        suggested_tool_id: entry.redirect_to.trim().to_owned(),
        user_message: format!("Resource '{resource_id}' cannot be used here: {reason}."),
    })
}

/// The first product value that is delivered asynchronously (or plan-only).
fn is_async_delivery_product(input: &Value) -> Option<String> {
    const PRODUCT_POINTERS: &[&str] = &[
        "/resource_id",
        "/provider",
        "/provider_id",
        "/product_type",
        "/product_type_id",
        "/dataset",
        "/collection",
        "/delivery_mode",
        "/processing_levels",
        "/requested_processing_level",
        "/filters/product_type",
        "/filters/product_type_id",
        "/filters/dataset",
        "/filters/collection",
        "/filters/processing_levels",
        "/filters/requested_processing_level",
        "/filters/sar/product_type",
        "/filters/sar/processing_levels",
        "/sar/product_type",
        "/sar/processing_levels",
    ];
    for pointer in PRODUCT_POINTERS {
        let Some(node) = input.pointer(pointer) else {
            continue;
        };
        let mut strings = Vec::new();
        collect_strings(node, &mut strings);
        for raw in strings {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let normalized = normalize_token(trimmed);
            let dotted = trimmed.trim().to_ascii_lowercase();
            if PLAN_ONLY_RESOURCE_IDS.iter().any(|id| {
                let id = id.trim().to_ascii_lowercase();
                dotted == id || dotted.starts_with(&format!("{id}_")) || dotted.contains(&id)
            }) {
                return Some(trimmed.to_owned());
            }
            if ASYNC_DELIVERY_KEYWORDS
                .iter()
                .any(|keyword| normalized.contains(keyword))
            {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Rejects synchronous catalog search tools invoked for async-delivery or
/// plan-only products. Only tools that declare this boundary are checked.
pub fn check_sync_search_async_product(tool_id: &str, input: &Value) -> Option<GuardrailRejection> {
    let product = is_async_delivery_product(input)?;
    let entry = crate::catalog::boundary_scenario(tool_id, CODE_SYNC_SEARCH_ASYNC_PRODUCT)?;
    let reason = entry
        .reason
        .as_deref()
        .unwrap_or(entry.scenario.as_str())
        .trim()
        .to_owned();
    let suggested = entry.redirect_to.trim().to_owned();
    Some(GuardrailRejection {
        code: CODE_SYNC_SEARCH_ASYNC_PRODUCT.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario: entry.scenario.trim().to_owned(),
        suggested_tool_id: suggested.clone(),
        user_message: format!(
            "Product '{product}' cannot be requested through synchronous search '{tool_id}': {reason}. Use '{suggested}' instead."
        ),
    })
}

fn key_names_location(key: &str) -> bool {
    let normalized = normalize_key(key);
    LOCATION_FILE_KEYS.contains(&normalized.as_str())
        || LOCATION_URL_KEYS.contains(&normalized.as_str())
        || LOCATION_FILE_SUFFIXES
            .iter()
            .any(|suffix| normalized.ends_with(suffix))
        || LOCATION_URL_SUFFIXES
            .iter()
            .any(|suffix| normalized.ends_with(suffix))
}

/// Finds a remote or cloud URL under any location-named field, at any depth.
fn find_remote_url_in_fields(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                if key_names_location(key) {
                    let mut strings = Vec::new();
                    collect_strings(item, &mut strings);
                    if let Some(url) = strings.into_iter().find(|s| looks_remote_url(s)) {
                        return Some(url.trim().to_owned());
                    }
                }
                if let Some(found) = find_remote_url_in_fields(item) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_remote_url_in_fields),
        _ => None,
    }
}

/// Finds any string scalar that is itself a remote location, whatever its key
/// is named: opaque external-GIS parameter lists and unkeyed connector
/// arguments are checked the same way as named path fields.
fn find_bare_remote_url(value: &Value) -> Option<String> {
    let mut strings = Vec::new();
    collect_strings(value, &mut strings);
    strings
        .into_iter()
        .find(|text| looks_remote_url(text))
        .map(|text| text.trim().to_owned())
}

/// Tools whose only raster input is the file the host extracted from the user
/// message. Only these may read the user text for a remote URL when the host
/// extracted no local file.
fn consumes_host_message_file(tool_id: &str, input: &Value) -> bool {
    match tool_id {
        "local_raster_inspect" => true,
        "geo_vector_prepare" => input
            .get("source_ref")
            .and_then(Value::as_str)
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("message_file")),
        _ => false,
    }
}

fn find_remote_url_for_tool(
    tool_id: &str,
    input: &Value,
    context: &GuardrailContext<'_>,
) -> Option<String> {
    if let Some(found) = find_remote_url_in_fields(input) {
        return Some(found);
    }
    if let Some(found) = find_bare_remote_url(input) {
        return Some(found);
    }
    if let Some(file) = context.message_file {
        let text = file.to_string_lossy();
        if looks_remote_url(&text) {
            return Some(text.into_owned());
        }
    }
    if let Some(dir) = context.message_dir {
        if looks_remote_url(dir) {
            return Some(dir.trim().to_owned());
        }
    }
    // The user text is a fallback only for a tool that implicitly consumes the
    // host-extracted message file and carries no explicit local path: a message
    // that mentions any reference URL must not reject a legitimate local
    // directory, GIS or connector call.
    if context.message_file.is_none() && consumes_host_message_file(tool_id, input) {
        if let Some(url) = first_remote_url_in_text(context.user_text) {
            return Some(url);
        }
    }
    None
}

/// Rejects local inspection tools invoked with remote `http(s)://`, cloud
/// bucket or GDAL `/vsicurl` / `/vsis3` paths.
pub fn check_local_inspect_remote_url(tool_id: &str, input: &Value) -> Option<GuardrailRejection> {
    check_local_inspect_remote_url_with_context(tool_id, input, &GuardrailContext::default())
}

pub fn check_local_inspect_remote_url_with_context(
    tool_id: &str,
    input: &Value,
    context: &GuardrailContext<'_>,
) -> Option<GuardrailRejection> {
    let entry = crate::catalog::boundary_scenario(tool_id, CODE_LOCAL_INSPECT_REMOTE_URL)?;
    let url = find_remote_url_for_tool(tool_id, input, context)?;
    let reason = entry
        .reason
        .as_deref()
        .unwrap_or(entry.scenario.as_str())
        .trim()
        .to_owned();
    let suggested = entry.redirect_to.trim().to_owned();
    Some(GuardrailRejection {
        code: CODE_LOCAL_INSPECT_REMOTE_URL.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario: entry.scenario.trim().to_owned(),
        suggested_tool_id: suggested.clone(),
        user_message: format!(
            "Tool '{tool_id}' cannot open remote location '{}': {reason}. Use '{suggested}' instead.",
            remote_url_label(&url)
        ),
    })
}

/// Returns true when `tool_id` belongs to the Earth Engine tool family.
pub fn is_gee_tool(tool_id: &str) -> bool {
    tool_id.trim().to_ascii_lowercase().starts_with("gee_")
}

fn collect_input_text_at(input: &Value, pointers: &[&str]) -> String {
    let mut parts = Vec::new();
    for pointer in pointers {
        if let Some(node) = input.pointer(pointer) {
            collect_strings(node, &mut parts);
        }
    }
    parts.join("\n")
}

fn first_bool_at(input: &Value, pointers: &[&str]) -> Option<bool> {
    pointers
        .iter()
        .find_map(|pointer| input.pointer(pointer).and_then(Value::as_bool))
}

fn first_u64_at(input: &Value, pointers: &[&str]) -> Option<u64> {
    pointers
        .iter()
        .find_map(|pointer| input.pointer(pointer).and_then(Value::as_u64))
}

fn gee_script_text(input: &Value) -> String {
    collect_input_text_at(
        input,
        &[
            "/script",
            "/code",
            "/source_code",
            "/python_code",
            "/expression",
            "/recipe/expression",
        ],
    )
}

fn gee_dataset_text(input: &Value) -> String {
    collect_input_text_at(
        input,
        &[
            "/asset_id",
            "/dataset_id",
            "/dataset",
            "/collection",
            "/collection_id",
            "/source",
            "/sources",
            "/recipe/sources",
            "/resource_id",
        ],
    )
}

fn has_landsat_c2_sr_scaling(script_lower: &str) -> bool {
    let has_gain = script_lower.contains("0.0000275") || script_lower.contains("2.75e-5");
    let has_offset = script_lower.contains("0.2") || script_lower.contains(".2");
    has_gain && has_offset
}

fn has_landsat_c2_st_scaling(script_lower: &str) -> bool {
    let has_gain = script_lower.contains("0.00341802");
    let has_offset = script_lower.contains("149.0") || script_lower.contains("149");
    has_gain && has_offset
}

/// Guardrail 1: reject raw uncalibrated Landsat Collection 2 DN (`SR_B*` /
/// `ST_B10`) used for physical thresholds, indices, or LST without official
/// scale/offset calibration.
pub fn check_gee_unscaled_landsat_dn(tool_id: &str, input: &Value) -> Option<GuardrailRejection> {
    let dataset_lower = gee_dataset_text(input).to_ascii_lowercase();
    let script_raw = gee_script_text(input);
    let script_lower = script_raw.to_ascii_lowercase();
    let combined = format!("{dataset_lower}\n{script_lower}");

    let is_landsat_c2 = combined.contains("landsat")
        && (combined.contains("c02") || combined.contains("t1_l2") || combined.contains("t2_l2"));
    let names_sr_or_st = combined.contains("sr_b") || combined.contains("st_b10");
    if !is_landsat_c2 && !names_sr_or_st {
        return None;
    }

    let explicitly_unscaled = first_bool_at(
        input,
        &[
            "/apply_scale_factors",
            "/apply_scale",
            "/scale_factors",
            "/radiometric_scale",
        ],
    ) == Some(false)
        || first_bool_at(input, &["/raw_dn", "/unscaled", "/skip_scaling"]) == Some(true);

    let band_text = collect_input_text_at(input, &["/bands", "/band", "/index_name", "/operation"])
        .to_ascii_lowercase();
    let physical_op_in_script = [
        "lst",
        "kelvin",
        "celsius",
        "273.15",
        "normalizeddifference",
        ".gt(",
        ".gte(",
        ".lt(",
        ".lte(",
        "ndvi",
        "ndwi",
        "ndbi",
        "dnbr",
    ]
    .iter()
    .any(|tok| script_lower.contains(tok) || band_text.contains(tok));

    let uses_unscaled_sr = script_lower.contains("sr_b")
        && physical_op_in_script
        && !has_landsat_c2_sr_scaling(&script_lower);
    let uses_unscaled_st = script_lower.contains("st_b10")
        && physical_op_in_script
        && !has_landsat_c2_st_scaling(&script_lower);

    if !explicitly_unscaled && !uses_unscaled_sr && !uses_unscaled_st {
        return None;
    }

    Some(GuardrailRejection {
        code: CODE_GEE_UNSCALED_LANDSAT_DN.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario:
            "using raw uncalibrated Landsat Collection 2 DN (SR_B* or ST_B10) without official scale/offset factors"
                .to_owned(),
        suggested_tool_id: "gee_cloud_analyze".to_owned(),
        user_message:
            "Landsat Collection 2 L2 SR_B* / ST_B10 bands must be calibrated with official scale and offset factors before computing physical thresholds, indices, or LST (SR: * 0.0000275 - 0.2; ST_B10: * 0.00341802 + 149.0 - 273.15)."
                .to_owned(),
    })
}

/// Guardrail 2: reject Sentinel-2 scene-level `CLOUDY_PIXEL_PERCENTAGE`
/// filtering alone when claimed as pixel-level cloud masking without
/// Cloud Score+, SCL, or `updateMask`.
pub fn check_gee_scene_cloud_only_mask(tool_id: &str, input: &Value) -> Option<GuardrailRejection> {
    let dataset_lower = gee_dataset_text(input).to_ascii_lowercase();
    let script_lower = gee_script_text(input).to_ascii_lowercase();
    let claim_text = collect_input_text_at(
        input,
        &[
            "/claim",
            "/claims",
            "/description",
            "/summary",
            "/note",
            "/explanation",
        ],
    )
    .to_ascii_lowercase();
    let combined = format!("{dataset_lower}\n{script_lower}");

    let is_s2 = combined.contains("copernicus/s2")
        || combined.contains("s2_sr")
        || combined.contains("s2_toa")
        || combined.contains("sentinel-2")
        || combined.contains("sentinel_2");
    if !is_s2 {
        return None;
    }

    let mask_mode = first_string_at(
        input,
        &["/cloud_mask_mode", "/mask_mode", "/qa_mask_method"],
    )
    .to_ascii_lowercase();
    let scene_only_mode = matches!(
        mask_mode.as_str(),
        "none" | "scene_only" | "metadata_only" | "cloudy_pixel_percentage_only"
    );
    let claims_pixel_mask = first_bool_at(
        input,
        &[
            "/claim_pixel_mask",
            "/pixel_cloud_mask",
            "/claims_pixel_level_mask",
        ],
    ) == Some(true)
        || first_string_at(input, &["/mask_level"]).eq_ignore_ascii_case("pixel")
        || [
            "pixel-level",
            "pixel level",
            "cloud-masked",
            "cloud free",
            "cloud-free",
            "像元级",
            "像元去云",
            "无云合成",
        ]
        .iter()
        .any(|tok| claim_text.contains(tok) || script_lower.contains(tok));

    let script_has_scene_filter = script_lower.contains("cloudy_pixel_percentage");
    let has_pixel_mask_impl = [
        "cloud_score_plus",
        "cs_cdf",
        "linkcollection",
        "scl",
        "updatemask",
        "s2_cloud_probability",
    ]
    .iter()
    .any(|tok| script_lower.contains(tok) || mask_mode.contains(tok));

    let violation = (scene_only_mode && claims_pixel_mask)
        || (script_has_scene_filter && !has_pixel_mask_impl && claims_pixel_mask);
    if !violation {
        return None;
    }

    Some(GuardrailRejection {
        code: CODE_GEE_SCENE_CLOUD_ONLY_MASK.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario:
            "claiming Sentinel-2 scene-level CLOUDY_PIXEL_PERCENTAGE filtering alone is pixel-level cloud masking"
                .to_owned(),
        suggested_tool_id: "gee_cloud_analyze".to_owned(),
        user_message:
            "Scene-level CLOUDY_PIXEL_PERCENTAGE filtering only pre-filters scenes and does not mask clouds or shadows per pixel. Use Cloud Score+ (cs_cdf) or SCL with updateMask() before claiming pixel-level cloud masking."
                .to_owned(),
    })
}

/// Guardrail 3: reject linear averaging or mean filtering of Sentinel-1 GRD
/// backscatter directly in the dB domain; averaging must occur in linear power
/// (`10^(dB/10)`) before converting back to dB.
pub fn check_gee_sar_db_linear_average(tool_id: &str, input: &Value) -> Option<GuardrailRejection> {
    let dataset_lower = gee_dataset_text(input).to_ascii_lowercase();
    let script_lower = gee_script_text(input).to_ascii_lowercase();
    let combined = format!("{dataset_lower}\n{script_lower}");

    // `COPERNICUS/S1_GRD_FLOAT` is already linear power; do not false-positive.
    let is_s1_float = combined.contains("s1_grd_float")
        && !combined.replace("s1_grd_float", "").contains("s1_grd");
    if is_s1_float {
        return None;
    }
    let is_s1_grd = combined.contains("copernicus/s1_grd")
        || combined.contains("s1_grd")
        || (combined.contains("sentinel-1") && combined.contains("grd"));
    if !is_s1_grd {
        return None;
    }

    let op_text = collect_input_text_at(
        input,
        &[
            "/operation",
            "/reducer",
            "/compositing",
            "/speckle_filter",
            "/mode",
            "/recipe/steps",
        ],
    )
    .to_ascii_lowercase();
    let averaging_op = [
        "mean",
        "avg",
        "average",
        "composite",
        "lee",
        "focal_mean",
        "speckle",
    ]
    .iter()
    .any(|tok| op_text.contains(tok));
    let domain = first_string_at(
        input,
        &["/average_domain", "/composite_domain", "/filter_domain"],
    )
    .to_ascii_lowercase();
    let explicit_db_avg = domain == "db"
        || (first_bool_at(
            input,
            &[
                "/sar_linear_power",
                "/linear_power_avg",
                "/use_linear_power",
            ],
        ) == Some(false)
            && averaging_op);

    let script_calls_mean = [".mean(", ".focal_mean(", ".focalmean(", "reducer.mean"]
        .iter()
        .any(|tok| script_lower.contains(tok));
    let script_converts_linear = [
        "db_to_power",
        "to_power",
        "tolinear",
        "to_linear",
        "from_db",
        "pow(",
        "10**",
        "10 **",
        "10^",
        "log10",
    ]
    .iter()
    .any(|tok| script_lower.contains(tok));
    let script_violation = script_calls_mean && !script_converts_linear;

    if !explicit_db_avg && !script_violation {
        return None;
    }

    Some(GuardrailRejection {
        code: CODE_GEE_SAR_DB_LINEAR_AVERAGE.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario:
            "averaging or mean-filtering Sentinel-1 GRD backscatter directly in the dB domain"
                .to_owned(),
        suggested_tool_id: "gee_cloud_analyze".to_owned(),
        user_message:
            "Sentinel-1 GRD backscatter is stored in decibels (dB). Convert to linear power (10^(dB/10)) before averaging or mean speckle filtering, then convert back to dB with 10*log10(power), or use COPERNICUS/S1_GRD_FLOAT."
                .to_owned(),
    })
}

/// Guardrail 4: reject silent resolution degradation (`bestEffort` / silent
/// downsampling without user disclosure) and fabricated summary statistics on
/// empty collections.
pub fn check_gee_empty_or_silent_degrade(
    tool_id: &str,
    input: &Value,
) -> Option<GuardrailRejection> {
    let script_lower = gee_script_text(input).to_ascii_lowercase();
    let silent_flag = first_bool_at(
        input,
        &[
            "/silent_degrade",
            "/allow_silent_downsample",
            "/allow_resolution_degrade",
        ],
    ) == Some(true);
    let best_effort_flag = first_bool_at(input, &["/best_effort", "/bestEffort"]) == Some(true)
        || script_lower.contains("besteffort=true")
        || script_lower.contains("besteffort: true")
        || script_lower.contains("\"besteffort\": true")
        || script_lower.contains("\"besteffort\":true");
    let disclosed_or_approved = first_bool_at(
        input,
        &[
            "/user_approved_degrade",
            "/disclose_scale",
            "/resolution_disclosed",
        ],
    ) == Some(true);
    let silent_degrade = silent_flag || (best_effort_flag && !disclosed_or_approved);

    let is_empty_collection = first_bool_at(input, &["/empty_collection"]) == Some(true)
        || first_u64_at(input, &["/scene_count", "/collection_size", "/image_count"]) == Some(0);
    let honest_empty = first_bool_at(input, &["/empty_honest"]) == Some(true)
        || input
            .get("healing_log")
            .and_then(Value::as_array)
            .is_some_and(|arr| !arr.is_empty());
    let fabricates_stats = first_bool_at(input, &["/fabricate_on_empty", "/fallback_zero"])
        == Some(true)
        || (is_empty_collection
            && !honest_empty
            && [
                "stats",
                "mean",
                "area_km2",
                "ndvi",
                "lst_c",
                "summary_value",
            ]
            .iter()
            .any(|key| input.get(*key).is_some_and(|v| !v.is_null())));

    if !silent_degrade && !fabricates_stats {
        return None;
    }

    let detail = if fabricates_stats {
        "Cannot fabricate or zero-fill statistics when scene_count is 0. Report an honest empty result or run self-healing with a recorded healing_log."
    } else {
        "Silent resolution degradation (bestEffort or unapproved downsampling) is prohibited. Preserve requested scale_m via tileScale or quadtree chunking, or explicitly disclose scale changes for approval."
    };

    Some(GuardrailRejection {
        code: CODE_GEE_EMPTY_OR_SILENT_DEGRADE.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario:
            "silent resolution degradation or fabricating statistics on an empty Earth Engine collection"
                .to_owned(),
        suggested_tool_id: "gee_check_availability".to_owned(),
        user_message: detail.to_owned(),
    })
}

fn script_has_mapped_or_loop_getinfo(script_lower: &str) -> bool {
    if !script_lower.contains("getinfo(") {
        return false;
    }
    let lines: Vec<&str> = script_lower.lines().collect();
    let mut in_loop = false;
    let mut loop_indent = 0usize;
    let mut in_map_fn = false;
    let mut map_indent = 0usize;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if in_loop
            && indent <= loop_indent
            && !trimmed.starts_with("elif ")
            && !trimmed.starts_with("else:")
        {
            in_loop = false;
        }
        if in_map_fn && indent <= map_indent && !trimmed.starts_with("def ") {
            in_map_fn = false;
        }
        if trimmed.contains(".map(") && trimmed.contains("getinfo(") {
            return true;
        }
        if trimmed.starts_with("for ") || trimmed.starts_with("while ") {
            in_loop = true;
            loop_indent = indent;
        }
        if trimmed.starts_with("def ")
            && (trimmed.contains("img") || trimmed.contains("feat") || trimmed.contains("item"))
        {
            in_map_fn = true;
            map_indent = indent;
        }
        if (in_loop || (in_map_fn && script_lower.contains(".map(")))
            && trimmed.contains("getinfo(")
        {
            return true;
        }
    }
    false
}

/// Guardrail 5: reject unbounded `getInfo()` on large pixel arrays or loops,
/// and reject Drive-required exports when EOStage direct chunked download can
/// fulfill a `tile_safe`, <= 64-chunk request directly.
pub fn check_gee_unbounded_getinfo_or_drive_export(
    tool_id: &str,
    input: &Value,
) -> Option<GuardrailRejection> {
    let script_lower = gee_script_text(input).to_ascii_lowercase();
    let explicit_unbounded =
        first_bool_at(input, &["/allow_unbounded_getinfo", "/unbounded_getinfo"]) == Some(true);
    let large_array_getinfo = script_lower.contains("getinfo(")
        && ["samplerectangle", "toarray", "getregion", "computepixels"]
            .iter()
            .any(|tok| script_lower.contains(tok))
        && !script_lower.contains(".limit(")
        && !script_lower.contains(".first(");
    let loop_or_mapped_getinfo = script_has_mapped_or_loop_getinfo(&script_lower);

    let export_target = first_string_at(input, &["/export_target", "/route", "/export_channel"])
        .to_ascii_lowercase();
    let requests_drive = export_target == "drive"
        || first_bool_at(input, &["/require_drive"]) == Some(true)
        || script_lower.contains("export.image.todrive");
    let tile_safe = first_bool_at(input, &["/tile_safe"]);
    let chunk_count = first_u64_at(input, &["/chunk_count", "/estimated_chunks"]);
    let direct_chunked_eligible = first_bool_at(input, &["/direct_chunked_eligible"]) == Some(true)
        || (tile_safe == Some(true) && chunk_count.is_some_and(|n| n <= 64));
    let unnecessary_drive = requests_drive && direct_chunked_eligible;

    if !explicit_unbounded && !large_array_getinfo && !loop_or_mapped_getinfo && !unnecessary_drive
    {
        return None;
    }

    let detail = if unnecessary_drive {
        "This export is tile_safe and within 64 chunks, so EOStage direct chunked GeoTIFF/COG download handles it without requiring Google Drive. Use gee_chunked_download instead."
    } else {
        "Unbounded getInfo() calls inside map()/loops or on large pixel arrays risk timeouts, memory limits, and HTTP 429 rate limiting. Keep reductions server-side or export bounded chunks via gee_chunked_download."
    };

    Some(GuardrailRejection {
        code: CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT.to_owned(),
        tool_id: tool_id.to_owned(),
        violated_scenario:
            "calling unbounded getInfo() on large pixel arrays/loops or forcing Drive export when direct chunked download applies"
                .to_owned(),
        suggested_tool_id: "gee_chunked_download".to_owned(),
        user_message: detail.to_owned(),
    })
}

/// Evaluates all 5 GEE scientific negative guardrails and returns every
/// violation detected in deterministic order.
pub fn evaluate_gee_scientific_guardrails(tool_id: &str, input: &Value) -> Vec<GuardrailRejection> {
    let mut out = Vec::new();
    for check in [
        check_gee_unscaled_landsat_dn,
        check_gee_scene_cloud_only_mask,
        check_gee_sar_db_linear_average,
        check_gee_empty_or_silent_degrade,
        check_gee_unbounded_getinfo_or_drive_export,
    ] {
        if let Some(rejection) = check(tool_id, input) {
            out.push(rejection);
        }
    }
    out
}

/// First GEE scientific guardrail violation when `tool_id` is a `gee_*` tool.
pub fn check_gee_scientific_guardrails(tool_id: &str, input: &Value) -> Option<GuardrailRejection> {
    if !is_gee_tool(tool_id) {
        return None;
    }
    evaluate_gee_scientific_guardrails(tool_id, input)
        .into_iter()
        .next()
}

/// Evaluates every declared pre-execution boundary guardrail for a tool call,
/// without host-only context.
pub fn evaluate_pre_execution_guardrails(
    tool_id: &str,
    input: &Value,
) -> Option<GuardrailRejection> {
    evaluate_pre_execution_guardrails_with_context(tool_id, input, &GuardrailContext::default())
}

/// Evaluates every declared pre-execution boundary guardrail for a tool call.
/// A tool that declares no boundary with a guardrail code is never rejected.
pub fn evaluate_pre_execution_guardrails_with_context(
    tool_id: &str,
    input: &Value,
    context: &GuardrailContext<'_>,
) -> Option<GuardrailRejection> {
    check_sentinel1_burst_resource(tool_id, input)
        .or_else(|| check_sync_search_async_product(tool_id, input))
        .or_else(|| check_local_inspect_remote_url_with_context(tool_id, input, context))
        .or_else(|| check_gee_scientific_guardrails(tool_id, input))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_sentinel1_resource_on_burst_only_operation() {
        let input = json!({
            "resource_id": "sentinel-2-l2a",
            "filters": { "processing_levels": ["SLC-BURST"], "subswath": "IW2" }
        });
        let rejection = evaluate_pre_execution_guardrails("search_start", &input)
            .expect("non-Sentinel-1 burst operation must be rejected");
        assert_eq!(rejection.code, CODE_NON_SENTINEL1_BURST_OP);
        assert_eq!(rejection.tool_id, "search_start");
        assert_eq!(rejection.suggested_tool_id, "unsupported");
        assert!(rejection.user_message.contains("sentinel-2-l2a"));

        let s1_input = json!({
            "resource_id": "sentinel-1-slc",
            "filters": { "processing_levels": ["SLC-BURST"], "subswath": "IW2" }
        });
        assert!(
            evaluate_pre_execution_guardrails("search_start", &s1_input).is_none(),
            "Sentinel-1 burst search must pass through"
        );

        let non_burst_s2 = json!({
            "resource_id": "sentinel-2-l2a",
            "filters": { "cloud_cover_lte": 20 }
        });
        assert!(
            evaluate_pre_execution_guardrails("search_start", &non_burst_s2).is_none(),
            "Standard Sentinel-2 search without burst filters must pass through"
        );
    }

    #[test]
    fn rejects_sync_search_for_async_delivery_products() {
        let gacos_input = json!({
            "resource_id": "gacos-tropospheric-delay",
            "aoi": { "ref": "working_aoi" }
        });
        let rejection = evaluate_pre_execution_guardrails("search_start", &gacos_input)
            .expect("sync search for GACOS must be rejected");
        assert_eq!(rejection.code, CODE_SYNC_SEARCH_ASYNC_PRODUCT);
        assert_eq!(rejection.tool_id, "search_start");
        // search_start is only ever proposed inside propose_plan and create_task
        // needs a frozen batch, so async products redirect to the manual
        // desktop workflow both boundaries already name.
        assert_eq!(rejection.suggested_tool_id, "manual_workflow");
        assert!(rejection.user_message.contains("gacos-tropospheric-delay"));

        let hyp3_input = json!({
            "resource_id": "asf_hyp3_insar_gamma",
            "aoi": { "ref": "working_aoi" }
        });
        let hyp3_rejection = evaluate_pre_execution_guardrails("search_start", &hyp3_input)
            .expect("sync search for HyP3 must be rejected");
        assert_eq!(hyp3_rejection.code, CODE_SYNC_SEARCH_ASYNC_PRODUCT);
        assert_eq!(hyp3_rejection.suggested_tool_id, "manual_workflow");

        // Async task creation for GACOS must pass through.
        assert!(
            evaluate_pre_execution_guardrails("create_task", &gacos_input).is_none(),
            "create_task for async product must pass through"
        );
        // Synchronous search for standard Sentinel-1 SLC must pass through.
        let standard_s1 = json!({
            "resource_id": "sentinel-1-slc",
            "aoi": { "ref": "working_aoi" }
        });
        assert!(evaluate_pre_execution_guardrails("search_start", &standard_s1).is_none());
    }

    #[test]
    fn async_product_guardrail_normalizes_arrays_separators_and_plan_only_resources() {
        for (label, input) in [
            (
                "registry plan-only GACOS",
                json!({"resource_id": "atmospheric.gacos.ztd.v1"}),
            ),
            (
                "registry plan-only ERA5",
                json!({"resource_id": "atmospheric.era5.reanalysis.v1"}),
            ),
            (
                "hyphen separator",
                json!({"resource_id": "asf-hyp3-insar-gamma"}),
            ),
            (
                "array processing_levels",
                json!({
                    "resource_id": "sentinel-1-slc",
                    "filters": {"processing_levels": ["RTC-GAMMA"]}
                }),
            ),
            (
                "array product_type",
                json!({"product_type": ["async-delivery"]}),
            ),
            ("nested dataset", json!({"filters": {"dataset": ["gacos"]}})),
        ] {
            let rejection = evaluate_pre_execution_guardrails("search_start", &input)
                .unwrap_or_else(|| panic!("{label}: must be rejected"));
            assert_eq!(rejection.code, CODE_SYNC_SEARCH_ASYNC_PRODUCT, "{label}");
            assert_eq!(rejection.suggested_tool_id, "manual_workflow", "{label}");
            assert_eq!(
                rejection.violated_scenario,
                "requesting async-delivery products such as GACOS or HyP3",
                "{label}: scenario text must come from the catalog declaration"
            );
        }

        // Tools that declare no such boundary are never rejected by this check.
        let sync_only = json!({"resource_id": "atmospheric.gacos.ztd.v1"});
        assert!(evaluate_pre_execution_guardrails("service_readiness", &sync_only).is_none());
    }

    #[test]
    fn burst_guardrail_accepts_array_product_types_and_separator_variants() {
        for (label, resource_id) in [
            ("hyphen variant", "sentinel_1_slc"),
            ("plain variant", "SENTINEL1-SLC"),
            ("prefixed variant", "science.sentinel-1.standard.v1"),
            ("s1 prefix", "s1_slc"),
        ] {
            let input = json!({
                "resource_id": resource_id,
                "product_type": ["SLC-BURST"],
                "filters": {"subswath": "IW2"}
            });
            assert!(
                evaluate_pre_execution_guardrails("search_start", &input).is_none(),
                "{label}: Sentinel-1 variant must pass through"
            );
        }
        let array_product_type = json!({
            "resource_id": ["science.alos-2.palsar-2.scansar-l1.1.v1"],
            "filters": {"product_type": ["SLC-BURST"]}
        });
        let rejection = evaluate_pre_execution_guardrails("search_start", &array_product_type)
            .expect("array product_type on non-Sentinel-1 must be rejected");
        assert_eq!(rejection.code, CODE_NON_SENTINEL1_BURST_OP);
    }

    #[test]
    fn rejects_local_inspection_tools_given_remote_http_urls() {
        let remote_cog = concat!("https", "://", "tiles.invalid/dem_cog.tif");
        let remote_raster = json!({
            "source": remote_cog
        });
        let rejection = evaluate_pre_execution_guardrails("local_raster_inspect", &remote_raster)
            .expect("remote HTTPS URL in local_raster_inspect must be rejected");
        assert_eq!(rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL);
        assert_eq!(rejection.tool_id, "local_raster_inspect");
        assert_eq!(rejection.suggested_tool_id, "external_plugin");
        assert!(
            rejection.user_message.contains("https://tiles.invalid"),
            "{}: the origin names the rejected remote host",
            rejection.user_message
        );
        assert!(
            !rejection.user_message.contains("dem_cog.tif"),
            "{}: the path never leaves the host",
            rejection.user_message
        );

        let remote_archive = concat!("http", "://", "archive.invalid/scenes/");
        let remote_dir = json!({
            "directory": remote_archive
        });
        let dir_rejection = evaluate_pre_execution_guardrails("scan_local_directory", &remote_dir)
            .expect("remote HTTP URL in scan_local_directory must be rejected");
        assert_eq!(dir_rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL);
        assert_eq!(dir_rejection.tool_id, "scan_local_directory");
        assert_eq!(dir_rejection.suggested_tool_id, "external_plugin");

        let local_raster = json!({
            "source": "/data/dem_local.tif"
        });
        assert!(
            evaluate_pre_execution_guardrails("local_raster_inspect", &local_raster).is_none(),
            "local filesystem path must pass through"
        );

        let local_dir = json!({
            "directory": "[local-reference:message_dir]"
        });
        assert!(
            evaluate_pre_execution_guardrails("scan_local_directory", &local_dir).is_none(),
            "local directory placeholder must pass through"
        );
    }

    #[test]
    fn local_inspect_remote_url_guard_covers_arrays_cloud_schemes_extensions_and_mcp() {
        let https = concat!("https", "://", "tiles.invalid/dem.tif");
        let https_with_query = format!("{https}?token=private-sig");
        for (label, tool_id, input) in [
            (
                "string array under sources",
                "gis_local_process",
                json!({"sources": [https]}),
            ),
            (
                "string array under input_paths",
                "gis_external_execute",
                json!({"toolchain": "conda", "algorithm": "raster_inspect", "input_paths": [https]}),
            ),
            (
                "case-insensitive key",
                "scan_local_directory",
                json!({"Directory": https}),
            ),
            (
                "uppercase URL key",
                "local_raster_inspect",
                json!({"URL": https}),
            ),
            (
                "vsicurl streaming",
                "gis_local_process",
                json!({"sources": ["/vsicurl_streaming/https://tiles.invalid/dem.tif"]}),
            ),
            (
                "vsicurl query form",
                "local_raster_inspect",
                json!({"path": "/vsicurl?url=https%3A%2F%2Ftiles.invalid%2Fdem.tif"}),
            ),
            (
                "vsis3",
                "gis_local_process",
                json!({"input_path": "/vsis3/bucket/key.tif"}),
            ),
            (
                "s3 scheme",
                "gis_external_execute",
                json!({"input_paths": ["s3://bucket/key.tif"]}),
            ),
            (
                "gs scheme",
                "scan_local_directory",
                json!({"directory": "gs://bucket/prefix/"}),
            ),
            (
                "ftp scheme",
                "gis_local_process",
                json!({"sources": ["ftp://archive.invalid/scene.tif"]}),
            ),
            (
                "mcp path argument",
                "mcp__local_gis__raster_inspect",
                json!({"path": https}),
            ),
            (
                "mcp url argument",
                "mcp__local_gis__raster_inspect",
                json!({"url": https}),
            ),
            (
                "mcp uri argument",
                "mcp__local_gis__raster_inspect",
                json!({"Uri": https}),
            ),
            (
                "mcp file argument",
                "mcp__local_gis__raster_inspect",
                json!({"file": https}),
            ),
            (
                "mcp input argument",
                "mcp__local_gis__raster_inspect",
                json!({"input": https}),
            ),
            (
                "nested object field",
                "gis_local_process",
                json!({"params": {"sources": [https]}}),
            ),
        ] {
            let rejection = evaluate_pre_execution_guardrails(tool_id, &input)
                .unwrap_or_else(|| panic!("{label}: must be rejected"));
            assert_eq!(rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL, "{label}");
            assert_eq!(rejection.suggested_tool_id, "external_plugin", "{label}");
        }

        // A query string is never quoted back into the model-visible reason.
        let redacted = evaluate_pre_execution_guardrails(
            "local_raster_inspect",
            &json!({"path": https_with_query}),
        )
        .expect("remote URL with query must be rejected");
        assert!(!redacted.user_message.contains("private-sig"));
    }

    /// Issue #113 R2 P1-1: external GIS bridges read `params.input` /
    /// `params.data` and QGIS or ArcPy `INPUT` / `LAYERS` fields, and local
    /// stdio MCP connectors forward arbitrary argument names, so the guard also
    /// covers those opaque inputs and unkeyed string lists.
    #[test]
    fn local_inspect_guard_covers_external_gis_params_and_unkeyed_arguments() {
        let https = concat!("https", "://", "tiles.invalid/dem.tif");
        for (label, tool_id, input) in [
            (
                "conda params.input",
                "gis_external_execute",
                json!({
                    "toolchain": "conda",
                    "action": "run_algorithm",
                    "algorithm": "raster_inspect",
                    "params": {"input": https}
                }),
            ),
            (
                "rustgis params.data",
                "gis_external_execute",
                json!({
                    "toolchain": "rustgis",
                    "action": "run_algorithm",
                    "algorithm": "raster_inspect",
                    "params": {"Data": https}
                }),
            ),
            (
                "qgis INPUT",
                "gis_external_execute",
                json!({
                    "toolchain": "qgis",
                    "action": "run_algorithm",
                    "algorithm": "native:clip",
                    "params": {"INPUT": https}
                }),
            ),
            (
                "qgis LAYERS",
                "gis_external_execute",
                json!({
                    "toolchain": "qgis",
                    "action": "run_algorithm",
                    "algorithm": "native:buffer",
                    "params": {"LAYERS": [https]}
                }),
            ),
            (
                "arcpy layer input path",
                "gis_external_execute",
                json!({
                    "toolchain": "arcgis_pro",
                    "action": "run_algorithm",
                    "algorithm": "Clip_analysis",
                    "params": {"in_features": https}
                }),
            ),
            (
                "unkeyed argument list",
                "gis_external_execute",
                json!({
                    "toolchain": "conda",
                    "action": "run_algorithm",
                    "algorithm": "raster_inspect",
                    "params": ["-input", https]
                }),
            ),
            (
                "vsicurl in params.input",
                "gis_external_execute",
                json!({
                    "toolchain": "conda",
                    "action": "run_algorithm",
                    "algorithm": "hdf5_inspect",
                    "params": {"input": "/vsicurl/https://tiles.invalid/dem.tif"}
                }),
            ),
            (
                "mcp bare remote string",
                "mcp__local_gis__raster_inspect",
                json!({"target": https}),
            ),
        ] {
            let rejection = evaluate_pre_execution_guardrails(tool_id, &input)
                .unwrap_or_else(|| panic!("{label}: must be rejected"));
            assert_eq!(rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL, "{label}");
        }

        // Genuine local parameters of the same tools still pass.
        for (label, tool_id, input) in [
            (
                "conda local params.input",
                "gis_external_execute",
                json!({
                    "toolchain": "conda",
                    "action": "run_algorithm",
                    "algorithm": "raster_inspect",
                    "params": {"input": "/data/dem.tif"}
                }),
            ),
            (
                "qgis local INPUT",
                "gis_external_execute",
                json!({
                    "toolchain": "qgis",
                    "action": "run_algorithm",
                    "algorithm": "native:clip",
                    "params": {"INPUT": "/data/dem.tif", "OUTPUT": "/data/out.tif"}
                }),
            ),
            (
                "connector prose mention",
                "mcp__remote__search",
                json!({"query": "papers about InSAR at https://example.org/docs"}),
            ),
        ] {
            assert!(
                evaluate_pre_execution_guardrails(tool_id, &input).is_none(),
                "{label}: must pass through"
            );
        }
    }

    /// Issue #113 R2 P1-2: a URL that appears only in the user's own message
    /// text must not reject a legitimate local call; the user-text fallback
    /// applies only to tools that implicitly consume the host-extracted file.
    #[test]
    fn user_text_url_fallback_only_applies_to_the_host_message_file_channel() {
        let user_text = "参考 https://example.org/reference 做个本地目录审计";
        let context = GuardrailContext {
            message_file: None,
            message_dir: None,
            user_text,
        };
        for (label, tool_id, input) in [
            (
                "local directory scan",
                "scan_local_directory",
                json!({"directory": "/data/local-scenes"}),
            ),
            (
                "local gis process",
                "gis_local_process",
                json!({"domain": "raster", "operation": "clip", "sources": ["/data/a.tif"], "output_filename": "out.tif"}),
            ),
            (
                "external gis local run",
                "gis_external_execute",
                json!({"toolchain": "conda", "action": "run_algorithm", "algorithm": "raster_inspect", "input_paths": ["/data/a.tif"]}),
            ),
            (
                "connector search",
                "mcp__remote__search",
                json!({"query": "InSAR reference"}),
            ),
            (
                "geo_vector_prepare with an explicit local artifact",
                "geo_vector_prepare",
                json!({"gis_output_name": "scene.tif"}),
            ),
        ] {
            assert!(
                evaluate_pre_execution_guardrails_with_context(tool_id, &input, &context).is_none(),
                "{label}: a reference URL in the message must not reject this call"
            );
        }

        // The tool that only reads the host-extracted file still rejects.
        let rejection = evaluate_pre_execution_guardrails_with_context(
            "local_raster_inspect",
            &json!({}),
            &context,
        )
        .expect("local_raster_inspect with a user-named URL must be rejected");
        assert_eq!(rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL);

        let vector_prepare = evaluate_pre_execution_guardrails_with_context(
            "geo_vector_prepare",
            &json!({"source_ref": "message_file"}),
            &context,
        )
        .expect(
            "geo_vector_prepare source_ref=message_file with a user-named URL must be rejected",
        );
        assert_eq!(vector_prepare.code, CODE_LOCAL_INSPECT_REMOTE_URL);
    }

    #[test]
    fn local_inspect_guard_uses_the_host_extracted_message_channel() {
        let remote = concat!("https", "://", "tiles.invalid/scene.tif");
        let remote = format!("{remote}?sig=private");
        let user_text = format!("inspect {remote}");
        let rejection = evaluate_pre_execution_guardrails_with_context(
            "local_raster_inspect",
            &json!({}),
            &GuardrailContext {
                message_file: None,
                message_dir: None,
                user_text: &user_text,
            },
        )
        .expect("a user-named remote raster must be rejected through the host channel");
        assert_eq!(rejection.code, CODE_LOCAL_INSPECT_REMOTE_URL);
        assert!(!rejection.user_message.contains("private"));

        let local = std::path::PathBuf::from("/data/local.tif");
        assert!(evaluate_pre_execution_guardrails_with_context(
            "local_raster_inspect",
            &json!({}),
            &GuardrailContext {
                message_file: Some(&local),
                message_dir: None,
                user_text: "inspect /data/local.tif",
            },
        )
        .is_none());
    }

    #[test]
    fn plan_only_catalog_constant_matches_the_resource_registry_contract() {
        let registry: Value = serde_json::from_str(include_str!(
            "../../../contracts/v3/resource-registry.v1.json"
        ))
        .expect("resource registry contract parses");
        let mut derived: Vec<String> = Vec::new();
        for resource in registry["resources"].as_array().expect("resources array") {
            let common = &resource["common"];
            let Some(id) = common["resource_id"].as_str() else {
                continue;
            };
            let kinds: Vec<&str> = common["capabilities"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|capability| capability["kind"].as_str())
                .collect();
            if kinds.contains(&"plan") && !kinds.contains(&"search") {
                derived.push(id.to_owned());
            }
        }
        derived.sort();
        let mut declared: Vec<String> = PLAN_ONLY_RESOURCE_IDS
            .iter()
            .map(|id| (*id).to_owned())
            .collect();
        declared.sort();
        assert_eq!(declared, derived);
    }

    #[test]
    fn strip_volatile_fields_ignores_ids_and_timestamps() {
        let a = json!({
            "request_id": "req-1",
            "batch_id": "batch-1",
            "elapsed_ms": 120,
            "observed_at": "2026-11-11T00:00:00Z",
            "status": "running",
            "nested": { "search_batch_id": "batch-1", "count": 0 }
        });
        let b = json!({
            "request_id": "req-2",
            "batch_id": "batch-2",
            "elapsed_ms": 980,
            "observed_at": "2026-11-11T00:00:05Z",
            "status": "running",
            "nested": { "search_batch_id": "batch-2", "count": 0 }
        });
        assert_eq!(strip_volatile_fields(&a), strip_volatile_fields(&b));
    }

    #[test]
    fn s1_continental_land_hh_guardrail_distinguishes_prompted_and_unprompted() {
        let sichuan = [97.35, 26.05, 108.55, 34.32];
        let greenland = [-55.0, 62.0, -20.0, 82.0];
        let hh_input = json!({
            "resource_id": "sentinel-1-slc",
            "sar": { "polarizations": ["HH"] }
        });
        let vv_input = json!({
            "resource_id": "sentinel-1-slc",
            "sar": { "polarizations": ["VV", "VV+VH"] }
        });

        assert_eq!(
            evaluate_s1_land_polarization(
                "sentinel-1-slc",
                Some(sichuan),
                &hh_input,
                "帮我查一下四川省的 Sentinel-1 数据"
            ),
            S1PolarizationDecision::RefuseUnpromptedLandHh
        );
        assert_eq!(
            evaluate_s1_land_polarization(
                "sentinel-1-slc",
                Some(sichuan),
                &hh_input,
                "帮我查一下四川省 HH 极化的 Sentinel-1 数据"
            ),
            S1PolarizationDecision::AllowOnceMarkDeterministic
        );
        assert_eq!(
            evaluate_s1_land_polarization(
                "sentinel-1-slc",
                Some(greenland),
                &hh_input,
                "Search Greenland Sentinel-1"
            ),
            S1PolarizationDecision::Allow
        );
        assert_eq!(
            evaluate_s1_land_polarization(
                "sentinel-1-slc",
                Some(sichuan),
                &vv_input,
                "帮我查一下四川省的 Sentinel-1 数据"
            ),
            S1PolarizationDecision::Allow
        );
        assert!(!user_explicitly_requested_hh(
            "search through Sichuan scenes"
        ));
    }

    #[test]
    fn circuit_breaker_ignores_time_range_and_halts_after_one_retry() {
        let sichuan = [97.35, 26.05, 108.55, 34.32];
        let k1 = semantic_search_bucket_key(
            &json!({
                "resource_id": "landsat-c2-l2",
                "time_range": { "start": "2024-01-01T00:00:00Z", "end": "2024-02-01T00:00:00Z" }
            }),
            Some(sichuan),
        );
        let k2 = semantic_search_bucket_key(
            &json!({
                "resource_id": "landsat-c2-l2",
                "time_range": { "start": "2023-01-01T00:00:00Z", "end": "2025-01-01T00:00:00Z" }
            }),
            Some(sichuan),
        );
        assert_eq!(k1, k2);

        let mut breaker = SearchCircuitBreaker::default();
        breaker.register_batch("b1", k1.clone(), false);
        let mut p1 = json!({ "batch_id": "b1", "status": "completed", "total_candidates": 0 });
        breaker.observe_search_progress("b1", &mut p1);
        assert_eq!(p1["zero_result_diagnostics"]["retry_budget_remaining"], 1);
        assert!(breaker.check_before_search(&k2).is_none());

        breaker.register_batch("b2", k2.clone(), false);
        let mut p2 = json!({ "batch_id": "b2", "status": "completed", "total_candidates": 0 });
        breaker.observe_search_progress("b2", &mut p2);
        assert_eq!(p2["zero_result_diagnostics"]["retry_budget_remaining"], 0);
        assert_eq!(p2["zero_result_diagnostics"]["search_halted"], true);
        let tripped = breaker
            .check_before_search(&k2)
            .expect("tripped on 3rd search");
        assert_eq!(tripped["status"], "circuit_breaker_tripped");
    }

    #[test]
    fn gee_guardrail_rejects_unscaled_landsat_c2_dn_and_allows_calibrated() {
        let raw_flag = json!({
            "asset_id": "LANDSAT/LC09/C02/T1_L2",
            "index_name": "LST_C",
            "apply_scale_factors": false
        });
        let rej = evaluate_pre_execution_guardrails("gee_cloud_analyze", &raw_flag)
            .expect("explicitly unscaled Landsat C2 DN must be rejected");
        assert_eq!(rej.code, CODE_GEE_UNSCALED_LANDSAT_DN);
        assert!(rej.message_zh().contains("Landsat"));

        let unscaled_script = json!({
            "asset_id": "LANDSAT/LC08/C02/T1_L2",
            "script": "lst = img.select('ST_B10').subtract(273.15).rename('LST_C')"
        });
        let rej2 = evaluate_pre_execution_guardrails("gee_script_inspect", &unscaled_script)
            .expect("unscaled ST_B10 LST conversion must be rejected");
        assert_eq!(rej2.code, CODE_GEE_UNSCALED_LANDSAT_DN);

        let scaled_script = json!({
            "asset_id": "LANDSAT/LC09/C02/T1_L2",
            "script": "lst = img.select('ST_B10').multiply(0.00341802).add(149.0).subtract(273.15)"
        });
        assert!(evaluate_pre_execution_guardrails("gee_script_inspect", &scaled_script).is_none());

        let scaled_sr = json!({
            "asset_id": "LANDSAT/LC08/C02/T1_L2",
            "apply_scale_factors": true,
            "script": "sr = img.select('SR_B4').multiply(0.0000275).add(-0.2); mask = sr.gt(0.1)"
        });
        assert!(evaluate_pre_execution_guardrails("gee_cloud_analyze", &scaled_sr).is_none());
    }

    #[test]
    fn gee_guardrail_rejects_scene_level_cloud_claimed_as_pixel_mask() {
        let bad_mode = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "cloud_mask_mode": "scene_only",
            "claim_pixel_mask": true
        });
        let rej = evaluate_pre_execution_guardrails("gee_cloud_analyze", &bad_mode)
            .expect("scene-only cloud mask claimed as pixel-level must be rejected");
        assert_eq!(rej.code, CODE_GEE_SCENE_CLOUD_ONLY_MASK);
        assert!(rej.hint_zh().contains("Cloud Score+"));

        let bad_script = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "note": "pixel-level cloud-free NDVI composite",
            "script": "s2 = ee.ImageCollection('COPERNICUS/S2_SR_HARMONIZED').filter(ee.Filter.lt('CLOUDY_PIXEL_PERCENTAGE', 20))"
        });
        assert_eq!(
            evaluate_pre_execution_guardrails("gee_script_inspect", &bad_script)
                .expect("scene-only script claimed as pixel-level must be rejected")
                .code,
            CODE_GEE_SCENE_CLOUD_ONLY_MASK
        );

        let good_cs_plus = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "cloud_mask_mode": "cs_plus",
            "claim_pixel_mask": true
        });
        assert!(evaluate_pre_execution_guardrails("gee_cloud_analyze", &good_cs_plus).is_none());

        let pure_availability_filter = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "script": "col = ee.ImageCollection('COPERNICUS/S2_SR_HARMONIZED').filter(ee.Filter.lt('CLOUDY_PIXEL_PERCENTAGE', 20))"
        });
        assert!(evaluate_pre_execution_guardrails(
            "gee_check_availability",
            &pure_availability_filter
        )
        .is_none());
    }

    #[test]
    fn gee_guardrail_rejects_s1_db_domain_linear_averaging() {
        let bad_flag = json!({
            "asset_id": "COPERNICUS/S1_GRD",
            "operation": "mean_composite",
            "sar_linear_power": false
        });
        let rej = evaluate_pre_execution_guardrails("gee_cloud_analyze", &bad_flag)
            .expect("dB-domain mean composite must be rejected");
        assert_eq!(rej.code, CODE_GEE_SAR_DB_LINEAR_AVERAGE);
        assert!(rej.hint_zh().contains("10^(dB/10)"));

        let bad_script = json!({
            "asset_id": "COPERNICUS/S1_GRD",
            "script": "vv_mean = ee.ImageCollection('COPERNICUS/S1_GRD').select('VV').mean()"
        });
        assert_eq!(
            evaluate_pre_execution_guardrails("gee_script_inspect", &bad_script)
                .expect("S1 GRD dB .mean() without power conversion must be rejected")
                .code,
            CODE_GEE_SAR_DB_LINEAR_AVERAGE
        );

        let good_power = json!({
            "asset_id": "COPERNICUS/S1_GRD",
            "script": "pwr = col.map(lambda img: ee.Image(10).pow(img.divide(10))); out = pwr.mean().log10().multiply(10)"
        });
        assert!(evaluate_pre_execution_guardrails("gee_script_inspect", &good_power).is_none());

        let good_float = json!({
            "asset_id": "COPERNICUS/S1_GRD_FLOAT",
            "operation": "mean_composite",
            "script": "vv_mean = ee.ImageCollection('COPERNICUS/S1_GRD_FLOAT').select('VV').mean()"
        });
        assert!(evaluate_pre_execution_guardrails("gee_cloud_analyze", &good_float).is_none());

        let good_db_diff = json!({
            "asset_id": "COPERNICUS/S1_GRD",
            "script": "delta_db = post.median().subtract(pre.median())"
        });
        assert!(evaluate_pre_execution_guardrails("gee_script_inspect", &good_db_diff).is_none());
    }

    #[test]
    fn gee_guardrail_rejects_silent_degrade_and_fabricated_empty_stats() {
        let silent_degrade = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "best_effort": true
        });
        assert_eq!(
            evaluate_pre_execution_guardrails("gee_cloud_analyze", &silent_degrade)
                .expect("undisclosed best_effort must be rejected")
                .code,
            CODE_GEE_EMPTY_OR_SILENT_DEGRADE
        );

        let fabricated = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "scene_count": 0,
            "mean": 0.42
        });
        assert_eq!(
            evaluate_pre_execution_guardrails("gee_cloud_analyze", &fabricated)
                .expect("fabricated stat on empty collection must be rejected")
                .code,
            CODE_GEE_EMPTY_OR_SILENT_DEGRADE
        );

        let honest_empty = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "scene_count": 0,
            "empty_honest": true
        });
        assert!(
            evaluate_pre_execution_guardrails("gee_check_availability", &honest_empty).is_none()
        );

        let disclosed_best_effort = json!({
            "asset_id": "COPERNICUS/S2_SR_HARMONIZED",
            "best_effort": true,
            "disclose_scale": true
        });
        assert!(
            evaluate_pre_execution_guardrails("gee_cloud_analyze", &disclosed_best_effort)
                .is_none()
        );
    }

    #[test]
    fn gee_guardrail_rejects_unbounded_getinfo_and_unnecessary_drive_export() {
        let mapped_getinfo = json!({
            "script": "vals = col.map(lambda img: img.reduceRegion(...).getInfo())"
        });
        assert_eq!(
            evaluate_pre_execution_guardrails("gee_script_inspect", &mapped_getinfo)
                .expect("mapped getInfo must be rejected")
                .code,
            CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT
        );

        let array_getinfo = json!({
            "script": "arr = img.sampleRectangle(region=aoi).getInfo()"
        });
        assert_eq!(
            evaluate_pre_execution_guardrails("gee_script_inspect", &array_getinfo)
                .expect("unbounded sampleRectangle.getInfo must be rejected")
                .code,
            CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT
        );

        let unneeded_drive = json!({
            "export_target": "drive",
            "tile_safe": true,
            "chunk_count": 12
        });
        assert_eq!(
            evaluate_pre_execution_guardrails("gee_export_preflight", &unneeded_drive)
                .expect("Drive export on tile_safe <=64 chunks must redirect to direct download")
                .code,
            CODE_GEE_UNBOUNDED_GETINFO_OR_DRIVE_EXPORT
        );

        let allowed_large_drive = json!({
            "export_target": "drive",
            "tile_safe": true,
            "chunk_count": 120
        });
        assert!(
            evaluate_pre_execution_guardrails("gee_export_preflight", &allowed_large_drive)
                .is_none()
        );

        let allowed_tile_unsafe_drive = json!({
            "export_target": "drive",
            "tile_safe": false,
            "chunk_count": 8
        });
        assert!(evaluate_pre_execution_guardrails(
            "gee_export_preflight",
            &allowed_tile_unsafe_drive
        )
        .is_none());

        let non_gee_tool = json!({ "best_effort": true, "scene_count": 0, "mean": 0.5 });
        assert!(evaluate_pre_execution_guardrails("service_readiness", &non_gee_tool).is_none());
    }
}
