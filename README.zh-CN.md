<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/eostage-logo-dark.svg" />
  <img src="docs/assets/eostage-logo-light.svg" alt="EOStage" width="320" />
</picture>

<p>
  <strong>面向多源遥感数据发现、空间核验与按需交付的跨平台桌面工作台。</strong><br />
  汇聚全球开放地球观测数据，在一张地图中实现多源协同检索、研究区在线裁剪、断点续传与 GeoAgent 驱动的地学工作流。
</p>

<p>
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" height="20" /></a>
  <a href="#安装与快速开始"><img src="https://img.shields.io/badge/Platforms-Windows%20x64%20%7C%20macOS%20Apple%20Silicon-2563eb.svg" alt="Platforms: Windows x64 | macOS Apple Silicon" height="20" /></a>
  <a href="#从源码构建"><img src="https://img.shields.io/badge/Stack-Rust%20%26%20Tauri%202-0f766e.svg" alt="Stack: Rust & Tauri 2" height="20" /></a>
  <a href="#简介"><img src="https://img.shields.io/badge/UI-zh--CN%20%7C%20en%20%7C%20ja-475569.svg" alt="UI Languages: zh-CN | en | ja" height="20" /></a>
</p>

<p>
  <a href="#安装与快速开始">快速开始</a> ·
  <a href="#数据源与交付形态">数据源清单</a> ·
  <a href="#从源码构建">从源码构建</a> ·
  <a href="#文档导航">文档导航</a> ·
  <a href="https://github.com/hhanmj/EOStage/releases">Releases</a> ·
  <a href="https://earth.eostage.org">3D 地球图集</a> ·
  <a href="#引用">引用</a>
</p>

</div>

---

<p align="center">
  <a href="docs/assets/workbench.webp">
    <img src="docs/assets/workbench.webp" alt="EOStage 统一地图工作台界面：展示研究区选择、Sentinel-1 SLC Burst 景足迹、筛选条件与同步候选列表" width="960" />
  </a>
</p>
<p align="center">
  <em>EOStage 统一地图工作台：研究区（AOI）绑定、Sentinel-1 SLC Burst 景足迹预览、传感器参数筛选与同步候选列表（桌面端支持简体中文、英文与日文界面切换）。</em>
</p>

## 简介

**EOStage** 是一个基于 Rust 与 Tauri 2 构建的开源跨平台桌面工作台，面向 Windows 与 macOS 用户提供多源地球观测数据的检索、覆盖核验、按需下载与目录组织能力。它服务于正在学习 InSAR 与遥感数据准备流程的高校师生、需要频繁跨平台检索与管理大批量下载的科研人员，以及希望为下游科学解算软件准备可复现输入数据的工程团队。

EOStage 围绕研究区（AOI）构建从数据获取到本地可用成果的完整闭环，涵盖景足迹与成像几何核验、精密轨道与 DEM 等伴随数据匹配、研究区裁剪、高程基准转换及本地校验落盘，并通过 GeoAgent 直接执行检索、参数规划与工具编排。

## 为什么需要 EOStage

遥感与 InSAR 研究的起步阶段往往需要在十几个卫星数据门户之间反复切换，再手动核对景足迹覆盖、轨道与成像时间、产品级别、交付封装格式以及 DEM 和精密轨道等辅助依赖。一旦传输规模达到数十 GB 或涉及多传感器协同，中断续传、目录命名混乱以及未核验的残缺文件都会显著增加人工整理与复现成本。

EOStage 把这些准备动作收拢进同一个持久化本地桌面工作台：研究者在同一张地图上对照研究区核验覆盖关系，显式选择原始归档包、展开资产集或远端空间子集，随主影像协同调度伴随数据，并在可恢复的任务中心里追踪每一步真实落盘状态。

## 核心能力

### 1. 统一地图、研究区（AOI）与历史影像回溯

