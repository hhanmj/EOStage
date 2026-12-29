//! Scientific retrieval decision axes and deterministic clarification grader.
//!
//! Pure data and heuristics (zero I/O, zero desktop/UI dependencies) shared by
//! `capabilities_get`, `source_list`, and the Agent graded clarification gate.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;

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

/// Whether the user has already answered or dismissed a scientific retrieval
/// clarification question in this run.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalQuestionState {
    #[default]
    Unasked,
    Answered,
    Dismissed,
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
                auth_tier: "earthdata_or_gee_project".to_owned(),
                product_class: "sar_amplitude_or_optical".to_owned(),
                insar_phase_capable: Some(false),
                recommended_for: vec_str(&["洪涝监测", "水体提取", "地物分类", "后向散射强度"]),
            },
            DecisionChoice {
                value: "optical_monitoring".to_owned(),
                label_zh: "光学植被、真彩色与热红外监测".to_owned(),
                description_zh: "派生 Sentinel-2 L2A（10m）、Landsat C2 L2（30m 含热红外）或 GEE 云端时序分析。".to_owned(),
                auth_tier: "public_stac_or_usgs_or_gee_project".to_owned(),
                product_class: "optical_surface_reflectance".to_owned(),
                insar_phase_capable: None,
                recommended_for: vec_str(&["NDVI", "地物分类", "真彩色底图", "地表温度"]),
            },
            DecisionChoice {
                value: "multi_sensor_inventory".to_owned(),
                label_zh: "多源可用数据盘点对比".to_owned(),
                description_zh: "并列对比 SAR（明确区分 SLC 与 GRD）与光学路线（Sentinel-2、Landsat C2 及 GEE 云端工具集）。".to_owned(),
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
                description_zh: "L 与 S 波段新一代 SAR：RSLC 与 GSLC 保留复数相位可用于干涉计算，GUNW 为已解缠干涉相位产品。统一检索目前仅查 L1 RSLC（L2 GSLC 与 GUNW 走 nisar_products 扩展检索）。".to_owned(),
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
                auth_tier: "earthdata_or_gee_project".to_owned(),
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
                description_zh: "统一检索支持 L1 RSLC（L 波段走 Earthdata 支持 AOI 子集，S 波段走 Bhoonidhi）；L2 GSLC 与 GUNW 走 nisar_products 扩展检索。".to_owned(),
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
                description_zh: "10m 地表反射率，不含热红外波段；CDSE 需账号，MPC 与 Earth Search 公开 STAC 镜像可免账号检索。".to_owned(),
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
                description_zh: "免下载原始整包、免 USGS 与 Earthdata 账号（需配置 GEE 云项目凭据，走 gee_* 云端工具集执行，不直接调用 search_start）。".to_owned(),
                auth_tier: "gee_cloud_project_required".to_owned(),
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
            "landsat_auth_note_zh": "Landsat Collection 2 L2 整景下载中 USGS M2M 渠道需账号；MPC 与 Earth Search 公开 STAC 镜像可免 USGS 账号检索；GEE 云端路线免下载原始整包与 USGS/Earthdata 账号（需配置 GEE 云项目凭据，走 gee_* 工具集分析）。",
        }
    })
}

