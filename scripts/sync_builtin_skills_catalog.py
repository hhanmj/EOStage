#!/usr/bin/env python3
"""Sync built-in skill files under `ui/public/skills/` with `manifest.json` and `ui/src/lib/geoscienceSkillsCatalog.ts`."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SKILLS_DIR = ROOT / "ui" / "public" / "skills"
MANIFEST_PATH = SKILLS_DIR / "manifest.json"
CATALOG_TS_PATH = ROOT / "ui" / "src" / "lib" / "geoscienceSkillsCatalog.ts"
PAYLOADS_TS_PATH = ROOT / "ui" / "src" / "lib" / "geoscienceSkillsPayloads.ts"

CATALOG_HEADER = """/**
 * geoscienceSkillsCatalog.ts
 * Lightweight card metadata generated from ui/public/skills/ ({count} built-in skills).
 * Full SKILL.md and bundled file payloads are lazy-loaded on demand from geoscienceSkillsPayloads.ts.
 */

export interface SkillFileEntry {{
  path: string;
  sizeBytes: number;
  kind: "skill_md" | "license" | "reference" | "script" | "asset" | "agent" | "doc";
}}

export interface GeoscienceSkillPayload {{
  skillMd: string;
  bundledFileContents: Record<string, string>;
}}

export interface GeoscienceSkillPackage {{
  id: string;
  nameZh: string;
  nameEn: string;
  discipline: "insar-sar" | "gis-spatial" | "earth-env" | "skill-engineering";
  disciplineLabel: string;
  badge: "内置" | "官方" | "自定义";
  author: string;
  license: string;
  version: string;
  slashCommand: string;
  shortDescriptionZh: string;
  overviewZh: string;
  sharedComponents: string[];
  sharedComponentNote: string;
  workbenchTool: string | null;
  exampleTasks: string[];
  fileCount: number;
  totalBytes: number;
  files: SkillFileEntry[];
  skillMd?: string;
  bundledFileContents?: Record<string, string>;
}}

export const GEOSCIENCE_SKILL_PACKAGES: readonly GeoscienceSkillPackage[] = {json_payload};

let payloadModulePromise: Promise<Readonly<Record<string, GeoscienceSkillPayload>>> | null = null;

async function loadAllPayloads(): Promise<Readonly<Record<string, GeoscienceSkillPayload>>> {{
  if (!payloadModulePromise) {{
    payloadModulePromise = import("./geoscienceSkillsPayloads").then(
      (mod) => mod.GEOSCIENCE_SKILL_PAYLOADS,
    );
  }}
  return payloadModulePromise;
}}

export async function loadGeoscienceSkillPayload(
  skillId: string,
): Promise<GeoscienceSkillPayload | null> {{
  const payloads = await loadAllPayloads();
  return payloads[skillId] ?? null;
}}

export async function loadGeoscienceSkillFile(
  skillId: string,
  relPath: string,
): Promise<string | null> {{
  const payload = await loadGeoscienceSkillPayload(skillId);
  if (!payload) return null;
  if (relPath === "SKILL.md") return payload.skillMd;
  return payload.bundledFileContents[relPath] ?? null;
}}
"""

PAYLOADS_HEADER = """/**
 * geoscienceSkillsPayloads.ts
 * Lazy-loaded full SKILL.md and bundled file contents for {count} built-in skills.
 * Dynamically imported on demand by geoscienceSkillsCatalog.ts.
 */

import type {{ GeoscienceSkillPayload }} from "./geoscienceSkillsCatalog";

