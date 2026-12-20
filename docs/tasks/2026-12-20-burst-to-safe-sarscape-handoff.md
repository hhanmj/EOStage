# Sentinel-1 SLC-BURST → ESA SAFE 重构与 SARscape 适配：实测记录与原生引擎设计交接

日期：2026-12-20  
分支：`docs/burst-safe-sarscape-handoff`（基于 `main@8c52ec2`）  
状态：**设计交接与前期实测记录**（不含生产代码改动；实机原型验证已跑通波密县 SARscape 6.1 D-InSAR 全流程，定日地震跨帧测试包已校验落盘待对比）

---

## 1. 背景与目标

在 SARscape 等传统商业 InSAR 软件中，处理 Sentinel-1 IW SLC 通常需要下载单景约 4.4 GB（双极化）的完整 `.SAFE` 归档，再在导入时按研究区裁剪 Burst，造成大量带宽与磁盘浪费。本项目探索两条可显著降低用户门槛与数据体积的工程路线：

1. **Sentinel-1 `SLC-BURST` → 标准 ESA `.SAFE` 重构引擎**：将用户按研究区下载的连续 Burst 打包为标准 `.SAFE` 目录（配套精密轨道 `AUX_POEORB` 与 WGS84 椭球高 SARscape DEM），使 SARscape 6.1 / 6.3 可直接导入并完成 D-InSAR / SBAS 处理。
2. **NISAR 裁剪产品适配 SARscape 6.3**：评估 EOStage 现有 RSLC 裁剪器与 GSLC 多级裁剪器产出在 SARscape 6.3 中的元数据兼容性。

> **原型验证边界声明**：下文 2026-12-17 的两组 Windows 实机测试包使用 ASF 开源工具 `burst2safe==2.0.3`（搭配预编译 `gdal==3.13.3`）在隔离环境中生成，用于**先期验证“Burst 重构 SAFE 能否通过 SARscape 导入与处理”**。EOStage 正式产品实现计划采用**纯原生 Rust 零依赖自研重构引擎**（脱离 Python/GDAL 环境冲突，并叠加 InSAR 物理约束与基线预估），绝不以第三方脚本套壳作为自研算法对外宣传。

---

## 2. Windows 实机验证记录（2026-12-17）

### 2.1 案例 A：西藏林芝波密县（SARscape 6.1 全流程 D-InSAR 已跑通）

- **状态**：`VERIFIED_WORKFLOW`（导入、干涉、滤波、解缠、GCP、轨道精炼重去平及地理编码全部完成并落盘成品；注：夏季植被茂密区 12 天 C 波段本身易失相干，本例仅验证全链路可用性，不作为精度基准）。
- **影像参数**：
  - 平台 / 轨道 / 极化：`Sentinel-1A`，Path `70` 升轨，`IW3`，`VV` 单极化。
  - 日期 / 绝对轨道：`2025-07-08`（Orbit `59992`）与 `2025-07-20`（Orbit `60167`），时间基线 `12` 天。
  - Burst 组成：每景连续 `3` 个 Burst（`070_148379_IW3`、`070_148380_IW3`、`070_148381_IW3`，`burstIndex` `5/6/7`）。
  - 输出 `.SAFE`：`S1A_IW_SLC__1SSV_20250708T114151_20250708T114156_059992_0773EA_83E7.SAFE`、`S1A_IW_SLC__1SSV_20250720T114150_20250720T114156_060167_0779EF_EFA2.SAFE`。
  - 体积与尺寸：单景 `427.46 MB`（不到完整 SLC 的 1/10）；TIFF 与 annotation XML 均校验一致：`4518 × 24716`，`complex64`，`manifest.safe` 7 项 `fileLocation` 全部存在且为 POSIX 正斜杠。
- **配套 DEM**：
  - 来源：Copernicus DEM GLO-30（COP30），经 `us_nga_egm08_25.tif`（EGM2008）按 `h_ellip = H_ortho + N` 转为 WGS84 椭球高。
  - 裁切范围：`95.45°E–96.99°E, 29.35°N–30.60°N`（四周比两景 Burst 宽出约 `0.3°`），`5545 × 4501`，全图 `24,958,045` 像素 100% 有效，高程范围 `862.85 m – 6470.53 m`。
  - 垂直基准核验点（`96.2°E, 30.0°N`）：正高 `4349.840 m` + 高程异常 `-34.453 m` = 椭球高 `4315.387 m`。
  - 输出格式：SARscape 原生 ENVI 二进制 + `.hdr` + `.sml`（`DataUnits = ELLIPSOIDAL DEM`，`WKT1_ESRI`，`NullCellValue = -9999.0`）+ GeoTIFF 备份。
