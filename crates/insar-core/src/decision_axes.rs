//! Scientific retrieval decision axes and deterministic clarification grader.
//!
//! Pure data and heuristics (zero I/O, zero desktop/UI dependencies) shared by
//! `capabilities_get`, `source_list`, and the Agent graded clarification gate.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How the Agent should proceed for a retrieval request before calling `search_start`.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ClarificationLevel {
    /// Request already names concrete sensor/product level and time scope.
    Proceed,
    /// Proceed using stated defaults (user skipped or requested defaults) and
    /// disclose every defaulted axis, physical limitation, and alternative route.
    ProceedWithAssumptions,
    /// Broad ambiguous request missing required scientific fork axes; ask the
    /// user via `ask_user_question` first (even in `auto_approve` mode).
    AskBeforeSearch,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionChoice {
    pub value: String,
    pub label_zh: String,
    pub description_zh: String,
    pub auth_tier: String,
    pub product_class: String,
    pub insar_phase_capable: Option<bool>,
    pub recommended_for: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DecisionAxis {
    pub axis_id: String,
    pub label_zh: String,
    pub required_when_ambiguous: bool,
    pub choices: Vec<DecisionChoice>,
    pub default_choice: Option<String>,
    pub purpose_tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssumptionEntry {
    pub axis_id: String,
    pub label_zh: String,
    pub assumed_value: String,
    pub reason_zh: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limitation_zh: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AlternativeRoute {
    pub axis_id: String,
    pub choice_value: String,
    pub label_zh: String,
    pub description_zh: String,
    pub resource_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClarificationAssessment {
    pub level: ClarificationLevel,
    pub detected_families: Vec<String>,
    pub missing_axes: Vec<DecisionAxis>,
    pub proposed_assumptions: Vec<AssumptionEntry>,
    pub alternatives: Vec<AlternativeRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assumptions_markdown_hint_zh: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SourceDecisionSummary {
    pub product_level_note_zh: String,
    pub auth_tier: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insar_phase_capable: Option<bool>,
    pub decision_axes: Vec<String>,
}

fn vec_str(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

pub fn purpose_axis() -> DecisionAxis {
    DecisionAxis {
        axis_id: "purpose".to_owned(),
        label_zh: "研究目的（根决策）".to_owned(),
        required_when_ambiguous: true,
        default_choice: Some("multi_sensor_inventory".to_owned()),
        purpose_tags: vec_str(&["sar", "optical"]),
        choices: vec![
            DecisionChoice {
                value: "insar_deformation".to_owned(),
                label_zh: "InSAR 地表形变与干涉测量".to_owned(),
                description_zh: "派生必须保留复数相位的 SAR 产品：Sentinel-1 SLC、SLC-Burst、NISAR RSLC 或 ALOS-2 L1.1（不可用 GRD）。".to_owned(),
                auth_tier: "earthdata_or_bhoonidhi".to_owned(),
                product_class: "sar_phase_capable".to_owned(),
                insar_phase_capable: Some(true),
                recommended_for: vec_str(&["DInSAR", "SBAS", "PS-InSAR", "地震形变", "沉降", "滑坡"]),
            },
            DecisionChoice {
                value: "surface_water_backscatter".to_owned(),
                label_zh: "地表水体、洪涝与后向散射变化".to_owned(),
                description_zh: "派生 Sentinel-1 GRD（仅幅度无相位，不可用于 InSAR 干涉）或结合光学地表反射率产品。".to_owned(),
                auth_tier: "earthdata_or_gee".to_owned(),
                product_class: "sar_amplitude_or_optical".to_owned(),
                insar_phase_capable: Some(false),
                recommended_for: vec_str(&["洪涝监测", "水体提取", "地物分类", "后向散射强度"]),
            },
            DecisionChoice {
                value: "optical_monitoring".to_owned(),
                label_zh: "光学植被、真彩色与热红外监测".to_owned(),
                description_zh: "派生 Sentinel-2 L2A（10m）、Landsat C2 L2（30m 含热红外）或 GEE 云端时序产品。".to_owned(),
                auth_tier: "public_stac_or_usgs_or_gee".to_owned(),
                product_class: "optical_surface_reflectance".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["NDVI", "地物分类", "真彩色底图", "地表温度"]),
            },
            DecisionChoice {
                value: "multi_sensor_inventory".to_owned(),
                label_zh: "多源可用数据盘点对比".to_owned(),
                description_zh: "并列对比 SAR（明确区分 SLC 与 GRD）与光学路线（Sentinel-2、Landsat C2 及 GEE 云端）。".to_owned(),
                auth_tier: "mixed".to_owned(),
                product_class: "inventory".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["档案摸底", "多源对比", "可行性评估"]),
            },
        ],
    }
}

pub fn sar_product_level_axis() -> DecisionAxis {
    DecisionAxis {
        axis_id: "sar_product_level".to_owned(),
        label_zh: "SAR 产品级别与相位能力".to_owned(),
        required_when_ambiguous: true,
        default_choice: Some("SLC".to_owned()),
        purpose_tags: vec_str(&["sar"]),
        choices: vec![
            DecisionChoice {
                value: "SLC".to_owned(),
                label_zh: "Sentinel-1 SLC（保留复数相位）".to_owned(),
                description_zh: "含完整复数相位，可用于 InSAR、DInSAR、SBAS 与偏移量跟踪；单景体积较大，需 Earthdata 账号下载。".to_owned(),
                auth_tier: "earthdata_required".to_owned(),
                product_class: "sar_slc".to_owned(),
                insar_phase_capable: Some(true),
                recommended_for: vec_str(&["InSAR", "DInSAR", "SBAS", "形变监测"]),
            },
            DecisionChoice {
                value: "SLC-BURST".to_owned(),
                label_zh: "Sentinel-1 SLC-Burst（轻量化子条带）".to_owned(),
                description_zh: "TOPS 子条带 SLC，保留复数相位，仅下载覆盖研究区的单 burst，体积小且适合定向 InSAR。".to_owned(),
                auth_tier: "earthdata_required".to_owned(),
                product_class: "sar_slc_burst".to_owned(),
                insar_phase_capable: Some(true),
                recommended_for: vec_str(&["局部形变", "轻量化 InSAR", "省流量下载"]),
            },
            DecisionChoice {
                value: "NISAR_RSLC_GSLC_GUNW".to_owned(),
                label_zh: "NISAR RSLC / GSLC / GUNW".to_owned(),
                description_zh: "L 与 S 双波段新一代 SAR；RSLC 保留复数相位，大区域推荐子集裁剪（L 波段 Earthdata，S 波段 Bhoonidhi）。".to_owned(),
                auth_tier: "earthdata_or_bhoonidhi".to_owned(),
                product_class: "sar_nisar".to_owned(),
                insar_phase_capable: Some(true),
                recommended_for: vec_str(&["长波段穿透", "植被区 InSAR", "大区域形变"]),
            },
            DecisionChoice {
                value: "ALOS2_L1_1".to_owned(),
                label_zh: "ALOS-2 PALSAR-2 ScanSAR L1.1".to_owned(),
                description_zh: "L 波段 SLC，保留复数相位，山区与茂密植被区相干性优于 C 波段；需 Earthdata 账号。".to_owned(),
                auth_tier: "earthdata_required".to_owned(),
                product_class: "sar_alos2".to_owned(),
                insar_phase_capable: Some(true),
                recommended_for: vec_str(&["植被区形变", "山区滑坡", "L 波段干涉"]),
            },
            DecisionChoice {
                value: "GRD".to_owned(),
                label_zh: "Sentinel-1 GRD（仅幅度，不可干涉）".to_owned(),
                description_zh: "仅含幅度信息、已丢弃复数相位，不可用于 InSAR 干涉测形变；适合洪涝、水体与后向散射分类。".to_owned(),
                auth_tier: "earthdata_or_gee".to_owned(),
                product_class: "sar_grd".to_owned(),
                insar_phase_capable: Some(false),
                recommended_for: vec_str(&["洪涝提取", "水体监测", "强度变化", "土地覆盖"]),
            },
        ],
    }
}

pub fn sar_sensor_family_axis() -> DecisionAxis {
    DecisionAxis {
        axis_id: "sar_sensor_family".to_owned(),
        label_zh: "SAR 传感器家族".to_owned(),
        required_when_ambiguous: false,
        default_choice: Some("sentinel-1".to_owned()),
        purpose_tags: vec_str(&["sar"]),
        choices: vec![
            DecisionChoice {
                value: "sentinel-1".to_owned(),
                label_zh: "Sentinel-1（C 波段）".to_owned(),
                description_zh: "主力全球存档，中低纬度陆地默认 VV 与 VV+VH 极化；ASF 渠道检索 SLC、Burst 或 GRD。".to_owned(),
                auth_tier: "earthdata_required".to_owned(),
                product_class: "sar_sentinel1".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["城市沉降", "常规形变", "水体监测"]),
            },
            DecisionChoice {
                value: "nisar".to_owned(),
                label_zh: "NISAR（L 与 S 波段）".to_owned(),
                description_zh: "提供 RSLC、GSLC、GUNW 等产品；L 波段走 Earthdata（支持 AOI 子集），S 波段走 Bhoonidhi。".to_owned(),
                auth_tier: "earthdata_or_bhoonidhi".to_owned(),
                product_class: "sar_nisar".to_owned(),
                insar_phase_capable: Some(true),
                recommended_for: vec_str(&["植被覆盖区", "冰川与地震", "L 波段需求"]),
            },
            DecisionChoice {
                value: "alos-2".to_owned(),
                label_zh: "ALOS-2 PALSAR-2（L 波段）".to_owned(),
                description_zh: "ASF 收录 ScanSAR L1.1 存档，L 波段对森林植被穿透更强。".to_owned(),
                auth_tier: "earthdata_required".to_owned(),
                product_class: "sar_alos2".to_owned(),
                insar_phase_capable: Some(true),
                recommended_for: vec_str(&["森林地区形变", "山区滑坡"]),
            },
        ],
    }
}

pub fn optical_sensor_route_axis() -> DecisionAxis {
    DecisionAxis {
        axis_id: "optical_sensor_route".to_owned(),
        label_zh: "光学传感器与获取路线".to_owned(),
        required_when_ambiguous: true,
        default_choice: Some("sentinel-2-l2a".to_owned()),
        purpose_tags: vec_str(&["optical"]),
        choices: vec![
            DecisionChoice {
                value: "sentinel-2-l2a".to_owned(),
                label_zh: "Sentinel-2 L2A（10m 整景下载）".to_owned(),
                description_zh: "10m 地表反射率，适合城区细节与植被监测；CDSE 需账号，MPC 与 Earth Search 公开 STAC 镜像可免账号检索。".to_owned(),
                auth_tier: "public_stac_or_cdse".to_owned(),
                product_class: "optical_sr_l2a".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["真彩色底图", "城区监测", "NDVI", "水体边界"]),
            },
            DecisionChoice {
                value: "landsat-c2-l2-download".to_owned(),
                label_zh: "Landsat Collection 2 L2（30m 整景下载）".to_owned(),
                description_zh: "30m 含热红外波段、历史存档最长；USGS M2M 渠道需账号，MPC 与 Earth Search STAC 镜像可免 USGS 账号检索。".to_owned(),
                auth_tier: "usgs_m2m_or_public_stac".to_owned(),
                product_class: "optical_c2_l2".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["长时序对比", "地表温度 LST", "热红外"]),
            },
            DecisionChoice {
                value: "gee-cloud-optical".to_owned(),
                label_zh: "GEE 云端 L8 / L9 C2 T1 L2 与 S2 SR".to_owned(),
                description_zh: "免下载原始整包、直接云端合成与时序统计（适合大范围或快速出图，不占本地大磁盘空间）。".to_owned(),
                auth_tier: "gee_cloud_no_raw_download".to_owned(),
                product_class: "optical_cloud_l2".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["免下整包", "云端合成", "长时序统计"]),
            },
            DecisionChoice {
                value: "optical-compare-both".to_owned(),
                label_zh: "并列检索 Sentinel-2 与 Landsat C2".to_owned(),
                description_zh: "同时比较 10m 高分光学与 30m 含热红外长时序存档覆盖情况。".to_owned(),
                auth_tier: "mixed".to_owned(),
                product_class: "optical_multi".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["多源盘点", "分辨率与热红外兼顾"]),
            },
        ],
    }
}

