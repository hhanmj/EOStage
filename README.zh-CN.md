<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/eostage-logo-dark.svg" />
  <img src="docs/assets/eostage-logo-light.svg" alt="EOStage" width="280" />
</picture>

<p>
  <strong>全球地球观测数据，汇聚于同一张地图。</strong><br />
  基于 Rust 与 Tauri 打造的免费开源原生桌面工作台——集全球多源影像检索、空间裁剪、断点续传与 GeoAgent 智能分析于一体。
</p>

<p>
  <a href="README.md">English</a> · <strong>简体中文</strong>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License: GPL-3.0-or-later" height="20" /></a>
  <a href="#快速开始"><img src="https://img.shields.io/badge/Platforms-macOS%20Apple%20Silicon%20%7C%20Windows%20x64-2563eb.svg" alt="Platforms: macOS Apple Silicon | Windows x64" height="20" /></a>
  <a href="#从源码构建"><img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20Tauri%202-0f766e.svg" alt="Built with Rust + Tauri 2" height="20" /></a>
  <a href="#为什么用-eostage"><img src="https://img.shields.io/badge/UI-zh--CN%20%7C%20en%20%7C%20ja-475569.svg" alt="UI Languages: zh-CN | en | ja" height="20" /></a>
  <img src="https://img.shields.io/badge/Status-beta-orange.svg" alt="Status: beta" height="20" />
</p>

<p>
  <a href="https://eostage.org"><b>官方网站</b></a> ·
  <a href="https://github.com/hhanmj/EOStage/releases"><b>下载发布版</b></a> ·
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
    <img src="docs/assets/workbench.webp" alt="EOStage 统一地图工作台界面：展示研究区选择、Sentinel-1 SLC Burst 景足迹、筛选条件与同步候选列表" width="100%" />
  </a>
</p>
<p align="center">
  <em>EOStage 统一地图工作台：绑定研究区、预览 Sentinel-1 Burst 足迹、筛选参数并同步查看结果。</em>
</p>