- **SARscape 6.1 实测结果**：
  - 无需额外导入 DEM，直接读取 `.sml/.hdr` 完成去平；
  - 无需挂精密轨道（6.1 内置 `scihub` 地址已停用，仅产生 `WC: 70032` 警告，未阻断流程），成功产出无接缝 3-Burst 差分干涉图；
  - 完成 DInSAR Displacement 全流程，输出形变图（`_disp`）、相干图（`_cc_geo`）、精度图（`_precision`）、`ALOS`/`ILOS` 与 KML（主栅格各 `200.48 MB`）。

### 2.2 案例 B：2025-01-07 西藏定日 6.8 级地震（跨帧双子条带测试包已校验落盘，待对比）

- **状态**：`PACKAGED_AND_OFFLINE_VERIFIED`（两景跨帧双子条带 `.SAFE` + 两份 `AUX_POEORB` 精密轨道 + COP30 椭球高 SARscape DEM 已全部离线校验通过；**尚未完成** SARscape 中“重构 SAFE vs 官方整景 SLC”同参形变残差定量对比）。
- **影像参数**：
  - 平台 / 轨道 / 极化：`Sentinel-1A`，**Path `121` 降轨**（实查备忘：定日震区 Path 121 为降轨，真正的升轨为 Path 12 `2025-01-05` / `2025-01-17`），`IW1 + IW2` 双子条带，`VV` 单极化。
  - 日期 / 绝对轨道：`2025-01-01`（Orbit `57243`）与 `2025-01-13`（Orbit `57418`），时间基线 `12` 天。
  - 跨帧与 Burst 组成（每景 14 个 Burst）：北帧（`C288` / `754C`）取 `rel 258654–258656`（3 Burst），南帧（`620F` / `59B0`）取 `rel 258657–258660`（4 Burst），`IW1` 与 `IW2` 各连续 7 个 Burst 无缝拼为单景。
  - 覆盖范围：`86.21°E–88.23°E, 27.88°N–29.30°N`（完整包住震中 `87.45°E, 28.50°N`、东西主形变瓣与南北远场）。
  - 输出 `.SAFE` 与离线校验：
    - `S1A_IW_SLC__1SSV_20250101T001122_20250101T001140_057243_070A97_36A4.SAFE`（`1870.97 MB`）：`IW1 (10472 × 21304, 7 bursts)`、`IW2 (10549 × 25239, 7 bursts)`，`complex64`，12 项 `fileLocation` 全部合法存在。
    - `S1A_IW_SLC__1SSV_20250113T001122_20250113T001139_057418_071181_894A.SAFE`（`1870.98 MB`）：`IW1 (10472 × 21304, 7 bursts)`、`IW2 (10549 × 25239, 7 bursts)`，`complex64`，12 项 `fileLocation` 全部合法存在。
- **体积对比（实测）**：
  - 官方同区域完整 SLC 需 4 景（`C288` `4414.5 MB`、`620F` `4385.8 MB`、`754C` `4420.2 MB`、`59B0` `4382.7 MB`），合计约 **`17.6 GB`**；
  - 重构跨帧 `.SAFE` 两景合计约 **`3.65 GB`**（节省约 **`79%`** 流量/存储，且免去跨帧拼接步骤）。
- **配套精密轨道（`AUX_POEORB`）**：
  - `S1A_OPER_AUX_POEORB_OPOD_20250121T070630_V20241231T225942_20250102T005942.EOF`（`4.44 MB`）
  - `S1A_OPER_AUX_POEORB_OPOD_20250202T070628_V20250112T225942_20250114T005942.EOF`（`4.44 MB`）
  - 均已通过 XML 合法性与时间窗覆盖检查。
- **配套 DEM**：
  - 12 块 COP30 1°×1° 公开瓦片（`N27..N29 × E085..E088`）拼接裁切至 `85.90°E–88.55°E, 27.55°N–29.65°N`，`9541 × 7561`，全图 `72,139,501` 像素 100% 有效，高程范围 `620.59 m – 8709.37 m`。
  - 震中采样核验（`87.45°E, 28.50°N`）：正高 `4179.000 m` + 高程异常 `-29.841 m` = 椭球高 `4149.159 m`。
  - 输出 SARscape 原生 ENVI 三件套（`275.19 MB`）+ GeoTIFF 备份（`268.95 MB`）。