pub fn time_window_axis() -> DecisionAxis {
    DecisionAxis {
        axis_id: "time_window".to_owned(),
        label_zh: "检索时间窗口".to_owned(),
        required_when_ambiguous: true,
        default_choice: Some("recent_6m".to_owned()),
        purpose_tags: vec_str(&["sar", "optical"]),
        choices: vec![
            DecisionChoice {
                value: "recent_3m".to_owned(),
                label_zh: "最近 3 个月".to_owned(),
                description_zh: "快速查看近期最新过境影像，检索快、候选数量精简。".to_owned(),
                auth_tier: "none".to_owned(),
                product_class: "temporal".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["最新覆盖", "应急响应"]),
            },
            DecisionChoice {
                value: "recent_6m".to_owned(),
                label_zh: "最近 6 个月".to_owned(),
                description_zh: "兼顾季节变化与 InSAR 干涉基线覆盖的常用默认窗口。".to_owned(),
                auth_tier: "none".to_owned(),
                product_class: "temporal".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["常规盘点", "短基线干涉"]),
            },
            DecisionChoice {
                value: "recent_1y".to_owned(),
                label_zh: "最近 1 年".to_owned(),
                description_zh: "适合年度时序分析、SBAS 形变或无云光学选景。".to_owned(),
                auth_tier: "none".to_owned(),
                product_class: "temporal".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["年度时序", "SBAS", "低云光学"]),
            },
        ],
    }
}