/// Concise source-level decision metadata for `source_list`.
pub fn source_summary(resource_id: &str) -> Option<SourceDecisionSummary> {
    let summary = match resource_id {
        "science.sentinel-1.standard.v1" => SourceDecisionSummary {
            product_level_note_zh: "含 SLC（保留复数相位，可用于 InSAR 干涉）与 GRD（仅幅度无相位，不可用于 InSAR，适合洪涝、水体与后向散射分类）。".to_owned(),
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.sentinel-1.slc-burst.v1" => SourceDecisionSummary {
            product_level_note_zh: "TOPS 子条带 SLC，保留复数相位，轻量化定向 InSAR（需 Earthdata 账号）。".to_owned(),
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: Some(true),
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.nisar.l.rslc.provisional.v1" => SourceDecisionSummary {
            product_level_note_zh: "NISAR L 波段 L1 RSLC（保留复数相位，可用于 InSAR 形变，大区域推荐 AOI 子集裁剪；统一检索固定仅查 L1 RSLC，L2 GSLC 与 GUNW 请走 nisar_products 扩展检索）。".to_owned(),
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
        "science.alos.palsar.v1" => SourceDecisionSummary {
            product_level_note_zh: "ALOS-1 PALSAR（L 波段）；含保留复数相位的 L1.1 与仅幅度不可干涉的 L1.5、RTC_LOW_RES、RTC_HI_RES、KMZ 产品（需 Earthdata 账号）。".to_owned(),
            auth_tier: "earthdata_required".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "sar_product_level", "sar_sensor_family", "time_window"]),
        },
        "science.sentinel-2.l2a.v1" => SourceDecisionSummary {
            product_level_note_zh: "10m 地表反射率整景下载，不含热红外波段；CDSE 需账号，MPC 与 Earth Search 公开 STAC 镜像可免账号检索。".to_owned(),
            auth_tier: "public_stac_or_cdse".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.sentinel-2.l1c.v1" => SourceDecisionSummary {
            product_level_note_zh: "10m 大气表观反射率整景下载（CDSE 渠道，未做大气校正，不含热红外波段）。".to_owned(),
            auth_tier: "cdse_or_public".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.landsat.c2-l2.v1" => SourceDecisionSummary {
            product_level_note_zh: "30m 含热红外 Collection 2 Level-2 整景下载；USGS M2M 需账号，MPC 与 Earth Search 镜像免 USGS 账号检索；免下载云端分析请走 GEE 云端工具集。".to_owned(),
            auth_tier: "usgs_m2m_or_public_stac".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.hls.l30.v2" | "science.hls.s30.v2" => SourceDecisionSummary {
            product_level_note_zh: "HLS 30m 协调 Landsat 与 Sentinel-2 地表反射率产品（公开 STAC 镜像免账号检索）。".to_owned(),
            auth_tier: "public_stac".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.gee.landsat8.v1" | "science.gee.landsat9.v1" => SourceDecisionSummary {
            product_level_note_zh: "GEE 云端 Landsat 8 与 9 C2 T1 L2；免下载原始整包、免 USGS 与 Earthdata 账号（需配置 GEE 云项目凭据）；不可直接传给 search_start，请走 gee_* 云端工具集。".to_owned(),
            auth_tier: "gee_cloud_project_required".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.gee.s2-sr.v1" => SourceDecisionSummary {
            product_level_note_zh: "GEE 云端 Sentinel-2 SR；免下载原始整包（需配置 GEE 云项目凭据）；不可直接传给 search_start，请走 gee_* 云端工具集。".to_owned(),
            auth_tier: "gee_cloud_project_required".to_owned(),
            insar_phase_capable: None,
            decision_axes: vec_str(&["purpose", "optical_sensor_route", "time_window"]),
        },
        "science.gee.s1-grd.v1" => SourceDecisionSummary {
            product_level_note_zh: "GEE 云端 Sentinel-1 GRD；仅幅度无相位，不可用于 InSAR 干涉，适合水体、洪涝与分类时序；需配置 GEE 云项目凭据并走 gee_* 云端工具集。".to_owned(),
            auth_tier: "gee_cloud_project_required".to_owned(),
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

fn has_numeric_relative_window_zh(lower: &str) -> bool {
    for prefix in ["最近", "过去", "近"] {
        let mut rest = lower;
        while let Some(pos) = rest.find(prefix) {
            let after = rest[pos + prefix.len()..].trim_start();
            rest = &rest[pos + prefix.len()..];
            let mut chars = after.chars().peekable();
            let mut saw_num = false;
            while let Some(&c) = chars.peek() {
                if c.is_ascii_digit()
                    || matches!(
                        c,
                        '一' | '二'
                            | '两'
                            | '三'
                            | '四'
                            | '五'
                            | '六'
                            | '七'
                            | '八'
                            | '九'
                            | '十'
                            | '半'
                    )
                {
                    saw_num = true;
                    chars.next();
                } else {
                    break;
                }
            }
            if !saw_num {
                continue;
            }
            let unit_tail: String = chars.collect::<String>();
            let unit_trimmed = unit_tail.trim_start();
            if ["个月", "月", "年", "周", "天", "日"]
                .iter()
                .any(|u| unit_trimmed.starts_with(u))
            {
                return true;
            }
        }
    }
    false
}

fn has_numeric_relative_window_en(lower: &str) -> bool {
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    for win in tokens.windows(3) {
        if matches!(win[0], "last" | "past")
            && win[1].bytes().all(|b| b.is_ascii_digit())
            && matches!(
                win[2],
                "day" | "days" | "week" | "weeks" | "month" | "months" | "year" | "years"
            )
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
            "今年",
            "去年",
            "前年",
            "本月",
            "上个月",
            "上月",
            "recent",
            "last month",
            "last year",
            "past year",
            "this year",
        ],
    ) || has_numeric_relative_window_zh(lower)
        || has_numeric_relative_window_en(lower)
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
            "l1.5",
            "rtc",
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

fn contains_s2_token(lower: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "s2" || tok == "s2a" || tok == "s2b")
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
            "sentinel-3",
            "sentinel3",
            "哨兵3",
            "哨兵-3",
            "哨兵三号",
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
            "modis",
            "ecostress",
            "emit",
            "enmap",
            "viirs",
            "black marble",
            "worldcover",
            "gaofen",
            "高分",
            "zy-3",
            "zy3",
            "资源三号",
            "gee",
            "earth engine",
        ],
    ) || contains_s2_token(lower)
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|tok| matches!(tok, "gf1" | "gf2" | "gf3" | "gf6"))
}

fn is_auxiliary_data_only(lower: &str) -> bool {
    let mentions_aux = contains_any(
        lower,
        &[
            "dem",
            "高程",
            "地形",
            "dsm",
            "dtm",
            "aw3d",
            "srtm",
            "cop30",
            "cop90",
            "fabdem",
            "nasadem",
            "aster",
            "orbit",
            "poeorb",
            "resorb",
            "精密轨道",
            "定轨",
            "星历",
            "gacos",
            "era5",
            "ionex",
            "电离层",
            "对流层",
        ],
    );
    if !mentions_aux {
        return false;
    }
    let mentions_imagery = contains_any(
        lower,
        &[
            "slc",
            "grd",
            "burst",
            "rslc",
            "gslc",
            "gunw",
            "sar数据",
            "sar影像",
            "雷达数据",
            "雷达影像",
            "光学",
            "optical",
            "sentinel-2",
            "sentinel2",
            "landsat",
            "modis",
            "ecostress",
            "emit",
            "sentinel-3",
            "hls",
        ],
    );
    !mentions_imagery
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
            "sentinel-3",
            "sentinel3",
            "哨兵3",
            "哨兵-3",
            "哨兵三号",
            "landsat",
            "陆地卫星",
            "hls",
            "modis",
            "ecostress",
            "emit",
            "enmap",
            "viirs",
            "black marble",
            "worldcover",
            "ndvi",
            "真彩色",
            "多光谱",
            "热红外",
            "地表温度",
            "lst",
        ],
    ) || contains_s2_token(lower)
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
            "的区别",
            "有哪些极化",
            "什么模式",
            "怎么选",
            "如何选择",
            "原理",
            "科普",
            "解释一下",
            "介绍一下",
            "讲讲",
            "what is",
            "how does",
            "why ",
            "explain",
            "difference between",
        ],
    )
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
            "帮我搜",
            "帮我查",
            "帮我找",
            "帮我下",
            "下载",
            "获取",
            "盘点",
            "有哪些数据",
            "数据覆盖",
            "可用",
            "按默认",
            "默认直接搜",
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