- 支持通过行政区名称搜索、地图手绘框选或导入本地矢量边界（含多要素选择）明确绑定研究区（AOI）。
- 集成 **Esri Wayback 历史影像时间轴** 与 **USGS 锁眼（KeyHole CORONA / KH-7 / KH-9）解密档案检索**，在同一张地图中回溯从 1960 年代黑白胶片到近年高分变化的全时序地表变迁。
- 按数据源能力（Source Capability）自动切换雷达、光学、DEM、专题或 Google Earth Engine（GEE）筛选面板，无需在不同卫星之间更换工作台；每次完成检索即冻结当前 AOI、参数与候选快照，后续新检索绝不篡改或覆盖历史批次上下文。

### 2. 多源检索、按需空间裁剪与离线单文件归档

- 明确区分 **原始归档包（Native Archive，`.zip`/`.tar`）**、**展开资产集（Expanded Asset Set，按波段/元数据单文件拉取）** 与 **远端空间子集（Remote Spatial Subset，按 AOI 在线裁剪）**。
- 支持 NISAR 按研究区、频率与极化发起空间子集裁剪，或对支持的光学影像与全球卫星瓦片按精确 AOI 多边形轮廓裁剪、重投影坐标系（如 CGCS2000 / 自动 UTM）并导出 **GeoTIFF** 或单文件离线 **PMTiles** 在地图中直接预览。

<p align="center">
  <a href="docs/assets/nisar-subset.webp">
    <img src="docs/assets/nisar-subset.webp" alt="NISAR 远端空间子集配置界面：选择研究区、频率、极化与预计输出体积" width="880" />
  </a>
</p>
<p align="center">
  <em>NISAR 远端空间子集配置：按研究区范围、频率与极化配置导出参数（界面展示为传输前预估体积，不代表实测压缩比）。</em>
</p>

<p align="center">
  <a href="docs/assets/optical-subset.webp">
    <img src="docs/assets/optical-subset.webp" alt="光学影像 AOI 裁剪控件：展示波段选择、输出坐标系格网与单景覆盖提示" width="880" />
  </a>
</p>
<p align="center">
  <em>光学影像 AOI 裁剪控制：在创建任务前核对目标波段、输出坐标格网与单景覆盖情况。</em>
</p>

### 3. 可恢复下载引擎、多源灾害协同与伴随数据

- 每个下载任务绑定独立的冻结检索批次与目标输出目录，支持并发调度、暂停、继续、失败重试、取消与删除；既可在独立下载中心查看全貌，也可在地图旁打开实时下载抽屉追踪字节进度。
- 在同一工作区中连续协同检索 **Sentinel-1 SAR**、**30m DEM**、**USGS 地震目录**、**GNSS 站网** 与光学影像，并一键配齐精密轨道（POEORB）、参考 DEM 与 GACOS 大气延迟等伴随数据。

<p align="center">
  <a href="docs/assets/download-drawer.webp">
    <img src="docs/assets/download-drawer.webp" alt="地图工作台旁的实时下载抽屉：用于监控传输进度、暂停与继续任务" width="880" />
  </a>
</p>
<p align="center">
  <em>停靠在地图旁的实时下载抽屉：随时查看传输进度、执行暂停/继续并核对任务状态。</em>
</p>

### 4. DEM 高程基准转换与伴随数据规范输出

- 覆盖 Copernicus DEM（GLO-30 / GLO-90）、NASADEM、SRTM、ALOS World 3D、FABDEM、ASTER GDEM 等高程数据源。
- 在本机已部署受审原生 GDAL/PROJ 运行组件与垂直基准格网（EGM96 / EGM2008）时，可将正高自动转换为 WGS84 椭球高，并支持输出规范目录与格式产物。

### 5. GeoAgent 自主工作流、本地空间分析与扩展中心

- 将对话智能体与大地图同屏联动：无需死记指令或手动点选菜单，直接用自然语言（例如 *"帮我检索湖北近三个月的所有 SAR 和光学数据"*）即可由智能体自主拆解步骤、调用对应能力技能（Skill）与工具链完成检索、本地栅格矢量化分析与上地图高亮展示；固定工作流亦可使用 `#aoi`、`@dataset`、`/skill` 作为显式快捷引用。
- 在插件与技能中心统一按需管理模块化 **地学/GIS 科研技能包与编排工作流**、MCP 连接器、`.zip` 插件包与原生运行组件。