/// All authoritative scientific retrieval fork axes.
pub fn canonical_axes() -> Vec<DecisionAxis> {
    vec![
        purpose_axis(),
        sar_product_level_axis(),
        sar_sensor_family_axis(),
        optical_sensor_route_axis(),
        time_window_axis(),
    ]
}

/// Relevant axes for the specified families (`"sar"`, `"optical"`).
pub fn axes_for_families(families: &[&str]) -> Vec<DecisionAxis> {
    let want_sar = families.iter().any(|f| f.eq_ignore_ascii_case("sar"));
    let want_optical = families.iter().any(|f| f.eq_ignore_ascii_case("optical"));
    let mut axes = vec![purpose_axis()];
    if want_sar {
        axes.push(sar_product_level_axis());
        axes.push(sar_sensor_family_axis());
    }
    if want_optical {
        axes.push(optical_sensor_route_axis());
    }
    axes.push(time_window_axis());
    axes
}

/// Structured `decision_axes` attachment for `capabilities_get`.
pub fn for_catalog(_capabilities: &Value) -> Value {
    json!({
        "axes": canonical_axes(),
        "rules": {
            "specific_request_behavior": "direct_search",
            "ambiguous_request_behavior": "ask_user_question_even_in_auto_approve",
            "defaulted_request_behavior": "disclose_assumptions_and_alternatives",
            "grd_insar_phase_capable": false,
            "slc_insar_phase_capable": true,
            "landsat_auth_note_zh": "Landsat Collection 2 L2 整景下载中 USGS M2M 渠道需账号；MPC 与 Earth Search 公开 STAC 镜像可免 USGS 账号检索；GEE 云端 Landsat 8 与 9 C2 T1 L2 适合免下载云端分析。",
        }
    })
}