fn is_non_retrieval_local_or_ui_action(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "裁剪本地",
            "本地已有",
            "地图上开启",
            "图层预览",
            "快视图叠加",
            "切换底图",
        ],
    )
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
    limitation: Option<String>,
) -> (Vec<AssumptionEntry>, Vec<AlternativeRoute>) {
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
            choice_value: "NISAR_RSLC".to_owned(),
            label_zh: "NISAR L 与 S 波段 L1 RSLC".to_owned(),
            description_zh: "L 波段支持 AOI 子集，S 波段经 Bhoonidhi 获取；L2 GSLC 与 GUNW 走 nisar_products 扩展检索".to_owned(),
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
            description_zh: "仅幅度无相位，不可用于 InSAR，适合水体洪涝（GEE 云端 S1 GRD 需走 gee_* 工具集）".to_owned(),
            resource_ids: vec_str(&["science.sentinel-1.standard.v1"]),
        },
    ];
    (assumptions, alternatives)
}

fn gee_cloud_optical_alternative() -> AlternativeRoute {
    AlternativeRoute {
        axis_id: "optical_sensor_route".to_owned(),
        choice_value: "gee-cloud-optical".to_owned(),
        label_zh: "GEE 云端 Landsat 8 与 9 C2 T1 L2、S2 SR".to_owned(),
        description_zh: "免下载原始整包、免 USGS 与 Earthdata 账号（需配置 GEE 云项目凭据，请激活 GEE 工具集调用 gee_catalog_search 与 gee_cloud_analyze，不直接传给 search_start）".to_owned(),
        resource_ids: Vec::new(),
    }
}

fn build_optical_assumptions_and_alternatives(
    resource_id: &str,
) -> (Vec<AssumptionEntry>, Vec<AlternativeRoute>) {
    match resource_id {
        "science.landsat.c2-l2.v1" => (
            vec![AssumptionEntry {
                axis_id: "optical_sensor_route".to_owned(),
                label_zh: "光学获取路线".to_owned(),
                assumed_value: "Landsat C2 L2（30m 整景下载）".to_owned(),
                reason_zh: "已选择 30m 含热红外的 Landsat Collection 2 Level-2".to_owned(),
                limitation_zh: Some(
                    "USGS M2M 渠道需账号；MPC 与 Earth Search 公开 STAC 镜像可免 USGS 账号检索；免下载云端时序分析请改走 GEE 工具集（需配置 GEE 云项目凭据）。".to_owned(),
                ),
            }],
            vec![
                AlternativeRoute {
                    axis_id: "optical_sensor_route".to_owned(),
                    choice_value: "sentinel-2-l2a".to_owned(),
                    label_zh: "Sentinel-2 L2A（10m 整景下载）".to_owned(),
                    description_zh: "更高空间分辨率，不含热红外；MPC 与 Earth Search STAC 镜像免账号检索".to_owned(),
                    resource_ids: vec_str(&["science.sentinel-2.l2a.v1"]),
                },
                gee_cloud_optical_alternative(),
            ],
        ),
        "science.hls.l30.v2" | "science.hls.s30.v2" => (
            vec![AssumptionEntry {
                axis_id: "optical_sensor_route".to_owned(),
                label_zh: "光学获取路线".to_owned(),
                assumed_value: "HLS 30m 协调地表反射率".to_owned(),
                reason_zh: "未指定具体光学路线时的默认协调产品".to_owned(),
                limitation_zh: Some("不含热红外波段；如需更高分辨率可选 Sentinel-2 L2A（10m），如需热红外可选 Landsat C2 L2。".to_owned()),
            }],
            vec![
                AlternativeRoute {
                    axis_id: "optical_sensor_route".to_owned(),
                    choice_value: "sentinel-2-l2a".to_owned(),
                    label_zh: "Sentinel-2 L2A（10m）".to_owned(),
                    description_zh: "10m 高分辨率地表反射率".to_owned(),
                    resource_ids: vec_str(&["science.sentinel-2.l2a.v1"]),
                },
                AlternativeRoute {
                    axis_id: "optical_sensor_route".to_owned(),
                    choice_value: "landsat-c2-l2-download".to_owned(),
                    label_zh: "Landsat C2 L2 整景下载".to_owned(),
                    description_zh: "30m 含热红外；USGS M2M 需账号，MPC 与 Earth Search 镜像免账号检索".to_owned(),
                    resource_ids: vec_str(&["science.landsat.c2-l2.v1"]),
                },
                gee_cloud_optical_alternative(),
            ],
        ),
        _ => (
            vec![AssumptionEntry {
                axis_id: "optical_sensor_route".to_owned(),
                label_zh: "光学传感器路线".to_owned(),
                assumed_value: "Sentinel-2 L2A（10m 地表反射率）".to_owned(),
                reason_zh: "未指定具体光学传感器时的默认高分辨率路线".to_owned(),
                limitation_zh: Some(
                    "Sentinel-2 不含热红外波段；如需地表温度或更长历史存档，请改选 Landsat C2 L2（USGS M2M 需账号，MPC 与 Earth Search STAC 镜像免 USGS 账号）或 GEE 云端工具集。".to_owned(),
                ),
            }],
            vec![
                AlternativeRoute {
                    axis_id: "optical_sensor_route".to_owned(),
                    choice_value: "landsat-c2-l2-download".to_owned(),
                    label_zh: "Landsat C2 L2 整景下载".to_owned(),
                    description_zh: "30m 含热红外；USGS M2M 需账号，MPC 与 Earth Search 镜像免账号检索".to_owned(),
                    resource_ids: vec_str(&["science.landsat.c2-l2.v1"]),
                },
                gee_cloud_optical_alternative(),
            ],
        ),
    }
}

