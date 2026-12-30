<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/eostage-logo-dark.svg" />
  <img src="docs/assets/eostage-logo-light.svg" alt="EOStage" width="280" />
</picture>

<p>
  <strong>全球地球观测数据，汇聚于同一张地图。</strong><br />
  免费开源的轻量级遥感桌面工作台——集 2D/3D 地图、按区裁剪下载、断点续传与对话式自然语言检索分析于一体。
</p>

<p>
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" height="20" /></a>
  <a href="#快速开始"><img src="https://img.shields.io/badge/Platforms-macOS%20Apple%20Silicon%20%7C%20Windows%20x64%20%7C%20Linux%20x86__64-2563eb.svg" alt="Platforms: macOS Apple Silicon | Windows x64 | Linux x86_64" height="20" /></a>
  <a href="#从源码构建"><img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20Tauri%202-0f766e.svg" alt="Built with Rust + Tauri 2" height="20" /></a>
  <a href="#为什么用-eostage"><img src="https://img.shields.io/badge/UI-zh--CN%20%7C%20en%20%7C%20ja-475569.svg" alt="UI Languages: zh-CN | en | ja" height="20" /></a>
  <img src="https://img.shields.io/badge/Status-beta-orange.svg" alt="Status: beta" height="20" />
</p>

<p>
  <a href="https://eostage.org"><b>官方网站</b></a> ·
  <a href="https://github.com/hhanmj/EOStage/releases"><b>GitHub 发布版</b></a> ·
  <a href="https://gitcode.com/hhanmj/EOStage/releases"><b>国内镜像 (GitCode)</b></a> ·
  <a href="https://earth.eostage.org"><b>3D 地球图集</b></a> ·
  <a href="#核心功能">核心功能</a> ·
  <a href="#数据源速览">数据源速览</a> ·
  <a href="#路线图roadmap">路线图</a> ·
  <a href="#从源码构建">从源码构建</a> ·
  <a href="#引用">引用</a>
</p>

</div>

<p align="center">
  <a href="docs/assets/workbench.webp">
    <img src="docs/assets/workbench.webp" alt="EOStage 统一 2D/3D MapLibre GL 地图工作台界面：展示空心研究区边框、Sentinel-1 SLC Burst 影像范围、筛选条件与同步候选列表" width="100%" />
  </a>
</p>
<p align="center">
  <em>EOStage 统一 2D/3D MapLibre GL 地图工作台：空心研究区叠加、景范围预览、平铺/同幅/同轨归组与同步结果列表。</em>
</p>