/// Concise source-level decision metadata for `source_list`.
pub fn source_summary(resource_id: &str) -> Option<SourceDecisionSummary> {
    let summary = match resource_id {
        "science.sentinel-1.standard.v1" | "science.sentinel-1.slc.v1" => SourceDecisionSummary {
            product_level_note_zh: if resource_id.ends_with(".slc.v1") {
                "SLC 保留复数相位，可用于 InSAR 干涉与形变测量（需 Earthdata 账号）。".to_owned()
            } else {
                "含 SLC（保留复数相位，可用于 InSAR 干涉）与 GRD（仅幅度无相位，不可用于 InSAR，适合洪涝、水体与后向散射分类）。".to_owned()
            },
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: if resource_id.ends_with(".slc.v1") {
                Some(true)
            } else {
                None
            },
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.sentinel-1.slc-burst.v1" => SourceDecisionSummary {
            product_level_note_zh: "TOPS 子条带 SLC，保留复数相位，轻量化定向 InSAR（需 Earthdata 账号）。".to_owned(),
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: Some(true),
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.nisar.l.rslc.provisional.v1" => SourceDecisionSummary {
            product_level_note_zh: "NISAR L 波段 RSLC、GSLC、GUNW；保留复数相位，可用于 InSAR 形变，大区域推荐 AOI 子集裁剪。".to_owned(),
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: Some(true),
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.nisar.s.ssar.rslc.v1" => SourceDecisionSummary {
            product_level_note_zh: "NISAR S 波段 RSLC；保留复数相位，ISRO Bhoonidhi 渠道，不支持 frame_coverage 筛选。".to_owned(),
            auth_tier: "bhoonidhi_required".to_owned(),
            insar_phase_capable: Some(true),
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.alos-2.palsar-2.scansar-l1.1.v1" => SourceDecisionSummary {
            product_level_note_zh: "ALOS-2 PALSAR-2 ScanSAR L1.1；L 波段保留复数相位，植被覆盖区相干性优于 C 波段。".to_owned(),
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: Some(true),
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.sentinel-2.l2a.v1" => SourceDecisionSummary {
            product_level_note_zh: "10m 地表反射率整景下载；CDSE 需账号，MPC 与 Earth Search 公开 STAC 镜像可免账号检索。".to_owned(),
            auth_tier: "public_stac_or_cdse".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.sentinel-2.l1c.v1" => SourceDecisionSummary {
            product_level_note_zh: "10m 大气表观反射率整景下载（CDSE 渠道，未做大气校正）。".to_owned(),
            auth_tier: "cdse_or_public".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.landsat.c2-l2.v1" => SourceDecisionSummary {
            product_level_note_zh: "30m 含热红外 Collection 2 Level-2 整景下载；USGS M2M 需账号，MPC 与 Earth Search 镜像免 USGS 账号检索；免下载云端分析可选 GEE。".to_owned(),
            auth_tier: "usgs_m2m_or_public_stac".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.gee.landsat8.v1" | "science.gee.landsat9.v1" => SourceDecisionSummary {
            product_level_note_zh: "GEE 云端 Landsat 8 与 9 Collection 2 T1 L2；免下载原始整包，适合云端时序分析与合成。".to_owned(),
            auth_tier: "gee_cloud_no_raw_download".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.gee.s2-sr.v1" => SourceDecisionSummary {
            product_level_note_zh: "GEE 云端 Sentinel-2 SR 地表反射率；免下载原始整包，适合云端合成与时序统计。".to_owned(),
            auth_tier: "gee_cloud_no_raw_download".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.gee.s1-grd.v1" => SourceDecisionSummary {
            product_level_note_zh: "GEE 云端 Sentinel-1 GRD；仅幅度无相位，不可用于 InSAR 干涉，适合水体、洪涝与分类时序。".to_owned(),
            auth_tier: "gee_cloud_no_raw_download".to_owned(),
            insar_phase_capable: Some(false),
            decision_axes: vec_str(&["purpose", "sar_product_level", "time_window"]),
        },
        "science.opera.disp-s1.v1" => SourceDecisionSummary {
            product_level_note_zh: "OPERA DISP-S1 已解算 InSAR 位移产品（无需自行执行干涉解算）。".to_owned(),
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: Some(true),
            decision_axes: vec_str(&["purpose", "sar_product_level", "time_window"]),
        },
        "science.comet.licsar.v1" => SourceDecisionSummary {
            product_level_note_zh: "COMET LiCSAR 预生成 Sentinel-1 干涉图、相干性与速度产品（公开获取）。".to_owned(),
            auth_tier: "public_open".to_owned(),
            insar_phase_capable: Some(true),
            decision_axes: vec_str(&["purpose", "sar_product_level", "time_window"]),
        },
        _ => return None,
    };
    Some(summary)
}

fn contains_any(lower: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| lower.contains(p))
}

fn has_four_digit_year(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() < 4 {
        return false;
    }
    for win in bytes.windows(4) {
        if win.iter().all(|b| b.is_ascii_digit())
            && ((win[0] == b'1' && win[1] == b'9') || (win[0] == b'2' && win[1] == b'0'))
        {
            return true;
        }
    }
    false
}

fn has_relative_time_window(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "最近",
            "近一年",
            "近1年",
            "近半年",
            "近6个月",
            "近六个月",
            "近三个月",
            "近3个月",
            "近一月",
            "近1个月",
            "近30天",
            "本月",
            "上个月",
            "上月",
            "今年",
            "去年",
            "前年",
            "recent",
            "last month",
            "last year",
            "last 6",
            "last 3",
            "past year",
            "past 6",
            "past 3",
            "this year",
        ],
    )
}

fn user_requests_defaults(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "按默认",
            "默认直接搜",
            "帮我默认",
            "直接默认",
            "用默认",
            "你来决定",
            "随便选",
            "先按推荐",
            "按推荐直接",
            "default",
        ],
    )
}

fn user_specifies_sar_level_or_purpose(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "slc",
            "burst",
            "grd",
            "rslc",
            "gslc",
            "gunw",
            "l1.1",
            "l11",
            "scansar",
            "disp-s1",
            "licsar",
            "insar",
            "dinsar",
            "sbas",
            "干涉",
            "形变",
            "沉降",
            "滑坡",
            "地震",
            "洪涝",
            "洪水",
            "水体",
            "后向散射",
        ],
    )
}

fn user_specifies_optical_route(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "sentinel-2",
            "sentinel2",
            "哨兵2",
            "哨兵-2",
            "哨兵二号",
            "s2 l2a",
            "s2-l2a",
            "s2 l1c",
            "s2_sr",
            "s2 sr",
            "landsat",
            "陆地卫星",
            "hls",
            "l30",
            "s30",
            "gee",
            "earth engine",
        ],
    ) || contains_s2_token(lower)
}

fn contains_s2_token(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "s2" || tok == "s2a" || tok == "s2b")
}

fn detect_sar_family(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "sar",
            "雷达",
            "sentinel-1",
            "sentinel1",
            "哨兵1",
            "哨兵-1",
            "哨兵一号",
            "insar",
            "dinsar",
            "sbas",
            "nisar",
            "alos",
            "palsar",
            "slc",
            "grd",
            "burst",
            "rslc",
            "gslc",
            "gunw",
            "disp-s1",
            "licsar",
            "干涉",
            "形变",
            "沉降",
            "滑坡",
        ],
    ) || lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "s1")
}

