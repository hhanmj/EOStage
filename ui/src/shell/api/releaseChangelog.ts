/**
 * releaseChangelog.ts
 * 应用内置更新日志数据源与未读版本红点追踪（供左上角消息中心「更新日志」页签展示）。
 */
import type { SimpleStorage } from "./shellRoutes.ts";
import type { Locale } from "../../i18n/types.ts";

export type ReleaseChangelogCategoryKey = "fixes" | "features" | "improvements";

export const RELEASE_CHANGELOG_CATEGORY_ORDER: readonly ReleaseChangelogCategoryKey[] = [
  "fixes",
  "features",
  "improvements",
] as const;

export interface ReleaseChangelogSection {
  category: ReleaseChangelogCategoryKey;
  items: readonly string[];
  itemsEn?: readonly string[];
  itemsJa?: readonly string[];
}

export interface ReleaseChangelogEntry {
  version: string;
  date: string;
  title: string;
  titleEn?: string;
  titleJa?: string;
  sections?: readonly ReleaseChangelogSection[];
  highlights?: readonly string[];
}

export const RELEASE_CHANGELOG_STORAGE_KEY = "eostage.changelog.lastSeenVersion";

export const RELEASE_CHANGELOG_ENTRIES: readonly ReleaseChangelogEntry[] = [
  {
    version: "0.2.0",
    date: "2026-12-30",
    title: "EOStage v0.2.0 正式版",
    titleEn: "EOStage v0.2.0",
    titleJa: "EOStage v0.2.0",
    sections: [
      {
        category: "fixes",
        items: [
          "修复含中文或空格本地文件路径的 URI 解码、旧版工程无损升级迁移，以及直连下载本地校验阻塞传输槽位的问题。",
          "修复行政区边界快速切换时的异步串写与模糊报错，现在会在网络或缓存异常时如实展示本地化原因。",
          "修复智能体分屏研究区不同步、审批状态标签、续传计时器与标题栏计数不一致，以及窄列表宽度下长文件名与右侧预览按钮重叠的问题。",
          "同步修复 SWOT 跨日期变更线筛选、Sentinel-1 Burst 配套轨道包络、代理更新超时与 3D 地球缩放稳定性问题。",
        ],
        itemsEn: [
          "Fixed CJK and space file URI decoding, lossless legacy project upgrade migration, and local checksum verification blocking direct-download transfer slots.",
          "Fixed stale async overwrites and generic errors during fast administrative boundary searches, now surfacing truthful localized error details.",
          "Fixed assistant split-screen AOI sync, approval labels, continuation timers, titlebar counts, and long optical/SAR filenames overlapping row preview actions at narrow widths.",
          "Fixed SWOT antimeridian filtering, Sentinel-1 Burst companion orbit envelopes, updater proxy timeouts, and 3D globe zoom stability.",
        ],
        itemsJa: [
          "日本語・中国語やスペースを含むローカルファイル URI の復号、旧形式プロジェクトの無損失アップグレード、直接ダウンロード検証による転送スロット詰まりを修正しました。",
          "行政境界の高速切替時に発生していた非同期上書きと曖昧なエラー表示を修正し、ローカライズされた正確な原因を表示するようにしました。",
          "アシスタント分割地図の解析領域同期、承認ラベル、継続タイマー、タイトルバー件数、および狭い幅で長いファイル名がプレビューボタンと重なる問題を修正しました。",
          "SWOT の日付変更線フィルタリング、Sentinel-1 Burst 随伴軌道範囲、プロキシ更新タイムアウト、3D 地球ズーム安定性を修正しました。",
        ],
      },
      {
        category: "features",
        items: [
          "升级为 AI-Native 遥感科研工作台：推出多工作区（项目即工作区）、科研检索决策轴与澄清门、可编辑 Python/GEE Code Runner，并扩充至 35 套内置开放科研技能（新增 6 套洁净室地学技能）。",
          "推出 InSAR 处理工作台 Beta（ASF HyP3 云端干涉 + 本地 MintPy 时序反演五步闭环），内置 6 类典型形变场景预设与物理红线、InSAR 诊断助手、Sentinel-1 ANX 同步预检、缠绕相位三元组闭合差 QC 与一键 QGIS 工程导出。",
          "升级多源统一科研地图：支持多源结果标签条与同屏叠显（活跃源实线保升降轨语义、背景源虚线不冲突），新增 6 套免密钥科研底图、天地图全球境界（ibo_w）与 19 套 Crameri v8.0.1 语义配色体系。",
          "打通开放科研生态与本机互联：主程序内置零配置 5 客户端 MCP 桥接与 4 家本机 ACP 代理接入，新增开放科研一键下载、PROV-O/STAC 血缘导出、一键脱敏诊断包、科研风 SVG 使用统计仪表盘与离线分享卡。",
        ],
        itemsEn: [
          "Upgraded to an AI-Native EO research workbench with multi-workspace projects, scientific retrieval decision axes and clarification gates, an editable Python/GEE Code Runner, and 35 built-in open skills (including 6 new clean-room scientific skills).",
          "Launched the InSAR Processing Workbench Beta (cloud ASF HyP3 + local MintPy five-step closed loop) with 6 study-area presets and physical redlines, an InSAR diagnostic assistant, Sentinel-1 ANX burst-sync preflight, wrapped phase triplet closure QC, and one-click QGIS export.",
          "Upgraded the unified scientific map with a multi-source capsule bar and simultaneous overlays (solid native orbit colors for active scenes, non-colliding dashed overlays for background batches), 6 keyless scientific basemaps, Tianditu global boundaries (ibo_w), and 19 Crameri v8.0.1 semantic colormaps.",
          "Opened local and research ecosystem connectivity with a zero-config 5-client bundled MCP bridge and 4 local ACP agents, plus 1-click Open Science download, PROV-O/STAC lineage export, scrubbed diagnostics bundles, and a quiet SVG usage analytics dashboard with offline share cards.",
        ],
        itemsJa: [
          "マルチワークスペース、科学検索の意思決定軸と明確化ゲート、編集可能な Python/GEE Code Runner、35 種の内蔵オープンスキル（新規クリーンルーム科学スキル 6 種を含む）を備えた AI-Native リモートセンシング研究ワークベンチへ刷新しました。",
          "InSAR 処理ワークベンチ Beta（ASF HyP3 クラウド干渉＋ローカル MintPy 時系列解析の 5 ステップ閉ループ）を追加し、6 種の典型変動プリセットと物理レッドライン、InSAR 診断アシスタント、Sentinel-1 ANX 同期事前検証、位相トリプレット閉合差 QC、ワンクリック QGIS 出力に対応しました。",
          "マルチソース結果タブと同時オーバーレイ（アクティブソースは軌道色実線、背景バッチは衝突しない破線）、API キー不要の 6 種の科学ベースマップ、天地図国境レイヤー（ibo_w）、19 種の Crameri v8.0.1 カラーマップを追加しました。",
          "ゼロ設定の 5 クライアント対応内蔵 MCP ブリッジと 4 種のローカル ACP エージェント連携、オープンサイエンスワンクリック取得、PROV-O/STAC 系譜エクスポート、匿名化診断バンドル、SVG 利用統計ダッシュボードとオフライン共有カードを追加しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "新增 0-LLM 本地状态快通道及新增 6 项（累计 48 项）结构化错误处方，查询任务队列、服务与账号状态无需消耗模型 Token 即可毫秒响应。",
          "重构 COMET-LiCSAR 渠道：默认走智能分流系统代理、6 并发并行拉取、支持子产品筛选与无边框快视，并保持 Frame ID 完整展示。",
          "收敛极简顶栏并解除非 GEE 图层卷帘对比限制（支持本地栅格、DEM 与 Python 产物），优化原生 WGS84 DEM 选项、下载/转换分阶段提示与可取消运行时安装弹窗。",
        ],
        itemsEn: [
          "Added a 0-LLM local status fast-path and 6 new (48 total) structured error prescriptions so read-only task queue, service, and account status queries respond instantly without model token usage.",
          "Rebuilt the COMET-LiCSAR channel with Smart Split system-proxy defaults, 6-worker parallel fetches, product subtype filtering, borderless quicklooks, and untruncated Frame ID cards.",
          "Streamlined the minimal topbar, unlocked L/R map swipe for non-GEE layers (local rasters, DEMs, and Python outputs), and refined native WGS84 DEM guards, split download/convert phases, and cancelable runtime installation.",
        ],
        itemsJa: [
          "0-LLM ローカル状態ファストパスと新規 6 種（累計 48 種）の構造化エラー処方を追加し、タスクキュー・サービス・アカウント状態の参照をトークン消費なしで即座に応答できるようにしました。",
          "COMET-LiCSAR を刷新し、スマート分割時のシステムプロキシ既定化、6 並列取得、サブプロダクト絞り込み、枠なしクイックルック、Frame ID 完全表示に対応しました。",
          "ミニマルなトップバーへ整理し、非 GEE レイヤー（ローカルラスター・DEM・Python 成果）の左右スワイプ比較を解放するとともに、WGS84 DEM ガード、ダウンロード／変換フェーズ分離、キャンセル可能なランタイム導入を改善しました。",
        ],
      },
    ],
  },
  {
    version: "0.1.5",
    date: "2026-12-28",
    title: "EOStage v0.1.5 正式版",
    titleEn: "EOStage v0.1.5",
    titleJa: "EOStage v0.1.5",
    sections: [
      {
        category: "fixes",
        items: [
          "修复自动更新在代理环境下的响应头超时、镜像切换计时未重置与异常文案不清的问题，补充可复制的 GitHub/GitCode 发布页链接与冷启动新版本提醒弹窗。",
          "中国行政区搜索优先使用内置离线地名库，补充中文输入法组词态防护、数据库降级与边界服务三语错误提示，并补齐桌面端 dialog:allow-message 权限。",
          "修复 2D 模式下矩形/多边形大圆弧形加密畸变，3D 地球下矩形东西边改沿等纬线加密以保持标准经纬矩形。",
          "修复分景完成导致任务版本前移时误报「分景明细刷新失败」的问题，并实现下载占位卡片到真实任务的零闪烁原子交接。",
          "修复凭据设置失焦自动保存吞掉首次点击的问题，支持输入后一键「登录」（原子保存并验证），并统一 CDSE、Earthdata、Bhoonidhi 与 USGS 主按钮为「登录」。",
          "修复下载目录记忆在异步回滚时可能覆盖用户最新选择的问题，并避免地图左下角宽中文图例标签被裁切。",
        ],
        itemsEn: [
          "Fixed auto-updater response-header timeouts under proxies, mirror failover timer resets, and unclear error messages, adding copyable GitHub/GitCode release links and a cold-start update toast.",
          "Consulted the bundled China gazetteer before opening the task store, added IME composition guards, localized boundary and newer-schema store errors, and added dialog:allow-message ACL.",
          "Fixed great-circle bowing in 2D Mercator rectangles/polygons and densified 3D globe rectangle east-west edges along constant-latitude parallels.",
          "Fixed spurious scene-detail refresh failure banners on monotonic revision advances and enabled zero-flicker atomic handoff from placeholder cards to real task rows.",
          "Fixed the blur auto-save race that swallowed the first click on account panels so clicking once saves and verifies atomically, unifying CDSE, Earthdata, Bhoonidhi, and USGS buttons to Sign in.",
          "Fixed download-directory persistence rollbacks overwriting newer user selections and prevented wide localized map legend labels from clipping.",
        ],
        itemsJa: [
          "プロキシ環境での自動更新の応答ヘッダータイムアウト、ミラー切替時のタイマー未リセット、エラー文言の分かりにくさを修正し、コピー可能な GitHub/GitCode リリースリンクと起動時の更新通知トーストを追加しました。",
          "中国行政区の検索で内蔵オフライン地名辞書を優先し、IME 変換中ガード、境界サービスおよび新スキーマ DB の多言語エラー表示、dialog:allow-message 権限を追加しました。",
          "2D 平面での大圏曲線による矩形・ポリゴンの歪みを修正し、3D 地球では矩形の東西辺を等緯度線に沿って細分化するようにしました。",
          "シーン完了によるリビジョン進行時の誤った「詳細更新失敗」バナーを解消し、仮カードから実タスク行へのちらつきゼロ切り替えを実装しました。",
          "認証設定のフォーカス外れ自動保存が初回クリックを吸収する問題を修正し、1 クリックで保存と検証を連続実行できるよう改善するとともに、CDSE・Earthdata・Bhoonidhi・USGS の主ボタンを「ログイン」に統一しました。",
          "ダウンロード先記憶の非同期ロールバックが新しい選択を上書きする問題と、地図左下の長い凡例ラベルが切れる問題を修正しました。",
        ],
      },
      {
        category: "features",
        items: [
          "为 Sentinel-1 SLC-BURST 多轨混选新增警告横幅、分轨 SBAS 公共 Burst 栈摘要、快捷单轨筛选胶囊与默认分轨子目录输出（如 T062_DESC/），保持单一批次任务不拆分。",
          "折叠收敛单 Burst 重构 .SAFE 提示，新增可选的 ASF 相邻 Burst 实时查询（用于 ESD 精密配准）并预览补全期数、方向、Burst ID 与估算体积。",
          "扩展配套 DEM、GACOS 与精密轨道规划范围以覆盖最终重构 .SAFE 栈（含 ASF 补全邻近 Burst 及跨反日界线区域）的空间与时间并集。",
        ],
        itemsEn: [
          "Added Sentinel-1 SLC-BURST multi-track mix warnings, per-track SBAS common burst stack summaries, quick single-track filter pills, and default per-track subfolder output (e.g., T062_DESC/) without splitting batch jobs.",
          "Collapsed the single-burst .SAFE reconstruction notice and added opt-in live ASF adjacent-burst lookup for ESD coregistration with epoch, direction, burst ID, and size previews.",
          "Expanded companion DEM, GACOS, and precise-orbit planning envelopes to cover the full spatial/temporal union of the reconstructed .SAFE stack, including ASF-added ESD neighbors and antimeridian-wrapped AOIs.",
        ],
        itemsJa: [
          "Sentinel-1 SLC-BURST の複数軌道混在時に警告バナー、軌道別 SBAS 共通バースト要約、単一軌道フィルタ、既定の軌道別サブフォルダ出力（例: T062_DESC/）を追加し、バッチジョブは分割せず維持します。",
          "単一バースト .SAFE 再構成通知を折りたたんで整理し、ESD 精密位置合わせ向けに ASF 隣接バーストのオプトイン取得（期数・方向・Burst ID・容量プレビュー付き）を追加しました。",
          "再構成後 .SAFE スタック全体（ASF 追加の ESD 隣接バーストおよび日付変更線跨ぎ AOI を含む）の時空間和集合を覆うよう DEM・GACOS・精密軌道の計画範囲を拡張しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "解耦下载网络并发槽与磁盘校验/合并/哈希尾阶段（含 NISAR 子集下载），缓解多景批量下载尾部速度骤降为 0 的停顿。",
          "统一移除所有任务类型标题中的冗余 (N个产品) 后缀（含历史任务），并去重标题与右侧产品徽章的重复词条。",
          "升级智能体模型选择器为顶部对齐的双卡片渠道切换布局（零跳动高度、宽屏悬停/点击展开、返回操作与 6px 可见滚动条）。",
          "研究区边界升级为纯白主线配深炭灰底衬描边并同步更新图例色点，统一青色 XYZ 瓦片覆盖范围样式与紧凑图例标签。",
        ],
        itemsEn: [
          "Decoupled download network slots from the disk merge/verify/hash/promote tail phase (including NISAR subset transfers) to reduce end-of-file speed drops to 0.",
          "Removed redundant (N products) suffixes from all task card titles (including historical tasks) and deduplicated tokens shared with the product pill.",
          "Upgraded the assistant model picker to a top-aligned dual-card provider switching layout with zero-jump stability, wide-screen hover/click expansion, a Back control, and a visible 6px scrollbar.",
          "Upgraded AOI outlines to pure white over deep charcoal casing with synced legend swatches, and unified the cyan XYZ tile coverage extent style with a compact legend.",
        ],
        itemsJa: [
          "ダウンロードのネットワーク枠とディスク検証・結合・ハッシュ処理（NISAR サブセット含む）を切り離し、末尾での速度 0 停滞を緩和しました。",
          "すべてのタスクカードタイトルから冗長な件数サフィックスを削除（過去タスク含む）し、右側の製品バッジと重複する語句を整理しました。",
          "アシスタントのモデル選択を上揃えのデュアルカード切替レイアウトに刷新し、高さの揺れ解消、ワイド画面でのホバー/クリック展開、戻る操作、6px の視認しやすいスクロールバーを備えました。",
          "解析領域アウトラインを白線と濃炭色の縁取りに強化して凡例色点を同期し、XYZ タイル範囲を統一シアン表示とコンパクトな凡例に整えました。",
        ],
      },
    ],
  },
  {
    version: "0.1.4",
    date: "2026-12-24",
    title: "EOStage v0.1.4 正式版",
    titleEn: "EOStage v0.1.4",
    titleJa: "EOStage v0.1.4",
    sections: [
      {
        category: "fixes",
        items: [
          "修复智能体发起 NISAR 裁剪确认时误报方案过期、研究区未带入工具以及分页结果缺少轨道与帧信息的问题。",
          "修复从智能体同步到地图工作台时数据源被误重置、非 Sentinel-1 景误显示精密轨道徽章以及隐藏地图切换时定位偏移的问题。",
          "修复复杂行政区边界被误判、定位地图残留矩形预览框，以及 3D 地球切回 2D 视图未自动回正北方向的问题。",
          "修复 Windows 自动更新在代理、DNS、IPv6 或文件占用场景下的失败问题，并恢复更新进度显示与伴随精密轨道任务级联取消。",
          "修复 Sentinel-1 Burst 批量下载中的局部复用、暂停继续、分页筛选及超时恢复问题。",
        ],
        itemsEn: [
          "Fixed assistant NISAR subset confirmation cards expiring prematurely, study areas failing to carry into tools, and missing track/frame metadata in paged results.",
          "Fixed syncing from the assistant to the Map Workbench resetting datasets unexpectedly, non-Sentinel-1 scenes showing precise-orbit badges, and hidden maps misfitting after switching back.",
          "Fixed complex administrative boundary parsing, lingering locate-map rectangle overlays, and 3D-to-2D view switches not resetting to north-up.",
          "Fixed Windows auto-update failures under proxy, DNS, IPv6, and locked-file conditions, restored live update progress display, and cascaded cancellations to linked precise-orbit tasks.",
          "Fixed Sentinel-1 Burst batch local reuse, pause/resume, partial-page paging, filtering, and timeout recovery issues.",
        ],
        itemsJa: [
          "アシスタントの NISAR 切り出し確認カードが早期に期限切れになる問題、解析領域がツールに引き継がれない問題、ページ結果に軌道・フレーム情報が欠落する問題を修正しました。",
          "アシスタントから地図ワークベンチへの同期時にデータソースが誤ってリセットされる問題、非 Sentinel-1 シーンに精密軌道バッジが表示される問題、非表示地図の表示切替時に位置合わせがずれる問題を修正しました。",
          "複雑な行政境界の解析不具合、位置特定時の矩形プレビュー残存、3D 地球から 2D へ戻る際に北上が自動復元されない問題を修正しました。",
          "Windows 自動更新でのプロキシ・DNS・IPv6・ファイルロック時の失敗を修正し、進捗表示と関連精密軌道タスクの連動キャンセルを復元しました。",
          "Sentinel-1 Burst 一括ダウンロードでのローカル再利用、一時停止・再開、ページング、絞り込み、タイムアウト復旧を修正しました。",
        ],
      },
      {
        category: "features",
        items: [
          "新增 SWOT L2 陆地水文产品检索、校验下载与快速地图叠加，并支持 NASA NISAR L 波段已验证官方产品集合与升降轨筛选去重。",
          "为工作台与智能体新增独立的本地 Sentinel-1 Burst 转 ESA .SAFE 重构工具。",
          "增强 GEE 云端计算体验，支持去云掩膜、传感器定标、工作区隔离与卷帘对比、科学配方执行及可复现脚本生成。",
          "新增网络场景预设、第 10 个公共开放数据渠道、一键代理重试与上游故障脱敏诊断。",
        ],
        itemsEn: [
          "Added SWOT L2 terrestrial hydrology search, verified download, and quick map overlay, plus NASA NISAR L-band Validated collection support with orbit filtering and deduplication.",
          "Added a standalone local Sentinel-1 Burst to ESA .SAFE reconstruction tool for both the workbench and assistant.",
          "Expanded GEE cloud workflows with pixel cloud masking, sensor calibration, isolated split-map layers and swipe comparison, scientific recipes, and reproducible script generation.",
          "Added network scene presets, a 10th public data channel, one-click proxy retry, and sanitized upstream failure diagnostics.",
        ],
        itemsJa: [
          "SWOT L2 陸域水文プロダクトの検索・検証ダウンロード・地図オーバーレイに対応し、NASA NISAR L バンド検証済みコレクションと軌道フィルタ・重複排除を追加しました。",
          "ワークベンチとアシスタントの両方にローカル Sentinel-1 Burst から ESA .SAFE への再構成ツールを追加しました。",
          "GEE クラウド解析を強化し、雲マスク、センサ校正、ワークスペース分離・スワイプ比較、科学レシピ、再現可能スクリプト生成に対応しました。",
          "ネットワークプリセット、10 番目のパブリックデータチャネル、ワンクリックプロキシ再試行、上流障害の安全な診断を追加しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "显著加速 NISAR 在线裁剪传输与外置盘写入、Sentinel-1 整景批量下载，以及本地扫描、SAFE 组装和栅格预览速度。",
          "优化应用启动与任务恢复响应，并通过虚拟化列表与流式增量渲染大幅提升大结果集与长对话的流畅度。",
          "统一地图工作台与智能体结果列表的平铺、同幅、同轨归组体验，新增 3D 按需指北针与内联结构化提问卡片，并打磨「关于 EOStage」弹窗细节。",
        ],
        itemsEn: [
          "Accelerated NISAR online subset transfers and external-drive writes, full-scene Sentinel-1 downloads, local scanning, SAFE assembly, and raster previews.",
          "Improved startup and task-restore responsiveness, and made large result lists and long streaming assistant chats noticeably smoother.",
          "Unified Flat, Frame, and Track result grouping across the Map Workbench and assistant, added a conditional 3D compass and inline structured question cards, and polished the About EOStage dialog.",
        ],
        itemsJa: [
          "NISAR オンライン切り出し転送と外付けドライブ書き込み、Sentinel-1 フルシーンダウンロード、ローカル走査、SAFE 再構成、ラスタープレビューを高速化しました。",
          "起動とタスク復元の応答性を改善し、大量の検索結果や長文ストリーミング応答をより滑らかにしました。",
          "地図ワークベンチとアシスタントの結果グループ化（フラット・同フレーム・同軌道）を統一し、条件付き 3D コンパス、インライン質問カード、「EOStage について」ダイアログの細部を改善しました。",
        ],
      },
    ],
  },
  {
    version: "0.1.3",
    date: "2026-12-22",
    title: "EOStage v0.1.3 正式版",
    titleEn: "EOStage v0.1.3",
    sections: [
      {
        category: "fixes",
        items: [
          "修复点击打开文件夹、暂停、继续、取消或创建下载任务时的界面卡顿，以及「正在创建下载任务」卡片偶发长期转圈不消失的问题。",
          "修复地图 3D 地球与桌面端底图预览加载失败、跨极地影像在 2D 模式下变形，以及一般影像范围框残留青色遮挡与预览提示条出现多余关闭按钮的问题。",
          "修复智能体在暂停或停止后计时器继续走动、长时间思考被误判超时中断，以及取消对话时正在运行的工具未同步停止的问题。",
          "修复批量下载 ASF Sentinel-1 Burst 时因偶发波动导致整批任务自动暂停、切换界面时分景明细与账号状态闪烁，以及 Windows 覆盖升级后无法顺畅启动的问题。",
          "修复 CDSE 与 USGS 检索或下载遇到服务端限流及临时故障时的错误分类与重试恢复问题。",
        ],
        itemsEn: [
          "Fixed UI freezes when opening folders, pausing, resuming, canceling, or creating download tasks, and eliminated stuck \"Creating download task\" spinner cards.",
          "Fixed 3D globe and desktop map preview load failures, polar-crossing footprint distortion in 2D view, unwanted cyan fill on footprints, and the redundant close button on the map preview pill.",
          "Fixed assistant timers continuing to tick after pause or stop, long reasoning runs timing out prematurely, and active tool calls not canceling when stopping a run.",
          "Fixed isolated hiccups auto-pausing entire ASF Sentinel-1 Burst batches, flickering scene details and account status badges on tab switches, and Windows in-place upgrades failing to relaunch cleanly.",
          "Improved CDSE and USGS error handling and retry recovery for server rate limits and transient failures.",
        ],
      },
      {
        category: "features",
        items: [
          "新增 Sentinel-1 SLC-BURST 一键重构为标准 ESA SAFE 目录，支持跨帧连续拼接、SBAS 公共 Burst 对齐与 TOPS ESD 相邻 Burst 自动补全。",
          "地图工作台与智能体分屏地图全面统一升级至新一代 2D/3D 一体化引擎，支持原地无缝切换 2D 与 3D 视图并保持视角与图层状态。",
          "检索结果栏新增同轨归组（覆盖 SAR 与 Landsat / Sentinel-2 等瓦片光学影像），并支持按组控制地图范围显隐与单独聚焦。",
          "应用内更新新增 GitCode 与 GitHub 双源镜像及免限频检测，单源异常时自动切换备用源并实时显示下载速率与来源。",
          "新增 macOS Apple Silicon 自包含 Native GIS 运行时按需安装与校验能力，开箱即可完成本地栅格、矢量与高程基准转换。",
        ],
        itemsEn: [
          "Added Sentinel-1 SLC-BURST to ESA SAFE reconstruction with cross-frame continuity planning, SBAS common-burst alignment, and automatic TOPS ESD adjacent-burst completion.",
          "Unified the 2D/3D map workbench and assistant split map onto a single 2D/3D map engine for seamless in-place 2D/3D switching while preserving camera and layer state.",
          "Added same-track grouping for SAR and tiled optical imagery (Landsat and Sentinel-2) along with per-group map footprint visibility toggles and solo focus.",
          "Added dual-source GitCode and GitHub release mirroring with rate-limit-free update checks, automatic mirror failover, and live transfer speed display.",
          "Added a self-contained on-demand macOS Apple Silicon Native GIS runtime installer with strict verification for local raster, vector, and vertical datum workflows.",
        ],
      },
      {
        category: "improvements",
        items: [
          "全面升级智能体对话体验：推理过程与工具步骤收敛为单一可折叠工作过程树，网页引用精简为单行折叠来源清单，联网搜索设置更简洁，且智能体分屏地图的 GEE 云端图层与卷帘对比与手动工作台完全隔离。",
          "显著提升 ASF Sentinel-1 Burst 多分段并发下载与 202 预热速度，并大幅加快 500 景以上大批量下载确认弹窗的打开速度。",
          "检索结果栏改为固定双行工具栏，平铺、同幅、同轨与全部折叠按钮位置稳定不跳动。",
        ],
        itemsEn: [
          "Upgraded the assistant workspace with a single collapsible work-process tree, a compact collapsible web-source pill, streamlined web search settings, and full GEE cloud layer and swipe isolation in the assistant split map.",
          "Accelerated ASF Sentinel-1 Burst downloads via multi-segment transfers and lookahead prewarming, and made 500+ scene batch download confirmation dialogs open instantaneously.",
          "Pinned the results toolbar to a fixed two-row layout so Flat, Frame, Track, and Collapse/Expand controls stay steady when switching modes.",
        ],
      },
    ],
  },
  {
    version: "0.1.2",
    date: "2026-12-20",
    title: "EOStage v0.1.2 正式版",
    titleEn: "EOStage v0.1.2",
    titleJa: "EOStage v0.1.2",
    sections: [
      {
        category: "fixes",
        items: [
          "修复 NISAR 与 Bhoonidhi 在外置盘裁剪、会话中断和续传进度方面的异常，以及切换数据源后检索结果丢失或提交误报失败的问题。",
          "修复更新弹窗卡顿、大批量及网络盘下载卡住、关闭窗口偏慢，以及 Sentinel-1 Burst 轨道与 GACOS 缺失、子项顺序跳动、取消反馈延迟和重复顶点矢量导入失败的问题。",
        ],
        itemsEn: [
          "Fixed NISAR and Bhoonidhi cropping, session, and resume progress issues, along with lost search results across source switches and false submission errors.",
          "Fixed update dialog stalls, large-batch and network-drive download hangs, slow window exit, missing Sentinel-1 Burst orbit and GACOS support, jumping download rows, delayed cancel feedback, and duplicate-vertex vector imports.",
        ],
        itemsJa: [
          "NISAR・Bhoonidhi の切り出しやセッション中断、再開時の進捗不具合、およびデータソース切替後の検索結果消失や送信時の誤エラーを修正しました。",
          "更新ダイアログの停止、大量・ネットワークドライブ保存時の停止、終了遅延、Sentinel-1 Burst の精密軌道・GACOS 未対応、ダウンロード行の並び替え、キャンセル反応の遅れ、重複頂点ベクターの読み込み失敗を修正しました。",
        ],
      },
      {
        category: "features",
        items: [
          "新增本地栅格与矢量文件拖拽加载，可直接添加到地图图层、设为研究区，或作为对话中的参考卡片。",
          "新增 NISAR 同轨多景拼接与无缝镶嵌，支持自动后台检查更新，下载中心同步展示拼接标识与更清晰的任务详情。",
        ],
        itemsEn: [
          "Added local raster and vector drag-and-drop to load map layers, bind study areas, or attach reference cards in chat.",
          "Added NISAR cross-frame concatenation and seamless mosaic with automatic background update checks, plus stitch icons and clearer task details in the Download Center.",
        ],
        itemsJa: [
          "ローカルのラスター・ベクターファイルのドラッグ＆ドロップに対応し、地図レイヤー追加、解析領域設定、チャット参照カードへの添付ができるようになりました。",
          "NISAR の複数フレーム連結・シームレスモザイクと自動更新チェックに対応し、ダウンロードセンターに連結アイコンと分かりやすいタスク詳細を追加しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "支持中国行政区本地秒级地名检索，提升复杂研究区检索稳定性；下载中心打开与切换更迅速，并可记忆上次下载文件夹及一键恢复默认。",
        ],
        itemsEn: [
          "Added instant place-name search for Chinese administrative regions and improved search reliability and accuracy for complex study areas, made the Download Center load instantly, and remembered your last download folder with one-click reset to default.",
        ],
        itemsJa: [
          "中国行政区のローカル即時地名検索と複雑な解析領域での検索安定性・精度を向上し、ダウンロードセンターの表示と切替を高速化するとともに、前回のダウンロード先を記憶してワンクリックで既定に戻せるようにしました。",
        ],
      },
    ],
  },
  {
    version: "0.1.1",
    date: "2026-12-17",
    title: "EOStage v0.1.1 正式版",
    titleEn: "EOStage v0.1.1",
    titleJa: "EOStage v0.1.1",
    sections: [
      {
        category: "fixes",
        items: [
          "修复批量检索分页截断、限流重试断流、下载 100% 落盘卡顿、非 RSLC 批量裁剪提交与 macOS/Windows exFAT 磁盘兼容问题。",
          "修复首次启动引导页底图黑屏、3D 地球缩放自动回正北方向与整数经纬度研究区边界提交失败的问题。",
          "修复下载确认弹窗输入法回车误触发提交及任务创建失败缺少重试入口的问题。",
        ],
        itemsEn: [
          "Fixed batch search pagination truncation, rate-limit retry drops, 100% completion stalls, non-RSLC batch subset submission, and macOS/Windows exFAT drive compatibility.",
          "Fixed the first-run onboarding mosaic black screen, unintended 3D globe bearing snap-to-north on zoom, and integer-degree AOI boundary submission errors.",
          "Fixed accidental Enter submission during IME input in download confirmation and added retry support when task creation fails.",
        ],
        itemsJa: [
          "一括検索のページング欠落、レート制限リトライ時の切断、100%完了時の停止、非 RSLC 一括切り出し送信、および macOS/Windows exFAT ドライブの互換性を修正しました。",
          "初回オンボーディング画面の黒画面、3D 地球ズーム時に方位が自動で北へ戻る問題、および整数度の解析対象領域送信エラーを修正しました。",
          "ダウンロード確認画面での入力変換確定時の誤送信を防止し、タスク作成失敗時の再試行に対応しました。",
        ],
      },
      {
        category: "features",
        items: [
          "全面支持 NISAR L/S 双波段全部 16 类官方产品在线空间裁剪，提供跨次断点续传缓存与最高 16 GiB 大范围双极化流式输出，显著减少下载体积并兼容常用 InSAR 与遥感处理工具。",
          "智能体新增受控网页搜索与网页读取能力，支持自有密钥配置、来源引用展示与网页内容安全确认。",
          "地图工作台新增 2D/3D 地球视图切换、多格式矢量拖放导入与本地 GIS 图层管理，智能体支持本地文件扫描与多格式结果导出。",
        ],
        itemsEn: [
          "Added online spatial subsetting across all 16 official NISAR L/S-band product types with cross-attempt resumable caching and up to 16 GiB streaming output for large or dual-pol AOIs, reducing transfer size while remaining compatible with common InSAR and remote-sensing tools.",
          "Added controlled web search and page fetch for the assistant with custom API key support, source citations, and web content safety confirmation.",
          "Added 2D/3D globe view switching, multi-format vector drag-and-drop import, and local GIS layer management, plus safe local file scanning and multi-format export in the assistant.",
        ],
        itemsJa: [
          "NISAR L/S 両バンドの全 16 種類の公式プロダクトでオンライン空間切り出しに対応し、再試行をまたぐレジュームキャッシュと最大 16 GiB の大規模領域ストリーミング出力をサポートして転送量を抑えつつ主要 InSAR・リモートセンシングツールとの互換性を確保しました。",
          "アシスタントに制御された Web 検索・ページ取得を追加し、独自 API キー設定、出典表示、Web コンテンツ安全性確認に対応しました。",
          "2D/3D 地球ビュー切り替え、ベクタドラッグ＆ドロップ読込、ローカル GIS レイヤー管理を追加し、安全なローカルファイル参照と各種エクスポートに対応しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "统一任务中心 NISAR 分类与全品类科学参数卡片摘要，支持在详情中一键复制真实交付文件路径与直接导出 CSV 清单。",
          "新增分渠道网络代理路由（默认直连，GEE 与 Bhoonidhi 默认走系统代理）及一体式连通性检测，并加入下载流停滞保护（卡顿立即归零并规范结算批次状态）。",
          "优化 3D 地球独立缩放手感，完善模型选择器交互与对话模型独立记忆，升级昼夜双主题视觉层次。",
        ],
        itemsEn: [
          "Unified NISAR grouping and cross-category scientific parameter card summaries in the Download Center, with concrete file path copy and direct task-folder CSV manifest export.",
          "Added per-channel proxy routing (direct by default, system proxy for GEE and Bhoonidhi) with unified connectivity probing and download stall protection (instant 0 B/s reset and canonical batch settlement).",
          "Tuned independent 3D globe zoom feel, improved model picker layout and per-chat model memory, and upgraded light and dark visual contrast.",
        ],
        itemsJa: [
          "ダウンロードセンターの NISAR 分類と全カテゴリ共通の科学パラメータカード要約を統一し、詳細画面での実ファイルパス一括コピーと CSV マニフェスト直接書き出しに対応しました。",
          "データチャネル別のプロキシ設定（通常は直接接続、GEE と Bhoonidhi はシステムプロキシを既定）と統合接続テストを追加し、ダウンロード停滞保護（0 B/s 即時リセットとバッチ完了処理）を強化しました。",
          "3D 地球の独立ズーム操作感、モデル選択の操作性と会話ごとのモデル記憶、ライト・ダーク両テーマの視認性を向上しました。",
        ],
      },
    ],
  },
  {
    version: "0.1.0-beta.1",
    date: "2026-12-03",
    title: "EOStage Beta 功能概览",
    highlights: [
      "地图工作台支持 Sentinel-1/2、Landsat、NISAR、DEM 等多源遥感影像检索、行政区边界定位与底图预览。",
      "支持多数据源统一结果清单、同幅归组、筛选排序与断点续传下载管理。",
      "内置智能体工作台支持多轮对话、思考时间线、研究区边界识别与独立会话空间隔离。",
      "支持主流模型 API 与免 Key 浏览器授权登录，并支持本地共享组件检测与工作区路径自定义。",
    ],
  },
];