<p align="center">
  <a href="docs/assets/extensions.webp">
    <img src="docs/assets/extensions.webp" alt="插件与技能管理页面：统一展示地学科研技能包、扩展插件与连接器" width="880" />
  </a>
</p>
<p align="center">
  <em>插件与技能管理页面：统一浏览与按需管理科研插件套装、地学技能包、MCP 连接器与本机运行组件。</em>
</p>

### 6. 隐私边界与科学完整性

- 默认零使用遥测，不采集设备指纹或后台心跳；卫星账号与令牌仅保存在用户本机，不上传至 EOStage 服务器。
- 严格区分产品身份、高程基准、轨道精度等级、预估体积与校验后原子晋升的真实落盘文件。

## 数据源与交付形态

底层目录注册表包含 **68 条注册记录**，在前端静态目录中组织为 **67 个入口**（Sentinel-2 L2A 与 L1C 合并为同一家族入口），其中包括 **53 个常规/辅助数据源入口** 与 **14 个 Google Earth Engine（GEE）目录入口**。不同机构之间存在数据集交叉，运行时实际可用状态取决于上游服务与本机配置。

- **免账号浏览/检索（`40` 项标签条目）：** 包含公开免登渠道、14 个 GEE 公共目录入口以及 EnMAP。需注意 **EnMAP 目前仅提供目录检索入口**，而 **GEE 云端计算与成果导出需使用用户自己的 GEE 账号**。
- **在线 AOI 裁剪标记（注册表 `30` 条 / 静态目录 `29` 个入口）：** 实际是否支持在线裁剪取决于具体产品级别、波段与服务渠道，而非所有资产通用。
- **NISAR L 波段与 S 波段差异：** L 波段支持 **9** 类产品级别（`RSLC`、`GSLC`、`GCOV`、`GUNW`、`GOFF`、`RIFG`、`RUNW`、`ROFF`、`SME2`）；S 波段支持 **8** 类（不含 `SME2`）。其中 `SME2` 仅支持完整产品下载（不支持 AOI 子集）；客户端裁剪生成的是 **客户端派生 HDF5**，并非 NASA/ASF 官方完整档案；S 波段严格保留源斜距坐标，不做经验偏移修正。
- **Sentinel-1 轨道策略：** 默认严格请求官方 **`POEORB`** 精密轨道；**`RESORB`** 快速轨道仅在用户显式手动选择时独立隔离下载，绝不静默降级替代。