fn detect_optical_family(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "光学",
            "optical",
            "sentinel-2",
            "sentinel2",
            "哨兵2",
            "哨兵-2",
            "哨兵二号",
            "landsat",
            "陆地卫星",
            "hls",
            "ndvi",
            "真彩色",
            "多光谱",
            "热红外",
            "地表温度",
            "lst",
        ],
    ) || contains_s2_token(lower)
}

fn format_assumptions_hint_zh(
    assumptions: &[AssumptionEntry],
    alternatives: &[AlternativeRoute],
) -> Option<String> {
    if assumptions.is_empty() && alternatives.is_empty() {
        return None;
    }
    let mut lines = vec!["检索假设与替代方案：".to_owned()];
    for entry in assumptions {
        if let Some(ref lim) = entry.limitation_zh {
            lines.push(format!(
                "- {}：{}（{}；注意：{}）",
                entry.label_zh, entry.assumed_value, entry.reason_zh, lim
            ));
        } else {
            lines.push(format!(
                "- {}：{}（{}）",
                entry.label_zh, entry.assumed_value, entry.reason_zh
            ));
        }
    }
    if !alternatives.is_empty() {
        let alt_labels: Vec<String> = alternatives
            .iter()
            .map(|a| format!("{}（{}）", a.label_zh, a.description_zh))
            .collect();
        lines.push(format!("- 可选替代方案：{}", alt_labels.join("；")));
    }
    Some(lines.join("\n"))
}

fn build_default_sar_assumptions_and_alternatives(
    sar_level_assumed: &str,
) -> (Vec<AssumptionEntry>, Vec<AlternativeRoute>) {
    let limitation = if sar_level_assumed.eq_ignore_ascii_case("GRD") {
        Some(
            "默认 GRD 仅含幅度不含复数相位，不可用于 InSAR 干涉测量；如需形变监测请改搜 Sentinel-1 SLC 或 SLC-Burst。"
                .to_owned(),
        )
    } else {
        Some(
            "若研究目的为洪涝水体或后向散射强度分类而非 InSAR 干涉，可改选轻量的 Sentinel-1 GRD 或 GEE 云端 S1 GRD。"
                .to_owned(),
        )
    };
    let assumptions = vec![AssumptionEntry {
        axis_id: "sar_product_level".to_owned(),
        label_zh: "SAR 产品级别".to_owned(),
        assumed_value: sar_level_assumed.to_owned(),
        reason_zh: "未指定具体研究目的或产品级别时的默认选择".to_owned(),
        limitation_zh: limitation,
    }];
    let alternatives = vec![
        AlternativeRoute {
            axis_id: "sar_product_level".to_owned(),
            choice_value: "SLC-BURST".to_owned(),
            label_zh: "Sentinel-1 SLC-Burst".to_owned(),
            description_zh: "保留复数相位，仅下载目标区域子条带".to_owned(),
            resource_ids: vec_str(&["science.sentinel-1.slc-burst.v1"]),
        },
        AlternativeRoute {
            axis_id: "sar_product_level".to_owned(),
            choice_value: "NISAR_RSLC_GSLC_GUNW".to_owned(),
            label_zh: "NISAR L 与 S 波段 RSLC".to_owned(),
            description_zh: "L 波段支持 AOI 子集，S 波段经 Bhoonidhi 获取".to_owned(),
            resource_ids: vec_str(&[
                "science.nisar.l.rslc.provisional.v1",
                "science.nisar.s.ssar.rslc.v1",
            ]),
        },
        AlternativeRoute {
            axis_id: "sar_product_level".to_owned(),
            choice_value: "ALOS2_L1_1".to_owned(),
            label_zh: "ALOS-2 PALSAR-2 L1.1".to_owned(),
            description_zh: "L 波段植被区相干性更优".to_owned(),
            resource_ids: vec_str(&["science.alos-2.palsar-2.scansar-l1.1.v1"]),
        },
        AlternativeRoute {
            axis_id: "sar_product_level".to_owned(),
            choice_value: "GRD".to_owned(),
            label_zh: "Sentinel-1 GRD".to_owned(),
            description_zh: "仅幅度无相位，不可用于 InSAR，适合水体洪涝".to_owned(),
            resource_ids: vec_str(&["science.sentinel-1.standard.v1", "science.gee.s1-grd.v1"]),
        },
    ];
    (assumptions, alternatives)
}

fn build_default_optical_assumptions_and_alternatives(
) -> (Vec<AssumptionEntry>, Vec<AlternativeRoute>) {
    let assumptions = vec![AssumptionEntry {
        axis_id: "optical_sensor_route".to_owned(),
        label_zh: "光学传感器路线".to_owned(),
        assumed_value: "Sentinel-2 L2A（10m 地表反射率）".to_owned(),
        reason_zh: "未指定具体光学传感器时的默认高分辨率路线".to_owned(),
        limitation_zh: Some(
            "Sentinel-2 不含热红外波段；如需地表温度或更长历史存档，请改选 Landsat C2 L2（USGS M2M 需账号，MPC 与 Earth Search STAC 镜像免 USGS 账号）或 GEE 云端。".to_owned(),
        ),
    }];
    let alternatives = vec![
        AlternativeRoute {
            axis_id: "optical_sensor_route".to_owned(),
            choice_value: "landsat-c2-l2-download".to_owned(),
            label_zh: "Landsat C2 L2 整景下载".to_owned(),
            description_zh: "30m 含热红外；USGS M2M 需账号，MPC 与 Earth Search 镜像免账号检索"
                .to_owned(),
            resource_ids: vec_str(&["science.landsat.c2-l2.v1"]),
        },
        AlternativeRoute {
            axis_id: "optical_sensor_route".to_owned(),
            choice_value: "gee-cloud-optical".to_owned(),
            label_zh: "GEE 云端 Landsat 8 与 9 C2 T1 L2、S2 SR".to_owned(),
            description_zh: "免下载原始整包，适合云端时序分析与合成".to_owned(),
            resource_ids: vec_str(&[
                "science.gee.landsat8.v1",
                "science.gee.landsat9.v1",
                "science.gee.s2-sr.v1",
            ]),
        },
    ];
    (assumptions, alternatives)
}