---

## 3. 实机踩坑与必须固化的工程约束

1. **`manifest.safe` 路径分隔符必须强制为 POSIX 正斜杠**：Windows 下 `burst2safe` 生成的 `fileLocation/@href` 含反斜杠（如 `./annotation\...`）与 `././` 前缀；原生重构引擎必须在输出时强制规范为 `./annotation/...` 并逐条校验文件存在。
2. **TOPS ESD 精配准对连续 Burst 数量有硬约束**：单个孤立 Burst 没有相邻重叠带，无法执行 ESD（Enhanced Spectral Diversity）方位向精配准，仅适合粗看或无接缝单景；做高精度 D-InSAR / SBAS / PS 至少需要同子条带连续 **≥ 2 个 Burst**。产品层应在选块时自动检测并在仅选单 Burst 时提示/一键补齐相邻 Burst。
3. **Burst 极化按单极化独立分发**：VV 与 VH 需分别选取；若只选 VV，SARscape 即使选择“所有极化”也只输出 VV。UI 应在打包确认处清晰显示实际包含的极化组合。
4. **老版本 SARscape 自动轨道下载失效**：SARscape 6.1 默认访问已停用的旧 `scihub` 地址导致 `WC: 70032`，原生交付包应直接联动 EOStage 现有 `companion_orbit` 能力同步落盘 `AUX_POEORB` `.EOF`。
5. **COP30 拼接裁切边缘零值防护**：当裁切东/南边界紧贴 1°×1° 瓦片最外沿时，GDAL `BuildVRT` + `Translate` 可能产生一列 `0.0` 填充值（无源 NoData 时不会自动标记）；裁切前需核验并避免窗口越界或显式检测边缘零列。
6. **SARscape 6.1 向导 UI 异常（非数据问题）**：在 DInSAR Displacement 一体化向导中切到滤波页前，若已在 ENVI 图层树打开过程文件（如未开 Quick Look 时打开了 `INTERF_out_dint`），可能触发 `sarmap_IDLcf$DialogMessage()` `Expression must be a scalar or 1 element array: <BYTE Array[2]>`。关闭过程文件或改用分步工具可正常继续；同时高分辨率地理编码阶段（`Block Size=30000`）单核计算期间进度条与 `temp` 目录可能长时间无更新，属正常块计算行为。
7. **外部 Python/GDAL 环境冲突**：本机全局 `PROJ_LIB` 指向其他 conda 环境时，运行外部 GDAL 会直接报 `proj.db` layout version 冲突。这进一步论证了原生 Rust 零依赖方案的必要性。

---

## 4. EOStage 纯原生自研 Burst→SAFE 重构引擎设计

> 目标：在现有仓库边界内新增零 Python / 零外部 GDAL 依赖的纯 Rust 重构模块，复用既有资产与下载链路。

### 4.1 可复用的现有模块

- `crates/insar-core/src/burst_assets.rs`：ASF Burst 资产身份冻结与校验。
- `crates/insar-download/src/execution_policy/burst.rs`：Burst 下载执行策略（`.tiff` + `.xml`）。
- `crates/insar-application-service/src/companion_orbit.rs`：Sentinel-1 `AUX_POEORB` 精密轨道伴随下载（走 `https://s1-orbits.asf.alaska.edu/scene/`）。
- `crates/insar-gis/`：COP30 + EGM2008 椭球高转换与 `ENVI` + `.hdr` + `.sml`（`WKT1_ESRI`、`ELLIPSOIDAL DEM`）原生导出链路。

### 4.2 核心模块拆分建议

1. **InSAR Burst 拓扑规划器（纯 Rust，可先在 Mac 端用离线元数据单测）**
   - 按 `(platform, absolute_orbit, polarization)` 自动归组，跨帧按 `relativeBurstID` / 时间顺序校验连续性；
   - **ESD 重叠区自检**：检测每个子条带内连续 Burst 数量；若仅 1 个则输出结构化告警并给出相邻补齐候选；
   - **SBAS 时序栈对齐**：给定多期候选时，按公共 `relativeBurstID` 集合自动对齐并剔除缺块期次。