| 数据家族 | 代表数据源 | 支持交付形态 | 账号与使用说明 |
| --- | --- | --- | --- |
| **雷达 SAR** | Sentinel-1（标准 / SLC Burst）、NISAR（L/S）、ALOS-2、ALOS PALSAR、OPERA DISP-S1/CSLC、COMET-LiCSAR、ERS、JERS-1、RADARSAT-1、SEASAT | 原始归档包、单 Burst SLC、HTTP Range 空间子集（支持级别输出派生 HDF5）、标准干涉产物 | 视渠道配置 Earthdata/ASF 或 Bhoonidhi（NISAR S 波段）；COMET-LiCSAR 公开 |
| **光学与高光谱** | Sentinel-2（L2A / L1C）、Landsat 4–9 C2-L2、HLS（L30 / S30）、Sentinel-3、EMIT、ECOSTRESS、EnMAP | 官方归档包（`.zip`/`.tar`）、展开 COG 资产集、AOI 裁剪与输出网格对齐 | MPC 支持部分免账号获取；CDSE / USGS M2M / Earthdata 按渠道配置；EnMAP 仅检索 |
| **DEM 与高程** | Copernicus GLO-30 / GLO-90、NASADEM、ALOS World 3D、SRTM GL1/GL3、FABDEM、ASTER GDEM v3、NISAR Ref DEM | 标准瓦片、AOI 裁剪、可选 EGM96/EGM2008 转 WGS84 椭球高 | Copernicus AWS 免账号；部分源需 OpenTopography Key 或 Earthdata |
| **专题与底图** | ESA WorldCover、JRC 全球地表水体、WHU CLCD、ALOS PALSAR 年镶嵌、MODIS NDVI、Overture Maps、Esri Wayback / XYZ 瓦片 | 在线 AOI 裁剪、云原生镶嵌与标准瓦片预览 | 多数为公开免登端点 |
| **轨道、测地与大气** | Sentinel-1 POEORB/RESORB、NISAR OE、Copernicus POD、GACOS、ERA5、IGS/CODE IONEX、NGL GNSS、USGS 地震目录 | 匹配定轨文件、大气延迟申请、目录与时间序列文件 | 按具体渠道配置 Earthdata / CDSE / CDS 或 GACOS |
| **Google Earth Engine 目录** | S2 SR、S1 GRD、Landsat 8/9、Dynamic World、WorldCover、GSW、ERA5-Land、Sentinel-5P 等 | 公共目录浏览、云端预检与计算、AOI GeoTIFF 导出 | 公共目录免登浏览；云端运算与导出需用户自有 GEE 账号 |

## GeoAgent 与扩展体系

扩展中心严格区分四类实体，避免混淆本地程序能力与提示词规程：

| 实体类型 | 职责定位 | 运行前提与边界 |
| --- | --- | --- |
| **技能（Skill）** | 指导作业步骤的规范说明与辅助脚本（含科研技能包与核心编排工作流） | 提供操作规程与脚本，不代表随桌面端内置外部深度学习框架或算子运行时 |
| **连接器（Connector / MCP）** | 接入外部工具服务的 MCP 协议通道 | 需用户配置服务命令或端点并显式启用 |
| **插件（Plugin）** | 可导入与启停的 `.zip` 扩展功能包 | 按包隔离目录管理，支持随时停用或移除 |
| **运行组件（Runtime Component）** | 本机共享底层引擎（原生 GDAL/PROJ `runtime/gis`、垂直基准格网） | 经清单与 SHA-256 校验落盘；未就绪时对应 GIS 能力明确闭环提示 |

使用 GeoAgent 对话与工具编排时，需在设置中配置用户自己的大模型接口与凭据并保持网络可达。

## 隐私边界与科学完整性

- **默认无遥测：** 不植入安装标识符、设备指纹、启动上报或后台活跃度统计。
- **凭据仅本地保存：** 卫星平台账号、API Key 与大模型令牌绝不上传至 EOStage 服务器。Windows 端写入 **Windows 凭据管理器**（超长 GEE Service Account JSON / OAuth 凭据经透明分片与 SHA-256 清单校验存储）；macOS 端持久化于用户私有目录的 `0600` 权限本地凭据库。
- **直连外部数据源：** 网络请求仅发往用户选定的遥感数据渠道、可选 GEE 服务、扩展源或用户配置的模型接口。
- **六态任务生命周期与安全落盘晋升：** 严格区分 `Queued`（排队中）、`Running`（传输中）、`Paused`（已暂停）、`Completed`（已完成）、`Failed`（失败）、`Cancelled`（已取消）。下载数据先写入受控临时文件并完成字节大小、文件头或校验和验证，再原子晋升为目标正式文件。

## 安装与快速开始

### 支持平台与发布状态

