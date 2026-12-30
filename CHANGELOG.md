# 更新日志

## [0.2.0] - 2026-12-30

## 概要
EOStage v0.2.0 正式升级为 AI-Native 遥感科研工作台，引入「项目即工作区」多工作区内核、可编辑 Python/GEE Code Runner、35 套开放科研技能（含 6 套全新洁净室地学技能）以及 InSAR 处理工作台 Beta（ASF HyP3 云端干涉 + 本地 MintPy 时序反演闭环）。同时带来多源检索标签条与同屏叠显、6 套免密钥科研底图、天地图全球境界与 Crameri v8.0.1 感知均匀配色体系，并打通内置零配置 5 客户端 MCP 桥接、4 家本机 ACP 代理、开放科研一键下载、PROV-O/STAC 血缘导出与科研风使用统计仪表盘。

## 问题修复
- **中文/空格文件路径 URI、无损 `v46 -> v47` 升级与校验槽位解耦（#263）：** 严密解码含中文与空格的百分号编码 `file://` 路径并保持路径穿越、双编码与控制字符 Fail-Closed 拦截；为旧版工程数据库接入幂等无损迁移与逐行保存点隔离；在直连下载桥接中解耦网络传输槽位与本地校验（校验阶段准确回报 `0 B/s`），避免大文件校验阻塞并发队列或引发重试活锁。
- **行政区边界解析容错、单调失效防串写与如实报错（#267）：** 将行政区边界检索的本地缓存降级为可选以兼容高版本 Schema 回退，为快速输入、关闭与切换引入单调会话失效守卫，防止迟到响应覆盖新研究区或残留幽灵预览，并在搜索框与弹窗中统一展示本地化 `BOUNDARY_*` 真实错误。
- **智能体审批标签、分屏研究区真值与结果行长文件名防重叠修复（#259）：** 统一分屏地图与会话研究区单一真值来源，修复审批状态标签、下载胶囊、续传计时器、本地导出确认卡片与顶栏计数不一致问题；加固检索结果行（`CatalogResultRow`）弹性布局与溢出裁切约束，防止长光学/SAR 颗粒名在窄抽屉宽度下与右侧「预览」「裁剪」「下载」按钮重叠，同时保留 COMET-LiCSAR 17 字符 Frame ID 完整可见。
- **前序稳定性与跨平台兼容修复（#184、#190、#215、#217、#218、#220、#250、#257）：** 同步合入 SWOT 跨日期变更线筛选与图表灯箱、GEE 代理 CONNECT 隧道、3D 地球缩放稳定性、Sentinel-1 Burst 安全护栏与伴随轨道并集包络、代理更新响应头超时与冷启动更新提示、AOI 白色外描边及 macOS DMG 打包余量修复。

## 新功能
- **AI-Native 遥感科研工作台与多工作区内核（#172、#182、#183、#188、#196–#200、#204、#207、#208、#212、#214）：** 全面升级为左侧「项目即工作区」多工作区模型（支持 `.eostage/workspace.toml` 与外部数据只读挂载），新增沙盒化 `geo_compute` 科学计算闭环、4 域确定性物理防幻觉门禁（`PHY-VDATUM`/`CRS`/`SAR`/`OPT`）、Handle-First 大输出溢写、Zone-W 树状检查点与分支回退、隔离 `Scout`/`Verifier` 子代理、可插拔 `ComputeTarget` 规划器、无头 `eostage-cli` 及声明式 STAC/HTTP 目录插件引擎。
- **科研检索决策轴、6 套洁净室科研开放技能与可编辑 Code Runner（#232、#234、#239、#258、#260、#271）：** 新增结构化检索决策轴、宿主分级澄清门与提问选项备注；内置开放技能扩展至 35 套（另含 13 套插件技能），新增空间数据预检、地学数据许可与血缘溯源、Landsat 年度可用性与有效观测评估、最优参数地理探测器（OPGD）、Zarr/Dask 立方体及物理量纲/不确定度传播（附离线期刊样式模板）6 套洁净室技能；推出零依赖可编辑 Python/GEE Code Runner，支持跨平台 Conda/Pixi/uv/Python 环境自动发现、Zone-W 脚本隔离、自动注册与产物自动叠加地图。
- **InSAR 处理工作台 Beta（HyP3 + MintPy 五步闭环，#16、#225–#229、#231、#233、#235–#238、#242、#247、#262、#270）：** 推出标准工作台（L1–L3）与经典 01–05 五步闭环双视图，集成后台 HyP3 任务轮询、6 类典型形变场景经验参数预设与 9 条物理红线、InSAR 诊断助手、OPERA/GACOS 对流层预检、一键导出 QGIS `.qgz/.qml` 工程，以及 Sentinel-1 下载前 ANX 5.0 ms 同步预检与反演前流式缠绕相位三元组闭合差 QC；同步内置 NISAR L2 `GSLC`/`GUNW` 适配器、纯 Rust 局部 Burst 干涉预览引擎与远程 SSH/SLURM 引擎适配器骨架（v0.2.0 主开箱闭环面向云端 HyP3 + 本地 MintPy，标注 Beta 预览）。
- **多源检索标签条、同屏叠显、6 套免密钥科研底图、天地图 `ibo_w` 与 Crameri v8.0.1 配色（#199、#213、#216、#222、#223、#245、#254、#261、#264）：** 多源共存时自动浮现多源结果标签条与独立批次视图状态记忆，地图采用同屏叠显配色（活跃源实线保留 SAR 升降轨与光学语义，背景源采用 6 色不冲突虚线并支持逐批显隐）；新增 6 套免密钥 EPSG:3857 科研底图与天地图全球境界 `ibo_w`；全面接入 19 套 Fabio Crameri v8.0.1 感知均匀色带，实现单波段 GeoTIFF 语义自动选色与图例联动；新增统一图层栈排序、像元探针、一键无损导出 AOI/矢量及异步 XYZ/Wayback PMTiles/MBTiles 瓦片下载。
- **内置零配置 5 客户端 MCP 桥接与本机 4 家 ACP 代理互联（#191、#241、#244、#248、#251、#255、#268）：** 将洁净 stdio `mcp-bridge` 直接内嵌进主程序并托管本机回环 256-bit 令牌自动发现，向 Claude Desktop、Cursor、Gemini CLI、Codex 与 Claude Code 提供零配置一键接入（开放 10 个遥感科研 MCP 工具）；原生接入本机 Gemini CLI、Claude Code、Codex CLI、OpenCode 4 家 ACP 代理，支持安全发现、Node/npm 运行时探测、一键安装适配器、会话模型切换与持久化历史恢复。
- **开放科研一键下载、PROV-O/STAC 血缘导出、脱敏诊断包与科研风使用统计（#193、#194、#209、#252、#266、#269、#272）：** 支持 DataCite/Zenodo/Figshare/STAC Index 联邦检索与一键安全校验下载至当前项目；支持一键导出 W3C PROV-O / STAC 血缘复现包、V2 项目双向 AOI 同步与侧栏历史直达；提供一键脱敏诊断包与新增 6 项（累计 48 项）结构化错误处方、纯 SVG 科研风五维 Token 使用统计仪表盘与离线 Retina PNG 分享卡；新增 Linux x86_64 `.AppImage`/`.deb` 发布流水线并嵌入正式 Ed25519 主发布验签公钥。

## 体验优化
- **0-LLM 本地状态快通道与统一传输引擎（#181、#186、#189、#192、#266）：** 明确只读的本机任务队列、服务就绪度与账号状态查询走零 LLM 快通道毫秒返回；统一 `DirectTransferFacade` 直连传输底座（含 DEM 多瓦片并发与 ExFAT 安全暂存），补齐 STAC 重试、GEE 连通诊断/原子 GeoTIFF 与 ECMWF 精度升级，并提供跨平台原生文件操作与离线缩略图。
- **COMET-LiCSAR 专项代理、子产品与无边框快视重构（#273）：** 独立模块化抽取并默认在智能分流下走系统代理，优先接入 JASMIN `.public` 公共归档与 6 并发并行拉取，新增结构化子产品筛选（相干性/解缠/缠绕/DEM），排除带标注边框的 `.geo.unw.png` 地图叠图，并以不截断 Frame ID 的独立卡片清晰区分干涉像对。
- **极简顶栏、非 GEE 卷帘对比、DEM 椭球高防呆与可取消运行时安装（#195、#201、#203、#205、#206、#219、#240、#265）：** 统一极简顶栏与左侧工作区入口，解除地图卷帘对比的 GEE 专属限制（支持本地快视、DEM 与 `geo_compute` 栅格左右对比）；为原生 WGS84 椭球高 DEM 隐藏矛盾的大地水准面转换项并拆分 13 类 DEM 下载/转换阶段；运行时组件安装弹窗支持取消关闭，账号配置补齐显式保存校验，同时精简智能体极简时间轴与浮动卡片交互。

---

## Summary
EOStage v0.2.0 evolves into an AI-Native Earth-observation research workbench, introducing a multi-workspace (Project = Workspace) kernel, an editable Python/GEE Code Runner, 35 built-in scientific open skills (including 6 new clean-room skills), and the InSAR Processing Workbench Beta (cloud ASF HyP3 + local MintPy closed loop). It also adds multi-source result tabs with simultaneous map overlays, 6 keyless scientific basemaps, Tianditu global boundaries and Crameri v8.0.1 perceptual colormaps, zero-config 5-client bundled MCP bridging, 4-vendor local ACP agent integration, 1-click Open Science downloads, PROV-O/STAC lineage export, and a scientific usage analytics dashboard.