2. **复数 TIFF 拼接器（纯 Rust）**
   - 按行序拼接同子条带、同极化、连续的 `CInt16` / `complex` Burst TIFF（保留原始像素数据、零重采样损耗），精确计算每段 Burst 的 `byteOffset` 与复数均值/标准差统计。
   - 若上游 Burst TIFF 使用 deflate/预测器压缩，需在选型时核验解码/编码 crate（纯 Rust `tiff` 生态）及大文件流式写出内存上限（避免整景读入内存）。
3. **ESA PSD 规范 XML 重构器（纯 Rust）**
   - 从多帧 Burst 元数据重建：`annotation/s1a-iwX-slc-vv-*.xml`（含 `adsHeader`、`qualityInformation`、`generalAnnotation`、`imageAnnotation`、`dopplerCentroid`、`antennaPattern`、`swathTiming/burstList`、`geolocationGridPointList` 行号重映射）、`annotation/calibration/calibration-*.xml`、`noise-*.xml`、以及 IPF ≥ 3.40 所需的 `annotation/rfi/rfi-*.xml`；
   - 生成 `preview/map-overlay.kml`、`preview/product-preview.html`、`support/*.xsd` 与 `manifest.safe`（强制 POSIX `/`、`MD5` 校验和、manifest `CRC16` 写入 `.SAFE` 目录后缀）。
4. **离线一致性校验器（Fail-Closed）**
   - 原子暂存构建后复验：全部 XML 良构可解析、每个子条带 TIFF `(lines, samples)` 与 XML 100% 一致、`burstList count` 与实际段数匹配、全部 `manifest.safe` `fileLocation/@href` 无 `\` 且文件真实存在、无临时残留。

### 4.3 宣传与真实性口径

- **对外可诚实强调的核心能力**：自研纯原生零依赖重构引擎（免装 Python/GDAL）、跨帧自动无缝拼接、ESD 重叠区自检与智能补齐、SBAS 时序栈自动对齐、一键配套精密轨道与椭球高 SARscape DEM、真实地震数据体积与精度对比结果。
- **禁止口径**：不得把前期借用 `burst2safe` 生成的摸底样本宣称为自研引擎输出。

---

## 5. 配套扩展方向（二期）

1. **下载前时空基线估算与基线连接图**：利用轨道状态向量 / ASF 基线接口在检索选图阶段直接计算时间基线、垂直基线、临界基线与高程模糊度，减少“下完几十景才发现基线超限”的返工。
2. **NISAR 裁剪产物适配 SARscape 6.3**：
   - SARscape 6.3 已原生支持 NISAR `RSLC` / `GSLC` HDF5 导入；
   - EOStage 现有 `RSLC` 裁剪器（`crates/insar-download/src/nisar_subset_writer.rs`）已保留 `identification`、`orbit`、`attitude`、`geolocationGrid`、`processingInformation`、`calibrationInformation` 并重算时间/斜距轴、边界多边形与维度标尺，待实机导入 6.3 验证极化清单与附加来源组兼容性；
   - 多级裁剪器（`crates/insar-download/src/nisar_multilevel_subset.rs`）目前对 `GSLC` 仅复制图像、坐标轴、基本标识与轨道，后续按 6.3 实测要求补齐其余元数据与维度标尺。

---

## 6. Mac 端接手清单与待补充实测项

### Mac 端可立即推进
- 审阅本文档，按 `docs/tasks/` 规范起草纯原生 Rust Burst→SAFE 重构引擎的 Task Contract（拆分拓扑规划器、XML 重构器、复数 TIFF 拼接器与离线校验器 4 个独立纵向切片）。
- 基于公开测试fixture 编写拓扑归组、跨帧连续性、ESD 重叠自检、正斜杠 `manifest.safe` 校验的跨平台单元测试（macOS/Windows 行为完全一致）。

### Windows 端待补充实测（带 SARscape 环境）
- [ ] 完成**定日地震 Path 121 降轨**（`2025-01-01` & `2025-01-13`）同参数对比：官方 4 景整景（~17.6 GB） vs 跨帧双子条带重构 `.SAFE`（~3.65 GB），量化两张形变图的差值分布（均值、RMSE、最大残差、相干性差异）。
- [ ] 选取 6～8 景连续 Burst 跑通一次完整的 **SARscape SBAS** 时序流程，验证多景批量导入、连接图、ESD 与反演。
- [ ] 将 EOStage 现有 **NISAR RSLC 裁剪文件** 导入 **SARscape 6.3**，记录是否通过导入及后续干涉/强度处理，定位缺失或冲突字段。
