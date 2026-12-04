# 高光谱遥感数据准备与多源对齐参考规范（EMIT / EnMAP / 多模态对齐）

**Document Type:** Scientific Data Preparation Reference  
**Status:** Draft (Specification Reference Only — No External Code Copied)  
**Baseline:** `EOStage`（已内置 EMIT、Sentinel-2 L2A/L1C、GEE Dynamic World 等数据源）

## 1. 背景与适用范围

EOStage 已支持在同一研究区（AOI）下协同检索与交付 **EMIT**、**Sentinel-2** 及 **Dynamic World（GEE）** 等多源光学与专题数据。高光谱影像与常规多光谱影像在波段数量、水汽吸收带剔除、反射率缩放、空间分辨率对齐以及跨传感器时间配对上存在显著差异；若准备阶段缺乏统一规范，下游科研与基础模型任务极易出现波段错位、无效像元污染或时空错配。

本文参考高光谱多模态基准工作 **OFA-HSI**（*Breaking Data Bottlenecks in Hyperspectral Remote Sensing: The OFA-HSI Dataset*, arXiv:2612.00671）公开的科学预处理设计思路与参数口径，沉淀一套适用于 EOStage 数据准备与后续高光谱 Skill 建设的参考规范。

> **许可与合规边界**：截至 2026-12-05，[zhu-xlab/OFA-HSI](https://github.com/zhu-xlab/OFA-HSI) 仓库尚未正式发布 `LICENSE` 与 `DATA_LICENSES.md`，且 EnMAP 原始数据受提供方再分发条款限制。本规范**仅提炼公开论文与处理说明中的科学参数与质控原则，不复制任何未声明开源许可的外部代码**。

## 2. 多源高光谱波段与空间基准对照

当用户需要将不同高光谱传感器数据组织为统一输入（如 EnMAP-like 216 波段通用基准）时，建议在数据准备清单中显式记录原始传感器参数与目标统一口径：

| 传感器 / 来源 | 原生波段数 | 统一目标波段 | 标称空间流程 | 典型输入格式 | EOStage 当前状态 |
| :--- | :---: | :---: | :--- | :--- | :--- |
| **EMIT** | 285 | 216 | 60 m → 30 m | NetCDF / HDF5 | 已内置数据源 |
| **EnMAP L2** | 224 | 216 | 30 m → 30 m | GeoTIFF / 元数据 | 后续候选（受 DLR 授权约束） |
| **Hyperion EO-1** | 242 | 216 | 30 m → 30 m | GeoTIFF / ENVI（需大气校正） | 后续候选 |
| **NEON AOP** | 426 | 216 | 1 m → 1 m | HDF5 | 后续候选 |
| **AVIRIS-NG** | 425 | 216 | 4.5 m → 1 m | ENVI 栅格对 | 后续候选 |
| **Sentinel-2 SR（伴随多光谱）** | 10（常用地表反射率波段） | 保持 MSI | 10 m | COG / SAFE / GEE GeoTIFF | 已内置数据源 |

### 核心光谱与数值约定（准备阶段核查项）

1. **坏波段与强水汽吸收带剔除**：统一至 216 波段 EnMAP-like 基准前，须按权威中心波长与半高宽（FWHM）表剔除传感器无效波段及强大气水汽吸收区间，禁止仅按波段索引硬切。
2. **光谱重采样方法**：跨传感器统一波段时，优先基于目标传感器的中心波长与 FWHM 构建**高斯光谱响应函数（Gaussian SRF）**进行加权卷积，而非简单最近邻抽取（除非下游特定模型如低波段生成模型显式要求）。
3. **反射率整数打包与解码元数据约定（区分打包倍率与 `scale_factor`）**：
   - 将地表反射率（物理值域通常为 `[0, 1]`）以 `uint16` / `int16` 整数打包存储时，打包公式为 `stored_value = round(reflectance * 10000)`；
   - 按 NetCDF / CF 约定，解码公式为 `reflectance = stored_value * scale_factor + add_offset`，因此元数据中必须显式写为 `scale_factor = 0.0001`、`add_offset = 0`（严禁将打包倍率 `10000` 误写入 `scale_factor`）；
   - 输出无效值 `NoData` 统一显式声明（例如 `65535`），严禁将 `0` 或 `NaN` 静默混入有效像元统计。
4. **像元级有效掩膜（Quality Control Mask）**：交付前须排除云污染、无数据（NoData）、非有限值（`NaN`/`Inf`）与背景填充像元，并在产物侧保留对应掩膜或有效像元比例。

## 3. 多模态时空对齐与质控分级

在 EOStage 中为同一 AOI 同时准备高光谱（如 EMIT）、多光谱（Sentinel-2）与地表覆盖标签（Dynamic World / WorldCover）时，建议在伴随交付清单中保留以下审计字段，避免静默混用不同时间精度或不同来源的配对：

1. **时间差分级（Temporal Matching Tier）**：
   - `strict`：主影像与伴随影像采集时间高度接近（适合地表物候/光谱一致性要求高的任务）；
   - `relaxed`：存在一定时间间隔，但在同一物候季内；
   - `long-gap`：跨季或跨年配对，须在元数据中显式警示，不得与 `strict` 样本混同评估。
2. **真实配对与模拟配对隔离**：若下游存在模拟高光谱或降采样合成数据，必须在目录与元数据中与真实星载/机载观测严格分开标记。
3. **跨模态一致性诊断指标（可选质控）**：对重投影并对齐到同一网格的多源影像，下游核验脚本可计算光谱角（SAM）、RMSE 与 Pearson 相关系数作为配准与辐射一致性参考。
4. **标签与文本真值边界**：
   - 源自 Dynamic World / USDA CDL / WorldCover 的地表覆盖产品属于**派生分类产品/伪标签**，存在分类误差与采集时差；
   - 源自 VLM 自动生成的场景描述属于**伪标注（pseudo-caption）**，必须显式标注来源与生成模型，不得冒充人工目视解译或地面实测真值。

## 4. 建议的科研交付目录与清单结构

在 EOStage 后续支持「按 AOI 导出多源对齐科研数据包」或编写独立高光谱 Skill 时，推荐采用可审计、带校验和的平面目录结构：

```text
<aoi_project_export>/
├── manifest.json                 # 数据源、产品 ID、采集时间、CRS、scale_factor、add_offset、NoData、SHA-256
├── acquisitions.csv              # 各模态景列表与时间差分级 (strict / relaxed / long-gap)
├── hsi/                          # 原始或统一后的高光谱 GeoTIFF/NetCDF + 有效像元掩膜
├── msi/                          # 伴随 Sentinel-2 等多光谱对齐子集
└── auxiliary/                    # 地表覆盖伪标签、DEM 或伴随元数据
```

## 5. 后续挂载为 EOStage Skill 的预留清单

当决定将本规范正式注册为内置或扩展 Skill（如 `hyperspectral-data-prep`）时，需同步完成以下仓库注册项（本 PR 仅新增规范文档，不改动现有清单与多语言映射以避免引入未验收的 UI 入口）：

1. 新增 `ui/public/skills/hyperspectral-data-prep/SKILL.md`（遵循现行 YAML frontmatter 规范）；
2. 在 `ui/public/skills/manifest.json` 注册 `id`、`version`、`slashCommand` 与中英文摘要；
3. 在 `ui/src/lib/pluginsLocale.ts` 补齐 `zh-CN` / `en` / `ja` 三语名称并通过现有 CI 校验。