export const GEOSCIENCE_SKILL_PAYLOADS: Readonly<Record<string, GeoscienceSkillPayload>> = {json_payload};
"""

NEW_SKILL_METADATA: list[dict] = [
    {
        "id": "eo-analysis-recipes",
        "zip_name": "eostage-eo-recipes-plugin-1.0.0.zip",
        "nameZh": "遥感与生态水文分析配方知识库",
        "nameEn": "EO & GEE Analysis Recipes Cookbook",
        "discipline": "insar-sar",
        "disciplineLabel": "遥感与雷达测量",
        "badge": "内置",
        "author": "EOStage",
        "license": "Apache-2.0",
        "version": "1.3.0",
        "slashCommand": "/eo-analysis-recipes",
        "shortDescriptionZh": "涵盖 83 项 GEE Python 云端算子（含 Cloud Score+、Dynamic World、LandTrendr/CCDC 与科学护栏）及 16 项本地 GeoTIFF 统计配方。",
        "overviewZh": "集成 83 项 Google Earth Engine 云端分析配方（含与 EOStage 现有云端分析工具对接的科学定标、像元级去云、线性功率滤波与直接分块导出规范）及 16 项本地 GeoTIFF 分块流式统计配方，共 99 项即用卡片。",
        "sharedComponents": ["native-gis-runtime"],
        "sharedComponentNote": "配合内置 GEE 云端计算工具或本机 GDAL/PROJ 运行时",
        "workbenchTool": "gee_cloud_analyze",
        "exampleTasks": [
            "检索并应用 MODIS MOD17A2H 全年累计 GPP 与晴空质控合成配方",
            "按研究区计算 Sentinel-2 HARMONIZED 去云中位数 NDVI 与 NDWI",
            "对本地多时相 GeoTIFF 执行谐波拟合填补缺测（HANTS）与逐像元 Sen 斜率趋势分析",
        ],
    },
    {
        "id": "eo-agent-capability-routing",
        "zip_name": "eostage-eo-methodology-plugin-1.0.0.zip",
        "nameZh": "遥感智能体意图与工具匹配",
        "nameEn": "EO Agent Capability Routing",
        "discipline": "skill-engineering",
        "disciplineLabel": "技能工程与编排",
        "badge": "内置",
        "author": "EOStage",
        "license": "Apache-2.0",
        "version": "1.0.0",
        "slashCommand": "/eo-agent-capability-routing",
        "shortDescriptionZh": "将自然语言遥感请求拆解为可验证步骤，按可用工具、产品级别与返回证据选择调用或诚实降级。",
        "overviewZh": "面向多步遥感任务的意图拆解与工具能力匹配规程：明确检索影像、计算指数、导出栅格与验证落盘四类边界，核查前置访问条件并在能力缺失时保留已完成候选与诚实降级说明。",
        "sharedComponents": [],
        "sharedComponentNote": "纯编排与前置核验规程，无额外二进制依赖",
        "workbenchTool": None,
        "exampleTasks": [
            "评估当前可用工具链能否直接完成某县月度无云 NDVI 栅格交付并列出缺失前提",
        ],
    },
    {
        "id": "eo-model-explanation-review",
        "zip_name": "eostage-eo-methodology-plugin-1.0.0.zip",
        "nameZh": "遥感模型归因与误差解释",
        "nameEn": "EO Model Explanation Review",
        "discipline": "earth-env",
        "disciplineLabel": "地球与环境科学",
        "badge": "内置",
        "author": "EOStage",
        "license": "Apache-2.0",
        "version": "1.0.0",
        "slashCommand": "/eo-model-explanation-review",
        "shortDescriptionZh": "审查遥感分类与回归模型的 SHAP 归因、输出尺度可加性、波段共线性与分区残差误差边界。",
        "overviewZh": "规范遥感机器学习模型的 SHAP 贡献可加性复核（区分 log-odds 与概率尺度）、红光/近红外/NDVI 共线性特征组解释及分区残差诊断，严禁将模型特征依赖直接外推为生态因果干预结论。",
        "sharedComponents": [],
        "sharedComponentNote": "纯模型归因审查与误差诊断规程",
        "workbenchTool": None,
        "exampleTasks": [
            "核查随机森林生物量反演模型的 SHAP 特征归因尺度可加性与高共线波段解释边界",
        ],
    },
    {
        "id": "eo-model-transfer-evaluation",
        "zip_name": "eostage-eo-methodology-plugin-1.0.0.zip",
        "nameZh": "遥感模型跨区域评估与选型",
        "nameEn": "EO Model Transfer Evaluation",
        "discipline": "earth-env",
        "disciplineLabel": "地球与环境科学",
        "badge": "内置",
        "author": "EOStage",
        "license": "Apache-2.0",
        "version": "1.0.0",
        "slashCommand": "/eo-model-transfer-evaluation",
        "shortDescriptionZh": "面向同区插值、跨区迁移与未来预测任务设计空间与时间独立留出验证，核查分组重叠与泄漏。",
        "overviewZh": "针对遥感分类与回归模型的部署对齐验证规程：按空间块、行政区或时间窗口独立留出，自动核查训练集与测试集分组重叠泄漏，要求输出混淆矩阵、宏 F1 或原单位 MAE/RMSE。",
        "sharedComponents": [],
        "sharedComponentNote": "纯空间独立验证与迁移评估规程",
        "workbenchTool": None,
        "exampleTasks": [
            "我要把 A 市训练的 Sentinel-2 土地覆盖模型迁移到 B 市，如何设计无空间泄漏的评估方案？",
        ],
    },
    {
        "id": "eo-workbench-concept",
        "zip_name": "eostage-eo-methodology-plugin-1.0.0.zip",
        "nameZh": "遥感工作台任务状态与交付设计",
        "nameEn": "EO Workbench Concept Design",
        "discipline": "skill-engineering",
        "disciplineLabel": "技能工程与编排",
        "badge": "内置",
        "author": "EOStage",
        "license": "Apache-2.0",
        "version": "1.0.0",
        "slashCommand": "/eo-workbench-concept",
        "shortDescriptionZh": "将遥感功能需求梳理为用户任务、工作台状态契约、预览与物理落盘分离判据及可复现验收。",
        "overviewZh": "面向遥感工作台交互与状态机设计规程：严格区分数据可用性、质量合格、在线预览成功与本地文件落盘成功四类状态，确保参数变更后旧预览不冒充新结果。",
        "sharedComponents": [],
        "sharedComponentNote": "纯工作台状态契约与验收设计规程",
        "workbenchTool": None,
        "exampleTasks": [
            "把按城市制作月度植被指数图的需求拆解为工作台状态流转、异常兜底与验收条件",
        ],
    },
    {
        "id": "vector-zonal-analysis",
        "zip_name": "",
        "nameZh": "矢量空间连接与分区统计",
        "nameEn": "Vector & Zonal Geospatial Analysis",
        "discipline": "gis-spatial",
        "disciplineLabel": "GIS 与空间分析",
        "badge": "内置",
        "author": "EOStage",
        "license": "GPL-3.0-or-later",
        "version": "1.0.0",
        "slashCommand": "/vector-zonal-analysis",
        "shortDescriptionZh": "离线 CRS 安全的矢量缓冲区/面积守卫 (PHY-CRS-001)、拓扑空间连接及严格区分 0.0 与 NoData 的栅格分区统计脚本。",
        "overviewZh": "面向矢量与栅格联合统计的离线执行包（vector_zonal.py）：拒绝在经纬度地理坐标系上直接做米制缓冲区或面积计算，自动推荐 UTM/极射/等面积投影，支持无效几何修复与连接基数诊断，在分区统计中严格保留物理 0.0 并排除 NoData/NaN，分类栅格自动切换为众数与占比统计 (PHY-CRS-005)。",
        "sharedComponents": ["eostage-core"],
        "sharedComponentNote": "内附离线脚本 vector_zonal.py，在 geo_compute 沙箱运行并输出血缘侧车",
        "workbenchTool": None,
        "exampleTasks": [
            "对研究区各流域多边形统计 InSAR 沉降速率栅格的均值、中位数与分位数，严格保留 0.0",
            "对断层线执行 500 米缓冲区分析，若输入为 EPSG:4326 则自动重投影至合适 UTM 带",
        ],
    },
    {
        "id": "eo-raster-change",
        "zip_name": "",
        "nameZh": "光学光谱指数与变化检测",
        "nameEn": "Optical Raster Indices & Change Detection",
        "discipline": "earth-env",
        "disciplineLabel": "地球与环境科学",
        "badge": "内置",
        "author": "EOStage",
        "license": "GPL-3.0-or-later",
        "version": "1.0.0",
        "slashCommand": "/eo-raster-change",
        "shortDescriptionZh": "离线分块计算 NDVI/NDWI/NBR 与双时相变化检测，内置 S2/Landsat 辐射定标防重复校正守卫 (PHY-OPT-001) 与网格对齐校验。",
        "overviewZh": "面向本地光学栅格的离线分块处理脚本（eo_raster_change.py）：支持 Sentinel-2 L2A PB>=04.00 与 Landsat C2 L2 反射率定标并拦截重复偏移校正，严格验证多时相 CRS/形状/仿射变换一致 (PHY-CRS-004)，以全场景两遍流式 Welford 统计与 Otsu/均值±kσ 敏感度输出 change_stats.json 及血缘侧车。",
        "sharedComponents": ["eostage-core"],
        "sharedComponentNote": "内附离线脚本 eo_raster_change.py，在 geo_compute 沙箱运行并支持 --mask/--t1-mask/--t2-mask",
        "workbenchTool": None,
        "exampleTasks": [
            "使用两期 Sentinel-2 L2A PB>=04.00 波段计算对齐的 NDVI 变化量与 Otsu 阈值敏感度",
            "对 Landsat C2 L2 近红外与短波红外波段分块计算 NBR 指数并输出 -9999 NoData",
        ],
    },
    {
        "id": "publication-cartography",
        "zip_name": "",
        "nameZh": "期刊级科学制图与绘图",
        "nameEn": "Publication Cartography & Scientific Plotting",
        "discipline": "gis-spatial",
        "disciplineLabel": "GIS 与空间分析",
        "badge": "内置",
        "author": "EOStage",
        "license": "GPL-3.0-or-later",
        "version": "1.0.0",
        "slashCommand": "/publication-cartography",
        "shortDescriptionZh": "符合 Nature/GRL/RSE 栏宽规范的离线科学制图引擎，强制感知均匀色带、灰底 NoData 图例、投影比例尺与 SVG/PNG 双格式导出。",
        "overviewZh": "面向高水平地球科学论文插图的离线渲染包（pub_carto.py + nature_grl.mplstyle）：内置 Nature/GRL/RSE 物理栏宽预设与标准边距导出，拦截 jet/rainbow/gist_ncar 及其反向色带并支持 Crameri 色带，仅允许在投影坐标系上绘制米制比例尺，支持带 95% 置信带的时序误差棒绘图及原子写入。",
        "sharedComponents": ["eostage-core"],
        "sharedComponentNote": "内附离线脚本 pub_carto.py 与 nature_grl.mplstyle，通过 Agg 后端无头输出 PNG/SVG",
        "workbenchTool": None,
        "exampleTasks": [
            "按 Nature 双栏 183 mm 宽度绘制带 RdBu_r 零中心色带、比例尺和灰色 NoData 图例的形变速率图",
            "基于 GNSS CSV 时序绘制含 95% 置信阴影带与误差棒的 GRL 单栏插图",
        ],
    },
    {
        "id": "geodetic-qa-units",
        "zip_name": "",
        "nameZh": "大地基准、物理单位与质量检验",
        "nameEn": "Geodetic Reference Frames, Units & QA",
        "discipline": "insar-sar",
        "disciplineLabel": "遥感与雷达测量",
        "badge": "内置",
        "author": "EOStage",
        "license": "GPL-3.0-or-later",
        "version": "1.0.0",
        "slashCommand": "/geodetic-qa-units",
        "shortDescriptionZh": "离线大地测量与物理 QA 校验器：核查 WGS84/EGM2008/EGM96/NAVD88 基准、InSAR 升降轨二维分解条件数、cos(lat) 面积加权及单位换算。",
        "overviewZh": "面向大地测量与 InSAR 工作流的离线质检脚本（geodetic_qa.py）：区分椭球高与正高及不同大地水准面实现 (PHY-VDATUM-001/002)，支持右视与左视 (NISAR) 雷达视线向转垂向及双轨东西/垂向二维分解条件数检查 (PHY-SAR-001)，提供 cos(lat) 球面面积加权偏差检测 (PHY-CRS-002) 及 rad/m/mm/dB 单位规范化。",
        "sharedComponents": ["eostage-core"],
        "sharedComponentNote": "内附纯标准库脚本 geodetic_qa.py，在 geo_compute 沙箱输出 geodetic_qa_report.json",
        "workbenchTool": None,
        "exampleTasks": [
            "检查 EGM2008 DEM 与 WGS84 椭球高 GNSS 数据的高程基准兼容性并生成 QA 报告",
            "核验 Sentinel-1 或 NISAR 升降轨二维分解条件数并将解缠相位弧度换算为毫米",
        ],
    },
    {
        "id": "ecmwf-era5-atmospheric-analysis",
        "zip_name": "",
        "nameZh": "ECMWF 与 ARCO-ERA5 大气剖面及对流层分析",
        "nameEn": "ECMWF / ARCO-ERA5 Atmospheric & Tropospheric Analysis",
        "discipline": "insar-sar",
        "disciplineLabel": "遥感与雷达测量",
        "badge": "内置",
        "author": "EOStage",
        "license": "Apache-2.0",
        "version": "1.0.0",
        "slashCommand": "/ecmwf-era5-atmospheric-analysis",
        "shortDescriptionZh": "零认证直连 ARCO-ERA5（Zarr v3）、ECMWF Open Data 及可选 CDS API v2，计算 InSAR 成像时刻 ZHD/ZWD/LOS 延迟并与 GACOS 离线交叉核验。",
        "overviewZh": "面向 InSAR 对流层延迟诊断与成像时刻大气廓线分析的分层技能包：默认零认证读取 Google Cloud Public ARCO-ERA5 与 ECMWF Open Data，仅在需要 ERA5-Land 或归档 GRIB 时按存在性检测升级至 Copernicus CDS API v2；附带离线 tropo_crosscheck.py（NetworkPolicy::Deny 安全）用于 GACOS 与 ERA5 交叉核验及层结风险分级。",
        "sharedComponents": ["eostage-core"],
        "sharedComponentNote": "在线提取脚本需受限 HTTPS 白名单，交叉核验脚本 tropo_crosscheck.py 纯离线运行",
        "workbenchTool": None,
        "exampleTasks": [
            "针对 Sentinel-1 成像时刻规划 ARCO-ERA5 时空插值方案并计算 ZHD/ZWD/LOS 延迟",
            "离线交叉核验已暂存的 ARCO-ERA5 与 GACOS ZTD 时序残差及高程分层风险",
        ],
    },
]

URL_QUERY_OR_FRAG_RE = re.compile(r"https?://[^\s)\]>\"']+[?#][^\s)\]>\"']*")

BUNDLE_ALL_TEXT_IDS = {
    "eo-analysis-recipes",
    "eo-agent-capability-routing",
    "eo-model-explanation-review",
    "eo-model-transfer-evaluation",
    "eo-workbench-concept",
    "gee-textbook-cookbook",
    "sar-insar-textbook",
    "radar-satellite-analysis",
    "dem-datum-conversion",
    "s1-precise-orbit",
    "spatial-data-preflight",
    "geodata-license-provenance",
    "landsat-observation-availability",
    "geodetector-opgd",
    "vector-zonal-analysis",
    "eo-raster-change",
    "publication-cartography",
    "geodetic-qa-units",
    "ecmwf-era5-atmospheric-analysis",
    "zarr-dask-datacube",
    "uncertainty-and-units",
}

PARTIAL_METADATA_OVERRIDES: dict[str, dict] = {
    "gee-textbook-cookbook": {
        "version": "1.4.0",
        "shortDescriptionZh": "系统讲解 GEE 云端架构、Cloud Score+ 与 SCL 选型、谐波与趋势对比、Olofsson 无偏面积估计及 EECU 配额、自愈重试、论文制图与五大科学护栏 17 篇规程。",
        "overviewZh": "面向 Google Earth Engine Python 与云端分析的统一手册（5 章方法学教材 + 12 张工程实战守则卡）：覆盖光学去云与基线对齐、谐波回归与趋势/断点选型、空间独立交叉验证与 Olofsson (2014) 无偏面积、水文地形与预演分块导出，以及 EECU 150h 配额与 tileScale/空集合/429 恢复原则、论文级制图规范与五大负向科学护栏；与 99 项即用配方库 eo-analysis-recipes 互补。",
    },
    "sar-insar-textbook": {
        "version": "1.3.0",
        "shortDescriptionZh": "SAR 成像几何、D-InSAR 解缠、MintPy/SNAPHU 防呆排错、官方干涉与形变产品选型边界（LiCSAR/ARIA/OPERA/EGMS/HyP3）及高纬 DEM/轨道/大气改正 7 篇规程。",
        "overviewZh": "系统覆盖雷达斜距成像畸变、双轨 E-W/Vertical 分解与 LOS 物理语义、干涉相位五分量、SNAPHU/MCF 二维解缠与 MintPy 源码级静态陷阱/报错诊断、COMET-LiCSAR/ARIA GUNW/OPERA DISP-S1/EGMS L2A-L3/ASF HyP3 产品阶段边界、SRTM 60°N–56°S 高纬 DEM 替代选型，以及 AUX_POEORB/GACOS/ERA5 误差分离。",
    },
    "skill-creator": {
        "author": "Anthropic (anthropics/skills)",
        "license": "Apache-2.0",
    },
    "radar-satellite-analysis": {
        "nameZh": "SAR 与雷达卫星分析",
        "nameEn": "SAR & Radar Satellite Analysis",
        "author": "EOStage",
        "license": "GPL-3.0-or-later",
        "version": "2.3.0",
        "shortDescriptionZh": "面向 Sentinel-1（IW SLC 基线配对 / GRD / SLC-BURST）、ALOS-2 L 波段条带干涉、NISAR L/S 波段、精密轨道与 DEM 椭球高对齐及后向散射分析。",
        "overviewZh": "覆盖 EOStage 核心 SAR 与 InSAR 数据准备与干涉配对规程：包括 Sentinel-1 IW SLC 时空基线配对分支（Bperp < 150 m 与 6/12/24 天重访）、ALOS-2 PALSAR-2 L 波段植被穿透条带（SM1/SM3）滑坡与同震配对分支、POEORB/RESORB 精密轨道匹配、NISAR L/S 波段 AOI HDF5 子集裁剪、WGS84 椭球高 DEM 转换、GACOS 大气延迟批处理，以及 GRD dB 转线性功率与斑点滤波规程。",
        "exampleTasks": [
            "结合当前研究区检索 Sentinel-1 升降轨 IW SLC 影像，按 Bperp < 150 m 规划干涉对并匹配 AUX_POEORB 精密轨道",
            "针对高植被覆盖山区检索 ALOS-2 L 波段 SM1/SM3（HH 极化）干涉像对并规划配套 WGS84 椭球高 DEM",
            "如何针对数十 GB 的 NISAR L 波段 RSLC 数据仅按研究区 AOI 做远端 HDF5 子集裁剪？",
            "对 Sentinel-1 GRD VV/VH 分贝栅格做时空平均前，为什么必须先转换为线性功率？",
        ],
    },
    "dem-datum-conversion": {
        "version": "1.1.0",
    },
    "s1-precise-orbit": {
        "version": "1.1.0",
    },
    "geodetector-opgd": {
        "version": "2.0.0",
        "shortDescriptionZh": "洁净室最优参数地理探测器 (OPGD v2.0)：五种最优离散化（含几何间隔）、单样本层守卫、因子 q/非中心 F、交互、Welch/FDR 风险、显式生态探测与三联出版图。",
        "overviewZh": "面向沉降、滑坡或地表变化驱动归因的洁净室 OPGD 统计分析规程与脚本：自动搜索等距/分位数/自然断点/几何间隔/标准差五种离散方案并剔除单样本层，输出因子探测器 q 与非中心 F 检验 p 值、五类交互作用、带可选 BH FDR 的 Welch 风险检验、显式口径生态探测、三联 PNG/SVG 论文图及带 SHA-256 的 JSON 血缘侧车。",
        "sharedComponentNote": "内附纯标准库脚本 opgd_analysis.py 与绘图脚本 opgd_plot.py，在 geo_compute 沙箱离线运行",
    },
}


def classify_kind(rel_path: str) -> str:
    if rel_path == "SKILL.md":
        return "skill_md"
    if rel_path.startswith("references/"):
        return "reference"
    if rel_path.startswith("scripts/"):
        return "script"
    if rel_path.startswith("assets/"):
        return "asset"
    if rel_path.startswith("agents/"):
        return "agent"
    if rel_path.upper().startswith("LICENSE"):
        return "license"
    return "doc"



CATALOG_PACKAGES_RE = re.compile(
    r"GEOSCIENCE_SKILL_PACKAGES:\s*readonly\s+GeoscienceSkillPackage\[\]\s*=\s*(\[\s*\{[\s\S]*?\n\]|\[\]);"
)
PAYLOADS_MAP_RE = re.compile(
    r"GEOSCIENCE_SKILL_PAYLOADS:\s*Readonly<Record<string,\s*GeoscienceSkillPayload>>\s*=\s*(\{[\s\S]*?\n\}|\{\});"
)


def load_catalog_packages(catalog_path: Path | None = None) -> list[dict]:
    """Parse GEOSCIENCE_SKILL_PACKAGES from geoscienceSkillsCatalog.ts."""
    path = catalog_path or CATALOG_TS_PATH
    ts_txt = path.read_text(encoding="utf-8")
    match = CATALOG_PACKAGES_RE.search(ts_txt)
    assert match is not None, "Failed to parse GEOSCIENCE_SKILL_PACKAGES from geoscienceSkillsCatalog.ts"
    return json.loads(match.group(1))


def load_payload_map(payloads_path: Path | None = None) -> dict[str, dict]:
    """Parse GEOSCIENCE_SKILL_PAYLOADS from geoscienceSkillsPayloads.ts."""
    path = payloads_path or PAYLOADS_TS_PATH
    if not path.is_file():
        return {}
    pl_match = PAYLOADS_MAP_RE.search(path.read_text(encoding="utf-8"))
    if not pl_match:
        return {}
    return json.loads(pl_match.group(1))


def load_existing_ts_catalog(
    catalog_path: Path | None = None,
    payloads_path: Path | None = None,
) -> dict[str, dict]:
    catalog = {item["id"]: item for item in load_catalog_packages(catalog_path)}
    for sid, payload in load_payload_map(payloads_path).items():
        if sid in catalog:
            catalog[sid]["skillMd"] = payload.get("skillMd", "")
            catalog[sid]["bundledFileContents"] = payload.get("bundledFileContents", {})
    return catalog


def assert_clean_skill_text(label: str, text: str, check_url_query: bool = True) -> None:
    if check_url_query and (m := URL_QUERY_OR_FRAG_RE.search(text)):
        raise ValueError(f"{label} contains URL query/fragment that triggers outbound sanitizer: {m.group(0)!r}")


def collect_disk_files(skill_dir: Path) -> tuple[list[dict], int]:
    files_meta: list[dict] = []
    total_bytes = 0
    for p in sorted(skill_dir.rglob("*")):
        if not p.is_file() or p.name.startswith("."):
            continue
        if "__pycache__" in p.parts or p.suffix in {".pyc", ".pyo"}:
            continue
        rel = p.relative_to(skill_dir).as_posix()
        size_bytes = p.stat().st_size
        total_bytes += size_bytes
        files_meta.append({
            "path": rel,
            "sizeBytes": size_bytes,
            "kind": classify_kind(rel),
        })
    return files_meta, total_bytes


PLUGIN_SKILLS_GLOB = "runtime/plugins/*/skills/**/SKILL.md"
PLUGIN_MANIFESTS_GLOB = "runtime/plugins/*/plugin.json"
BUILTIN_SKILLS_GLOB = "ui/public/skills/*/SKILL.md"
MAX_SKILL_LINES = 500
CJK_RE = re.compile(r"[\u4e00-\u9fff\u3400-\u4dbf\u3000-\u303f\uff00-\uffef]")
AUTH_PREREQ_RE = re.compile(
    r"\b(auth|authentication|credential|credentials|oauth|api\s+key|token|no\s+authentication)\b",
    re.IGNORECASE,
)
OUT_OF_SCOPE_RE = re.compile(
    r"\b(out\s+of\s+scope|out-of-scope|not\s+supported|do\s+not\s+use)\b",
    re.IGNORECASE,
)
FENCE_RE = re.compile(r"^\s{0,3}(`{3,}|~{3,})")
BOUNDARIES_HEADING_RE = re.compile(r"^##\s+Boundaries\s*$")
NEXT_HEADING_RE = re.compile(r"^##\s+")


def extract_boundaries_section(text: str) -> str | None:
    """Return the `## Boundaries` section body, ignoring fenced code blocks.

    A `## Boundaries` heading inside a code fence is not a declaration, and a
    `## ` line inside a fenced example does not end the section.
    """
    lines = text.splitlines()
    fence: str | None = None
    start: int | None = None
    for idx, line in enumerate(lines):
        match = FENCE_RE.match(line)
        if fence is None:
            if match:
                fence = match.group(1)
                continue
        else:
            if match:
                marker = match.group(1)
                stripped = line.strip()
                if (
                    marker[0] == fence[0]
                    and len(marker) >= len(fence)
                    and stripped
                    and set(stripped) == {fence[0]}
                ):
                    fence = None
            continue
        if start is None:
            if BOUNDARIES_HEADING_RE.match(line):
                start = idx + 1
        elif NEXT_HEADING_RE.match(line):
            return "\n".join(lines[start:idx]).strip()
    if start is None:
        return None
    return "\n".join(lines[start:]).strip()


def validate_boundaries_file(skill_path: Path, root: Path) -> list[str]:
    rel = skill_path.relative_to(root).as_posix()
    errors: list[str] = []
    text = skill_path.read_text(encoding="utf-8")
    line_count = len(text.splitlines())
    if line_count > MAX_SKILL_LINES:
        errors.append(f"{rel}: exceeds {MAX_SKILL_LINES} lines ({line_count} lines)")

    boundaries = extract_boundaries_section(text)
    if not boundaries:
        errors.append(f"{rel}: missing non-empty '## Boundaries' section")
        return errors

    if CJK_RE.search(boundaries):
        errors.append(f"{rel}: '## Boundaries' section contains CJK characters (must be English only)")
    if not AUTH_PREREQ_RE.search(boundaries):
        errors.append(f"{rel}: '## Boundaries' section must declare auth prerequisites")
    if not OUT_OF_SCOPE_RE.search(boundaries):
        errors.append(f"{rel}: '## Boundaries' section must declare out-of-scope operations")
    return errors


def check_plugin_manifest_skill_paths(root: Path = ROOT) -> list[str]:
    """Verify every plugin.json `bundledSkills[].path` exactly, both ways.

    A declared path that is missing fails, and so does a SKILL.md on disk that
    no plugin.json declares: deleting or moving one skill can never pass by
    leaving another file behind.
    """
    errors: list[str] = []
    declared: set[Path] = set()
    for manifest_path in sorted(root.glob(PLUGIN_MANIFESTS_GLOB)):
        rel_manifest = manifest_path.relative_to(root).as_posix()
        try:
            data = json.loads(manifest_path.read_text(encoding="utf-8"))
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            errors.append(f"{rel_manifest}: invalid JSON ({exc})")
            continue
        plugin_dir = manifest_path.parent.resolve()
        bundled = data.get("bundledSkills")
        if not isinstance(bundled, list) or not bundled:
            errors.append(f"{rel_manifest}: bundledSkills must be a non-empty list")
            continue
        for entry in bundled:
            if not isinstance(entry, dict):
                errors.append(f"{rel_manifest}: bundledSkills entry must be an object")
                continue
            path_value = entry.get("path")
            if not isinstance(path_value, str) or not path_value.strip():
                errors.append(f"{rel_manifest}: bundledSkills entry is missing a path")
                continue
            resolved = (plugin_dir / path_value).resolve()
            if not resolved.is_relative_to(plugin_dir):
                errors.append(
                    f"{rel_manifest}: bundledSkills path escapes the plugin directory: {path_value}"
                )
                continue
            if not resolved.is_file():
                errors.append(
                    f"{rel_manifest}: bundledSkills path does not exist: {path_value}"
                )
                continue
            declared.add(resolved)
    disk = {p.resolve() for p in root.glob(PLUGIN_SKILLS_GLOB)}
    for orphan in sorted(disk - declared):
        rel = orphan.relative_to(root.resolve()).as_posix()
        errors.append(f"{rel}: SKILL.md is not declared by its plugin.json bundledSkills")
    return errors


def check_builtin_skills_boundaries(root: Path = ROOT) -> list[str]:
    errors: list[str] = []
    skill_paths = sorted(root.glob(BUILTIN_SKILLS_GLOB))
    if not skill_paths:
        return [f"No built-in SKILL.md files matched {BUILTIN_SKILLS_GLOB}"]
    manifest_path = root / "ui/public/skills/manifest.json"
    manifest_ids: set[str] = set()
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        manifest_ids = {str(skill.get("id", "")) for skill in manifest.get("skills", [])}
    for skill_path in skill_paths:
        errors.extend(validate_boundaries_file(skill_path, root))
        skill_id = skill_path.parent.name
        if manifest_ids and skill_id not in manifest_ids:
            errors.append(
                f"ui/public/skills/{skill_id}/SKILL.md: skill id is not listed in ui/public/skills/manifest.json"
            )
    for skill_id in sorted(manifest_ids):
        if not (root / "ui/public/skills" / skill_id / "SKILL.md").is_file():
            errors.append(
                f"ui/public/skills/manifest.json: skill {skill_id!r} has no SKILL.md on disk"
            )
    return errors


def check_plugin_skill_boundaries(root: Path = ROOT) -> int:
    errors: list[str] = []
    builtin_paths = sorted(root.glob(BUILTIN_SKILLS_GLOB))
    plugin_paths = sorted(root.glob(PLUGIN_SKILLS_GLOB))
    if not builtin_paths:
        errors.append(f"No built-in SKILL.md files matched {BUILTIN_SKILLS_GLOB}")
    if not plugin_paths:
        errors.append(f"No plugin SKILL.md files matched {PLUGIN_SKILLS_GLOB}")
    errors.extend(check_plugin_manifest_skill_paths(root))
    errors.extend(check_builtin_skills_boundaries(root))
    for skill_path in plugin_paths:
        errors.extend(validate_boundaries_file(skill_path, root))

    if errors:
        for err in errors:
            print(f"ERROR: {err}")
        return 1

    print(
        "Verified '## Boundaries' sections across "
        f"{len(builtin_paths)} built-in skills and {len(plugin_paths)} plugin skills."
    )
    return 0



def build_synced_outputs(
    skills_dir: Path = SKILLS_DIR,
    manifest_path: Path = MANIFEST_PATH,
    catalog_path: Path = CATALOG_TS_PATH,
    payloads_path: Path = PAYLOADS_TS_PATH,
    hub_plugins_dir: Path | None = None,
    extract_from_hub: bool = False,
) -> tuple[str, str, str]:
    """Regenerate manifest.json and the generated TS files in memory.

    Returns (manifest_text, catalog_text, payloads_text).
    """
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    ts_by_id = load_existing_ts_catalog(catalog_path, payloads_path)

    # 1. Refresh metadata & file counts from on-disk ui/public/skills (authoritative)
    existing_ids = {s["id"] for s in manifest["skills"]}
    new_ids = {m["id"] for m in NEW_SKILL_METADATA}
    for entry in manifest["skills"]:
        sid = entry["id"]
        skill_dir = skills_dir / sid
        assert skill_dir.is_dir(), f"Missing skill directory on disk: {skill_dir}"
        if sid not in new_ids:
            ts_pkg = ts_by_id.get(sid)
            if ts_pkg is not None:
                for key in ("author", "overviewZh", "shortDescriptionZh", "nameZh", "nameEn", "badge", "license", "version"):
                    entry[key] = ts_pkg[key]
        if sid in PARTIAL_METADATA_OVERRIDES:
            entry.update(PARTIAL_METADATA_OVERRIDES[sid])
        files_meta, total_bytes = collect_disk_files(skill_dir)
        entry["files"] = files_meta
        entry["fileCount"] = len(files_meta)
        entry["totalBytes"] = total_bytes

    # 2. Ensure the 5 bundled knowledge/methodology skills match metadata & disk (optional zip extract)
    for meta in NEW_SKILL_METADATA:
        sid = meta["id"]
        skill_dir = skills_dir / sid
        if extract_from_hub:
            assert hub_plugins_dir is not None
            zip_path = hub_plugins_dir / meta["zip_name"]
            assert zip_path.is_file(), f"Missing plugin archive: {zip_path}"
            prefix = f"skills/{sid}/"
            skill_dir.mkdir(parents=True, exist_ok=True)
            extracted_count = 0
            with zipfile.ZipFile(zip_path, "r") as zf:
                for member in sorted(zf.namelist()):
                    if not member.startswith(prefix) or member.endswith("/"):
                        continue
                    rel_path = member[len(prefix):]
                    content = zf.read(member).decode("utf-8")
                    assert_clean_skill_text(f"{sid}/{rel_path}", content)
                    skill_root_resolved = skill_dir.resolve()
                    out_file = (skill_dir / rel_path).resolve()
                    if not out_file.is_relative_to(skill_root_resolved):
                        raise ValueError(f"Unsafe zip member path traversal in {zip_path}: {member!r}")
                    out_file.parent.mkdir(parents=True, exist_ok=True)
                    out_file.write_text(content, encoding="utf-8")
                    extracted_count += 1
            assert extracted_count > 0, f"No files extracted for {sid} from {zip_path}"
        else:
            assert skill_dir.is_dir(), f"Missing skill directory on disk: {skill_dir}"

        files_meta, total_bytes = collect_disk_files(skill_dir)
        manifest_entry = {
            "id": sid,
            "nameZh": meta["nameZh"],
            "nameEn": meta["nameEn"],
            "discipline": meta["discipline"],
            "disciplineLabel": meta["disciplineLabel"],
            "badge": meta["badge"],
            "author": meta["author"],
            "license": meta["license"],
            "version": meta["version"],
            "slashCommand": meta["slashCommand"],
            "shortDescriptionZh": meta["shortDescriptionZh"],
            "overviewZh": meta["overviewZh"],
            "sharedComponents": meta["sharedComponents"],
            "sharedComponentNote": meta["sharedComponentNote"],
            "workbenchTool": meta["workbenchTool"],
            "exampleTasks": meta["exampleTasks"],
            "fileCount": len(files_meta),
            "totalBytes": total_bytes,
            "files": files_meta,
        }
        assert_clean_skill_text(f"manifest:{sid}:short", manifest_entry["shortDescriptionZh"])
        assert_clean_skill_text(f"manifest:{sid}:overview", manifest_entry["overviewZh"])

        if sid in existing_ids:
            manifest["skills"] = [manifest_entry if s["id"] == sid else s for s in manifest["skills"]]
        else:
            manifest["skills"].append(manifest_entry)

    # 3. Refresh bundledFileContents from disk & regenerate the catalog/payload TS sources
    manifest["generatedAt"] = "2026-11-20T18:20:00Z"
    manifest["totalSkills"] = len(manifest["skills"])
    manifest["skillCount"] = len(manifest["skills"])

    ts_packages: list[dict] = []
    ts_payloads: dict[str, dict] = {}
    for entry in manifest["skills"]:
        sid = entry["id"]
        skill_dir = skills_dir / sid
        ts_prev = ts_by_id.get(sid)
        skill_md = (skill_dir / "SKILL.md").read_text(encoding="utf-8")
        assert_clean_skill_text(f"{sid}/SKILL.md", skill_md)

        if sid in BUNDLE_ALL_TEXT_IDS or ts_prev is None:
            bundled = {}
            for fmeta in entry["files"]:
                rel = fmeta["path"]
                if rel == "SKILL.md" or _is_unit_test_script(rel):
                    continue
                if rel.endswith((".md", ".txt", ".yaml", ".py", ".mplstyle")):
                    content = (skill_dir / rel).read_text(encoding="utf-8")
                    assert_clean_skill_text(f"{sid}/{rel}", content)
                    bundled[rel] = content
        else:
            bundled = {}
            preserved_paths = list(ts_prev.get("bundledFileContents", {}).keys())
            for fmeta in entry["files"]:
                rel = fmeta["path"]
                if fmeta.get("kind") == "license" and rel not in preserved_paths:
                    preserved_paths.append(rel)
            for rel in preserved_paths:
                if rel == "SKILL.md" or _is_unit_test_script(rel):
                    continue
                disk_file = skill_dir / rel
                if disk_file.is_file():
                    content = disk_file.read_text(encoding="utf-8")
                    assert_clean_skill_text(f"{sid}/{rel}", content, check_url_query=False)
                    bundled[rel] = content

        ts_packages.append(dict(entry))
        ts_payloads[sid] = {
            "skillMd": skill_md,
            "bundledFileContents": bundled,
        }

    manifest_text = json.dumps(manifest, ensure_ascii=False, indent=2) + "\n"
    catalog_ts = CATALOG_HEADER.format(
        count=len(ts_packages),
        json_payload=json.dumps(ts_packages, ensure_ascii=False, indent=2),
    )
    payloads_ts = PAYLOADS_HEADER.format(
        count=len(ts_payloads),
        json_payload=json.dumps(ts_payloads, ensure_ascii=False, indent=2),
    )
    return manifest_text, catalog_ts, payloads_ts


def _is_unit_test_script(rel_path: str) -> bool:
    parts = Path(rel_path).parts
    if not parts or parts[0] != "scripts":
        return False
    name = Path(rel_path).name
    return name.endswith(".py") and (name.startswith("test_") or name.endswith("_test.py"))


def _sha256_text(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:16]


def check_sync(
    skills_dir: Path = SKILLS_DIR,
    manifest_path: Path = MANIFEST_PATH,
    catalog_path: Path = CATALOG_TS_PATH,
    payloads_path: Path = PAYLOADS_TS_PATH,
) -> list[str]:
    """Bidirectional consistency check: disk files <-> manifest.json <-> generated TS.

    Returns a list of human-readable drift findings (empty list means in sync).
    """
    errors: list[str] = []
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    manifest_skills = [s for s in manifest.get("skills", []) if isinstance(s, dict)]
    expected_skill_count = len(manifest_skills)
    total_skills = manifest.get("totalSkills")
    skill_count = manifest.get("skillCount")
    if total_skills != expected_skill_count:
        errors.append(
            f"manifest.json: totalSkills ({total_skills!r}) != len(skills) ({expected_skill_count})"
        )
    if skill_count != expected_skill_count:
        errors.append(
            f"manifest.json: skillCount ({skill_count!r}) != len(skills) ({expected_skill_count})"
        )
    if skill_count != total_skills:
        errors.append(
            f"manifest.json: skillCount ({skill_count!r}) != totalSkills ({total_skills!r})"
        )
    manifest_ids = {s.get("id") for s in manifest_skills if isinstance(s.get("id"), str)}
    disk_ids = {
        p.name
        for p in sorted(skills_dir.iterdir())
        if p.is_dir() and not p.name.startswith(".") and p.name != "__pycache__"
    }

    for sid in sorted(manifest_ids - disk_ids):
        errors.append(f"manifest.json: skill {sid!r} has no directory under {skills_dir}")
    for sid in sorted(disk_ids - manifest_ids):
        errors.append(f"manifest.json: missing entry for disk skill {sid!r}")

    for entry in manifest_skills:
        sid = entry.get("id")
        skill_dir = skills_dir / sid
        if not isinstance(sid, str) or not skill_dir.is_dir():
            continue
        disk_files, disk_total_bytes = collect_disk_files(skill_dir)
        disk_by_path = {f["path"]: f for f in disk_files}
        manifest_files = [f for f in entry.get("files", []) if isinstance(f, dict)]
        manifest_by_path = {f.get("path"): f for f in manifest_files}

        for missing in sorted(set(disk_by_path) - set(manifest_by_path)):
            errors.append(f"manifest.json:{sid}: disk file not listed in manifest.json: {missing}")
        for extra in sorted(set(manifest_by_path) - set(disk_by_path)):
            errors.append(f"manifest.json:{sid}: manifest.json lists a file missing on disk: {extra}")
        for rel, disk_meta in sorted(disk_by_path.items()):
            listed = manifest_by_path.get(rel)
            if listed is not None and listed.get("sizeBytes") != disk_meta["sizeBytes"]:
                errors.append(
                    f"manifest.json:{sid}: sizeBytes drift for {rel!r} "
                    f"(manifest {listed.get('sizeBytes')} vs disk {disk_meta['sizeBytes']})"
                )
        if entry.get("fileCount") != len(manifest_files):
            errors.append(
                f"manifest.json:{sid}: fileCount {entry.get('fileCount')} != {len(manifest_files)} listed files"
            )
        expected_total = sum(f.get("sizeBytes", 0) for f in manifest_files)
        if entry.get("totalBytes") != disk_total_bytes or entry.get("totalBytes") != expected_total:
            errors.append(
                f"manifest.json:{sid}: totalBytes {entry.get('totalBytes')} != disk {disk_total_bytes} "
                f"(listed files sum to {expected_total})"
            )

    catalog_packages = load_catalog_packages(catalog_path)
    catalog_by_id = {pkg.get("id"): pkg for pkg in catalog_packages if isinstance(pkg, dict)}
    for sid in sorted(manifest_ids - set(catalog_by_id)):
        errors.append(f"geoscienceSkillsCatalog.ts: missing package {sid!r}")
    for sid in sorted(set(catalog_by_id) - manifest_ids):
        errors.append(f"geoscienceSkillsCatalog.ts: package {sid!r} missing from manifest.json")
    for entry in manifest_skills:
        sid = entry.get("id")
        pkg = catalog_by_id.get(sid)
        if pkg is None:
            continue
        manifest_files = [
            (f.get("path"), f.get("sizeBytes"), f.get("kind")) for f in entry.get("files", [])
        ]
        catalog_files = [
            (f.get("path"), f.get("sizeBytes"), f.get("kind")) for f in pkg.get("files", [])
        ]
        if catalog_files != manifest_files:
            errors.append(
                f"geoscienceSkillsCatalog.ts:{sid}: files/file sizes differ from manifest.json "
                f"(catalog {len(catalog_files)} vs manifest {len(manifest_files)} entries)"
            )
        if pkg.get("fileCount") != entry.get("fileCount"):
            errors.append(
                f"geoscienceSkillsCatalog.ts:{sid}: fileCount {pkg.get('fileCount')} != manifest {entry.get('fileCount')}"
            )
        if pkg.get("totalBytes") != entry.get("totalBytes"):
            errors.append(
                f"geoscienceSkillsCatalog.ts:{sid}: totalBytes {pkg.get('totalBytes')} != manifest {entry.get('totalBytes')}"
            )

    payloads = load_payload_map(payloads_path)
    if not payloads:
        errors.append("geoscienceSkillsPayloads.ts: missing or unparseable GEOSCIENCE_SKILL_PAYLOADS map")
    for sid in sorted(manifest_ids - set(payloads)):
        errors.append(f"geoscienceSkillsPayloads.ts: missing payload for {sid!r}")
    for sid in sorted(set(payloads) - manifest_ids):
        errors.append(f"geoscienceSkillsPayloads.ts: payload {sid!r} missing from manifest.json")
    for sid, payload in sorted(payloads.items()):
        skill_dir = skills_dir / sid
        if not skill_dir.is_dir():
            continue
        skill_md_path = skill_dir / "SKILL.md"
        if not skill_md_path.is_file():
            errors.append(f"geoscienceSkillsPayloads.ts:{sid}: SKILL.md missing on disk")
            continue
        disk_skill_md = skill_md_path.read_text(encoding="utf-8")
        payload_skill_md = payload.get("skillMd", "")
        if payload_skill_md != disk_skill_md:
            errors.append(
                f"geoscienceSkillsPayloads.ts:{sid}: SKILL.md content hash drift "
                f"(payload {_sha256_text(payload_skill_md)} vs disk {_sha256_text(disk_skill_md)})"
            )
        bundled = payload.get("bundledFileContents", {})
        disk_files, _ = collect_disk_files(skill_dir)
        for rel, content in sorted(bundled.items()):
            disk_file = skill_dir / rel
            if not disk_file.is_file():
                errors.append(f"geoscienceSkillsPayloads.ts:{sid}: bundled file missing on disk: {rel!r}")
                continue
            disk_text = disk_file.read_text(encoding="utf-8")
            if disk_text != content:
                errors.append(
                    f"geoscienceSkillsPayloads.ts:{sid}: bundled content hash drift for {rel!r} "
                    f"(payload {_sha256_text(content)} vs disk {_sha256_text(disk_text)})"
                )
        for fmeta in disk_files:
            rel = fmeta["path"]
            if rel == "SKILL.md" or rel in bundled or _is_unit_test_script(rel):
                continue
            bundled_expected = sid in BUNDLE_ALL_TEXT_IDS and rel.endswith((".md", ".txt", ".yaml", ".py", ".mplstyle"))
            if fmeta.get("kind") == "license" or bundled_expected:
                errors.append(
                    f"geoscienceSkillsPayloads.ts:{sid}: disk file not bundled in payload: {rel!r}"
                )

    try:
        manifest_text, catalog_text, payloads_text = build_synced_outputs(
            skills_dir, manifest_path, catalog_path, payloads_path
        )
    except AssertionError as exc:
        errors.append(f"sync regeneration failed: {exc}")
        return errors

    for path, expected, label in (
        (manifest_path, manifest_text, "manifest.json"),
        (catalog_path, catalog_text, "geoscienceSkillsCatalog.ts"),
        (payloads_path, payloads_text, "geoscienceSkillsPayloads.ts"),
    ):
        actual = path.read_text(encoding="utf-8")
        if actual != expected:
            errors.append(
                f"{label}: out of sync with ui/public/skills on disk "
                f"(sha256 {_sha256_text(actual)} vs regenerated {_sha256_text(expected)}); "
                "run scripts/sync_builtin_skills_catalog.py"
            )

    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Sync scrubbed built-in skills and regenerate catalog.")
    parser.add_argument(
        "--hub-dir",
        type=Path,
        default=Path.home() / "eostage-hub",
        help="Path to local eostage-hub checkout containing plugins/*.zip",
    )
    parser.add_argument(
        "--extract-from-hub",
        action="store_true",
        default=False,
        help="Extract new skill files from hub plugin archives (default: treat ui/public/skills on disk as authoritative).",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        default=False,
        help="Verify disk files, manifest.json and generated TS files are in sync without writing anything.",
    )
    parser.add_argument(
        "--check-boundaries",
        action="store_true",
        default=False,
        help="Verify that every ui/public/skills/*/SKILL.md and runtime/plugins/*/skills/**/SKILL.md declares an English '## Boundaries' section (auth prerequisites + out-of-scope operations) within 500 lines, and that plugin.json bundledSkills paths match disk exactly.",
    )
    args = parser.parse_args(argv)

    if args.check or args.check_boundaries:
        if args.extract_from_hub:
            parser.error("--check and --check-boundaries cannot be combined with --extract-from-hub")
        status = 0
        if args.check:
            errors = check_sync()
            if errors:
                print(f"Skills catalog sync check FAILED ({len(errors)} issue(s)):")
                for err in errors:
                    print(f"  - {err}")
                status = 1
            else:
                print(
                    "Skills catalog sync check PASSED (disk files, manifest.json, geoscienceSkillsCatalog.ts "
                    "and geoscienceSkillsPayloads.ts are in sync)."
                )
        if args.check_boundaries:
            if check_plugin_skill_boundaries() != 0:
                status = 1
        return status

    hub_plugins_dir = args.hub_dir.expanduser().resolve() / "plugins"
    manifest_text, catalog_ts, payloads_ts = build_synced_outputs(
        hub_plugins_dir=hub_plugins_dir,
        extract_from_hub=args.extract_from_hub,
    )
    MANIFEST_PATH.write_text(manifest_text, encoding="utf-8")
    CATALOG_TS_PATH.write_text(catalog_ts, encoding="utf-8")
    PAYLOADS_TS_PATH.write_text(payloads_ts, encoding="utf-8")
    skill_count = json.loads(manifest_text)["totalSkills"]
    print(
        f"Synced {skill_count} built-in skill packages to manifest.json, "
        "geoscienceSkillsCatalog.ts (lightweight), and geoscienceSkillsPayloads.ts (lazy)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