## Bug Fixes
- **CJK/space `file://` URIs, lossless `v46 -> v47` upgrade, and verification slot decoupling (#263):** Strictly decoded percent-encoded CJK/space `file://` paths with fail-closed path-traversal guards; added idempotent lossless legacy project migration with per-row savepoint isolation; decoupled network transfer slots from local checksum verification (`0 B/s` verifying telemetry) to prevent slot starvation and retry livelocks.
- **Resilient administrative boundary resolution, monotonic invalidation, and truthful errors (#267):** Made the Store cache optional during boundary resolution (surviving newer-schema fallback), added monotonic dropdown session invalidation to prevent stale async overwrites, and surfaced localized `BOUNDARY_*` errors consistently across search and modal flows.
- **Truthful approval labels, split-screen AOI SSOT, and result-row long-filename containment (#259):** Unified split-screen and session AOI single source of truth and fixed approval labels, download pills, continuation timers, local export cards, and header counts; hardened `CatalogResultRow` flex and overflow constraints so long optical and SAR granule IDs never overlap right-side preview, clip, or download controls at narrow drawer widths while keeping 17-character COMET-LiCSAR Frame IDs intact.
- **Forward-ported stability and cross-platform fixes (#184, #190, #215, #217, #218, #220, #250, #257):** Included SWOT antimeridian filtering and chart lightbox fixes, GEE proxy CONNECT tunneling, 3D globe zoom stability, Sentinel-1 Burst safeguards and union companion envelopes, bounded updater proxy timeouts and cold-start update toasts, white AOI casing, and macOS DMG sizing headroom.

## New Features
- **AI-Native EO research harness and multi-workspace kernel (#172, #182, #183, #188, #196–#200, #204, #207, #208, #212, #214):** Replaced the global singleton map context with Project = Workspace (`.eostage/workspace.toml` + read-only external data mounts); added sandboxed `geo_compute`, 4-domain deterministic `geo_physics_guard` (`PHY-VDATUM`/`CRS`/`SAR`/`OPT`), handle-first `ArtifactSpiller`, content-addressed Zone-W checkpoint/branch DAGs, isolated `Scout`/`Verifier` subagents, pluggable `ComputeTarget` planners, headless `eostage-cli`, and a declarative STAC/HTTP catalog plugin engine.
- **Scientific retrieval decision axes, 6 clean-room open skills, and editable Code Runner (#232, #234, #239, #258, #260, #271):** Added structured retrieval decision axes, a host clarification gate, and question option notes; expanded bundled skills to 35 (+ 13 plugin skills) with 6 new clean-room skills (`spatial-data-preflight`, `geodata-license-provenance`, `landsat-observation-availability`, `geodetector-opgd`, `zarr-dask-datacube`, and `uncertainty-and-units` with offline `publication.mplstyle`); launched a zero-dependency editable Python/GEE Code Runner with cross-platform Conda/Pixi/uv/Python auto-discovery, Zone-W script confinement, auto-registration, and map overlay sync.
- **InSAR Processing Workbench Beta (HyP3 + MintPy closed loop, #16, #225–#229, #231, #233, #235–#238, #242, #247, #262, #270):** Delivered dual Standard Workbench (L1–L3) and Classic 01–05 Stepper views with background HyP3 job polling, 6 study-area empirical presets with 9 physical redlines, an InSAR diagnostic assistant, OPERA/GACOS tropospheric preflight, one-click QGIS `.qgz/.qml` export, Sentinel-1 pre-download ANX 5.0 ms burst-sync preflight, and streaming wrapped phase triplet closure QC; also added NISAR L2 `GSLC`/`GUNW` adapters, a pure-Rust local Burst preview engine, and remote SSH/SLURM adapter scaffolding (v0.2.0 out-of-the-box Beta loop targets cloud HyP3 + local MintPy).
- **Multi-source result tabs, simultaneous map overlays, 6 keyless scientific basemaps, Tianditu `ibo_w`, and Crameri v8.0.1 colormaps (#199, #213, #216, #222, #223, #245, #254, #261, #264):** Added a multi-source capsule bar with per-batch LRU view state and Option 1 simultaneous map overlays (solid native SAR/optical colors for the active source, non-colliding 6-color dashed overlays for background batches); added 6 keyless EPSG:3857 scientific basemaps and Tianditu global boundaries (`ibo_w`); integrated all 19 Fabio Crameri v8.0.1 colormaps with semantic GeoTIFF preview auto-coloring; added unified layer Z-order management, pixel probes, lossless AOI/vector export, and async XYZ/Wayback PMTiles/MBTiles downloads.
- **Zero-config 5-client bundled MCP bridge and 4-vendor local ACP agents (#191, #241, #244, #248, #251, #255, #268):** Bundled stdio `mcp-bridge` directly into the EOStage executable with loopback 256-bit token auto-discovery and zero-config snippets for Claude Desktop, Cursor, Gemini CLI, Codex, and Claude Code (10 remote-sensing MCP tools); integrated 4 local ACP agents (Gemini CLI, Claude Code, Codex CLI, OpenCode) with safe discovery, Node/npm runtime detection, 1-click adapter install, session model switching, and persistent history resume.
- **1-click Open Science download, PROV-O/STAC lineage export, scrubbed diagnostics, and quiet SVG usage analytics (#193, #194, #209, #252, #266, #269, #272):** Added federated DataCite/Zenodo/Figshare/STAC Index discovery with 1-click checksum-verified project download, W3C PROV-O / STAC lineage bundle export, bidirectional V2 project AOI sync, and sidebar history links; added one-click scrubbed diagnostics with 6 new (48 total) structured error prescriptions, a pure-SVG 5-way token usage dashboard with offline Retina PNG share cards, Linux x86_64 `.AppImage`/`.deb` builds, and the active primary Ed25519 release signing key.

## Improvements
- **0-LLM local status fast-path and unified transfer engine (#181, #186, #189, #192, #266):** Handled unambiguous read-only local task queue, service readiness, and account status queries locally with zero LLM calls; converged direct downloads and concurrent multi-tile DEM transfers onto `DirectTransferFacade` with ExFAT-safe staging, STAC retries, GEE/ECMWF upgrades, and native cross-platform file actions with offline thumbnails.
- **COMET-LiCSAR proxy defaults, product subtypes, and borderless quicklooks (#273):** Modularized COMET-LiCSAR with Smart Split system-proxy defaults, JASMIN `.public` root priority and 404/403 fallback, 6-worker parallel fetching, structured sub-product filtering (`coherence`/`unwrapped`/`wrapped`/`dem`), exclusion of annotated bordered `.geo.unw.png` quicklooks from map draping, and distinct interferogram cards preserving untruncated Frame IDs.
- **Minimal topbar, non-GEE swipe comparison, DEM WGS84 guards, and cancelable runtime install (#195, #201, #203, #205, #206, #219, #240, #265):** Unified the minimal topbar and left-sidebar Project = Workspace navigation, unlocked L/R map swipe for non-GEE layers (local quicklooks, DEMs, and `geo_compute` rasters), hid contradictory geoid transforms on native WGS84 ellipsoidal DEMs while splitting download/convert phases across all 13 DEM families, made runtime component installation cancelable, added explicit Save/validation for OpenTopography and GACOS accounts, and polished minimalist timelines and floating map cards.

[完整变更 / Full Changelog](https://github.com/hhanmj/EOStage/compare/v0.1.5...v0.2.0)

## [0.1.5] - 2026-12-28

## 概要
EOStage v0.1.5 修复了自动更新在代理环境下的响应头超时、镜像切换计时、行政区搜索与中文输入法问题、分景明细刷新竞态与下载任务卡片切换闪烁，并为 Sentinel-1 `SLC-BURST` 补齐多轨混选防护、可选 ASF 邻近 Burst 实时查询及全栈配套数据覆盖保障。本次更新同时将研究区边界升级为高对比度纯白线配深炭灰描边、修正 2D/3D 矩形几何投影、解耦下载网络槽与磁盘校验尾阶段，并统一简洁的任务卡片标题。

## 问题修复
- **自动更新代理超时与镜像回退体验修复：** 在代理环境下对响应头阶段施加有界超时，在 GitHub 与 GitCode 镜像切换时重置故障转移计时器，收紧发布页链接白名单并在更新弹窗中提供可复制的发布页链接与更诚实的可重试错误提示；同时补充冷启动新版本提醒弹窗（支持查看更新、跳过此版或关闭提示）。
- **行政区搜索离线优先、输入法防护与存储降级提示：** 检索中国地名（如「合肥」）时优先使用内置离线地名库而不依赖本地数据库启动；补充中文输入法组词态（IME `isComposing`）防护避免发送未上屏拼音；透传边界服务与存储降级错误上下文并补齐三语提示，同时为桌面端补齐 `dialog:allow-message` 权限。
- **2D/3D 矩形几何投影修复：** 2D 平面（Mercator）模式下不再对矩形与多边形执行大圆测地加密以保持直线经纬边界；3D 地球（Globe）模式下对矩形东西向边界沿等纬线（平行圈）加密，消除高纬度大范围矩形的异常弧形畸变。
- **分景明细刷新竞态修复：** 当下载分景完成导致后端任务版本单调前移时，接受更高版本快照并忽略过期旧响应，消除「分景明细刷新失败 [重试]」误报红条。
- **凭据设置一键「登录」与标签统一：** 消除失焦自动保存与点击「登录」按钮的竞态吞点击问题，支持输入凭据后一次点击原子完成保存与在线验证，并将 CDSE、NASA Earthdata、ISRO Bhoonidhi 与 USGS M2M 主按钮统一为「登录」。
- **下载任务创建零闪烁交接与目录回滚防护：** 在真实任务进入列表前保留已标记任务 ID 的占位卡片并在同一渲染帧原子切换（附带 10 秒安全兜底），消除任务卡片先消失再出现的闪烁与高度跳变；同时为上次确认下载目录的持久化回滚增加代次围栏，避免迟到的异步回滚覆盖用户最新选择。
- **地图左下角图例防裁切：** 调整左下角图例容器贴合文案宽度，避免较宽的中文图例标签被截断。

## 新功能
- **Sentinel-1 `SLC-BURST` 多轨混选防护与默认分轨子目录隔离：** 当选择结果混合多条相对轨道或升降轨时，在确认弹窗中显示醒目警告横幅（筛选收敛至单轨后自动转为平静确认提示），展示分轨 SBAS 公共 Burst 栈摘要（如 `轨道 62 · 降轨`）与快捷单轨筛选胶囊；默认按轨道拆分子目录输出（如 `T062_DESC/`、`T128_ASC/`）并与顶部保存结构摘要联动，同时保持为单一批次任务而不拆分任务记录。
- **可选的 ASF 相邻 Burst 实时查询（ESD 精密配准）：** 将单 Burst 重构 `.SAFE` 提示折叠收敛，并提供按需勾选的 ASF 相邻 Burst 实时查询开关，预览将补全的期数、方向、Burst ID 与估算增量体积；提交时严格投影后端契约字段并在筛选预览加载中禁用确认按钮，防止使用过期摘要或数量建单。
- **配套 DEM / GACOS / 精密轨道覆盖最终重构 `.SAFE` 并集范围：** 扩展配套 DEM、GACOS 与精密轨道规划包络以完整覆盖最终重构 `.SAFE` 栈（含 ASF 自动补全的 ESD 邻近 Burst）的空间与时间并集，并在跨反日界线场景下于最小包裹经度空间展开后拆分为合法的 `[-180, 180]` 请求窗口。

## 体验优化
- **下载网络槽与磁盘校验尾阶段解耦：** 在分段、单流及 NISAR 子集下载完成网络传输、进入合并/校验/哈希/落盘阶段时立即释放网络并发槽并提前拉起下一景请求，显著缓解多景批量下载尾部速度骤降为 0 的停顿（任务仍严格等待全部校验完成后再标记完成）。
- **统一简洁的任务卡片标题：** 全面移除所有任务类型标题中的冗余 `(N个产品)` 后缀（同时自动清理历史任务已落盘的旧后缀），并去重标题与右侧产品类型徽章之间的重复词条。
- **高对比度纯白研究区描边与统一青色瓦片范围显示：** 将研究区边界升级为纯白主线（`#ffffff`）配深炭灰底衬描边（`#0f172a`）并同步更新图层管理器与左下角图例色点，兼顾浅色与深色底图可读性；同时统一 XYZ 瓦片覆盖范围的青色线框样式并配套精简紧凑的图例标签（`瓦片覆盖范围`）。
- **智能体模型选择器双卡片布局升级：** 重构模型选择器为顶部对齐的双卡片渠道切换布局，消除切换时的高度跳动；宽屏下支持悬停与点击展开渠道列表、新增「返回」操作，并配备清晰可见的 6px 滚动条。

---

## Summary
EOStage v0.1.5 fixes auto-updater response-header timeouts under proxies, mirror failover timing, administrative boundary search and IME handling, download detail refresh races, and optimistic task-card handoff flicker, while adding Sentinel-1 `SLC-BURST` multi-track subfolder isolation, opt-in live ASF adjacent-burst lookup, and full-union companion planning envelopes. It also upgrades AOI outlines to pure white with deep charcoal casing, fixes 2D/3D rectangle geometry, decouples network transfer slots from disk verification tails, unifies task card titles, and introduces a zero-jump dual-card assistant model picker.

## Bug Fixes
- **Auto-updater proxy timeout and mirror failover:** Bounded response-header timeouts under proxies, reset failover timers when switching between GitHub and GitCode mirrors, enforced a strict release URL allowlist with copyable manual Release links, delivered honest retryable error messages, and added a cold-start update notification toast (with view, skip, and dismiss actions).
- **Offline-first boundary search, IME guard, and store-downgrade clarity:** Consulted the bundled China gazetteer before opening the local task store so domestic city searches work independently of store initialization, guarded `onChange` queries during IME composition, preserved diagnostic context with trilingual messages for boundary provider and newer-schema database errors, and added `dialog:allow-message` ACL permission.
- **2D/3D rectangle geometry fix:** Skipped great-circle geodesic densification in 2D Mercator mode so rectangles and polygons keep straight edges, and densified east-west rectangle edges along constant-latitude parallels in 3D globe mode to prevent bowing distortion.
- **Scene detail refresh race fix:** Accepted monotonic forward revisions when a burst or scene completes mid-flight and silently ignored strictly older responses, eliminating spurious scene-detail refresh failure banners.
- **One-click account Sign in and label unification:** Fixed the blur auto-save race that swallowed the first click on primary account buttons so typing credentials and clicking once atomically saves and verifies online, and unified CDSE, NASA Earthdata, ISRO Bhoonidhi, and USGS M2M primary buttons to `Sign in`.
- **Zero-flicker download card handoff and directory rollback fence:** Held `createdTaskId`-stamped placeholder cards until reconciliation atomically swaps in the real task row (with a 10-second safety fallback), aligned compact placeholder sizing, and added an epoch fence to last-download-directory rollback writes so late failures cannot overwrite newer selections.
- **Bottom-left map legend label clipping:** Tightened the bottom-left legend container to hug content so wide localized legend labels are no longer clipped.

## New Features
- **Sentinel-1 `SLC-BURST` multi-track mix safeguards and per-track subfolders:** Added a prominent warning banner when selected bursts span multiple tracks or pass directions (transitioning to a calm confirmation state when filtered to one track), per-track SBAS common burst stack summaries (`Track N · Ascending/Descending`), quick single-track filter pills, and default per-track subfolder output (e.g., `T062_DESC/`, `T128_ASC/`) synced with the top Save Mode summary without splitting batch jobs.
- **Opt-in live ASF adjacent-burst lookup for ESD coregistration:** Collapsed the single-burst `.SAFE` reconstruction notice cleanly and added an opt-in ASF adjacent-burst lookup toggle previewing added epochs, direction, burst ID, and estimated size; projected IPC payloads strictly to the backend schema and guarded confirmation while filtered all-matching previews are still loading.
- **Full-union companion DEM / GACOS / Orbit planning envelopes:** Expanded companion DEM, GACOS, and precise-orbit planning envelopes to cover the full spatial and temporal union of the final reconstructed `.SAFE` stack (including ASF-added ESD neighbors) and wrapped antimeridian AOIs cleanly back into valid `[-180, 180]` capability windows.

## Improvements
- **Decoupled download network slots from disk verification:** Released the active network transfer slot as soon as remote bytes finish (including NISAR subset transfers) and an item enters the merge/verify/hash/promote tail phase so queued scenes start immediately while task completion still waits for verification to finish.
- **Unified deduplicated task card titles:** Removed redundant `(N products)` suffixes across all task types (and stripped legacy persisted suffixes on render) and deduplicated trailing product tokens that duplicate the adjacent product pill.
- **High-contrast white AOI outline with dark casing and unified cyan XYZ tile extent:** Upgraded AOI outlines to pure white (`#ffffff`) over deep charcoal casing (`#0f172a`) with matching layer-manager and legend swatches, unified the cyan XYZ tile coverage extent styling, and paired it with a compact, tight legend label (`Tile coverage extent`).
- **Dual-card assistant model picker layout:** Reworked the model picker into a top-aligned dual-card provider switching layout with zero-jump height stability, hover/click expansion on wide screens, a Back control, and a visible 6px scrollbar.

[完整变更 / Full Changelog](https://github.com/hhanmj/EOStage/compare/v0.1.4...v0.1.5)

## [0.1.4] - 2026-12-24

### 概要
EOStage v0.1.4 重点修复了智能体与地图工作台协同、NISAR 在线裁剪确认、行政区边界解析及 Windows 自动更新中的多项关键问题，新增 SWOT L2 陆地水文产品、NASA NISAR L 波段已验证集合与多项 GEE 云端计算能力，并对传输、渲染与启动性能进行了全面加速。

### 问题修复
- **智能体 NISAR 裁剪确认、研究区透传与轨道/帧摘要修复（#176）：** 防止确认卡片勾选裁剪开关时误报方案过期（规范化开关状态回显并将方案有效期延长至 60 分钟），在打开/模型瞬时失败时保留待确认方案并在过期卡片提供一键「重新生成方案」；为建单步骤补齐显式裁剪频段、极化、模式与研究区参数（覆盖 ASF L 波段与 Bhoonidhi S 波段，不支持的数据集严格报错而不静默降级整景），修复会话工作研究区在扩展工具调用中被覆盖丢失的问题，并在分页结果中提供轨道、帧号、升降轨、覆盖率与同轨同帧分组摘要。
- **智能体同步至地图工作台、POEORB 白名单与隐藏画布定位修复（#177、#173）：** 同步时完整承接研究区、数据源、时间范围、产品级别与真实检索结果批次；将 NISAR L/S 变体与历史别名统一规范为已注册资源 ID，防止静默重置为 Sentinel-1；为 Sentinel-1 精密轨道（POEORB）启用严格正白名单守卫，避免 NISAR 或其他非 Sentinel-1 景误显示轨道徽章；在隐藏预挂载的 MapLibre 画布切换可见时先同步调整至真实尺寸再执行范围聚焦，避免定位偏移或被提前消费。
- **行政区边界解析、任务进度胶囊与研究区图层顺序修复（#175）：** 加固权威行政区多边形拓扑校验以支持超过 2,048 顶点的复杂边界而不产生包围盒漂移，规范化 GeoJSON 坐标并防御畸形几何；加固智能体定位按钮白名单与任务进度胶囊状态同步；保持研究区边框空心显示（位于栅格预览之上、影像范围之下），并通用化缺失账号提示文案。
- **3D 切回 2D 自动回北与按需 3D 指北针（#174）：** 从 3D 地球切回 2D 平面视图时自动将方位角与俯仰角复位为正北水平（支持系统「减少动态效果」设置直接跳变），并在 3D 模式下按需显示指北针。
- **Windows 自动更新器代理/DNS/IPv6 与句柄锁定加固（#159）：** 在代理模式下跳过本地 DNS 预检以交由代理远端解析，仅针对官方更新域名放行常见 TUN Fake-IP 段（IPv4/IPv6），严格校验 Windows/macOS 系统代理地址并扩展诊断详情脱敏规则（含路径、UNC 与凭据），解决更新检查与下载中的连接异常和文件占用失败。
- **智能体定位预览框、提问卡片与表格操作栏修复（#152、#165）：** 移除定位地图时提前绘制且易残留的粗略矩形框，将提问交互重构为内联结构化提问卡片；将智能体分屏地图来源胶囊的紫色圆点替换为中性图层图标，并对齐 Markdown 标题与表格复制/CSV/展开操作栏布局。
- **Sentinel-1 `SLC-BURST` 实测反馈 P0 修复（#143）：** 对无账本的已解压 `.tiff/.xml` 实施有界结构校验复用（完整文件不再被误隔离为冲突文件），修复双态暂停/继续、局部页分页续传、Path/Swath 筛选、ASF 超时收敛及目标目录显示问题。
- **应用更新进度订阅与伴随精密轨道级联取消修复（#140）：** 授权原生更新进度事件订阅并在更新弹窗中将实时速率独立成行显示（标题栏更新胶囊保持精简文案，悬停提示完整速率与镜像源），确保分景取消时同步级联取消无已交付兄妹项的伴随精密轨道任务，并拦截取消后晚到的伴随任务创建。

### 新功能
- **NASA SWOT L2 陆地水文产品接入（#151）：** 新增 SWOT L2 水文目录检索、校验下载与快速地图叠加显示，扩展内陆水域与地表水文观测渠道。
- **NASA NISAR L 波段 Validated 官方集合支持（#153）：** 支持 P05036 已验证（Validated）L 波段全 8 类科学产品集合与暂定（Provisional）集合并行检索，新增 CMR 权威 CRID 提取、服务端升降轨筛选及跨页/跨版本去重。
- **GEE 云端计算科学增强与工作区隔离（#148、#155、#164、#166）：** 支持像元级去云掩膜、传感器定标、运行时自愈、动态重新配图与云端像元探测；实现智能体分屏地图与手动工作台之间的云端图层、卷帘和回合回滚完全隔离，计算确认卡片升级为面向科研人员的方案与配额摘要（附折叠只读溯源抽屉）；新增 GEE 科学计算护栏、GEE-Bench v1 基准、专家技能包、复合科学配方 DAG 执行与确定性零密钥可复现脚本生成器。
- **独立本地 Sentinel-1 Burst 转 ESA `.SAFE` 重构工具（#145）：** 在地图工作台与智能体中提供独立入口，可将本地已下载的 Sentinel-1 `SLC-BURST` 目录直接重构为标准 ESA `.SAFE` 结构。
- **受管外部直连流式下载与无障碍同步（#156）：** 为受管外部直连下载补齐流式实时进度、断点续传、去重、临时文件隔离及分项暂停/取消，并同步标题栏更新胶囊的无障碍标签。
- **网络场景预设、第 10 个公共数据渠道与一键代理重试（#142）：** 新增 3 组网络场景预设、第 10 个免账号公共数据渠道与 GEM-15 代理路由支持，在明确的传输故障错误上提供一键切换代理重试。
- **上游故障脱敏诊断与智能体/技能工程护栏（#144、#146、#147、#149、#150）：** 新增按故障触发的上游服务脱敏诊断与仅存在性凭据探测；为智能体工具目录引入负向能力边界声明、运行时护栏与声明式回放评估框架；新增技能确定性 CI 校验器、AST 脚本安全门禁、按需延迟加载目录（排除 `__pycache__/*.pyc`）与数据源端点健康定时巡检工作流。
- **预置双槽 Ed25519 更新验签与远端目录叠加层客户端基座（#169、#160）：** 已在客户端代码预置双槽 Ed25519 发布清单验签、macOS 应用包原子替换自更新及签名远端目录叠加层热更新基座，并同步打磨「关于 EOStage」弹窗样式；上述签名功能待后续发布版本启用正式公钥与线上配置端点后生效，v0.1.4 本身继续使用 `SHA256SUMS.txt` + `latest-release.json` 进行更新校验，以保证平滑升级至未来版本。

### 体验优化
- **NISAR V2 远端 HDF5 裁剪传输与 ExFAT 落盘加速（#178）：** 优化 V2 科学数据流式传输管线与 ExFAT 外置盘发布流程，落实统一字节预算门控并修复请求槽等待死锁与关停记账丢失。
- **本地扫描、SAFE 组装、空间过滤与栅格预览全面并行化（#167、#168）：** 并行化本地目录扫描、SAFE 组装、R-tree 空间 AOI 过滤、流式栅格预览与栅格条带处理（受控工作线程与安全 PROJ 句柄生命周期，NaN/nodata 原样透传），合并调度器进度写入并引入有界 NISAR Range 预取。
- **SQLite WAL 调优、启动异步预热与凭据缓存并行化（#163）：** 启用 WAL `NORMAL` 同步与物化 `core_restore` 摘要，将启动环境探测迁出关键路径并并行读取凭据缓存，显著加快冷启动与任务恢复。
- **智能体流式零风暴渲染与并行只读工具（#158）：** 引入 rAF 批量更新、增量 Markdown 渲染与敏感信息流式脱敏，消除高频输出卡顿；支持只读工具并行执行并严格保持网页污染隔离边界。
- **前端大列表与地图渲染性能升级（#157）：** 将 MapLibre 悬停/高亮切换至 `feature-state` O(1) 更新、长列表升级虚拟化渲染，并完成按路由异步分包与 `lazyWithRetry` 错误恢复。
- **统一地图工作台与智能体结果归组组件（#161）：** 将两端的平铺 / 同幅 / 同轨归组状态与显隐筛选收敛至共享组件，交互行为与视觉样式完全一致。
- **Sentinel-1 SLC 整景批量下载加速（#141）：** 支持复用新鲜的 307 S3 预签名 URL、本地高速磁盘直写（避免冗余 SSD 暂存）及按 429/503 压力自适应调整分段并发与停滞恢复。
- **工程与 CI 稳定性（#139、#154、#162、#170、#171）：** 标准化双语发布说明模板与 `v` 前缀标题，引入 Windows CI `nextest` 指数退避重试与定时脆弱测试修复，新增底层工具扩展冻结门禁及 7 原语/错误处方契约校验。

---

### Summary
EOStage v0.1.4 resolves key defects across assistant-to-workbench syncing, NISAR subset confirmation, administrative boundary parsing, and Windows auto-updates. It also introduces SWOT L2 hydrology support, NASA NISAR L-band Validated collections, expanded GEE cloud workflows, and broad performance gains across transfers, rendering, and startup.

### Bug Fixes
- **Assistant NISAR subset confirmation, AOI inheritance, and orbit/frame metadata (#176):** Fixed premature `plan_expired` errors when toggling subset switches (extending plan TTL to 60 minutes and adding one-click plan regeneration), added explicit frequency/polarization/mode/AOI fields for ASF L-band and Bhoonidhi S-band without silent full-scene fallback, stopped shadowing session AOIs in extension tools, and exposed track/frame/orbit/overlap summaries on paged results.
- **Assistant-to-workbench sync, POEORB allowlist, and hidden-map resize (#177, #173):** Completed full handoff of AOI, dataset, date range, product level, and scene batches; normalized NISAR aliases so views never reset to Sentinel-1; enforced a strict Sentinel-1 allowlist for POEORB badges; and synchronously resized hidden MapLibre canvases before camera fit.
- **Authoritative boundary parsing, progress pill sync, and AOI layering (#175):** Hardened topology validation for >2,048-vertex administrative polygons, normalized GeoJSON coordinates, tightened locate-button allowlists and task-progress pill sync, kept AOI outlines hollow above raster previews and below scene extents, and generalized missing-account copy.
- **Automatic north reset on 3D-to-2D switch and conditional 3D compass (#174):** Reset bearing and pitch smoothly to north-up when returning to 2D (respecting reduced-motion preferences) and displayed a compass conditionally in 3D mode.
- **Windows updater proxy/DNS/IPv6/file-lock fixes (#159):** Skipped local DNS pre-screening in proxy mode, scoped TUN Fake-IP exemptions strictly to official update hosts, validated system proxy URLs, and broadened diagnostic redaction.
- **Locate-map preview overlay, inline question card, and table action bars (#152, #165):** Removed lingering coarse rectangle previews, introduced inline structured question cards, replaced the violet provenance pill dot with a neutral icon, and aligned Markdown table copy/CSV/expand controls.
- **Sentinel-1 `SLC-BURST` field fixes (#143):** Added bounded structural checks for reusing unledgered `.tiff/.xml` bursts and fixed dual pause/resume, partial-page paging, Path/Swath filters, ASF timeouts, and destination labels.
- **Update progress subscriptions and companion orbit cancellation (#140):** Restored native update progress events with a dedicated transfer-rate row (while keeping the titlebar pill concise with hover details), cascaded cancellations to linked precise-orbit tasks, and blocked late companion creation after cancellation.

### New Features
- **NASA SWOT L2 terrestrial hydrology (#151):** Added SWOT L2 catalog search, verified download, and fast map overlays.
- **NASA NISAR L-band Validated collections (#153):** Supported Validated (P05036) alongside Provisional L-band collections with CRID extraction, server-side orbit filtering, and deduplication.
- **GEE cloud scientific workflows and workspace isolation (#148, #155, #164, #166):** Added pixel cloud masking, sensor calibration, self-healing runtime, dynamic restyling, cloud pixel probes, workspace-isolated split-map cloud layers/swipe/rollback, scientist-facing confirmation cards, guardrails, GEE-Bench v1, compound DAG recipes, and deterministic zero-secret reproducible script generation.
- **Standalone local Sentinel-1 Burst to ESA `.SAFE` tool (#145):** Added a local reconstruction tool accessible from both the Map Workbench and the assistant.
- **Managed external direct-download streaming (#156):** Added live streaming progress, resume, dedup, temp-file isolation, per-item pause/cancel, and synced titlebar update pill accessibility labels.
- **Network presets, 10th public channel, and one-click proxy retry (#142):** Added three network scene presets, a 10th open public channel, GEM-15 routing, and one-click proxy retry on transport failures.
- **Upstream diagnostics and agent/skills guardrails (#144, #146, #147, #149, #150):** Added on-failure scrubbed upstream diagnostics, presence-only credential probing, negative-capability boundaries, declarative replay evaluation, deterministic Skills CI/AST validation (excluding `__pycache__/*.pyc`), and endpoint health monitoring.
- **Pre-staged Ed25519 trust-chain and remote catalog overlay foundations (#169, #160):** Pre-staged dual-slot Ed25519 manifest verification, macOS atomic self-update, and signed remote catalog overlay client code, along with About modal polish. These signed features remain inactive until release public keys and the remote endpoint are enabled in a future release; v0.1.4 continues verifying updates via `SHA256SUMS.txt` + `latest-release.json` so upgrades to future releases remain seamless.

### Improvements
- **Faster NISAR V2 remote HDF5 transfers and ExFAT publication (#178):** Improved streaming pipelines with unified byte-budget gating and fixed request-slot wait deadlocks and shutdown accounting drops.
- **Parallelized local scan, SAFE assembly, AOI filtering, and raster previews (#167, #168):** Parallelized directory scans, SAFE assembly, R-tree filtering, streaming previews, and bounded raster strips with safe PROJ handle lifetimes and nodata pass-through, plus coalesced progress writes and bounded NISAR range prefetch.
- **SQLite WAL tuning, async startup warmup, and parallel credential cache (#163):** Enabled WAL `NORMAL`, materialized `core_restore` summaries, moved startup probes off the critical path, and parallelized keyring cache reads.
- **Zero-storm streaming chat and parallel read-only tools (#158):** Added rAF-batched live deltas, incremental Markdown rendering, streaming secret scrubbing, parallel read-only tool calls, and strict web-taint isolation.
- **Frontend rendering and chunking upgrades (#157):** Switched MapLibre hover/selection updates to `feature-state` O(1), added list virtualization, route-level code splitting, and `lazyWithRetry`.
- **Unified result grouping components (#161):** Shared Flat/Frame/Track grouping state and visibility filters across the Map Workbench and assistant.
- **Faster full-scene Sentinel-1 SLC batches (#141):** Reused fresh 307 S3 presigned URLs, bypassed redundant SSD staging on fast local disks, and tuned segmented concurrency dynamically under 429/503 pressure.
- **Engineering and CI stability (#139, #154, #162, #170, #171):** Standardized the bilingual release-notes template and `v`-prefixed titles, added Windows CI `nextest` retry backoff and timing-flake fixes, and added tool-growth freeze and 7-primitive/error-prescription contracts.

[完整变更 / Full Changelog](https://github.com/hhanmj/EOStage/compare/v0.1.3...v0.1.4)

## [0.1.3] - 2026-12-22

### 问题修复
- **任务命令异步化、SQLite WAL 读写分离与「正在创建下载任务」幽灵卡片根治（#135）：** 将 36 个任务、下载、DEM、轨道、NISAR 与打开目录命令从同步调用迁出 UI 主线程（`async fn` + `spawn_blocking`），消除点击打开文件夹、暂停/继续/取消与建单时的主窗口卡顿；引入 SQLite 只读 WAL 连接池（`TaskStore::open_wal_read_only`）并将 `ApplicationService.runtime` 由 `Mutex` 改为 `RwLock`，同时在单一 WAL 读事务内执行 `task_overview` 队列/历史查询，彻底避免写锁阻塞读取或跨快照重复/遗漏；修复 `taskOverviewSource.refreshNow()` 周期刷新饥饿与确认建单竞态，建立严格 1 对 1 幂等对账机制并新增 ≥15s 手动关闭兜底，根治「正在创建下载任务」卡片长期转圈不消失的问题。
- **ASF `SLC-BURST` 批量下载稳定性、明细/账号缓存与 Windows 覆盖升级加固（#133）：** 避免单景 Burst 瞬时波动或连接报错误触发整批任务自动暂停；下载中心分景明细改为全局缓存，切换标签或折叠重开不再闪烁「暂无分景明细」；各平台账号状态采用静默分级缓存策略，消除设置页切屏重测闪烁；移除 500+ 景批量确认弹窗中的 `O(N²)` 查找与同步阻塞逻辑，实现大批量弹窗秒开；加固 Windows NSIS 覆盖安装钩子，修复旧版升级时卸载后无法顺畅拉起新版本的问题。
- **地图范围框去青色填充、3D/WKWebView 预览与跨极地 2D 裁切修复（#132）：** 移除非 SAR 影像足迹的半透明青色填充（保留纯线框命中与高亮）；去除左下角「地图预览 (N)」胶囊旁的冗余关闭按钮（点击胶囊即可直接收起）；为地图快视图加载引入按 `sourceId` 隔离的一次性加载令牌与 WKWebView/WebView2 非 CORS 缓存重试及桌面代理回退机制，修复 3D 地球与桌面端预览失败；对跨极地影像（如 Sentinel-5P TROPOMI）在 `±180°` 拆分前先沿 `±85.051129°` 执行保向水平裁切，消除南极区域 2D 畸变。
- **智能体暂停/取消计时收敛、工具取消透传与 SSE 看门狗加固（#131）：** 统一 `SharedRunWriter` 锁序防止 150ms 取消接管竞态破坏 `trace.jsonl` 完整性或重复发送终态事件；收敛外层工作计时与内层思考计时（暂停/取消/完成后立即停表，修复恢复后重复扣除历史暂停时长的问题）；向阻塞工具调用透传取消信号，同时保证停止智能体不会中断下载中心已提交任务；将 SSE 首字节与语义空闲看门狗统一对齐至 180s，并将 Anthropic `redacted_thinking` / `signature_delta` 与 Responses `reasoning` 计为有效语义进展。
- **CDSE 与 USGS 检索/传输容错加固（#130）：** 完善 CDSE OData 与 USGS M2M 跨层错误分类（区分 5xx 瞬时故障与 400/404 参数错误）、有界 429/503 `Retry-After` 解析与统一 `ApplicationServiceError::Provider` 错误码透传，并新增 CDSE STAC 后端抽象接口（生产环境保持 OData 为默认路径）。

### 新功能
- **纯 Rust Sentinel-1 `SLC-BURST` 转 ESA SAFE 引擎（#126）：** 支持将 Sentinel-1 IW `SLC-BURST` 流式重构为标准 ESA SAFE 目录，涵盖复数 TIFF 组装、XML 元数据重建与落盘前离线校验；支持跨帧连续 Burst 规划与跨时相 SBAS 公共 Burst 对齐，开启重构时可基于检索结果自动补全 TOPS ESD 所需相邻 Burst 并在提交前展示更新后的选择；重构全程在调度锁外执行，并在下载中心历史与任务详情中持久化展示已校验交付物。
- **MapLibre GL 统一 2D/3D 地图引擎（#125、#128）：** 将地图工作台与智能体分屏地图全面统一至单一 MapLibre GL 渲染器，支持原地无缝切换 2D 与 3D 视图并保持视角与图层状态；绘制/编辑研究区时视角保持稳定、足迹聚焦自动避让工具栏并优化重叠堆叠双击缩放体验；彻底移除 `leaflet` 依赖、桥接层与遗留样式（净删 4,090 行代码，生产产物零 Leaflet 分包）。
- **检索结果固定归组栏、同轨归组与组级地图显隐（#129）：** 检索结果工具栏升级为固定双行布局，第二行右侧常驻「平铺 / 同幅 / 同轨」切换与「全部折叠/展开」按钮；新增同轨（`同轨`）归组，支持 SAR 按任务/升降轨/相对轨道号合并相邻帧，以及 Landsat（WRS-2 Path）、Sentinel-2（相对轨道号 + MGRS 瓦片）与带轨道信息的 HLS 瓦片光学影像一键整轨勾选；支持按组切换地图足迹显隐与单独聚焦（不改动勾选状态，重叠弹窗自动过滤隐藏组），顶部提供一键「恢复全部显示」横幅。
- **GitCode + GitHub 双源发布镜像与免限频更新器（#127）：** 新增 GitHub Release 到 GitCode 的自动双源同步工作流（含上传前与匿名上传后 SHA-256 双向核验）；客户端更新检测改为 GitHub Web 302 + `SHA256SUMS.txt` 零 REST API 配额发现 → GitCode 镜像 → GitHub API 兜底三级链路，下载遇到停滞、HTTP 异常或校验不匹配时自动在双源间故障切换，更新弹窗实时展示当前镜像源徽章、滚动传输速率、切源提示与双平台手动下载入口。
- **macOS Apple Silicon 自包含 Native GIS 运行时与原子安装器（#122）：** 新增可复现的 macOS arm64 精简 Native GIS 运行时构建与 7 项自动化校验门禁（GDAL 3.10.3 / PROJ 9.5.1 / GEOS 3.13.1，含 12 项核心驱动与内置 EGM96 格网，压缩包仅 12.51 MiB，最低支持 macOS 12.0）；实现进程内 C API 路径隔离、叠层高程格网注册（按需 EGM2008 叠加于内置 EGM96 之上）、独立子进程 `--probe-gis-runtime` 预检、强制 64 位 SHA-256 校验与同卷原子替换回滚，同会话热更新自动提示重启生效。

### 体验优化
- **智能体 P1 交互全面升级与分屏 GEE 工作区隔离（#134）：** 将多步思考块、工具调用与工具前过渡说明统一收纳至单个可折叠工作过程树（`<TurnWorkProcessTree>`），主对话区仅保留简洁的最终回答与底部统计操作栏；将冗长的网页引用卡片墙精简为单行折叠来源胶囊（`已参考 N 条来源`），仅展示实际读取或显式引用的来源并保留地理空间查询参数、过滤低质量内容站；简化联网搜索设置页（自动模式默认折叠高级配置、整行可点击、失焦校验且隔离未提交草稿）；将 `geeCloudSuiteClient` 由全局单例升级为按 `MapWorkspaceId` 隔离的工作区实例，智能体分屏地图可直接渲染 GEE 云端影像与卷帘对比且与手动工作台完全互不干扰。
- **ASF `SLC-BURST` 多分段并发加速与 HTTP 202 预热（#133）：** 为 Burst 主资产启用基于 `bytes=0-0` 探测与预签名 S3 URL 共享复用的多分段 Range 并发传输（实测峰值可达约 13 MB/s），并引入有界 HTTP 202 提前预热协调器（`BurstPrewarmCoordinator`）与 Earthdata 会话复用，显著缩短大批量 Burst 冷启动等待并提升持续吞吐。

## [0.1.2] - 2026-12-20

### 问题修复
- **慢速/网络盘调度防卡死、锁竞争治理与快速退出（#118）：** 为磁盘空间探测引入按卷隔离的进程级有界并发池与退避机制，避免慢速盘或网络盘阻塞下载调度；收敛大批量任务暂停、继续与条目重试时的存储锁争用，并对子进程回收与窗口关闭设置明确超时预算（防止退出卡顿）。
- **浮窗取消响应、伴随选项同步与非阻塞确认（#109）：** 修复浮动进度卡片点击取消缺少即时状态反馈的问题，补齐三语取消中状态、失败错误提示与取消时跳过非 NISAR 任务的 `.insar-nisar-range` 目录扫描（避免 SMB 等网络盘卡顿）；将悬浮气泡与确认弹窗中的伴随数据勾选偏好统一为单一来源（在重试与内联登录时冻结伴随输入），并让确认交接至下载中心保持非阻塞（`<100ms`）。
- **显式勾选上限提升至 10,000 景与校验错误细化（#111）：** 将显式勾选下载任务上限从 250 景提升至 10,000 景（与“全部匹配”对齐），将批次候选成员校验优化为线性 `O(N)` 查找并有界化预检 ID，同时将笼统失败拆分为 8 类明确的中文校验错误提示。
- **下载子项稳定排序、无闪烁刷新与 Burst 分组消歧（#108）：** 所有多条目下载任务的展开子项严格保持提交时的原始顺序，避免完成或状态变更时条目跳动；引入过期修订号守卫、无闪烁刷新与按任务隔离的 `TaskDetailView`（失败时展示真实错误并提供重试），并修复 Sentinel-1 `SLC-BURST` 分组键冲突。
- **Sentinel-1 `SLC-BURST` 配套轨道/GACOS 与 Native GIS 动态库预检（#107）：** 补齐 `SLC-BURST` 配套精密轨道解析（支持 `InputGranules`、复用任务自动挂载及如实告警）与 GACOS 请求支持，并对多条伴随任务告警去重完整展示；在启动 DEM 下载前预检 Native GIS 动态库可加载性（与实际加载顺序一致并保留 PROJ-only 发现）。
- **检索结果持久化、暂停续传进度单调性与 Bhoonidhi 限流退避（#106）：** 支持 NISAR L/S 波段与 GEE 前台检索结果在切换数据源及重启后持久恢复（保留脱敏后的 `download_url`）；修复 NISAR 裁剪暂停/继续时的进度回退或速率尖峰，基于已校验检查点保持单调递增（覆盖就地与异盘暂存）；ISRO Bhoonidhi 裁剪任务默认串行（并发 1）、加入可取消的 250ms 请求节流与 310s 限流等待预算并实时展示三语冷却提示；修复折叠的已完成拼接/镶嵌历史卡片未显示 14px 跨帧拼接图标的问题。
- **NISAR L1 RSLC 重叠包含修复与多帧回退状态持久化（#104）：** 修复同轨相邻 RSLC 某一帧的方位向时间窗完全落入另一帧重叠区间时触发 `H5Dread` 越界读取并回退的问题（补齐包络帧/被包含帧划分、重叠相干窗口与间隙边界裁剪、被包含帧斜距侧翼填充及 `geolocationGrid` 翼部时间戳插值与维度/类型校验）；将按 `group_id` 规范化的多帧合成结果与回退诊断码（固定白名单并支持三语映射）持久化写入 `task_events`，在下载中心与任务详情中准确分页展示 `fallback_separate` 状态（并在回退或未确认时抑制拼接图标），同时精简中/英/日拼接与镶嵌弹窗提示副标题避免截断。
- **NISAR ExFAT 外置盘暂存、Bhoonidhi 401 续期与写入校验加固（#102）：** 为 ExFAT 等不支持稀疏文件的磁盘启用异盘稀疏暂存，消除多 GB 零填充膨胀并兼容 macOS FSKit ExFAT 临时 inode 语义；统一 Bhoonidhi 短效 JWT 的主动/被动 HTTP 401 令牌刷新与预算门控；放宽 HDF5 写入器校验超时至更符合大文件实际耗时的 60s，并强化描述符级暂存与清理原子性。
- **矢量研究区顶点去重与错误提示生命周期修复（#103）：** 在 KML/KMZ、Shapefile 与 GeoJSON 多边形环解析中归一化 `-0.0` 并折叠连续重复顶点，且在长度校验前完成自动闭合；优化 AOI 校验诊断脱敏以保留可读中文标点并正确映射错误码，将空间范围错误横幅改为可手动关闭，并在重新选择行政区、绘制、应用历史/书签或重置时自动清除（补齐异步竞态代次守卫）。
- **应用更新流式进度、取消与后台下载控制修复（#101）：** 修复更新弹窗在校验阶段卡顿以及“后台下载”与“跳过此版本”无响应问题；新增基于 `attempt_id` 单一归属槽与 `Condvar` 同步的原子取消及 `.part` 清理机制、22s 流式停滞看门狗快速回退代理、节流下载进度事件与深浅色主题自适应勾选框。
- **NISAR RSLC 裁剪提交与规划校验修复（#94、#97）：** 修复提交 RSLC 在线裁剪任务时误报“无法调度”（not schedulable）的问题，补齐幂等确认/启动与单调刷新概览守卫（含已放弃暂停任务清理、重放标识校验及终态对账）；修复 L 波段 RSLC 双频/HH 组合在 V2 规划阶段因 `i_overlay` 量化误差触发假失败的问题，并为 V2 规划错误输出静态诊断码。
- **跨数据源复杂研究区检索修复（#96）：** 移除 Bhoonidhi、CDSE OData 与 USGS M2M 对研究区多边形顶点数/环数的硬性限制（保留非有限值、越界与畸形几何 Fail-Closed 校验）；在 Bhoonidhi、ASF、CDSE、USGS、STAC、COMET-LiCSAR 与 GEM-15 等全数据源统一以反日界线安全外接矩形发起远端检索，并在本地执行精确多边形相交筛选（补齐多页补拉与游标精确续传，并在探测前先过滤 GEM-15 瓦片）。
- **过期结果横幅残留与历史回退竞态修复（#92）：** 新鲜检索与切换数据源时立即退役旧来源视图，补充异步退役后的活跃视图与结果上下文复核、修订号守卫与 RFC3339 时间比较对齐，消除“结果来自 N 天前”过期提示残留、历史状态回退及晚到续传覆盖新数据源状态的问题。
- **应用更新网络回退与 Windows 安装衔接修复（#93）：** 加固直连到代理的回退检查与下载链路（直连响应头到达后保留完整传输超时并清理未校验缓存），修复 Windows 覆盖安装时的自动退出衔接提示（`should_exit=true` 正确展示自动退出引导而非误报失败）。

### 新功能
- **本地栅格与矢量文件拖拽加载（#105）：** 支持将本地栅格与矢量文件直接拖入地图统一图层栈、研究区绑定入口及智能体对话参考卡片；聚合混合 `.pmtiles` + 栅格/矢量拖拽错误并保持代次隔离，采用严格无符号链接打开与基于文件句柄的只读探测、顶层 WKT CRS 白名单校验，完整保留 GeoJSON 通用几何与原始坐标系，并在智能体参考卡片中保留扩展名中间省略文件名与分屏自适应缩放。
- **NISAR L1 RSLC 同轨多景沿轨真拼接裁剪（#99）：** 支持同轨相邻多帧 RSLC 沿轨无缝拼接并输出规范 `*_CONCAT_SUBSET.h5`（防覆盖哈希后缀命名），完整合并轨道、姿态（四元数符号连续）、多普勒/调频率/参考高程参数、三维地理定位格网、定标与标识元数据及 HDF5 维度刻度；落实掩膜数据类型一致性校验、含全部元数据查找表与有序输入文件 SHA-256 摘要的确定性复用核验（v3）与防覆盖落盘，并在下载中心补齐失败重试（含归档条目重试）自动重新挂载拼接监听及按尝试次序隔离的终态结算标识。
- **NISAR 跨帧归组与 L2 地理编码产品无缝镶嵌（#98）：** 支持 L 波段（ASF）与 S 波段（Bhoonidhi）同轨相邻帧自动归组，可将 `GSLC`/`GCOV`/`GUNW`/`GOFF` 裁剪结果无缝镶嵌为单一防覆盖 `*_MOSAIC_SUBSET.h5`；采用基于研究区重叠面积的确定性主参考帧排序与连通重叠 BFS 桥接，为 `GUNW` 解缠相位执行高相干重叠区（逐像元严格绑定来源帧质量层）整数 `2π` / 常数基准对齐，并在创建暂存文件前执行全帧数据集并集模式 Fail-Closed 校验与 `H5F_ACC_EXCL` 独占暂存；L1 批次同步生成 `multiframe_manifest.json`，弹窗内默认开启 L2 无缝镶嵌开关。
- **独立跨帧拼接徽章与任务详情合成模式（#101）：** 在下载中心卡片剪刀图标旁新增独立的 14px 纯图标跨帧拼接徽章（严格基于规范 NISAR 合成文件名或显式后端标记），并在任务详情中清晰展示合成模式与涉及的帧/景统计信息。
- **中国行政区本地秒级检索与精确拓扑校验（#95）：** 新增中国行政区本地即时地名检索能力，海外行政区边界查询默认走系统代理，并将大尺度规范多边形几何有效性校验升级为精确 `O(n log n)` 扫描线拓扑校验（覆盖局部顶点扇区、包含扫描与环接触环路拒绝）。

### 体验优化
- **任务卡片摘要物化与下载中心秒开（#119）：** 引入语言中立的任务卡片摘要结构（`TaskCardSummaryV1`）并在存储侧原子维护与回填，使下载中心折叠视图在冷启动、标签切换与历史记录浏览时无需额外 IPC 即可即时渲染，同时在展开加载明细后保留跨帧拼接结果标识。
- **独立记忆上次确认下载目录（#110）：** 独立持久化记录上次确认的下载目录（与设置中的默认下载目录分离，使用时校验磁盘可用性并在失效时自动回退至设置默认目录）；打开原生目录选择器时自动传入 `defaultPath`，并在确认入口提供三语一键“恢复默认”操作。
- **检索结果行双击聚焦缩放（#106）：** 在 2D 与 3D 地图工作台中支持双击检索结果行（平铺与归组视图均支持）自动缩放定位至影像足迹范围，同时保留单击仅高亮及忽略行内交互控件的行为。
- **零 CLS 更新状态、子项实时进度与 Sentinel-1 Burst 归组优化（#100）：** 优化“关于”弹窗更新检查状态条布局消除跳动并防止窄宽下按钮裁切；下载卡片支持展开子项实时进度刷新与 250ms EWMA NISAR 速率平滑；精简 NISAR 拼接弹窗文案并增加支持键盘与 `Escape` 关闭的悬浮说明；将 2D Leaflet 研究区边界层级调整至影像足迹下方；优化 Sentinel-1 Burst 清洁命名、规范 Burst ID 与 `.tiff + .xml` 成对逻辑归组及成员级重试/取消操作。
- **自动更新检测解耦与消息中心提醒（#93）：** 自动更新检查默认开启并改为每 6 小时静默轮询，单次失败不会锁定冷却时间；消息中心与顶部栏同步呈现新版本提醒入口，与“自动下载安装”设置解耦。
- **云端双平台并行发布工作流（#91）：** 升级 `.github/workflows/release.yml`，支持 Windows x64 NSIS 与 macOS Apple Silicon（`macos-15` arm64）DMG 并行构建、按文件名排序的合并 `SHA256SUMS.txt` 校验、严格标签解引用校验，以及按需创建或更新仅草稿（Draft-only）的 GitHub Release。

## [0.1.1] - 2026-12-17

### 问题修复
- **下载目标确认弹窗与交互守卫：** 统一确认弹窗重试归属，主任务建单失败时在弹窗内 Fail-Closed 报错并提供重试入口而不提前关闭弹窗或误触发伴随 DEM 下载；新增光学任务草稿竞态守卫、中文/日文输入法组合态 `Enter` 防误触提交，并补充多语言伴随 DEM 同步提示。
- **下载引擎与恢复可靠性：** 整景 NISAR 下载全面接入 Store 异步队列并支持建单失败卡片重试；修复 100% 落盘卡顿、`RevisionConflict` 状态丢失与流中 TLS 重置未重试问题；实现实时跨页目录预检与结构完整性校验、中性确认界面、实时感知并恢复代理、Range 停滞/塌陷自愈与续传任务 ETA 准确化、隔离瞬时超时收敛为批次末尾一次尾部重试、如实上报网络字节数并保留代理状态；细化 Earthdata 认证失败的本地化诊断文案。
- **下载流停滞看门狗与批次条目收敛：** 新增有界读取超时与下载流停滞看门狗，发生卡顿时立即将下载速率重置为 `0 B/s`（覆盖单景、多景批次及多层级在线裁剪）并迅速响应取消；切入下一景前先结算当前裁剪子项进度，并在批次结束时按规范 ID 统一结算外部下载条目状态。
- **下载任务详情与清单导出修复：** 严格解析真实已交付文件路径（防止未交付/失败条目误将下载根目录名称显示为文件名），单页与多页全量“复制全部路径”仅复制真实已交付文件路径；将成像时间规范格式化为 `YYYY-MM-DD HH:MM:SS UTC`（去除 `.000000` 微秒噪声）并持久化单条目 `started_at`/`finished_at` 时间戳；支持将归属当前任务的 CSV 清单直接导出至任务下载目录，配备内联已保存路径确认、“打开文件夹”操作、字符安全规范文件名及电子表格公式中和保护。
- **NISAR 在线裁剪坐标校验、IPC 与 exFAT 兼容修复：** 统一 JS/Rust `NisarSubsetGeometryV2` JSON 往返边界中整数经纬度（含 `0`/`-0.0`）的规范浮点归一化、结构等价比较与摘要哈希，消除整数经纬度研究区边界触发 `NISAR_SUBSET_V2_PREPARED_INTENT_INVALID` 的问题；修复非 `RSLC` 多层级产品批量裁剪提交时的 Tauri IPC `{ request }` 请求参数封装；修复在 macOS/Windows exFAT 外置盘上多层级写入触发 40 GB 稀疏零填充膨胀及硬链接不支持（`os error 45`）引发的产物提交失败——改用紧凑 `blocks.bin` 存储与防覆盖（no-overwrite）落盘回退路径（Windows 使用 `MoveFileExW`，Unix/macOS 先尝试防覆盖硬链接/独占重命名，并在 exFAT 等不支持的文件系统上回退为独占新建目标文件后复制提交）。
- **平台、工具调用与边界解析修复：** 消除 ASF 250 景静默截断，修复 macOS WKWebView 第一阶段引导页镶嵌图纯黑问题与 3D 地球缩放时方位角自动回北跳变；OpenAI Responses 工具停用 strict 模式，修复提问卡片死锁与只读重复缓存问题；Windows 品牌统一并无缝兼容旧版数据目录与凭据目录命名，盘符光学波段路径按本地文件签名处理；修复 macOS exFAT 外置盘启动引导兼容性，集中化只读旧版运行组件目录兼容逻辑；修复多区域合并布尔运算顺序与实时预览、OSM 标题单行化、本地矢量 AOI 导入与拖拽识别、Shapefile `.prj` 纯 Rust 重投影，以及历史 AOI 持久化、SAR 批次残留状态、启动数据集恢复、DEM 详情提供方与字节展示、数据名称中间截断、底栏换行、GACOS 空批次回退、Sentinel-1/Burst 快捷导入与伴随凭据提示说明。

### 新功能
- **NISAR L/S 波段全产品类型在线空间裁剪（16/16 官方产品类型全覆盖）：** 全面支持 L 波段与 S 波段全部 8 类可裁剪科学产品（`RSLC`、`GSLC`、`GCOV`、`GUNW`、`GOFF`、`RIFG`、`RUNW`、`ROFF`，共 16/16 组合）；通过 HTTP Range 远端按需裁剪，针对局部研究区可显著减少相比整景下载的传输体积（具体节省比例取决于研究区范围与产品类型）。
- **大区域流式输出限额提升与跨次断点续传：** 将 `V2_OUTPUT_LOGICAL_LIMIT_BYTES` 从 `2 GiB` 提升至 `16 GiB`，以 64 位偏移与尺寸计量保持 `32 MiB` 波段/`64 MiB` 分块流式内存上限与 `64 MiB` 磁盘余量准入检查，以支持大型地震与双极化大区域裁剪任务；为全部非 `RSLC` 多层级 NISAR 产品新增持久化紧凑型 `blocks.bin` 跨次断点续传缓存，支持暂停与失败重试续传而不重复拉取已完成块。
- **规范化科学输出与下游工具链兼容：** 保留 `<granule_stem>_SUBSET.h5` 规范文件命名与标准 HDF5/元数据布局，完善 `GUNW` 分极化格网、`GOFF` 三级 `pixelOffsets`、`RIFG`/`RUNW`/`ROFF` 斜距条带坐标轴、原生 `isce3` RSLC 兼容性、L/S 波段元数据约束校验、`uint16` 掩膜保留与变长选择列表同步；在各下游工具自身支持的 NISAR 产品与波段边界内，已面向 `isce3`、`GMTSAR`、`GDAL`、`MintPy`（L 波段 `GUNW`）与 `GAMMA` 完成兼容验证。
- **ISRO Bhoonidhi 传输与限流重试优化：** 新增 Bhoonidhi 元数据 Range 合并请求与有界限流等待退避控制，并在 `planning_revalidation` 阶段支持 HTTP 429 `Retry-After` 退避重试与任务取消响应。
- **按数据渠道精细化代理路由与一体式连通性检测：** 升级按渠道网络代理路由（全局默认直连，GEE 与 ISRO Bhoonidhi 默认使用系统代理；支持旧版配置安全迁移及严格的 `http`/`https` 代理与默认端口校验），覆盖含 COMET-LiCSAR 在内的全部 9/9 数据渠道；设置页合并代理配置与连通性测试卡片并附带各渠道官方门户入口，支持编辑期间的探测代次守卫，且在配置校验失败或存在未保存更改时阻断探测。
- **多源新数据渠道：** 接入 Bhoonidhi、OPERA RTC-S1、MPC S1 RTC 精正射影像与 GEM 活动断层参考层等新数据源，扩展无账号与科研数据渠道。
- **统一 GIS 图层与 2D/3D 地球工作台：** 新增统一 GIS 图层管理器（图层存储、可折叠浮动面板与 2D/3D 能力对齐）以及纯 2D/3D 地球底图切换，内置免费 3D 地形与研究区绘制能力。
- **智能体受控网页搜索与抓取（`web_search` / `web_fetch`）：** 支持免密钥兜底检索与系统凭据库 BYOK 服务商配置，在直连及用户提供 URL（`web_fetch` / 自建 SearXNG）路径上实施预解析 DNS IP 钉扎与私网/保留地址 SSRF 拦截，配备可点击 `SourceLedger` 引用溯源卡片、粘性会话网页污染确认门控以及中/英/日三语设置界面。
- **智能体安全本地文件工具：** 智能体新增安全本地文件工具、导出预览与严格数据准备工具集。
- **DEM 交付解耦：** WGS84 椭球高转换与 SARscape 导出相互独立，并完整展示全部交付物详情。

### 体验优化
- **3D 地球与地图工作台增强：** 解耦平滑 3D 缩放速度（2D 模式保持不变），智能体地图面板与检索工作台改为双向可切换引用并按会话隔离地图上下文；恢复 Burst、OPERA 与通用 SAR 的同幅空间归组，卫星平台默认全选并补充任务状态提示，检索表单支持区间格式 Path/Frame 输入与校验，新鲜检索或刷新时即时清除过期结果横幅并跨视图保留工作台筛选与勾选状态。
- **下载中心重构、统一科学参数摘要与 NISAR 分类：** 统一计数与 GACOS 状态、移除冗余控件、按任务类型重设计详情视图；跨全部下载任务类别（NISAR 整景/裁剪频段与极化、Sentinel-1/SAR 模式/轨道/极化、光学传感器/产品级别/波段且不展示云量、DEM 分辨率/高程基准/格式、大气变量与气压层）统一卡片第 1.5 行科学参数摘要，同时支持单景（移除对完整 `scene_ids` 元数据自动加载的 NISAR 排除）与多景任务；合并 `NISAR` / `NISAR L` / `NISAR S` 为统一的 `NISAR` 数据源分类并固定规范的 `NISAR` 卡片标题，展示对称的 L/S 波段与产品类型徽章及卡面独立剪刀裁剪图标，修复单景任务 SQLite 元数据回填；仅在队列任务保留置顶控制，并优化设置卡片布局稳定性。
- **裁剪临时空间安全回收与输出保护：** 为 Store V2 裁剪任务新增带锁校验的临时 `ranges.part` 工作区回收机制，在活动/空闲取消或终态历史删除时自动清理临时缓存并保留暂停与重试的续传能力；采用 RAII `.part` 安全清理机制，移除不安全的硬编码 `*_SUBSET.h5` 删除逻辑以保护预先存在的输出文件。
- **视觉体系与智能体交互：** 高对比度深浅色主题体系全面升级，统一右侧面板拖拽体验并完成界面工艺细节打磨；全面消除共享基础组件与 12 个高频页面的布局偏移（CLS）；完成插件与技能、数据目录与地图工作台的日文（ja）全量本地化；智能体轮次渲染合并为单一最终答案、中间回复收敛为工作轨迹、批量页字段精简与预算守卫，优化模型选择器弹出层尺寸、状态真实性与按会话记忆当前模型，清晰呈现扩展工具与权限状态。

## [0.1.0-beta.1] - 2026-11-30

### 新功能
- 应用内更新闭环：顶部更新提示胶囊、悬浮分栏更新日志、详情下载安装弹窗，以及可按版本跳过的更新策略与可选自动更新开关。
- 插件与技能体验升级：将扩展能力统一纳入扩展中心与按需模块管理，补齐英文规程与简洁连接器标识。
- 公共直连数据源卡片统一网格化展示，全部 13 个免账号开放直连渠道均配备官网直达入口。
- 默认出站网络模式调整为「自动识别系统代理」，并增强跨国学术网关（如 COMET-LiCSAR）连通性探测与详细失败原因展示。

### 问题修复与安全加固
- 加固应用内更新端到端边界：DNS 解析后严格重算剩余超时、强制验证真实安装容器结构（PE/MSI/DMG/PKG）并在发布与拉起阶段锁定只读及身份校验。
- 修复自动更新失败静默与不再重试问题，支持失败可见提示与版本重试。
- 修复设置页与主侧边栏收起状态下按钮位置持久化与无跳变体验。

## [0.1.0-beta.0] - 2026-11-29

- 新增能力驱动的通用 SAR 合同、ASF 查询转换和结构化元数据映射。
- 首批目录支持 Sentinel-1、ALOS PALSAR、ERS、JERS-1、RADARSAT-1、SEASAT。
- Sentinel-1 GRD 保留 HD/HS/MD/MS/FD 原生处理级别，不再压缩成单一 GRD。
- 通用 ASF 产品进入 SQLite 冻结快照和 Rust 真实下载引擎；默认直接目录，
  可选 Dataset/Processing Level 安全子目录。
- 将 Dataset/平台/传感器/处理级别/模式/极化级联筛选融合进原 ASF 表单；删除重复的 Rust 检索卡片，结果、地图、选择和下载共用原工作台。
- 新增跨 Provider/Dataset 稳定 `product_key`，旧 `scene_id` 仅作显示兼容；迟到搜索响应不能覆盖较新的 Dataset 请求。
- SearchBatch 保存完整候选，SQLite 任务行紧凑保存所选描述和批次引用；新增 10,000 候选体积门禁及旧任务快照兼容读取。
- Orbit 等 Sentinel 专属动作改由平台、产品族和必需元数据能力规则门控，不再只判断 Dataset 名称。
- 新增明确不可用的 ESA Provider 骨架；ENVISAT 未伪装为 ASF 数据集。
- 恢复原 ASF 表单的能力驱动多选、中文区域标签及 Path/Frame 完整起止范围；空选择保持“全部”语义，不再增加第二套检索卡片。
- 新增 ASF 官方 `SLC-BURST` 检索与 TIFF/XML 资产下载；使用独立产品/资产身份、Cookie 会话、可信 HTTPS 跳转、202 等待和 `.part` 完整性流程。
- DEM 下载改为任务级隔离调度，默认 2 个、可配置 1–10 个并发任务；暂停一项不会阻止其他任务，转换并发继续独立限制。
- 新增匿名 Copernicus AWS COG `COP30`/`COP90` 路由，并保留 OpenTopography 的 NASADEM、SRTM 和 AW3D30；Provider、代理和高程基准随任务冻结。
- 修复切换底图后影像与矢量注记被遮挡的问题，底图、影像注记和矢量注记使用稳定层级。
- SearchBatch 与 DownloadSnapshot 进一步隔离：下载任务只保存勾选产品/资产并引用源检索批次，不复制未选中的完整候选集。
- 新增 7 步交互式功能引导、Esri Wayback 历史影像档案浏览与瓦片下载工作台。
- 重构多类别遥感结果条目展示与精简纯英文元数据复制，优化快视图代理与加载竞态。
- 强化 Bhoonidhi / NISAR S 波段检索缓存 TTL、限流退避与 403 账号校验联动，完善桌面端多语言（简体中文 / English / 日本語）全界面本地化。

本项目遵循语义化版本号思路：修复问题使用补丁版本，兼容性功能使用小版本，破坏性变更使用大版本。

## [2.1.9] - 2026-07-12

### 更新摘要

- 完成 Sentinel-1 多批次检索、并行下载、任务快照、暂停继续和重启恢复的状态隔离，避免不同任务、AOI 和工作台结果互相污染。
- 完善 ASF 检索数量、缓存、Path/Frame 元数据回查和工作台展示，减少重复查询并提高大批量检索稳定性。
- 完善行政区与本地边界导入，支持全国真实复杂边界、台湾省县市、多要素选择和单个 Shapefile 拖拽识别。
- 完善 DEM 下载、暂停、进度和输出命名，避免同目录重复任务覆盖结果文件。
- 新增 GitHub + Gitee 双渠道发布与国内更新镜像；软件每次启动检查一次新版，并可按版本关闭重复提醒。
- 更新 InSAR Studio 品牌图标、社区入口和 GitHub Stars 链接；完整 Python 全量版继续包含 DEM/GDAL 功能，Rust 重构不进入本次发布。

### 新增

- 新增任务级稳定 `task_id`、冻结候选影像列表、实际下载影像 ID、AOI、目录和勾选状态持久化。
- 新增同一软件会话内多个 Sentinel-1 下载任务并发运行，每批检索可独立选择目录并创建独立任务快照。
- 新增 Path 与 Frame 区间筛选，经纬度范围支持十进制和度分秒输入。
- 新增全国、省、市、县真实行政边界选择；台湾行政区支持在线查询并回退本地真实边界。
- 新增全软件边界文件拖拽识别，支持 `.shp`、`.kml`、`.kmz`、`.geojson` 和 `.json`；多要素文件可选择要素后合并为 AOI。
- 新增完整 AOI 复制为 KML，保留多边形坐标；无完整几何时回退外包矩形。
- 新增 DEM 下载实时字节进度、暂停继续、ASCII 指纹文件名和独立结果日志。
- 新增 GitHub Release 自动同步 Gitee Release、国内镜像标记和镜像优先下载。
- 新增 InSAR Studio 专属 SVG 品牌标识、多分辨率 Windows 图标、交流群二维码和 GitHub Stars 社区入口。

### 优化

- ASF 检索相同 AOI 与筛选条件时复用缓存；上调目标数量时优先只补充缺少的结果。
- 检索工作台与下载任务快照完全分离：新检索只覆盖当前工作台，不再继承旧任务下载状态。
- 下载中心任务快照保存检索时全部候选影像，允许后续从原任务目录追加未下载影像。
- 任务队列卡片控制整任务；任务快照顶部只控制当前勾选影像；影像行只控制单景。
- 下载状态使用互斥的下载中、已暂停和排队集合，暂停请求发出后立即刷新计数且不会突破设定并发。
- 下载目录默认按用户选择位置直接保存；可选创建 `SLC` 和 `Sentinel_Orbit/AUX_POEORB` 子目录。
- 已有完整文件自动跳过，`.part` 文件继续断点续传；缺失条目会核对、重试并写入中文日志。
- Earthdata Token、用户名和密码保存后回填输入框，并明确显示 Token、账户或本地 `.netrc` 登录方式。
- 行政区切换时立即清空旧的市县选项，后台加载并缓存新选项，避免快速操作显示上一省数据。
- 社区二维码统一裁切、尺寸和对齐；地图 Leaflet 标识缩小；工作台列表补充序号、Path 和 Frame。
- 完整版 EXE 内置 DEM、GDAL、PROJ、Shapefile 与 EGM2008 高程基准网格，体积约 103 MiB。

### 修复

- 修复同目录或不同检索批次的任务快照互相覆盖、AOI 被最新边界污染的问题。
- 修复暂停任务重启后任务快照无法打开、继续任务错误使用当前检索结果的问题。
- 修复任务卡片、快照顶部和影像行暂停/继续状态不一致，以及单景继续导致并发数增加的问题。
- 修复下载进度只在暂停时刷新、任务结束持续转圈、运行任务误入历史记录和结束任务重复占用队列的问题。
- 修复历史任务删除后重新出现、同一任务产生多条中断记录、任务名称及日志遮挡的问题。
- 修复 ASF 指定数量时结果不足、大批量分页受限、回退元数据缺少 Path/Frame 和轨道方向显示错误的问题。
- 修复精密轨道工作台被旧检索或下载状态污染、轨道日志不完整和目录层级错误的问题。
- 修复工作台未下载影像出现暂停按钮、已在任务中的排队影像可重复追加的问题。
- 修复 Shapefile 投影识别失败、旧版 WGS84 `.prj` 不兼容、GeoJSON 多要素加载卡顿和 500 要素限制。
- 修复全国 AOI 名称、台湾市县列表与真实边界加载、行政区“全国/全部”重复和下级选项残留问题。
- 修复 Earthdata 正确凭据在其他电脑保存时触发 `AttributeError` / `DL004` 的问题。
- 修复 DEM 同一目录多次下载覆盖结果日志、中文文件名兼容性和下载进度延迟问题。
- 修复更新弹窗内容截断、更新下载仅依赖 GitHub 导致国内网络失败和软件内版本仍显示 `v2.1.8` 的问题。

## [2.1.8] - 2026-07-10

### 更新摘要

- 新增启动更新提醒和在线下载更新包入口。
- 新增任务快照机制，下载任务不再被后续检索或最新 AOI 污染。
- 优化 Sentinel-1 与精密轨道检索、下载、日志和历史记录逻辑。
- 修复工作台、任务快照、边界导入、暂停任务和下载进度相关问题。
- 更新弹窗支持完整日志滚动显示；旧版弹窗优先展示本摘要。

### 新增

- 新增启动时更新提醒：检测到新版后弹出更新窗口，并显示版本号、发布时间和更新日志。
- 新增在线下载更新入口，用户可在更新弹窗或“设置 - 更新与组件”中下载新版安装包。
- 新增“任务快照”机制：下载任务会固定保存进入下载时的影像列表、AOI、目录和勾选状态，避免被后续检索污染。
- 新增 AOI 复制为 KML：地图上仍显示简洁范围信息，复制时优先复制完整 AOI 几何；无完整几何时复制外包矩形。
- 新增工作台与任务快照影像序号显示，并补充 path、frame 等关键轨道信息。
- 新增经纬度范围输入对十进制和度分秒格式的支持。

### 优化

- 优化 Sentinel-1 检索缓存逻辑：相同区域和筛选条件下优先复用已有结果，调整目标数量时减少重复查询。
- 优化 ASF 检索数量逻辑，目标影像数量与候选影像总数显示更清晰。
- 优化 Sentinel-1 与精密轨道下载任务结构，统一下载队列、任务快照、日志和历史记录逻辑，为后续光学影像下载扩展打基础。
- 优化下载目录逻辑：用户选择到哪里就下载到哪里，不再额外强制创建目录；可选创建 SLC、Sentinel_Orbit 等分类目录。
- 优化已下载数据识别，目录中已有完整文件时自动跳过，减少重复下载。
- 优化本地边界文件导入流程，支持拖拽识别边界文件，并改进 Shapefile 侧车文件处理。
- 优化行政区选择与 AOI 绑定逻辑，选择行政区或导入边界后自动作为当前 AOI。
- 优化下载日志中文表述，减少冗余技术信息，补充任务耗时和未完成条目提示。
- 优化软件图标与界面标识，替换旧水印和模糊图标。
- 优化打包体积，在保持 DEM、GIS、下载等功能完整的前提下减少不必要依赖。

### 修复

- 修复删除历史任务后有时重新出现的问题。
- 修复同一任务产生大量中断记录的问题。
- 修复运行中任务错误进入历史记录的问题。
- 修复已结束任务同时出现在任务队列和历史任务中的问题。
- 修复重新打开软件后暂停任务丢失的问题。
- 修复暂停后继续任务时任务快照打不开的问题。
- 修复第二次检索后工作台被旧下载任务污染的问题。
- 修复下载中心任务快照被最新 AOI 或最新边界污染的问题。
- 修复 Sentinel-1 和精密轨道工作台之间已选数量、任务状态互相污染的问题。
- 修复下载进度、速度不实时刷新，以及任务结束后一直转圈的问题。
- 修复精密轨道下载日志不完整、失败或缺失条目提示不足的问题。
- 修复工作台和任务快照中影像名称、按钮、下载信息遮挡的问题。
- 修复历史任务名称和日志布局不规整、内容遮挡的问题。
- 修复 path、frame 区间输入提示被遮挡的问题。
- 修复日期输入框占用高度过多的问题。
- 修复本地 GeoJSON 要素较多时弹窗卡顿的问题。
- 修复 Shapefile 导入失败或范围识别错误的问题。
- 修复全国 AOI 在任务快照中标注错误的问题。
- 修复 ASF 回查元数据后部分影像仍缺少 path、frame 或轨道方向信息的问题。
- 修复行政区市、县选项缺失的问题。
- 修复地图拖拽识别边界时出现遮挡地图、影响缩放的问题。

## [2.1.7] - 2026-07-08

### Added

- Added startup update notification dialog with release notes, release date, asset details, and in-app update package download.
- Added update metadata caching for release name, changelog, publication time, and downloadable assets so known updates can still be shown when the network is temporarily unavailable.
- Added the update and componentisation plan for the transition from the current full desktop package to a smaller host app plus optional components.
- Added frozen task snapshots for Sentinel-1 and Orbit download flows so later searches do not mutate existing download tasks.

### Improved

- Improved Sentinel-1 search cache rules for AOI, date, path, frame, orbit direction, beam mode, and polarisation filters.
- Improved download task isolation: each Sentinel-1 or Orbit batch keeps its own scene snapshot and output directory.
- Improved ASF/Sentinel-1 downloads to skip already completed files and resume partial files where possible.
- Improved Orbit downloads to skip existing EOF files and to reuse the same snapshot-oriented download rules.
- Improved local AOI import behaviour for administrative boundaries and uploaded vector boundaries.
- Improved task history persistence so paused tasks survive restart and deleted history entries do not reappear.
- Clarified that future heavy runtimes such as DEM/GDAL, GEE, Whitebox, optical imagery, and processing engines should move to optional components rather than the main exe.

### Fixed

- Fixed repeated interrupted history records for the same task.
- Fixed stale download workbench state after repeated Sentinel-1 or Orbit searches.
- Fixed SHP/CGCS2000 boundary import handling and unsupported drag-and-drop messaging.
- Fixed several download progress and terminal-state refresh issues.

## [2.1.6] - 2026-07-05

### 新增

- 增加 Sentinel-1 大数量检索缓存，同一区域和同类条件下再次扩大数量时复用已有结果，减少重复联网检索。
- 增加 Sentinel-1 检索过程停止能力，避免大范围检索时只能等待完成。
- 增加下载中心中 DEM、轨道和 Sentinel-1 任务的统一目录打开入口。

### 优化

- 优化 ASF 大数量检索策略，优先分批使用 ASF 查询并保留升降轨、Path、Frame 等元数据；CMR 仅作为备用结果来源。
- 优化 Sentinel-1、精密轨道和 DEM 的资源入口，将在线检索和本地文件检索整理为同一张卡片内的切换界面。
- 优化 Sentinel-1 与精密轨道工作台在地图中的显示逻辑，点击哪个工作台就显示哪个，并保留上次滚动位置。
- 优化工作台列表虚拟滚动和行高，减少几千景数据时的卡顿和等待。
- 优化地图右上角经纬度与范围显示，支持点击复制并避免换行撑高。
- 优化下载队列显示，运行中任务不再进入历史记录，暂停、恢复、取消和结束状态更统一。
- 优化精密轨道下载状态展示，补充成功、跳过、未发布、失败、速度和用时统计。
- 优化 DEM 下载流程，任务进入下载中心并支持取消，日志集中显示在下载中心。
- 优化设置页账号状态检测，启动时刷新 ASF/Earthdata 状态，并减少重复凭据验证。
- 发布资产调整为全量单文件 exe，不再发布 setup 安装包。

### 修复

- 修复 ASF 日期控件回退为手填或显示异常格式的问题，保留日历选择并统一显示为 `yyyy/mm/dd`。
- 修复影像数量较多时 ASF 检索失败后元数据回填慢、结果数量异常的问题。
- 修复历史记录删除后在部分电脑上重启又重新出现的问题。
- 修复软件最大化或全屏后遮挡 Windows 任务栏的问题。
- 修复 DEM 下载只生成原始 DEM 但日志误报椭球高和 SARscape 输出完成的问题。
- 修复已暂停任务重启后错误进入历史记录，以及恢复时可能重复校验 ASF 账号的问题。
- 修复 Sentinel-1 结束下载有时不能立即反馈的问题，终止过程中显示处理中状态。
- 修复本地或下载 DEM 已是椭球高时仍提示继续转换的问题。

## [2.1.4] - 2026-07-01

### 优化

- 优化 Earthdata/ASF 设置状态展示，明确区分本机已保存凭据、正在检测、检测通过和检测失败，避免绿色成功与黄色警告同时出现。
- 优化 Sentinel-1 影像下载工作台，补充已暂停数量，并让暂停所选、继续所选的可用条件和提示更清楚。
- 优化新手教程触发逻辑：首次打开软件自动显示一次，后续可通过顶部引导入口手动重播。
- 优化 DEM 下载按钮状态，仅下载DEM和下载并转换椭球高分别显示各自的执行状态。
- 调整更新与组件说明，明确主程序在线更新优先，DEM/GDAL 高程基准组件作为第二阶段按需安装。

### 修复

- 修复启动或手动刷新账号状态时复用旧成功缓存导致状态不准确的问题。
- 修复单文件桌面版因 WebView 本地缓存来源变化而反复弹出新手教程的问题。
- 修复 DEM 仅下载时转换按钮也一起转圈的界面问题。
- 增加工作流和打包脚本的中文弯引号检查，防止发布脚本再次因非 ASCII 引号解析失败。

## [2.1.3] - 2026-06-30

### 修复

- 修复 GitHub Release 工作流中发行包说明遇到中文弯引号时触发 PowerShell 解析错误的问题。

## [2.1.2] - 2026-06-30

### 优化

- 优化软件内更新体验，更新包下载后显示保存位置并提供打开更新目录入口。
- 将 DEM/GDAL 组件文案统一为“DEM/GDAL 高程基准组件”，明确覆盖 EGM96、EGM2008 与 WGS84 椭球高输出流程。

### 修复

- 修复 GitHub Release 工作流下载 EGM2008 格网时可能拿到网页而非压缩包的问题。
- 修复自动生成的发行包说明文字编码问题。

## [2.1.1] - 2026-06-30

### 优化

- 优化 Earthdata/ASF、OpenTopography、天地图等凭据保存前校验逻辑，避免无效账号或密钥被静默保存。
- 优化 DEM/GDAL 组件状态识别，区分运行库、EGM2008 网格缺失和组件损坏状态。
- 优化设置页中的组件入口和密码/Token 可见性切换。
- 优化新手指引，首次进入新版自动展开，并统一软件名称为 InSAR Studio。

### 修复

- 修复全屏后地图底部经纬度、缩放等级和加载提示被遮挡的问题。
- 修复 DEM/GDAL 组件缺失时提示不准确、错误信息过粗的问题。
- 修复软件版本显示在部分场景下仍停留在旧值的问题。

## [2.1] - 2026-06-30

### 新增

- 增加 SAR 下载工作台，支持搜索、勾选、全选当前列表、高亮影像和单景操作。
- 增加下载中心角标，提示正在进行的任务数量。
- 增加 DEM/GDAL 高级转换组件的按需下载和组件清单机制。
- 增加 GitHub Release 自动打包安装版、便携版和 DEM/GDAL 组件资产的流程。

### 优化

- 优化 Sentinel-1 / ASF 检索、下载队列、断点续传、失败重试和详细日志。
- 优化暂停、失败、结束和已删除下载记录的持久化逻辑，重启后保持正确状态。
- 优化 AOI 与行政区边界，多要素边界可预览、筛选、选择和绑定。
- 优化精密轨道逻辑：默认承接 Sentinel-1 检索结果，也支持单独导入 SAR 文件或目录生成轨道候选。
- 优化 iOS 风格界面、顶部资源区、新手引导和地图交互。

### 修复

- 修复软件关闭后后台进程偶发残留的问题。
- 修复结束或删除的任务重启后错误回到任务队列的问题。
- 修复工作台中已选影像高亮、元数据提示和列表操作不一致的问题。

### 移除

- 移除精密轨道中的本地轨道库入口，简化为下载所选影像对应的 POEORB/EOF。

## [2.0.2] - 2026-06-29

### 修复

- 修复发布工作流中的打包引号问题。
- 改进 Release 资产生成流程。

## [2.0.1] - 2026-06

### 新增

- 发布 InSAR Studio 2.x 桌面 UI 的早期测试版本。