fn describe_sar_selection(
    resource_id: &str,
    processing_levels: &[String],
) -> (String, Option<String>) {
    let selects_grd = processing_levels
        .iter()
        .any(|l| l == "GRD" || l.starts_with("GRD_"))
        || resource_id == "science.gee.s1-grd.v1";
    let selects_alos1_non_phase = resource_id == "science.alos.palsar.v1"
        && processing_levels.iter().any(|l| {
            matches!(
                l.as_str(),
                "L1.5" | "RTC_LOW_RES" | "RTC_HI_RES" | "KMZ" | "L2.2"
            )
        });
    if selects_grd {
        (
            "GRD（仅幅度）".to_owned(),
            Some(
                "默认 GRD 仅含幅度不含复数相位，不可用于 InSAR 干涉测形变；如需形变监测请改搜 Sentinel-1 SLC 或 SLC-Burst。"
                    .to_owned(),
            ),
        )
    } else if selects_alos1_non_phase {
        (
            format!("ALOS-1 PALSAR（{}）", processing_levels.join("、")),
            Some(
                "所选 ALOS-1 PALSAR 级别为幅度或地理编码产品，不含复数相位，不可用于 InSAR 干涉；如需干涉请改选 L1.1。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.sentinel-1.slc-burst.v1" {
        (
            "Sentinel-1 SLC-Burst（保留复数相位）".to_owned(),
            Some(
                "若研究目的为洪涝水体或后向散射强度分类而非 InSAR 干涉，可改选轻量的 Sentinel-1 GRD。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.nisar.l.rslc.provisional.v1" {
        (
            "NISAR L 波段 L1 RSLC（保留复数相位）".to_owned(),
            Some(
                "统一检索仅查 L1 RSLC；如需 L2 GSLC 或已解缠 GUNW 请走 nisar_products 扩展检索；若仅需水体与强度变化可改选 Sentinel-1 GRD。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.nisar.s.ssar.rslc.v1" {
        (
            "NISAR S 波段 RSLC（保留复数相位）".to_owned(),
            Some(
                "经 ISRO Bhoonidhi 渠道获取（不支持 frame_coverage 筛选）；若仅需水体与强度变化可改选 Sentinel-1 GRD。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.alos-2.palsar-2.scansar-l1.1.v1" {
        (
            "ALOS-2 PALSAR-2 ScanSAR L1.1（L 波段，保留复数相位）".to_owned(),
            Some(
                "L 波段植被区相干性优于 C 波段（需 Earthdata 账号）；若仅需水体与强度变化可改选轻量的 Sentinel-1 GRD。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.alos.palsar.v1" {
        if processing_levels.is_empty() {
            (
                "ALOS-1 PALSAR（未限定 processing_levels，可能混合 L1.1 与幅度产品）".to_owned(),
                Some(
                    "ALOS-1 PALSAR 中仅 L1.1 保留复数相位可用于 InSAR；L1.5、RTC_LOW_RES、RTC_HI_RES、KMZ 为幅度或地理编码产品，不可用于干涉。"
                        .to_owned(),
                ),
            )
        } else {
            (
                format!("ALOS-1 PALSAR（{}）", processing_levels.join("、")),
                Some(
                    "若包含 L1.1 则保留复数相位可用于 InSAR；若仅需水体与强度变化可改选 Sentinel-1 GRD。"
                        .to_owned(),
                ),
            )
        }
    } else if resource_id == "science.opera.disp-s1.v1" {
        (
            "OPERA DISP-S1（已解算 InSAR 位移产品）".to_owned(),
            Some(
                "该产品已直接提供解算后的地表位移结果，无需自行执行干涉解算；如需原始复数相位请改选 Sentinel-1 SLC。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.comet.licsar.v1" {
        (
            "COMET LiCSAR（预生成 Sentinel-1 干涉图与速度产品）".to_owned(),
            Some(
                "该产品为预生成干涉与速度成果；如需自行控制基线或解缠参数请改选 Sentinel-1 SLC 或 SLC-Burst。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.sentinel-1.standard.v1" && processing_levels.is_empty() {
        (
            "未限定 processing_levels（混合 SLC 与 GRD）".to_owned(),
            Some(
                "混合结果中包含 GRD（仅幅度无相位，不可用于 InSAR 干涉）与 SLC（保留复数相位）；请按研究目的明确筛选。"
                    .to_owned(),
            ),
        )
    } else if resource_id == "science.sentinel-1.standard.v1" {
        (
            "Sentinel-1 SLC（保留复数相位）".to_owned(),
            Some(
                "若研究目的为洪涝水体或后向散射强度分类而非 InSAR 干涉，可改选轻量的 Sentinel-1 GRD（或通过 gee_* 工具集使用 GEE 云端 S1 GRD）。"
                    .to_owned(),
            ),
        )
    } else {
        let label = if processing_levels.is_empty() {
            format!("{resource_id}（SAR 产品，未限定 processing_levels）")
        } else {
            format!("{resource_id}（{}）", processing_levels.join("、"))
        };
        (
            label,
            Some(
                "请核对该 SAR 数据源的产品级别是否保留复数相位；仅幅度产品不可用于 InSAR 干涉。"
                    .to_owned(),
            ),
        )
    }
}

/// Determine which scientific decision axes (`purpose`, `sar_product_level`,
/// `optical_sensor_route`, `time_window`) a question card payload actually covers.
/// Pure administrative boundary cards and unrelated orbit/polarization questions
/// return an empty set so they never suppress checks on missing fork axes.
pub fn resolved_axes_from_question_payload(payload: &Value) -> BTreeSet<String> {
    let mut axes = BTreeSet::new();
    let is_admin_only_options = |opts: &[Value]| -> bool {
        !opts.is_empty()
            && opts.iter().all(|opt| {
                let val = opt
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                val.starts_with("datav:")
                    || val.starts_with("nominatim:")
                    || val.starts_with("relation:")
            })
    };
    let collect_from_item =
        |id: &str, header: &str, prompt: &str, opts: &[Value], out: &mut BTreeSet<String>| {
            if is_admin_only_options(opts) {
                return;
            }
            let id_l = id.trim().to_ascii_lowercase();
            let mut haystack = format!("{id_l} {header} {prompt}").to_ascii_lowercase();
            for opt in opts {
                for field in ["value", "label_zh", "description_zh"] {
                    if let Some(s) = opt.get(field).and_then(Value::as_str) {
                        haystack.push(' ');
                        haystack.push_str(&s.to_ascii_lowercase());
                    }
                }
            }
            if id_l == "purpose"
                || contains_any(
                    &haystack,
                    &[
                        "研究目的",
                        "主要用途",
                        "分析目的",
                        "insar_deformation",
                        "surface_water_backscatter",
                        "optical_monitoring",
                        "multi_sensor_inventory",
                        "insar 形变",
                        "地表形变",
                        "洪涝",
                        "水体提取",
                        "后向散射",
                    ],
                )
            {
                out.insert("purpose".to_owned());
            }
            if matches!(
                id_l.as_str(),
                "sar_product_level" | "product_level" | "sar_level"
            ) || contains_any(
                &haystack,
                &[
                    "slc",
                    "grd",
                    "burst",
                    "rslc",
                    "gslc",
                    "gunw",
                    "l1.1",
                    "l1.5",
                    "rtc",
                    "产品级别",
                    "产品类型",
                    "产品等级",
                    "processing_level",
                ],
            ) {
                out.insert("sar_product_level".to_owned());
            }
            if matches!(
                id_l.as_str(),
                "optical_sensor_route" | "optical_route" | "optical_source" | "optical_sensor"
            ) || contains_any(
                &haystack,
                &[
                    "sentinel-2",
                    "sentinel2",
                    "哨兵2",
                    "哨兵-2",
                    "哨兵二号",
                    "landsat",
                    "陆地卫星",
                    "hls",
                    "modis",
                    "ecostress",
                    "gee",
                    "光学路线",
                    "光学源",
                    "光学传感器",
                    "获取路线",
                    "光学产品",
                ],
            ) || contains_s2_token(&haystack)
            {
                out.insert("optical_sensor_route".to_owned());
            }
            if matches!(id_l.as_str(), "time_window" | "time_range" | "window")
                || contains_any(
                    &haystack,
                    &[
                        "时间窗",
                        "时间范围",
                        "时段",
                        "年份",
                        "起止时间",
                        "起止日期",
                        "最近 3 个月",
                        "最近 6 个月",
                        "最近 1 年",
                        "time_window",
                        "time_range",
                    ],
                )
            {
                out.insert("time_window".to_owned());
            }
        };

    if let Some(questions) = payload.get("questions").and_then(Value::as_array) {
        if !questions.is_empty() {
            for q in questions {
                let id = q.get("id").and_then(Value::as_str).unwrap_or("");
                let header = q.get("header_zh").and_then(Value::as_str).unwrap_or("");
                let prompt = q.get("question_zh").and_then(Value::as_str).unwrap_or("");
                let opts = q
                    .get("options")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                collect_from_item(id, header, prompt, opts, &mut axes);
            }
            return axes;
        }
    }
    let id = payload.get("id").and_then(Value::as_str).unwrap_or("");
    let header = payload
        .get("title_zh")
        .and_then(Value::as_str)
        .unwrap_or("");
    let prompt = payload
        .get("question_zh")
        .and_then(Value::as_str)
        .unwrap_or("");
    let opts = payload
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    collect_from_item(id, header, prompt, opts, &mut axes);
    axes
}

/// Deterministic clarity check on raw user retrieval text.
pub fn assess_retrieval_clarity(user_text: &str) -> ClarificationAssessment {
    let lower = user_text.trim().to_ascii_lowercase();
    if is_conceptual_question(&lower)
        || is_non_retrieval_local_or_ui_action(&lower)
        || !has_retrieval_intent(&lower)
        || is_auxiliary_data_only(&lower)
    {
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
        let (a, alt) = build_default_sar_assumptions_and_alternatives(
            "SLC",
            Some(
                "若研究目的为洪涝水体或后向散射强度分类而非 InSAR 干涉，可改选轻量的 Sentinel-1 GRD（GRD 仅含幅度不含相位，不可用于 InSAR 干涉）。"
                    .to_owned(),
            ),
        );
        proposed_assumptions.extend(a);
        alternatives.extend(alt);
    }
    if has_optical && !has_optical_spec {
        let (a, alt) = build_optical_assumptions_and_alternatives("science.sentinel-2.l2a.v1");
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

/// Inspect a concrete `search_start` step in `propose_plan`, preserving the
/// user-prompt clarity verdict (`assess_retrieval_clarity`) so model-guessed
/// defaults never silently erase missing axes or suppress `assumptions_hint`.
pub fn assess_search_plan_step(
    resource_id: &str,
    filters: &Value,
    time_range: &Value,
    user_text: &str,
    question_state: RetrievalQuestionState,
) -> ClarificationAssessment {
    let default_axes: BTreeSet<String> = if question_state == RetrievalQuestionState::Answered {
        [
            "purpose",
            "sar_product_level",
            "optical_sensor_route",
            "time_window",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    } else {
        BTreeSet::new()
    };
    assess_search_plan_step_with_axes(
        resource_id,
        filters,
        time_range,
        user_text,
        question_state,
        &default_axes,
    )
}

/// Same as [`assess_search_plan_step`], but checks each missing axis against the
/// exact set of scientific axes resolved by answered question cards in this run.
pub fn assess_search_plan_step_with_axes(
    resource_id: &str,
    filters: &Value,
    time_range: &Value,
    user_text: &str,
    question_state: RetrievalQuestionState,
    resolved_axes: &BTreeSet<String>,
) -> ClarificationAssessment {
    // Non-imagery auxiliary resources (DEM, orbit, atmospheric, ionospheric)
    // never belong to SAR/optical product-level clarification.
    if !resource_id.is_empty() && !resource_id.starts_with("science.") {
        return ClarificationAssessment {
            level: ClarificationLevel::Proceed,
            detected_families: Vec::new(),
            missing_axes: Vec::new(),
            proposed_assumptions: Vec::new(),
            alternatives: Vec::new(),
            assumptions_markdown_hint_zh: None,
        };
    }

    let axis_resolved = |axis_id: &str| -> bool {
        question_state == RetrievalQuestionState::Answered && resolved_axes.contains(axis_id)
    };
    let sar_level_resolved = axis_resolved("sar_product_level");
    let optical_route_resolved = axis_resolved("optical_sensor_route");
    let time_resolved = axis_resolved("time_window");
    let purpose_resolved = axis_resolved("purpose");

    let lower = user_text.trim().to_ascii_lowercase();
    let wants_default = user_requests_defaults(&lower);
    let dismissed = question_state == RetrievalQuestionState::Dismissed;
    let base = assess_retrieval_clarity(user_text);
    let base_missing_ids: Vec<&str> = base
        .missing_axes
        .iter()
        .map(|a| a.axis_id.as_str())
        .collect();
    let base_missing_purpose = base_missing_ids.contains(&"purpose");
    let base_missing_sar_level = base_missing_ids.contains(&"sar_product_level");
    let base_missing_optical_route = base_missing_ids.contains(&"optical_sensor_route");
    let base_missing_time = base_missing_ids.contains(&"time_window");

    let is_sar = resource_id.contains("sentinel-1")
        || resource_id.contains("nisar")
        || resource_id.contains("alos")
        || resource_id == "science.opera.disp-s1.v1"
        || resource_id == "science.comet.licsar.v1"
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
        detected_families = base.detected_families.clone();
    }

    let mut proposed_assumptions = Vec::new();
    let mut alternatives = Vec::new();
    let mut missing_axes = Vec::new();

    let needs_purpose = ((is_sar && base_missing_sar_level && !sar_level_resolved)
        || (is_optical && base_missing_optical_route && !optical_route_resolved))
        && base_missing_purpose
        && !purpose_resolved
        && !dismissed
        && !wants_default;
    if needs_purpose {
        missing_axes.push(purpose_axis());
    }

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

    if is_sar {
        let is_s1_standard = resource_id == "science.sentinel-1.standard.v1";
        let mixed_s1 = is_s1_standard && processing_levels.is_empty();
        if (base_missing_sar_level && !sar_level_resolved) || mixed_s1 {
            let (assumed_label, limitation) =
                describe_sar_selection(resource_id, &processing_levels);
            let (a, alt) =
                build_default_sar_assumptions_and_alternatives(&assumed_label, limitation);
            proposed_assumptions.extend(a);
            alternatives.extend(alt);
            if !sar_level_resolved && !dismissed && !wants_default {
                missing_axes.push(sar_product_level_axis());
            }
        } else if selects_grd && !explicitly_wants_amplitude {
            let (assumed_label, limitation) =
                describe_sar_selection(resource_id, &processing_levels);
            proposed_assumptions.push(AssumptionEntry {
                axis_id: "sar_product_level".to_owned(),
                label_zh: "SAR 产品级别".to_owned(),
                assumed_value: assumed_label,
                reason_zh: "当前检索请求选择了 GRD 幅度检测产品".to_owned(),
                limitation_zh: limitation,
            });
            alternatives.push(AlternativeRoute {
                axis_id: "sar_product_level".to_owned(),
                choice_value: "SLC".to_owned(),
                label_zh: "Sentinel-1 SLC".to_owned(),
                description_zh: "保留复数相位，可用于 InSAR、DInSAR、SBAS".to_owned(),
                resource_ids: vec_str(&["science.sentinel-1.standard.v1"]),
            });
        }
    }

    if is_optical
        && !optical_route_resolved
        && (base_missing_optical_route || resource_id == "science.landsat.c2-l2.v1")
    {
        let (a, alt) = build_optical_assumptions_and_alternatives(resource_id);
        proposed_assumptions.extend(a);
        alternatives.extend(alt);
        if base_missing_optical_route && !optical_route_resolved && !dismissed && !wants_default {
            missing_axes.push(optical_sensor_route_axis());
        }
    }

    let time_missing_in_input = time_range.is_null()
        || time_range
            .as_object()
            .is_some_and(|m| m.get("start").is_none_or(Value::is_null));
    if time_missing_in_input {
        proposed_assumptions.push(AssumptionEntry {
            axis_id: "time_window".to_owned(),
            label_zh: "时间窗口".to_owned(),
            assumed_value: "未限定起止时间".to_owned(),
            reason_zh: "检索未传 time_range".to_owned(),
            limitation_zh: Some("结果可能跨越多年度，建议按研究时段缩小范围。".to_owned()),
        });
        if !time_resolved && !dismissed && !wants_default {
            missing_axes.push(time_window_axis());
        }
    } else if base_missing_time && !time_resolved {
        let start = time_range
            .get("start")
            .and_then(Value::as_str)
            .unwrap_or("未指定");
        let end = time_range
            .get("end")
            .and_then(Value::as_str)
            .unwrap_or("至今");
        proposed_assumptions.push(AssumptionEntry {
            axis_id: "time_window".to_owned(),
            label_zh: "时间窗口".to_owned(),
            assumed_value: format!("{start} 至 {end}"),
            reason_zh: "用户未指定具体年份或起止日期，已采用默认推断时间窗".to_owned(),
            limitation_zh: Some("如关注特定历史事件或长时序形变，请指定具体起止日期。".to_owned()),
        });
        if !dismissed && !wants_default {
            missing_axes.push(time_window_axis());
        }
    }

    let level = if !dismissed && !wants_default && !missing_axes.is_empty() {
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
        let nisar = sar_axis
            .choices
            .iter()
            .find(|c| c.value == "NISAR_RSLC_GSLC_GUNW")
            .unwrap();
        assert!(nisar.description_zh.contains("GUNW 为已解缠"));

        let opt_axis = assessment
            .missing_axes
            .iter()
            .find(|a| a.axis_id == "optical_sensor_route")
            .unwrap();
        let gee = opt_axis
            .choices
            .iter()
            .find(|c| c.value == "gee-cloud-optical")
            .unwrap();
        assert!(gee.description_zh.contains("GEE 云项目凭据"));
        assert!(gee.description_zh.contains("gee_*"));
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
    fn model_guessed_defaults_do_not_bypass_missing_axes_or_assumptions() {
        // Unasked broad query with model-guessed SLC + 6m dates still flags AskBeforeSearch!
        let sar_guessed = assess_search_plan_step(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["SLC"]}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "检索武汉市的可用sar数据和光学数据",
            RetrievalQuestionState::Unasked,
        );
        assert_eq!(sar_guessed.level, ClarificationLevel::AskBeforeSearch);
        let ids: Vec<&str> = sar_guessed
            .missing_axes
            .iter()
            .map(|a| a.axis_id.as_str())
            .collect();
        assert!(ids.contains(&"purpose"));
        assert!(ids.contains(&"sar_product_level"));
        assert!(ids.contains(&"time_window"));

        // Defaulted query with model-guessed Sentinel-2 L2A + 6m dates MUST still disclose assumptions!
        let opt_defaulted = assess_search_plan_step(
            "science.sentinel-2.l2a.v1",
            &json!({}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "按默认直接搜武汉市sar数据和光学数据",
            RetrievalQuestionState::Unasked,
        );
        assert_eq!(
            opt_defaulted.level,
            ClarificationLevel::ProceedWithAssumptions
        );
        let hint = opt_defaulted.assumptions_markdown_hint_zh.unwrap();
        assert!(hint.contains("不含热红外"));
        assert!(hint.contains("Landsat C2 L2"));
        assert!(hint.contains("2026-06-29T00:00:00Z"));
        // Verify fake science.gee.* IDs are NOT placed into AlternativeRoute.resource_ids.
        assert!(opt_defaulted
            .alternatives
            .iter()
            .flat_map(|a| a.resource_ids.iter())
            .all(|rid| !rid.starts_with("science.gee.")));
    }

    #[test]
    fn dismissed_question_preserves_assumptions_disclosure() {
        let landsat = assess_search_plan_step(
            "science.landsat.c2-l2.v1",
            &json!({}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "检索武汉市的可用sar数据和光学数据",
            RetrievalQuestionState::Dismissed,
        );
        assert_eq!(landsat.level, ClarificationLevel::ProceedWithAssumptions);
        let hint = landsat.assumptions_markdown_hint_zh.unwrap();
        assert!(hint.contains("USGS M2M"));
        assert!(hint.contains("GEE"));
    }

    #[test]
    fn dem_orbit_conceptual_and_secondary_sensors_avoid_false_positives() {
        for q in [
            "检索武汉市的 NISAR DEM 数据",
            "下载那曲 ALOS World 3D 30m DEM",
            "检索武汉 2025 年 Sentinel-1 精密轨道数据",
            "获取哨兵1号 POEORB 定轨文件",
            "你好，什么是 InSAR？",
            "什么是 SAR SLC 和 GRD 的区别，分别在什么场景可用？",
            "为什么 InSAR 不能用下载的 GRD 数据？",
            "讲讲 SAR SLC 和 GRD 的区别",
            "帮我裁剪本地已有的 Sentinel-1 SLC 数据",
            "在地图上开启 SAR 图层预览",
            "检索武汉近两年的 Sentinel-1 SLC 升轨",
            "检索武汉过去5年的 Sentinel-1 SLC 升轨",
            "检索武汉 2025 年 MODIS NDVI",
            "检索武汉 2025 年 ECOSTRESS 地表温度",
        ] {
            let a = assess_retrieval_clarity(q);
            assert_eq!(
                a.level,
                ClarificationLevel::Proceed,
                "unexpected gate for: {q}"
            );
        }

        for rid in [
            "dem.nisar-dem.v1",
            "dem.aw3d30.v1",
            "orbit.sentinel-1.poeorb.v1",
        ] {
            let a = assess_search_plan_step(
                rid,
                &json!({}),
                &Value::Null,
                "检索相关数据",
                RetrievalQuestionState::Unasked,
            );
            assert_eq!(a.level, ClarificationLevel::Proceed, "aux resource {rid}");
            assert!(a.detected_families.is_empty());
        }
    }

    #[test]
    fn search_plan_step_flags_grd_variants_and_mixed_s1() {
        let grd_hd = assess_search_plan_step(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["GRD_HD", "GRD_HS", "GRD_MD", "GRD_MS"]}),
            &json!({"start": "2025-01-01T00:00:00Z", "end": "2025-12-31T00:00:00Z"}),
            "按默认直接搜武汉市sar数据和光学数据",
            RetrievalQuestionState::Unasked,
        );
        assert_eq!(grd_hd.level, ClarificationLevel::ProceedWithAssumptions);
        assert!(grd_hd.proposed_assumptions[0]
            .limitation_zh
            .as_deref()
            .unwrap()
            .contains("不可用于 InSAR"));

        let clean_slc = assess_search_plan_step(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["SLC"], "flight_direction": "ASCENDING"}),
            &json!({"start": "2025-01-01T00:00:00Z", "end": "2025-12-31T00:00:00Z"}),
            "检索武汉市2025年Sentinel-1 SLC升轨",
            RetrievalQuestionState::Unasked,
        );
        assert_eq!(clean_slc.level, ClarificationLevel::Proceed);
        assert!(clean_slc.proposed_assumptions.is_empty());
    }

    #[test]
    fn source_summaries_align_with_real_registry_resources() {
        assert!(source_summary("science.sentinel-1.slc.v1").is_none());

        let nisar_l = source_summary("science.nisar.l.rslc.provisional.v1").unwrap();
        assert!(nisar_l.product_level_note_zh.contains("固定仅查 L1 RSLC"));
        assert!(nisar_l.product_level_note_zh.contains("nisar_products"));

        let alos1 = source_summary("science.alos.palsar.v1").unwrap();
        assert!(alos1.product_level_note_zh.contains("L1.1"));
        assert!(alos1.product_level_note_zh.contains("不可干涉"));

        let hls = source_summary("science.hls.l30.v2").unwrap();
        assert_eq!(hls.auth_tier, "public_stac");

        let gee_l9 = source_summary("science.gee.landsat9.v1").unwrap();
        assert_eq!(gee_l9.auth_tier, "gee_cloud_project_required");
        assert!(gee_l9
            .product_level_note_zh
            .contains("不可直接传给 search_start"));
    }

    #[test]
    fn non_s1_sar_resources_never_mislabel_as_sentinel1_slc() {
        let alos2 = assess_search_plan_step(
            "science.alos-2.palsar-2.scansar-l1.1.v1",
            &json!({}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "按默认直接搜武汉市sar数据",
            RetrievalQuestionState::Unasked,
        );
        let alos2_val = &alos2.proposed_assumptions[0].assumed_value;
        assert!(
            alos2_val.contains("ALOS-2 PALSAR-2 ScanSAR L1.1"),
            "{alos2_val}"
        );
        assert!(!alos2_val.contains("Sentinel-1 SLC"), "{alos2_val}");

        let nisar_s = assess_search_plan_step(
            "science.nisar.s.ssar.rslc.v1",
            &json!({}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "按默认直接搜武汉市sar数据",
            RetrievalQuestionState::Dismissed,
        );
        let nisar_s_val = &nisar_s.proposed_assumptions[0].assumed_value;
        assert!(nisar_s_val.contains("NISAR S 波段 RSLC"), "{nisar_s_val}");
        assert!(!nisar_s_val.contains("Sentinel-1 SLC"), "{nisar_s_val}");

        let alos1 = assess_search_plan_step(
            "science.alos.palsar.v1",
            &json!({}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "按默认直接搜武汉市sar数据",
            RetrievalQuestionState::Dismissed,
        );
        let alos1_val = &alos1.proposed_assumptions[0].assumed_value;
        assert!(alos1_val.contains("ALOS-1 PALSAR"), "{alos1_val}");
        assert!(!alos1_val.contains("Sentinel-1 SLC"), "{alos1_val}");

        let opera = assess_search_plan_step(
            "science.opera.disp-s1.v1",
            &json!({}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "按默认直接搜武汉市sar数据",
            RetrievalQuestionState::Dismissed,
        );
        let opera_val = &opera.proposed_assumptions[0].assumed_value;
        assert!(opera_val.contains("OPERA DISP-S1"), "{opera_val}");
        assert!(!opera_val.contains("Sentinel-1 SLC"), "{opera_val}");

        let (other_val, _) = describe_sar_selection("science.custom-sar.experimental.v1", &[]);
        assert!(
            other_val.contains("science.custom-sar.experimental.v1"),
            "{other_val}"
        );
        assert!(!other_val.contains("Sentinel-1 SLC"), "{other_val}");
    }

    #[test]
    fn resolved_axes_tracking_keeps_unanswered_scientific_forks_gated() {
        let orbit_only = resolved_axes_from_question_payload(&json!({
            "question_zh": "请选择轨道方向：",
            "options": [
                {"label_zh": "升轨", "value": "ASCENDING"},
                {"label_zh": "降轨", "value": "DESCENDING"}
            ]
        }));
        assert!(orbit_only.is_empty(), "{orbit_only:?}");

        let time_only = resolved_axes_from_question_payload(&json!({
            "id": "time_window",
            "question_zh": "请选择时间范围：",
            "options": [
                {"label_zh": "最近 3 个月", "value": "recent_3m"},
                {"label_zh": "最近 1 年", "value": "recent_1y"}
            ]
        }));
        assert!(time_only.contains("time_window"));
        assert!(!time_only.contains("sar_product_level"));

        // Answering only time_window must NOT suppress missing sar_product_level!
        let still_missing = assess_search_plan_step_with_axes(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["SLC"]}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "帮我查武汉可用 SAR 数据",
            RetrievalQuestionState::Answered,
            &time_only,
        );
        assert_eq!(still_missing.level, ClarificationLevel::AskBeforeSearch);
        assert!(still_missing
            .missing_axes
            .iter()
            .any(|a| a.axis_id == "sar_product_level"));

        // Answering sar_product_level allows SAR search while still blocking optical!
        let mut sar_only = BTreeSet::new();
        sar_only.insert("sar_product_level".to_owned());
        sar_only.insert("time_window".to_owned());
        let sar_ok = assess_search_plan_step_with_axes(
            "science.sentinel-1.standard.v1",
            &json!({"processing_levels": ["SLC"]}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "检索武汉市的可用sar数据和光学数据",
            RetrievalQuestionState::Answered,
            &sar_only,
        );
        assert_eq!(sar_ok.level, ClarificationLevel::Proceed);

        let opt_blocked = assess_search_plan_step_with_axes(
            "science.sentinel-2.l2a.v1",
            &json!({}),
            &json!({"start": "2026-06-29T00:00:00Z", "end": "2026-12-29T00:00:00Z"}),
            "检索武汉市的可用sar数据和光学数据",
            RetrievalQuestionState::Answered,
            &sar_only,
        );
        assert_eq!(opt_blocked.level, ClarificationLevel::AskBeforeSearch);
        assert!(opt_blocked
            .missing_axes
            .iter()
            .any(|a| a.axis_id == "optical_sensor_route"));
    }
}