fn has_retrieval_intent(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "检索",
            "搜索",
            "查找",
            "查询",
            "搜一下",
            "查一下",
            "找一下",
            "搜",
            "下载",
            "获取",
            "盘点",
            "可用",
            "有哪些数据",
            "数据覆盖",
            "search",
            "find",
            "query",
            "fetch",
            "download",
            "inventory",
            "list",
            "available",
        ],
    )
}

fn is_conceptual_question(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "什么是",
            "是什么",
            "为什么",
            "怎么理解",
            "有何区别",
            "有什么区别",
            "原理",
            "科普",
            "解释一下",
            "介绍一下",
            "what is",
            "how does",
            "explain",
            "difference between",
        ],
    )
}

/// Deterministic clarity check on raw user retrieval text.
pub fn assess_retrieval_clarity(user_text: &str) -> ClarificationAssessment {
    let lower = user_text.trim().to_ascii_lowercase();
    if is_conceptual_question(&lower) && !has_retrieval_intent(&lower) {
        return ClarificationAssessment {
            level: ClarificationLevel::Proceed,
            detected_families: Vec::new(),
            missing_axes: Vec::new(),
            proposed_assumptions: Vec::new(),
            alternatives: Vec::new(),
            assumptions_markdown_hint_zh: None,
        };
    }
    let has_sar = detect_sar_family(&lower);
    let has_optical = detect_optical_family(&lower);
    let mut detected_families = Vec::new();
    if has_sar {
        detected_families.push("sar".to_owned());
    }
    if has_optical {
        detected_families.push("optical".to_owned());
    }

    if detected_families.is_empty() {
        return ClarificationAssessment {
            level: ClarificationLevel::Proceed,
            detected_families,
            missing_axes: Vec::new(),
            proposed_assumptions: Vec::new(),
            alternatives: Vec::new(),
            assumptions_markdown_hint_zh: None,
        };
    }

    let has_sar_spec = !has_sar || user_specifies_sar_level_or_purpose(&lower);
    let has_optical_spec = !has_optical || user_specifies_optical_route(&lower);
    let has_time = has_four_digit_year(&lower) || has_relative_time_window(&lower);
    let wants_default = user_requests_defaults(&lower);

    let mut missing_axes = Vec::new();
    if (has_sar && !has_sar_spec) || (has_optical && !has_optical_spec) {
        missing_axes.push(purpose_axis());
    }
    if has_sar && !has_sar_spec {
        missing_axes.push(sar_product_level_axis());
    }
    if has_optical && !has_optical_spec {
        missing_axes.push(optical_sensor_route_axis());
    }
    if !has_time {
        missing_axes.push(time_window_axis());
    }

    if missing_axes.is_empty() {
        return ClarificationAssessment {
            level: ClarificationLevel::Proceed,
            detected_families,
            missing_axes,
            proposed_assumptions: Vec::new(),
            alternatives: Vec::new(),
            assumptions_markdown_hint_zh: None,
        };
    }

    let mut proposed_assumptions = Vec::new();
    let mut alternatives = Vec::new();
    if has_sar && !has_sar_spec {
        let (a, alt) = build_default_sar_assumptions_and_alternatives("SLC");
        proposed_assumptions.extend(a);
        alternatives.extend(alt);
    }
    if has_optical && !has_optical_spec {
        let (a, alt) = build_default_optical_assumptions_and_alternatives();
        proposed_assumptions.extend(a);
        alternatives.extend(alt);
    }
    if !has_time {
        proposed_assumptions.push(AssumptionEntry {
            axis_id: "time_window".to_owned(),
            label_zh: "时间窗口".to_owned(),
            assumed_value: "最近 6 个月".to_owned(),
            reason_zh: "用户未指定具体年份或起止日期".to_owned(),
            limitation_zh: Some("如关注历史事件或长时序形变，请指定具体起止日期。".to_owned()),
        });
    }

    let level = if wants_default {
        ClarificationLevel::ProceedWithAssumptions
    } else {
        ClarificationLevel::AskBeforeSearch
    };
    let hint = format_assumptions_hint_zh(&proposed_assumptions, &alternatives);

    ClarificationAssessment {
        level,
        detected_families,
        missing_axes,
        proposed_assumptions,
        alternatives,
        assumptions_markdown_hint_zh: hint,
    }
}

