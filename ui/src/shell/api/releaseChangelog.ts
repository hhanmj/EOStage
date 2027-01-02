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
    version: "0.1.5",
    date: "2027-01-02",
    title: "EOStage v0.1.5 正式版",
    titleEn: "EOStage v0.1.5",
    titleJa: "EOStage v0.1.5",
    sections: [
      {
        category: "fixes",
        items: [
          "修复下载瞬时 DNS/代理故障未重试的问题并放行 ASF CloudFront 可信域名；旧版自动/系统代理配置自动迁移为智能分流，并支持局域网/VPN 及 HTTPS/SOCKS 上游代理。",
          "中国行政区搜索优先使用内置离线地名库，补充输入法组词态防护、缓存与新版数据库降级三语提示及零泄露网络错误分类，并补齐消息弹窗权限。",
          "界面显示自动去除 Windows 长路径前缀（\\\\?\\ 与 \\\\?\\UNC\\）并使用原生路径示例；修复高分屏（如 110% DPI）下拉裁切、页面切换异步弹窗竞态及多组 Wayback 合并确认统计。",
          "修复自动更新代理响应头超时与镜像切换计时，补充可复制发布页链接与冷启动更新提醒；修复 2D/3D 矩形几何畸变、分景明细刷新竞态与任务卡片切换闪烁。",
          "修复凭据设置失焦自动保存吞掉首次点击的问题，统一各平台主按钮为「登录」；修复下载目录回滚竞态与左下角图例裁切。",
        ],
        itemsEn: [
          "Retried transient DNS and proxy-bridge download errors, trusted the verified ASF CloudFront host, auto-migrated legacy proxy configs to Smart Split, and supported LAN/VPN plus HTTPS/SOCKS upstream proxies.",
          "Consulted the bundled China gazetteer before opening the task store, added IME composition guards, degraded optional boundary cache/newer-schema errors with zero-leakage transport classification, and added message dialog permission.",
          "Stripped Windows verbatim path prefixes in display text with Windows-native placeholders, fixed fractional-DPI dropdown clipping, hardened route-switch modal guards, and fixed multi-group Wayback confirmation summaries.",
          "Fixed auto-updater proxy timeouts and mirror failover timing with copyable links and a cold-start toast; fixed 2D/3D rectangle geometry, scene-detail refresh races, and download card handoff flicker.",
          "Fixed the blur auto-save race swallowing the first click on account Sign in buttons, fixed download-directory rollback races, and prevented wide legend label clipping.",
        ],
        itemsJa: [
          "一時的な DNS・プロキシ障害の自動再試行と検証済み ASF CloudFront ホストの許可に対応し、旧プロキシ設定をスマート分岐へ自動移行するとともに LAN/VPN および HTTPS/SOCKS プロキシに対応しました。",
          "中国行政区検索で内蔵オフライン地名辞書を優先し、IME 変換中ガード、境界キャッシュ・新スキーマ DB の多言語フォールバック、機密を漏らさない通信エラー分類、メッセージダイアログ権限を追加しました。",
          "表示上の Windows 長大パス接頭辞（\\\\?\\・\\\\?\\UNC\\）を除去して Windows 向け例示に切り替え、110% DPI などのドロップダウン欠け、画面切替時の非同期モーダル競合、複数グループ Wayback 確認集計を修正しました。",
          "自動更新のプロキシタイムアウトとミラー切替タイマーを修正し、コピー可能なリンクと起動時トーストを追加。2D/3D 矩形の歪み、詳細更新競合、仮カード切替時のちらつきも解消しました。",
          "認証設定のフォーカス外れ自動保存が初回クリックを吸収する問題を修正し、主ボタンを「ログイン」に統一。ダウンロード先ロールバック競合と凡例ラベル切れも修正しました。",
        ],
      },
      {
        category: "features",
        items: [
          "新增纯 Rust 50 万瓦片流式 BigTIFF 与统一 10 格式异步底图下载引擎（GeoTIFF/COG/PNG/JPG/ENVI/VRT/ZIP/散列目录/PMTiles/MBTiles），支持断点续传缓存、一键补下缺失瓦片与多层级栅格自动拆单。",
          "新增免密钥 NASA GIBS MODIS/VIIRS 每日影像源、奥维 QuadKey 模板自动转换，以及支持 18 秒限时与取消的 Esri Wayback 实拍日期对比。",
          "仅在导出 COG/ENVI、非 EPSG:3857 投影或 GCJ-02 纠偏时按需提示安装 Native GIS 引擎，默认常用格式无需额外组件即可直接运行。",
          "为 Sentinel-1 SLC-BURST 多轨混选新增警告横幅、分轨 SBAS 摘要、单轨筛选胶囊与默认分轨子目录输出，并新增可选 ASF 相邻 Burst 实时查询及全栈配套数据并集规划。",
        ],
        itemsEn: [
          "Added a pure-Rust 500k-tile streaming BigTIFF writer and unified 10-format async XYZ engine (GeoTIFF, COG, PNG, JPG, ENVI, VRT, ZIP, raw folder, PMTiles, MBTiles) with resumable caching, missing-tile repair, and per-zoom raster splitting.",
          "Added keyless NASA GIBS MODIS/VIIRS daily imagery, Ovital QuadKey template auto-conversion, and bounded Esri Wayback release-vs-capture date comparison (18s deadline with cooperative cancel).",
          "Added selective Native GIS install guidance only for COG/ENVI export, non-EPSG:3857 projection, or GCJ-02 rectification; default formats run natively without it.",
          "Added Sentinel-1 SLC-BURST multi-track safeguards with per-track subfolder output, opt-in live ASF adjacent-burst lookup for ESD, and full-union DEM/GACOS/orbit planning envelopes.",
        ],
        itemsJa: [
          "純 Rust 製 50 万タイル BigTIFF ストリーミング結合と 10 形式統一非同期 XYZ ダウンロードエンジン（GeoTIFF/COG/PNG/JPG/ENVI/VRT/ZIP/フォルダ/PMTiles/MBTiles）を追加し、レジュームキャッシュ、欠損タイル修復、複数ズーム自動分割に対応しました。",
          "キー不要の NASA GIBS MODIS/VIIRS 日次画像、Ovital QuadKey テンプレート自動変換、および 18 秒制限・キャンセル対応の Esri Wayback 撮影日比較を追加しました。",
          "COG/ENVI 出力、非 EPSG:3857 投影、GCJ-02 補正時のみ Native GIS エンジンの導入を案内し、既定形式は追加コンポーネントなしでそのまま実行できます。",
          "Sentinel-1 SLC-BURST の複数軌道混在警告・軌道別サブフォルダ出力・ESD 向け ASF 隣接バースト任意取得・再構成後スタック全体の伴随データ計画範囲を追加しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "底图瓦片任务统一归入「底图瓦片」筛选分类，分离显示真实网络字节与输出文件大小；下拉菜单改为独立顶层弹层并支持 Escape 独立关闭，行政区缓存文案对齐后端 90 天规则。",
          "统一显示 23 个内置底图源（含 22 个在线源）及双行描述选项，优化静态直连下载空态引导与 Wayback 纵向控制栏、ISO 日期标题和年份标签。",
          "解耦下载网络并发槽与磁盘校验尾阶段以缓解尾部速度骤降，移除任务标题冗余件数后缀，升级纯白配深炭灰研究区描边与双卡片模型选择器。",
        ],
        itemsEn: [
          "Grouped XYZ tasks under the Basemap Tiles filter, separated network transfer bytes from delivered size, moved dropdowns to a top-level portal with isolated Escape handling, and aligned boundary cache copy to 90 days.",
          "Derived built-in source counts uniformly (23 built-in, 22 live) with two-line options, and refined static direct-download guidance plus Wayback stacked controls, ISO-date titles, and year labels.",
          "Decoupled network slots from disk verification tails, removed redundant item-count suffixes from task titles, upgraded AOI outlines to white with dark casing, and introduced the dual-card model picker.",
        ],
        itemsJa: [
          "ベースマップタイルタスクを専用フィルタに統合し通信量と出力サイズを分離表示。ドロップダウンを最前面ポータル化して Escape を独立させ、行政区キャッシュ期限表記を 90 日に合わせました。",
          "内蔵ソース件数（23 件・オンライン 22 件）と 2 行説明オプションを統一し、静的直接ダウンロード案内や Wayback 縦積み操作欄・ISO 日付タイトル・年ラベルを改善しました。",
          "ダウンロードのネットワーク枠とディスク検証を分離して末尾停滞を緩和し、タイトルの冗長な件数表記を削除。白線＋濃炭色の領域枠とデュアルカード式モデル選択を導入しました。",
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