> [!NOTE]
> EOStage 目前处于 **Beta** 阶段，仍在快速迭代中。如果遇到问题或有想接入的新数据源，欢迎随时提交 [GitHub Issue](https://github.com/hhanmj/EOStage/issues)。

## 为什么用 EOStage

**🗺️ 一张地图，告别十几个门户。**  
SAR、光学、高程、60 年历史影像与 Google Earth Engine 目录全部收在同一张地图里。筛选条件随数据源自动切换，每次检索各自冻结研究区与结果，新搜索绝不冲掉旧批次。

**✂️ 只下你要的那一块，文件干净留在本地。**  
原始归档、单波段资产还是按研究区在线裁剪，选好再下；大文件断网也能接着传，并经完整性校验后原子落盘。默认零遥测，所有账号与密钥只保存在你的电脑里。

**✨ 说话就能查数据、跑分析。**  
不用背菜单或写脚本，直接用自然语言告诉 GeoAgent 你的研究区和目标，它就能帮你选数据、调用技能与工具链、跑通本地空间分析并把结果直接画到地图上。

## 核心功能

### 统一地图、研究区与历史影像

- 通过行政区名称搜索、地图手绘框选或导入本地矢量边界（支持多要素选择）绑定研究区（AOI）。
- 在同一张地图中回溯 **Esri Wayback 历史影像时间轴** 与 **USGS 锁眼（KeyHole CORONA / KH-7 / KH-9）解密档案**，从 1960 年代黑白胶片一路看到近年高清变化。
- 每次完成检索即冻结当时 AOI、参数与候选列表，旧批次与新搜索互不干扰。

### 按需空间裁剪与离线单文件归档

- 每个任务显式区分交付形态：**原始归档包（`.zip` / `.tar`）**、**展开资产集（按波段与元数据拉取）** 或 **远端空间子集**。
- 支持 **NISAR** 按研究区、频率与极化发起空间子集裁剪，也支持将光学影像与全球卫星瓦片按精确多边形轮廓裁剪、重投影（如 CGCS2000 / 自动 UTM）并导出为 **GeoTIFF** 或流式单文件离线 **PMTiles**（最高支持 200 万张瓦片与断点续传）在地图中直接预览。

<p align="center">
  <a href="docs/assets/nisar-subset.webp">
    <img src="docs/assets/nisar-subset.webp" alt="NISAR 远端空间子集配置界面：选择研究区、频率、极化与预计输出体积" width="880" />
  </a>
</p>
<p align="center">
  <em>NISAR 远端空间子集：按研究区、频率与极化选择导出范围，下载前直接估算体积。</em>
</p>

<p align="center">
  <a href="docs/assets/optical-subset.webp">
    <img src="docs/assets/optical-subset.webp" alt="光学影像 AOI 裁剪控件：展示波段选择、输出坐标系格网与单景覆盖提示" width="880" />
  </a>
</p>
<p align="center">
  <em>光学影像 AOI 裁剪：创建任务前确认目标波段、输出坐标系与单景覆盖率。</em>
</p>

### 可恢复下载引擎与伴随数据

- 任务严格跟踪六种状态（排队中 / 传输中 / 已暂停 / 已完成 / 失败 / 已取消），支持多任务并发、暂停续传、重试与校验后安全晋升落盘。
- 在同一研究区中协同检索 Sentinel-1、DEM、USGS 地震目录、GNSS 站网与光学影像，并按需随主影像配齐 `POEORB` 精密轨道、参考 DEM 与 GACOS 大气延迟数据。

<p align="center">
  <a href="docs/assets/download-drawer.webp">
    <img src="docs/assets/download-drawer.webp" alt="地图工作台旁的实时下载抽屉：用于监控传输进度、暂停与继续任务" width="880" />
  </a>
</p>
<p align="center">
  <em>地图旁的实时下载抽屉：随时查看传输进度、暂停恢复与核验状态。</em>
</p>

### DEM 高程基准转换

- 集成 Copernicus DEM（GLO-30 / GLO-90）、NASADEM、SRTM、ALOS World 3D、FABDEM 与 ASTER GDEM。
- 在本机就绪受审原生 GDAL/PROJ 运行组件与垂直基准格网后，可将 `EGM96` / `EGM2008` 正高自动转换为 WGS84 椭球高。

### GeoAgent 与扩展中心

- 用自然语言直接驱动工作台（固定流程也支持 `#aoi`、`@dataset`、`/skill` 快捷引用），从查数、本地栅格矢量化分析到上地图高亮一气呵成。
- 扩展中心把四类能力边界划得很清楚，不混淆本地程序、提示词与外部服务：

| 实体类型 | 职责定位 | 运行前提与边界 |
| --- | --- | --- |
| **技能（Skill）** | 领域规范、作业步骤与辅助脚本 | 提供规则与脚本，不随客户端捆绑外部深度学习框架 |
| **连接器（Connector / MCP）** | 外部工具服务的 MCP 协议通道 | 需用户配置服务端点或命令并手动启用 |
| **插件（Plugin）** | 可导入与启停的 `.zip` 扩展包 | 按包目录隔离，随时可停用或完整移除 |
| **运行组件（Runtime Component）** | 本机共享原生 GDAL/PROJ 与高程格网 | 经清单与 SHA-256 校验落盘，缺失时明确提示不静默降级 |

<p align="center">
  <a href="docs/assets/extensions.webp">
    <img src="docs/assets/extensions.webp" alt="插件与技能管理页面：统一展示地学科研技能包、扩展插件与连接器" width="880" />
  </a>
</p>
<p align="center">
  <em>扩展中心：统一浏览、启停与管理科研技能包、插件包、MCP 连接器与本地运行组件。</em>
</p>

### 隐私与数据安全

- **默认零遥测：** 不植入设备指纹、安装 ID 或后台活跃度上报。
- **凭据只存本机：** 卫星账号、API Key 与模型令牌绝不上传至 EOStage 服务器（Windows 存入 **Windows 凭据管理器**，超长凭据带 SHA-256 清单分片校验；macOS 存入本机 `0600` 权限私有凭据库）。
- **直连外部服务：** 网络请求仅发往你选择的遥感数据渠道、GEE 接口或你自己配置的模型服务。

## 数据源速览

内置 **60+ 地球观测数据源**，覆盖雷达、光学、高程、专题底图、精密轨道、灾害测地与 GEE 目录，其中大部分支持免账号直接浏览与获取。

| 数据家族 | 代表数据源 | 支持交付形态 | 账号说明 |
| --- | --- | --- | --- |
| **雷达 SAR** | Sentinel-1（标准 / SLC Burst）、NISAR（L/S）、ALOS-2、ALOS PALSAR、OPERA DISP-S1/CSLC、COMET-LiCSAR、ERS、JERS-1、RADARSAT-1、SEASAT | 原始归档、单 Burst SLC、HTTP Range 空间子集（支持级别输出派生 HDF5）、标准干涉产物 | 按渠道配置 Earthdata/ASF 或 Bhoonidhi（NISAR S 波段）；COMET-LiCSAR 公开 |
| **光学影像** | Sentinel-2（L2A / L1C）、Landsat 4–9 C2-L2、HLS（L30 / S30）、Sentinel-3、EMIT、ECOSTRESS | 官方归档包（`.zip`/`.tar`）、展开 COG 资产集、AOI 裁剪与输出网格对齐 | MPC 支持部分免登；CDSE / USGS M2M / Earthdata 按需配置 |
| **DEM 与高程** | Copernicus GLO-30 / GLO-90、NASADEM、ALOS World 3D、SRTM GL1/GL3、FABDEM、ASTER GDEM v3、GEM-15、NISAR Ref DEM | 标准瓦片、AOI 裁剪、可选 EGM96/EGM2008 转 WGS84 椭球高 | Copernicus AWS 免登；部分源需 OpenTopography Key 或 Earthdata |
| **专题与历史影像** | USGS 锁眼 KeyHole（CORONA / KH-7 / KH-9）、Esri Wayback、ESA WorldCover、JRC 地表水体、WHU CLCD、ALOS 年镶嵌、MODIS NDVI、Overture Maps | 历史档案检索、在线 AOI 裁剪、云原生镶嵌与在线瓦片 | 多数为公开免登渠道 |
| **轨道、测地与大气** | Sentinel-1 POEORB/RESORB、NISAR OE、Copernicus POD、GACOS、ERA5、IGS/CODE IONEX、NGL GNSS、USGS 地震目录 | 匹配定轨文件、大气延迟申请、灾害与 GNSS 时间序列 | 按需配置 Earthdata / CDSE / CDS 或 GACOS |
| **Google Earth Engine** | S2 SR、S1 GRD、Landsat 8/9、Dynamic World、WorldCover、GSW、ERA5-Land、Sentinel-5P、DEM 等 | 公共目录浏览、云端预检与 AOI GeoTIFF 导出 | 目录免登浏览；云端运算与导出需自有 GEE 账号 |

- **NISAR L 波段与 S 波段差异：** L 波段支持 **9** 类级别（`RSLC`、`GSLC`、`GCOV`、`GUNW`、`GOFF`、`RIFG`、`RUNW`、`ROFF`、`SME2`）；S 波段支持 **8** 类（不含 `SME2`）。`SME2` 仅支持完整产品下载；客户端裁剪输出派生 HDF5，S 波段严格保留源斜距坐标。
- **Sentinel-1 轨道策略：** 默认请求 **`POEORB`** 精密轨道；**`RESORB`** 快速轨道仅在显式选择时独立下载，绝不静默降级替代。

## 路线图（Roadmap）

- [x] **统一地图与研究区**：行政区检索、手绘框选、矢量导入与历史批次冻结
- [x] **60+ 地球观测数据源**：覆盖 Sentinel-1、NISAR、Landsat、Sentinel-2、多源 DEM、精密轨道、地震目录与 GNSS
- [x] **60 年历史影像回溯**：内置 Esri Wayback 时间轴与 USGS 锁眼（KeyHole CORONA / KH-7 / KH-9）解密档案
- [x] **按需裁剪与离线导出**：支持 NISAR L/S 波段全 16/16 官方产品类型（`RSLC`、`GSLC`、`GCOV`、`GUNW`、`GOFF`、`RIFG`、`RUNW`、`ROFF`）远端空间子集，保留 `_SUBSET.h5` 规范命名与标准 HDF5/元数据布局（在各工具支持的 NISAR 产品与波段边界内验证兼容 `isce3`、`GMTSAR`、`GDAL`、`MintPy` L 波段 `GUNW` 与 `GAMMA`），以及光学/瓦片多边形裁剪、GeoTIFF 与流式离线 PMTiles（单文件最高 200 万瓦片）
- [x] **可恢复下载引擎**：多任务并发、暂停续传、完整性校验落盘、统一 NISAR 分类与伴随轨道/DEM 协同
- [x] **高程基准转换**：搭配按需原生 GDAL/PROJ 组件，支持 EGM96 / EGM2008 转 WGS84 椭球高
- [x] **GeoAgent 与扩展中心**：自然语言检索、受控网页搜索抓取（直连与用户提供 URL 实施预解析 DNS IP 钉扎 SSRF 防护，支持 `SourceLedger` 引用溯源）及本地空间分析上地图，支持技能包、MCP 连接器与 `.zip` 插件
- [x] **隐私与多语言**：默认零遥测、凭据纯本地存储，支持简体中文、英文与日文（Windows & macOS）
- [ ] **InSAR 处理与形变查看**：接入云端 ASF HyP3 按需干涉处理与本地 MintPy 形变速率/单点时序上地图（推进中）
- [ ] **三维地球与卫星过境态势台**：卫星轨道追踪、晨昏线与历史足迹联动视图（推进中；已交付 2D/3D 底图切换、免费地形与平滑解耦 3D 缩放/自由方位角）
- [x] **应用内自动更新**：下载包 SHA-256 校验与安装容器结构校验
- [x] **新数据源：** OPERA RTC-S1、MPC S1 RTC、GEM 活动断层与 Bhoonidhi
- [ ] **其余前沿观测数据源：** SWOT、ICESat-2 / GEDI、UAVSAR 与 ALOS-4 / ESA Biomass
- [ ] **本地数据资产库与复现包导出**：按研究区管理已落盘数据，导出带血缘清单的可复现数据包（STAC / RO-Crate）
- [ ] **Linux 桌面端适配与安装包**

## 快速开始

| 平台 | 架构 | 发布安装包 |
| --- | --- | --- |
| **Windows 10 / 11** | `x86_64` (x64) | [GitHub Releases](https://github.com/hhanmj/EOStage/releases) |
| **macOS** | Apple Silicon (`arm64`) | [GitHub Releases](https://github.com/hhanmj/EOStage/releases) |

> 如果当前提交尚未发布预编译安装包，请按下方 [从源码构建](#从源码构建) 在本机编译运行。

1. 打开 **设置 → 数据服务账号**，按需填入 Earthdata/ASF、Copernicus CDSE、USGS M2M、OpenTopography 或 GEE 凭据（免账号源可直接使用）。
2. 在 **数据源目录** 中选好卫星或高程产品，并用行政区搜索、手绘或上传矢量绑定 **研究区（AOI）**。
3. 点击 **检索**，对照足迹、轨道方向与可用交付形态确认目标景。
4. 选择 **原始归档包**、**展开资产集** 或 **远端空间子集**，在 **下载抽屉** 中查看实时进度。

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
  version = {0.1.3},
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