/// Inspect a concrete `search_start` step in `propose_plan` so the host attaches
/// deterministic physics caveats (`GRD` non-InSAR, Landsat auth tiers, missing
/// time window) regardless of model output.
pub fn assess_search_plan_step(
    resource_id: &str,
    filters: &Value,
    time_range: &Value,
    user_text: &str,
    question_answered: bool,
) -> ClarificationAssessment {
    let lower = user_text.trim().to_ascii_lowercase();
    let base = assess_retrieval_clarity(user_text);
    let is_s1_standard = matches!(
        resource_id,
        "science.sentinel-1.standard.v1" | "science.sentinel-1.slc.v1"
    );
    let is_sar = resource_id.contains("sentinel-1")
        || resource_id.contains("nisar")
        || resource_id.contains("alos")
        || resource_id == "science.gee.s1-grd.v1";
    let is_optical = resource_id.contains("sentinel-2")
        || resource_id.contains("landsat")
        || resource_id.contains("hls")
        || resource_id.contains("gee.s2");

    let mut detected_families = Vec::new();
    if is_sar {
        detected_families.push("sar".to_owned());
    }
    if is_optical {
        detected_families.push("optical".to_owned());
    }
    if detected_families.is_empty() {
        detected_families = base.detected_families;
    }

    let mut proposed_assumptions = Vec::new();
    let mut alternatives = Vec::new();
    let mut missing_axes = Vec::new();

    let processing_levels: Vec<String> = filters
        .get("processing_levels")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .collect()
        })
        .unwrap_or_default();
    let selects_grd = processing_levels
        .iter()
        .any(|l| l == "GRD" || l.starts_with("GRD_"))
        || resource_id == "science.gee.s1-grd.v1";
    let explicitly_wants_amplitude = contains_any(
        &lower,
        &["grd", "洪涝", "洪水", "水体", "后向散射", "幅度", "强度"],
    );

    if is_s1_standard && processing_levels.is_empty() && !resource_id.ends_with(".slc.v1") {
        let (a, alt) = build_default_sar_assumptions_and_alternatives(
            "未限定 processing_levels（混合 SLC 与 GRD）",
        );
        proposed_assumptions.extend(a);
        alternatives.extend(alt);
        if !question_answered && !user_requests_defaults(&lower) {
            missing_axes.push(sar_product_level_axis());
        }
    } else if selects_grd && !explicitly_wants_amplitude {
        proposed_assumptions.push(AssumptionEntry {
            axis_id: "sar_product_level".to_owned(),
            label_zh: "SAR 产品级别".to_owned(),
            assumed_value: "GRD（仅幅度）".to_owned(),
            reason_zh: "当前检索请求选择了 GRD 幅度检测产品".to_owned(),
            limitation_zh: Some(
                "GRD 仅含幅度不含相位，不可用于 InSAR 干涉测形变；如需形变监测请改搜 Sentinel-1 SLC 或 SLC-Burst。"
                    .to_owned(),
            ),
        });
        alternatives.push(AlternativeRoute {
            axis_id: "sar_product_level".to_owned(),
            choice_value: "SLC".to_owned(),
            label_zh: "Sentinel-1 SLC".to_owned(),
            description_zh: "保留复数相位，可用于 InSAR、DInSAR、SBAS".to_owned(),
            resource_ids: vec_str(&["science.sentinel-1.standard.v1"]),
        });
    }

    if resource_id == "science.landsat.c2-l2.v1" && !question_answered {
        proposed_assumptions.push(AssumptionEntry {
            axis_id: "optical_sensor_route".to_owned(),
            label_zh: "光学获取路线".to_owned(),
            assumed_value: "Landsat C2 L2 整景下载".to_owned(),
            reason_zh: "已选择 30m 含热红外的 Landsat Collection 2 Level-2".to_owned(),
            limitation_zh: Some(
                "USGS M2M 渠道需账号；MPC 与 Earth Search STAC 镜像可免 USGS 账号检索；免下载云端时序分析可改用 GEE Landsat 8 与 9 C2 T1 L2。"
                    .to_owned(),
            ),
        });
        alternatives.push(AlternativeRoute {
            axis_id: "optical_sensor_route".to_owned(),
            choice_value: "gee-cloud-optical".to_owned(),
            label_zh: "GEE 云端 Landsat 8 与 9 C2 T1 L2".to_owned(),
            description_zh: "免下载原始整包，适合云端分析".to_owned(),
            resource_ids: vec_str(&["science.gee.landsat8.v1", "science.gee.landsat9.v1"]),
        });
    }

    let time_missing = time_range.is_null()
        || time_range
            .as_object()
            .is_some_and(|m| m.get("start").is_none_or(Value::is_null));
    if time_missing {
        proposed_assumptions.push(AssumptionEntry {
            axis_id: "time_window".to_owned(),
            label_zh: "时间窗口".to_owned(),
            assumed_value: "未限定起止时间".to_owned(),
            reason_zh: "检索未传 time_range".to_owned(),
            limitation_zh: Some("结果可能跨越多年度，建议按研究时段缩小范围。".to_owned()),
        });
        if !question_answered && !user_requests_defaults(&lower) {
            missing_axes.push(time_window_axis());
        }
    }

    let level = if !missing_axes.is_empty() && !question_answered && !user_requests_defaults(&lower)
    {
        ClarificationLevel::AskBeforeSearch
    } else if !proposed_assumptions.is_empty() {
        ClarificationLevel::ProceedWithAssumptions
    } else {
        ClarificationLevel::Proceed
    };
    let hint = format_assumptions_hint_zh(&proposed_assumptions, &alternatives);

    ClarificationAssessment {
        level,
        detected_families,
        missing_axes,
        proposed_assumptions,
        alternatives,
        assumptions_markdown_hint_zh: hint,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambiguous_wuhan_sar_and_optical_requires_clarification() {
        let assessment = assess_retrieval_clarity("检索武汉市的可用sar数据和光学数据");
        assert_eq!(assessment.level, ClarificationLevel::AskBeforeSearch);
        assert_eq!(assessment.detected_families, vec!["sar", "optical"]);

        let axis_ids: Vec<&str> = assessment
            .missing_axes
            .iter()
            .map(|a| a.axis_id.as_str())
            .collect();
        assert!(axis_ids.contains(&"purpose"));
        assert!(axis_ids.contains(&"sar_product_level"));
        assert!(axis_ids.contains(&"optical_sensor_route"));
        assert!(axis_ids.contains(&"time_window"));

        let sar_axis = assessment
            .missing_axes
            .iter()
            .find(|a| a.axis_id == "sar_product_level")
            .unwrap();
        let grd = sar_axis.choices.iter().find(|c| c.value == "GRD").unwrap();
        assert_eq!(grd.insar_phase_capable, Some(false));
        assert!(grd.description_zh.contains("不可用于 InSAR"));
        let slc = sar_axis.choices.iter().find(|c| c.value == "SLC").unwrap();
        assert_eq!(slc.insar_phase_capable, Some(true));
        let burst = sar_axis
            .choices
            .iter()
            .find(|c| c.value == "SLC-BURST")
            .unwrap();
        assert_eq!(burst.insar_phase_capable, Some(true));
        assert!(sar_axis
            .choices
            .iter()
            .any(|c| c.value == "NISAR_RSLC_GSLC_GUNW"));
        assert!(sar_axis.choices.iter().any(|c| c.value == "ALOS2_L1_1"));

        let opt_axis = assessment
            .missing_axes
            .iter()
            .find(|a| a.axis_id == "optical_sensor_route")
            .unwrap();
        let landsat = opt_axis
            .choices
            .iter()
            .find(|c| c.value == "landsat-c2-l2-download")
            .unwrap();
        assert!(landsat.description_zh.contains("USGS M2M"));
        assert!(opt_axis
            .choices
            .iter()
            .any(|c| c.value == "gee-cloud-optical"));
    }

    #[test]
    fn explicit_wuhan_2025_s1_slc_proceeds_directly() {
        let assessment = assess_retrieval_clarity("检索武汉市2025年Sentinel-1 SLC升轨");
        assert_eq!(assessment.level, ClarificationLevel::Proceed);
        assert_eq!(assessment.detected_families, vec!["sar"]);
        assert!(assessment.missing_axes.is_empty());
        assert!(assessment.proposed_assumptions.is_empty());
    }

    #[test]
    fn explicit_default_request_proceeds_with_assumptions_disclosure() {
        let assessment = assess_retrieval_clarity("按默认直接搜武汉市sar数据和光学数据");
        assert_eq!(assessment.level, ClarificationLevel::ProceedWithAssumptions);
        assert!(!assessment.proposed_assumptions.is_empty());
        assert!(!assessment.alternatives.is_empty());
        let hint = assessment.assumptions_markdown_hint_zh.unwrap();
        assert!(hint.contains("检索假设与替代方案"));
        assert!(hint.contains("GRD"));
        assert!(hint.contains("Landsat"));
    }

    #[test]
    fn search_plan_step_flags_unprompted_grd_and_mixed_s1() {
        let mixed = assess_search_plan_step(
            "science.sentinel-1.standard.v1",
            &json!({}),
            &json!({"start": "2025-01-01T00:00:00Z", "end": "2025-12-31T00:00:00Z"}),
            "检索武汉市2025年sar数据",
            false,
        );
        assert_eq!(mixed.level, ClarificationLevel::AskBeforeSearch);
        assert!(mixed
            .assumptions_markdown_hint_zh
            .as_deref()
            .unwrap()
            .contains("GRD"));

        let grd_warn = assess_search_plan_step(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["GRD"]}),
            &json!({"start": "2025-01-01T00:00:00Z", "end": "2025-12-31T00:00:00Z"}),
            "检索武汉市2025年sar数据",
            true,
        );
        assert_eq!(grd_warn.level, ClarificationLevel::ProceedWithAssumptions);
        assert!(grd_warn.proposed_assumptions[0]
            .limitation_zh
            .as_deref()
            .unwrap()
            .contains("不可用于 InSAR"));

        let grd_hd_warn = assess_search_plan_step(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["GRD_HD", "GRD_HS", "GRD_MD", "GRD_MS"]}),
            &json!({"start": "2025-01-01T00:00:00Z", "end": "2025-12-31T00:00:00Z"}),
            "按默认直接搜武汉市sar数据和光学数据",
            false,
        );
        assert_eq!(
            grd_hd_warn.level,
            ClarificationLevel::ProceedWithAssumptions
        );
        assert!(grd_hd_warn.proposed_assumptions[0]
            .limitation_zh
            .as_deref()
            .unwrap()
            .contains("不可用于 InSAR"));

        let clean_slc = assess_search_plan_step(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["SLC"], "flight_direction": "ASCENDING"}),
            &json!({"start": "2025-01-01T00:00:00Z", "end": "2025-12-31T00:00:00Z"}),
            "检索武汉市2025年Sentinel-1 SLC升轨",
            false,
        );
        assert_eq!(clean_slc.level, ClarificationLevel::Proceed);
        assert!(clean_slc.proposed_assumptions.is_empty());
    }

    #[test]
    fn source_summaries_distinguish_sar_levels_and_optical_routes() {
        let s1 = source_summary("science.sentinel-1.standard.v1").unwrap();
        assert!(s1.product_level_note_zh.contains("SLC"));
        assert!(s1.product_level_note_zh.contains("GRD"));
        assert!(s1.product_level_note_zh.contains("不可用于 InSAR"));
        assert_eq!(s1.auth_tier, "earthdata_required");

        let burst = source_summary("science.sentinel-1.slc-burst.v1").unwrap();
        assert_eq!(burst.insar_phase_capable, Some(true));

        let landsat = source_summary("science.landsat.c2-l2.v1").unwrap();
        assert!(landsat.product_level_note_zh.contains("USGS M2M"));
        assert!(landsat.product_level_note_zh.contains("GEE"));
        assert_eq!(landsat.auth_tier, "usgs_m2m_or_public_stac");

        let gee_l9 = source_summary("science.gee.landsat9.v1").unwrap();
        assert_eq!(gee_l9.auth_tier, "gee_cloud_no_raw_download");
        assert!(gee_l9.product_level_note_zh.contains("免下载"));
    }

    #[test]
    fn greeting_and_conceptual_questions_stay_proceed() {
        let hi = assess_retrieval_clarity("你好，什么是 InSAR？");
        assert_eq!(hi.level, ClarificationLevel::Proceed);
        assert!(hi.detected_families.is_empty());

        let pure_hi = assess_retrieval_clarity("你好");
        assert_eq!(pure_hi.level, ClarificationLevel::Proceed);
        assert!(pure_hi.detected_families.is_empty());
    }
}