> [!NOTE]
> EOStage **v0.2.0** 目前处于 **Beta** 阶段，仍在快速迭代中。如果遇到问题或有想接入的新数据源，欢迎随时提交 [GitHub Issue](https://github.com/hhanmj/EOStage/issues)。

## 为什么用 EOStage

**🗺️ 统一 2D/3D 地图引擎，告别十几个门户。**<br />
SAR、光学、SWOT L2 陆地水文、高程、60 年历史影像与 Google Earth Engine 目录全部收进同一套开源 **MapLibre GL** 工作台。筛选条件随数据源自动切换，每次检索各自冻结研究区与结果，新搜索绝不冲掉旧批次。

**✂️ 只下你要的那一块，更快、更稳地留在本地。**<br />
原始归档、展开资产还是按研究区在线裁剪，选好再下；NISAR V2 加速流式裁剪与多线程 Byte-Range DEM 下载断网也能接着传，并经 SHA-256 完整性校验后原子落盘。默认零遥测，所有账号与密钥只保存在你的电脑里。

**✨ 说话就能查数据、跑分析。**<br />
不用背菜单或写脚本，直接用自然语言告诉 GeoAgent 你的研究区和目标，它就能帮你选数据、调用技能与工具链、跑通本地空间分析，并在独立隔离的分屏地图上展示结果，不污染手动工作台。

## 核心功能

### 多源统一科研地图、免密钥科研底图与离线本地图层

- 单一开源 **MapLibre GL** 引擎无缝切换 **2D 平面地图** 与 **3D 交互地球**：从 3D 切回 2D 时自动将方位角与俯仰角复位为正北水平，3D 模式按需显示指北针；研究区采用高对比度空心边框，严格处于栅格预览之上、影像覆盖范围之下。
- **多源结果标签条与同屏叠显：** 支持多源卫星批次同屏对比与独立归组/筛选状态记忆，活跃源保留原生升降轨与光学配色，背景批次采用不冲突虚线叠加；内置 **6 套免密钥科研底图**（ArcGIS 晕渲 / 深色晕渲 / 浅灰 / 深灰 / 海洋与 EOX 夜间黑大理石）及 **天地图全球境界（`ibo_w`）**，配合智能分流代理路由平滑接入。
- 支持中国行政区本地秒级检索、复杂多边形（>2,048 顶点）精确拓扑校验、地图手绘框选与本地矢量多要素导入绑定研究区（AOI）。
- **离线本地矢量与栅格拖拽加载：** 将 `GeoJSON`、`KML`、`KMZ`、`Shapefile (.shp/.zip)`、`GeoTIFF` 与 `PMTiles` 直接拖入画布即可零上传本地渲染、接入统一图层栈、绑定研究区或生成 GeoAgent 参考卡片。
- 在同一张地图中回溯 **Esri Wayback 历史影像时间轴** 与 **USGS 锁眼（KeyHole CORONA / KH-7 / KH-9）解密档案**，检索结果支持 **平铺 / 同幅 / 同轨** 归组与按组显隐控制。

<p align="center">
  <a href="docs/assets/workbench-swot-3d.webp">
    <img src="docs/assets/workbench-swot-3d.webp" alt="EOStage 统一 MapLibre GL 3D 地球模式：展示 NASA SWOT L2 高分辨率陆地水文（LakeSP / RiverSP / Raster）检索结果与空心研究区叠加" width="880" />
  </a>
</p>
<p align="center">
  <em>统一 MapLibre GL 3D 地球模式：NASA SWOT L2 陆地水文（LakeSP / RiverSP / 100m·250m Raster）免账号空间检索与范围叠加。</em>
</p>

### 按需空间裁剪、SWOT L2 水文与离线归档

- 每个任务显式区分交付形态：**原始归档包（`.zip` / `.tar`）**、**展开资产集（按波段与元数据拉取）** 或 **远端空间子集**。
- 支持 **NISAR**（含 NASA L 波段 Validated 已验证与 Provisional 集合，以及 ISRO Bhoonidhi S 波段）全 16/16 官方产品类型按研究区、频率与极化发起远端空间裁剪，支持同轨 L1 `RSLC` 沿轨真拼接、L2 无缝镶嵌及 ExFAT 外置盘稀疏暂存兼容。
- 接入 **NASA SWOT L2 高分辨率陆地水文目录**（NASA PO.DAAC 分发的 `LakeSP` 湖泊矢量、`RiverSP` 河网矢量 `.zip` 与 100m/250m `Raster` 水面高程 `.nc`），支持免账号 CMR 空间精确检索、校验下载与落盘一键叠图预览。
- 支持将光学影像与全球卫星瓦片按精确多边形轮廓裁剪、重投影（如 CGCS2000 / 自动 UTM）并导出为 **GeoTIFF**、**MBTiles** 或流式单文件离线 **PMTiles**（最高支持 200 万张瓦片与断点续传）。

<p align="center">
  <a href="docs/assets/nisar-subset.webp">
    <img src="docs/assets/nisar-subset.webp" alt="NISAR V2 远端空间子集配置界面：选择研究区、频率、极化、跨帧合成选项与预计输出体积" width="880" />
  </a>
</p>
<p align="center">
  <em>NISAR V2 远端空间子集：按研究区、频率与极化选择导出范围，下载前直接估算体积。</em>
</p>

<p align="center">
  <a href="docs/assets/optical-subset.webp">
    <img src="docs/assets/optical-subset.webp" alt="光学影像 AOI 裁剪控件：展示波段选择、输出坐标系格网与单景覆盖提示" width="880" />
  </a>
</p>
<p align="center">
  <em>光学影像 AOI 裁剪：创建任务前确认目标波段、输出坐标系与单景覆盖率。</em>
</p>

### 下载加速 2.0 与伴随数据协同

- **全链路并发加速：** 全面提速 **NISAR V2** 远端 HTTP Range 并发裁剪与元数据解析后的科学数据流式传输、**多连接 Byte-Range DEM 下载**（Copernicus GLO-30/90、NISAR Ref DEM、FABDEM、GEM-15），以及 **Sentinel-1 `SLC-BURST`** 多分段并发与 HTTP 202 预热。
- **纯 Rust `SLC-BURST` 转 ESA `.SAFE`：** 工作台与 GeoAgent 均内置独立重构入口，可将已下载的 Sentinel-1 `SLC-BURST` 本地目录直接重构为标准 ESA `.SAFE` 结构，并支持 TOPS ESD 相邻 Burst 自动补全。
- 统一多景任务卡片严格跟踪六种状态（排队中 / 传输中 / 已暂停 / 已完成 / 失败 / 已取消），支持断点续传、SHA-256 校验后原子落盘，以及随主影像配齐 `POEORB` 精密轨道、参考 DEM 与 GACOS 大气延迟数据。

<p align="center">
  <a href="docs/assets/download-drawer.webp">
    <img src="docs/assets/download-drawer.webp" alt="地图工作台旁的实时下载中心抽屉：展示统一多景任务卡片、实时传输速率、暂停继续控制与 SHA-256 校验状态" width="880" />
  </a>
</p>
<p align="center">
  <em>下载中心抽屉：统一多景任务卡片、实时流式速率、暂停恢复与 SHA-256 完整性校验。</em>
</p>

### DEM 高程基准转换

- 集成 Copernicus DEM（GLO-30 / GLO-90）、NASADEM、SRTM、ALOS World 3D、FABDEM、ASTER GDEM v3、GEM-15（15m DTM/DSM）与 NISAR Ref DEM。
- 在本机就绪受审原生 GDAL/PROJ 运行组件与垂直基准格网后，可将 `EGM96` / `EGM2008` 正高自动转换为 WGS84 椭球高。

### InSAR 处理工作台（Beta）

- **云端 ASF HyP3 + 本地 MintPy SBAS 闭环：** 从检索结果直接提交按需 Sentinel-1 干涉作业至 ASF HyP3，后台轮询进度、自动对齐干涉栈并驱动本地 MintPy SBAS 时序反演，内置 6 类典型形变场景经验预设与物理质控红线。
- **科研级可视化与 QGIS 互通：** 支持 **19 套 Fabio Crameri v8.0.1 零值锚定感知均匀色带**、地图交互式单点形变时序探针、内置 AI 诊断助手，以及一键导出自包含 **QGIS `.qgz/.qml`** 工程包。

### Agent 2.0、Code Runner 与本机互联扩展

- **多工作区项目隔离：** 通过可写 `Zone-W` 工作区与只读 `Zone-R` 原始数据挂载隔离不同项目，内置可编辑本地 Python / GEE **Code Runner**、**35+ 套内置地球观测科研技能**，并支持一键导出 **PROV-O / STAC** 血缘溯源复现包。
- **本机 ACP 与零配置 MCP 桥接：** 原生接入 4 家本机 ACP 代理（**Gemini CLI**、**Claude Code**、**Codex CLI**、**OpenCode**），并通过内置回环 `mcp-bridge` 向 5 大外部客户端（Claude Desktop、Cursor、Gemini CLI、Codex、Claude Code）零配置开放 **10 个分级管控的遥感科研 MCP 工具**（只读查询、工作区披露与需确认执行/下载）。
- **可折叠工作过程与分屏隔离：** 多步思考与工具调用收敛为清晰时间轴，网页引用精简为单行 `SourceLedger` 溯源胶囊（带私网地址 SSRF 防护），GeoAgent 分屏图层与手动地图工作台严格隔离，按需一键同步。

<p align="center">
  <a href="docs/assets/agent-split.webp">
    <img src="docs/assets/agent-split.webp" alt="GeoAgent 独立分屏地图工作区：左侧展示自然语言对话与快捷科研工作流，右侧同屏隔离预览检索影像范围并支持一键同步至工作台" width="880" />
  </a>
</p>
<p align="center">
  <em>GeoAgent 分屏地图工作区：自然语言科研协作与独立隔离地图预览，支持一键同步结果至手动工作台。</em>
</p>

- 扩展中心把四类能力边界划得很清楚，不混淆本地程序、提示词与外部服务：

| 实体类型 | 职责定位 | 运行前提与边界 |
| --- | --- | --- |
| **技能（Skill）** | 领域规范、作业步骤与辅助脚本 | 提供规则与脚本，不随客户端捆绑外部深度学习框架 |
| **连接器（Connector / MCP）** | 外部工具服务的 MCP 协议通道 | 需用户配置服务端点或命令并手动启用 |
| **插件（Plugin）** | 可导入与启停的 `.zip` 扩展包 | 按包目录隔离，随时可停用或完整移除 |
| **运行组件（Runtime Component）** | 本机共享原生 GDAL/PROJ 与高程格网 | 经清单与 SHA-256 校验落盘，缺失时明确提示不静默降级 |

<p align="center">
  <a href="docs/assets/extensions.webp">
    <img src="docs/assets/extensions.webp" alt="扩展中心管理页面：统一展示地学科研技能包、.zip 扩展插件、MCP 连接器与本地原生 GIS 运行组件" width="880" />
  </a>
</p>
<p align="center">
  <em>扩展中心：统一浏览、启停与管理科研技能包、`.zip` 插件、MCP 连接器与本地运行组件。</em>
</p>

### 原生应用内自动更新与隐私安全

- **应用内自动更新：** 支持自动检测新版本、Ed25519 签名清单与 SHA-256 完整性校验，以及 macOS 与 Windows 应用内一键更新（Linux 跳转发布页下载对应安装包）。
- **默认零遥测：** 不植入设备指纹、安装 ID 或后台活跃度上报。
- **凭据只存本机：** 卫星账号、API Key 与模型令牌绝不上传至 EOStage 服务器——支持 **macOS 钥匙串 / `0600` AES-256-GCM 加密保险箱**、**Windows 凭据管理器**（超长凭据带 SHA-256 清单分片校验），以及 **Linux `org.freedesktop.secrets` Secret Service**（无守护进程时自动回退至本机 `0600` AES-256-GCM 加密保险箱）。
- **直连外部服务：** 网络请求仅发往你选择的遥感数据渠道、GEE 接口或你自己配置的模型服务，支持按渠道智能分流代理路由与一键切代理重试。

## 数据源速览

内置 **60+ 地球观测数据源**，覆盖雷达、光学、陆地水文、高程、专题底图、精密轨道、灾害测地与 GEE 目录，其中大部分支持免账号直接浏览与获取。

| 数据家族 | 代表数据源 | 支持交付形态 | 账号说明 |
| --- | --- | --- | --- |
| **雷达 SAR** | Sentinel-1（标准 / SLC Burst）、NISAR（L/S）、OPERA DISP-S1/CSLC/RTC-S1、MPC S1 RTC、COMET-LiCSAR、ALOS-2、ALOS PALSAR、EOS-04、ERS、JERS-1、RADARSAT-1、SEASAT | 原始归档、单 Burst SLC 与纯 Rust `.SAFE` 重构、HTTP Range 空间子集（NISAR L/S 全 16/16）、标准干涉产物 | 按渠道配置 Earthdata/ASF 或 Bhoonidhi（NISAR S 波段）；COMET-LiCSAR 与 MPC S1 RTC 公开 |
| **光学影像** | Sentinel-2（L2A / L1C）、Landsat 4–9 C2-L2、HLS（L30 / S30）、Sentinel-3、EMIT、ECOSTRESS、ResourceSat LISS-4 | 官方归档包（`.zip`/`.tar`）、展开 COG 资产集、AOI 裁剪与输出网格对齐 | MPC / Earth Search 支持部分免登；CDSE / USGS M2M / Earthdata / Bhoonidhi 按需配置 |
| **DEM 与高程** | Copernicus GLO-30 / GLO-90、NASADEM、ALOS World 3D、SRTM GL1/GL3、FABDEM、ASTER GDEM v3、GEM-15（DTM/DSM）、NISAR Ref DEM | 多连接 Byte-Range 瓦片、AOI 裁剪、可选 EGM96/EGM2008 转 WGS84 椭球高 | Copernicus AWS、FABDEM 与 GEM-15 免登；部分源需 OpenTopography Key 或 Earthdata |
| **水文、专题与历史影像** | **SWOT L2 高分陆地水文**（`LakeSP` / `RiverSP` / 100m 与 250m `Raster`）、USGS 锁眼 KeyHole（CORONA / KH-7 / KH-9）、Esri Wayback、ESA WorldCover、JRC 地表水体、WHU CLCD、ALOS 年镶嵌、MODIS NDVI、Overture Maps | 免登 CMR/STAC 检索、校验 `.zip`/`.nc` 下载与一键叠图、历史档案、在线 AOI 裁剪与离线 PMTiles/MBTiles | 多数为公开免登渠道；SWOT 下载需 NASA Earthdata（PO.DAAC） |
| **轨道、测地与大气** | Sentinel-1 POEORB/RESORB、NISAR OE、Copernicus POD、GACOS、ERA5、IGS/CODE IONEX、NGL GNSS、USGS 地震目录、GEM 活动断层 | 匹配定轨文件、大气延迟申请、断层矢量、灾害与 GNSS 时间序列 | 按需配置 Earthdata / CDSE / CDS 或 GACOS；GEM 活动断层、NGL 与 USGS 公开 |
| **Google Earth Engine** | S2 SR、S1 GRD、Landsat 8/9、Dynamic World、WorldCover、GSW、ERA5-Land、Sentinel-5P、GEM-15 与 DEM 等 | 公共目录浏览、像元去云掩膜、云端像元探测、动态重配图、AOI GeoTIFF 导出与可复现脚本 | 目录免登浏览；云端运算与导出需自有 GEE 账号 |

- **NISAR L 波段与 S 波段差异：** L 波段支持 Validated（P05036）与 Provisional 集合共 **9** 类级别（`RSLC`、`GSLC`、`GCOV`、`GUNW`、`GOFF`、`RIFG`、`RUNW`、`ROFF`、`SME2`）；S 波段经 ISRO Bhoonidhi 支持 **8** 类（不含 `SME2`）。`SME2` 仅支持完整产品下载；客户端裁剪输出规范 `*_SUBSET.h5`（多帧合成输出 `*_CONCAT_SUBSET.h5` / `*_MOSAIC_SUBSET.h5`），S 波段严格保留源斜距坐标。
- **Sentinel-1 轨道策略：** 默认请求 **`POEORB`** 精密轨道；**`RESORB`** 快速轨道仅在显式选择时独立下载，绝不静默降级替代。

## 路线图（Roadmap）

- [x] **统一 2D/3D MapLibre GL 工作台**：2D/3D 无缝切换与自动回北、空心研究区叠加、平铺/同幅/同轨归组、离线本地矢量/栅格拖拽与历史批次冻结
- [x] **60+ 地球观测数据源**：覆盖 Sentinel-1、NISAR（L 波段 Validated/Provisional 与 Bhoonidhi S 波段）、SWOT L2 陆地水文、Landsat、Sentinel-2、多源 DEM、精密轨道、地震目录、活动断层与 GNSS
- [x] **60 年历史影像回溯**：内置 Esri Wayback 时间轴与 USGS 锁眼（KeyHole CORONA / KH-7 / KH-9）解密档案
- [x] **按需裁剪、跨帧合成与离线导出**：支持 NISAR V2 全 16/16 官方产品类型远端空间子集（含 L1 RSLC 沿轨拼接、L2 无缝镶嵌，在各工具支持边界内兼容 `isce3`、`GMTSAR`、`GDAL`、`MintPy` 与 `GAMMA`），以及光学/瓦片多边形裁剪、GeoTIFF、MBTiles 与流式离线 PMTiles（单文件最高 200 万瓦片）
- [x] **下载加速 2.0**：NISAR V2 加速流式传输、多连接 Byte-Range DEM 下载、Sentinel-1 `SLC-BURST` 多分段加速与纯 Rust `.SAFE` 重构、统一多景任务卡片与 SHA-256 校验落盘
- [x] **高程基准转换**：搭配按需原生 GDAL/PROJ 组件，支持 EGM96 / EGM2008 转 WGS84 椭球高
- [x] **GeoAgent 与扩展中心**：可折叠推理过程树、精简 `SourceLedger` 溯源胶囊、分屏地图工作区隔离、带 SSRF 防护的受控联网检索、GEE 云端工作流，以及技能包、MCP 连接器与 `.zip` 插件
- [x] **应用内自动更新**：支持 macOS 与 Windows 一键更新与 SHA-256 校验
- [x] **隐私与多语言**：默认零遥测、凭据纯本地存储，支持简体中文、英文与日文（Windows、macOS 与 Linux）
- [x] **新数据源：** SWOT L2 陆地水文（NASA PO.DAAC）、OPERA RTC-S1、MPC S1 RTC、GEM 活动断层与 Bhoonidhi
- [x] **InSAR 处理与形变查看（Beta）**：云端 ASF HyP3 按需干涉、本地 MintPy SBAS 时序反演、Crameri v8.0.1 零值锚定色带、地图单点形变时序探针、AI 诊断助手与 QGIS `.qgz/.qml` 导出
- [x] **STAC / PROV-O 血缘溯源导出**：一键导出 W3C PROV-O 与 STAC 1.0.0 血缘复现包，配套多工作区项目隔离
- [x] **Linux `x86_64` 桌面端安装包**：提供预编译 `.AppImage` 与 `.deb` 安装包（Ubuntu 22.04+ / `glibc >= 2.35`）
- [ ] **其余前沿观测数据源：** ICESat-2 / GEDI、UAVSAR 与 ALOS-4 / ESA Biomass
- [ ] **三维卫星过境态势台**：卫星轨道追踪、晨昏线与历史影像范围联动视图（推进中；已交付统一 2D/3D MapLibre GL 地球、免费地形与自动回北）
- [ ] **按研究区管理的本地数据资产库与 RO-Crate 归档包**

## 快速开始

| 平台 | 架构 | GitHub 发布版 | 国内镜像 (GitCode) |
| --- | --- | --- | --- |
| **Windows 10 / 11** | `x86_64` (x64) | [GitHub Releases (v0.2.0)](https://github.com/hhanmj/EOStage/releases) | [国内镜像 GitCode (v0.2.0)](https://gitcode.com/hhanmj/EOStage/releases) |
| **macOS** | Apple Silicon (`arm64`) | [GitHub Releases (v0.2.0)](https://github.com/hhanmj/EOStage/releases) | [国内镜像 GitCode (v0.2.0)](https://gitcode.com/hhanmj/EOStage/releases) |
| **Linux** | `x86_64` (`.AppImage` / `.deb`) | [GitHub Releases (v0.2.0)](https://github.com/hhanmj/EOStage/releases) | [国内镜像 GitCode (v0.2.0)](https://gitcode.com/hhanmj/EOStage/releases) |

> [!NOTE]
> **InSAR 处理（Beta）前置环境说明：** 云端干涉需用户自备免费的 NASA Earthdata 账号（受 ASF HyP3 月度配额约束）；本地 SBAS 时序反演需本机配置含 `mintpy` 的 Conda / Mamba / Pixi 环境（如 `conda create -n mintpy -c conda-forge mintpy`）；本地单/多子条带 Burst L2 处理当前定位为实验性功能。

> [!NOTE]
> **Linux `x86_64` 使用说明：** 支持 Ubuntu 22.04+ / Debian 12+（`glibc >= 2.35`、`libwebkit2gtk-4.1-0`）。如需在应用内使用复制路径/文件等剪贴板操作，请安装 `wl-clipboard`（Wayland）或 `xclip`（X11）。可选的 Native GIS（GDAL/PROJ）一键运行组件目前仅提供 macOS Apple Silicon 与 Windows x64 安装包（Linux 版本将在后续支持）。

> 如果当前提交尚未发布预编译安装包，请按下方 [从源码构建](#从源码构建) 在本机编译运行。

1. 打开 **设置 → 数据服务账号**，按需填入 Earthdata/ASF、Copernicus CDSE、USGS M2M、Bhoonidhi、OpenTopography 或 GEE 凭据（免账号源可直接使用）。
2. 在 **数据源目录** 中选好卫星、水文或高程产品，并用行政区搜索、手绘或直接拖拽本地矢量/栅格文件绑定 **研究区（AOI）**。
3. 点击 **检索**，对照影像范围、轨道方向、平铺/同幅/同轨归组与可用交付形态确认目标景。
4. 选择 **原始归档包**、**展开资产集** 或 **远端空间子集**，在 **下载中心** 中查看实时进度。

## 从源码构建

### 环境依赖

- **Rust 工具链**（含 Cargo、`rustfmt`、`clippy`）
- **Node.js**（测试基线 `24.14.1` 与 `npm`）
- **CMake** 与平台原生编译链：
  - **macOS：** Xcode Command Line Tools（`xcode-select --install`）与 Homebrew `cmake`
  - **Windows：** Visual Studio Build Tools（MSVC + Windows SDK）与 CMake

### 克隆、构建与启动

```bash
git clone https://github.com/hhanmj/EOStage.git
cd EOStage
cd ui && npm ci && npm run build:tauri && cd ..
```

**macOS（zsh / bash）：**

```bash
. scripts/initialize_macos_native_build.sh
npm --prefix ui run tauri:dev
```

**Windows（PowerShell）：**

```powershell
. .\scripts\initialize_windows_native_build.ps1
npm --prefix ui run tauri:dev
```

> **原生 GIS 与正式打包：** DEM 基准转换与栅格裁剪由原生 `insar-gis` GDAL/PROJ 运行时（`runtime/gis`）与垂直格网（`runtime/vertical-grids`）执行，未配置时明确拒绝回退外部 Python 环境。`src-tauri/tauri.conf.json` 默认保持 `bundle.active: false`，正式装配与门禁见 [快速开始指南](docs/getting-started.md) 与 [发布说明](docs/release.md)。

## 文档导航

| 主题 | 文档链接 |
| --- | --- |
| 完整文档总目录 | [docs/README.md](docs/README.md) |
| 快速开始图文指南 | [docs/getting-started.md](docs/getting-started.md) |
| Sentinel-1 / ASF 下载说明 | [docs/asf-download.md](docs/asf-download.md) |
| Sentinel-1 SLC-BURST 检索与下载 | [docs/sar-burst.md](docs/sar-burst.md) |
| DEM 下载与高程基准转换 | [docs/dem.md](docs/dem.md) & [docs/dem-sources.md](docs/dem-sources.md) |
| 仓库结构与模块边界 | [docs/architecture/repository-map.md](docs/architecture/repository-map.md) |
| 发布与组件化打包说明 | [docs/release.md](docs/release.md) |

## 引用

如果在科研工作中使用了 EOStage，请参照 [CITATION.cff](CITATION.cff) 引用：

```bibtex
@software{han2026eostage,
  author  = {Han, Mengjia},
  title   = {EOStage},
  version = {0.2.0},
  year    = {2026},
  url     = {https://github.com/hhanmj/EOStage},
  license = {GPL-3.0-or-later}
}
```

## 参与贡献、贡献者与许可证

欢迎随时提交 [Bug 反馈](https://github.com/hhanmj/EOStage/issues/new?template=bug_report.yml)、[功能建议](https://github.com/hhanmj/EOStage/issues/new?template=feature_request.yml)、[新数据源提案](https://github.com/hhanmj/EOStage/issues/new?template=research_proposal.yml) 以及 Pull Request！

- **参与贡献：** 提交 PR 前请先阅读 [CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md)（[English](CONTRIBUTING.md)），外部贡献遵循 DCO 1.1（需附 `Signed-off-by`）。
- **贡献者署名：** 结构清晰、具有实际价值并合入 `main` 的 PR 会保留 Git 作者署名，符合 GitHub 统计规则的贡献者将展示在 [GitHub Contributors](https://github.com/hhanmj/EOStage/graphs/contributors) 与下方贡献者墙中。

<a href="https://github.com/hhanmj/EOStage/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=hhanmj/EOStage" alt="EOStage Contributors" />
</a>

- **开源协议：** 本项目采用 **GPL-3.0-or-later** 发布，详见 [LICENSE](LICENSE) 与 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