export interface ResolvedReleaseChangelogSection {
  category: ReleaseChangelogCategoryKey;
  items: readonly string[];
}

export function resolveReleaseEntryTitle(
  entry: ReleaseChangelogEntry,
  locale: Locale = "zh-CN",
): string {
  if (locale === "en" && entry.titleEn) return entry.titleEn;
  if (locale === "ja" && entry.titleJa) return entry.titleJa;
  return entry.title;
}

export function resolveReleaseEntrySections(
  entry: ReleaseChangelogEntry,
  locale: Locale = "zh-CN",
): ResolvedReleaseChangelogSection[] {
  if (!entry.sections || entry.sections.length === 0) return [];
  const byCategory = new Map<ReleaseChangelogCategoryKey, ReleaseChangelogSection>();
  for (const section of entry.sections) {
    byCategory.set(section.category, section);
  }
  const ordered: ResolvedReleaseChangelogSection[] = [];
  for (const category of RELEASE_CHANGELOG_CATEGORY_ORDER) {
    const section = byCategory.get(category);
    if (!section) continue;
    const items =
      locale === "en"
        ? section.itemsEn ?? section.items
        : locale === "ja"
          ? section.itemsJa ?? section.items
          : section.items;
    if (items.length > 0) {
      ordered.push({ category, items });
    }
  }
  return ordered;
}

