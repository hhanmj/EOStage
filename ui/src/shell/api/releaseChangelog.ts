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