| 平台 | 架构 | 当前状态 |
| --- | --- | --- |
| **Windows 10 / 11** | `x86_64` (x64) | 支持的目标桌面平台，见 [Releases](https://github.com/hhanmj/EOStage/releases) |
| **macOS** | Apple Silicon (`arm64`) | 支持的目标桌面平台，见 [Releases](https://github.com/hhanmj/EOStage/releases) |

> **发布状态说明：** 预编译桌面安装包将通过 [GitHub Releases](https://github.com/hhanmj/EOStage/releases) 分发。若当前尚未发布对应版本的二进制安装包，请按下方 [从源码构建](#从源码构建) 在本地编译运行。

### 第一次使用

1. 打开 **设置 → 数据服务账号**，按需配置 Earthdata/ASF、Copernicus CDSE、USGS M2M、OpenTopography 或 GEE 凭据；如有网络代理需求，在 **网络与代理** 中启用系统或手动代理。免账号数据源（如 Copernicus AWS DEM、Planetary Computer 光学波段）可直接使用。
2. 在 **数据源目录** 中选择目标卫星或高程产品。
3. 通过行政区搜索、地图绘制或上传矢量边界确定 **研究区（AOI）**。
4. 点击 **检索**，在地图与结果列表中核对景足迹、轨道方向、云量与可用交付形态。
5. 选择 **原始归档包**、**展开资产集** 或 **远端空间子集**，确认独立输出目录后创建任务，并在 **下载抽屉** 或 **下载中心** 实时跟踪进度。

## 从源码构建

### 环境依赖

- **Rust 工具链**（含 Cargo、`rustfmt`、`clippy`）
- **Node.js**（当前测试基线为 `24.14.1` 与 `npm`）
- **CMake** 与平台原生编译链：
  - **macOS：** Xcode Command Line Tools（`xcode-select --install`）与 Homebrew `cmake`
  - **Windows：** Visual Studio Build Tools（MSVC + Windows SDK）与 CMake

### 1. 克隆仓库并构建前端资源

```bash
git clone https://github.com/hhanmj/EOStage.git
cd EOStage
cd ui
npm ci
npm run build:tauri
cd ..
```

### 2. 初始化原生编译环境并启动开发桌面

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

> **原生 GIS 与正式打包说明：** 生产级 DEM 高程基准转换与栅格裁剪由 `insar-gis` 调用受审原生 GDAL/PROJ 运行时（`runtime/gis`）与垂直基准格网（`runtime/vertical-grids`）完成；未配置该运行时时，客户端仍可正常编译和运行其他功能，仅原生 GIS 执行会明确拒绝回退到外部 Python 环境。此外 `src-tauri/tauri.conf.json` 默认保持 `bundle.active: false`，正式装配与验证门禁请参阅 [快速开始指南](docs/getting-started.md) 与 [发布与组件化说明](docs/release.md)。

## 文档导航

| 主题 | 文档链接 |
| --- | --- |
| 完整文档总目录 | [docs/README.md](docs/README.md) |
| 快速开始图文指南 | [docs/getting-started.md](docs/getting-started.md) |
| Sentinel-1 / ASF 下载说明 | [docs/asf-download.md](docs/asf-download.md) |
| Sentinel-1 SLC-BURST 检索与下载 | [docs/sar-burst.md](docs/sar-burst.md) |
| DEM 下载与高程基准转换 | [docs/dem.md](docs/dem.md) 与 [docs/dem-sources.md](docs/dem-sources.md) |
| 仓库结构与模块边界 | [docs/architecture/repository-map.md](docs/architecture/repository-map.md) |
| 发布与组件化打包说明 | [docs/release.md](docs/release.md) |

## 引用

如果在科研工作中使用了 EOStage，请参照 [CITATION.cff](CITATION.cff) 引用本项目：

```bibtex
@software{han2026eostage,
  author  = {Han, Mengjia},
  title   = {EOStage},
  version = {0.1.0-beta.1},
  year    = {2026},
  url     = {https://github.com/hhanmj/EOStage},
  license = {GPL-3.0-or-later}
}
```

## 参与贡献与许可证

- **参与贡献：** 提交 Pull Request 前请先阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。外部贡献遵循 DCO 1.1（Developer Certificate of Origin），提交时请附带 `Signed-off-by` 声明。
- **开源协议：** 本项目采用 **GPL-3.0-or-later** 许可证发布，详见 [LICENSE](LICENSE) 与 [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md)。