export function getLatestReleaseVersion(): string {
  return RELEASE_CHANGELOG_ENTRIES[0]?.version ?? "0.1.0-beta.1";
}

function getDefaultStorage(): SimpleStorage | null {
  try {
    return typeof window !== "undefined" && window.localStorage ? window.localStorage : null;
  } catch {
    return null;
  }
}

export function readLastSeenReleaseVersion(storage?: SimpleStorage | null): string | null {
  const s = storage ?? getDefaultStorage();
  if (!s) return null;
  try {
    const val = s.getItem(RELEASE_CHANGELOG_STORAGE_KEY);
    return val && val.trim() ? val.trim() : null;
  } catch {
    return null;
  }
}

export function hasUnreadReleaseNotice(storage?: SimpleStorage | null): boolean {
  const seen = readLastSeenReleaseVersion(storage);
  return seen !== getLatestReleaseVersion();
}

const changelogListeners = new Set<() => void>();

export function subscribeReleaseChangelog(cb: () => void): () => void {
  changelogListeners.add(cb);
  return () => {
    changelogListeners.delete(cb);
  };
}

export function markReleaseChangelogSeen(storage?: SimpleStorage | null): void {
  const s = storage ?? getDefaultStorage();
  if (!s) return;
  try {
    s.setItem(RELEASE_CHANGELOG_STORAGE_KEY, getLatestReleaseVersion());
    for (const cb of changelogListeners) cb();
  } catch {
    // Ignore quota or restricted storage errors
  }
}
