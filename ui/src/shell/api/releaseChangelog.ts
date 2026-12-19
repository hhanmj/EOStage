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
    date: "2026-12-19",
    title: "EOStage v0.1.2 正式版",
    titleEn: "EOStage v0.1.2",
    titleJa: "EOStage v0.1.2",
    sections: [
      {
        category: "fixes",
        items: [
          "修复复杂或高顶点研究区在部分数据源检索失败的问题，以及切换数据源或重新检索后仍残留过期结果提示的问题。",
          "修复 NISAR 裁剪任务提交时误报无法调度，以及部分双频与单极化规划校验误判失败的问题。",
          "修复应用更新在网络受限时的回退检查失败，并优化 Windows 安装更新时的自动退出衔接体验。",
        ],
        itemsEn: [
          "Fixed search failures for complex or high-vertex study areas across providers, and cleared stale result banners after fresh searches or source switches.",
          "Fixed false not-schedulable errors when submitting NISAR subset tasks and false validation failures on certain dual-frequency or single-polarization plans.",
          "Fixed network fallback failures during app update checks and improved Windows automatic exit handoff when launching updates.",
        ],
        itemsJa: [
          "複雑または頂点数の多い対象領域で一部データソースの検索に失敗する問題と、検索更新・データソース切替後に古い結果バナーが残る問題を修正しました。",
          "NISAR 切り出しタスク送信時の誤ったスケジュール不可エラーと、一部デュアル周波数・単一偏波プランの検証誤判定を修正しました。",
          "アプリ更新チェック時のネットワークフォールバック失敗を修正し、Windows 更新インストール時の自動終了連携を改善しました。",
        ],
      },
      {
        category: "features",
        items: [
          "新增 NISAR L1 RSLC 同轨相邻多景沿轨拼接裁剪，可合并为单一连续结果并保留完整元数据，失败重试时自动衔接拼接。",
          "新增 NISAR 同轨多景自动归组与 L2 地理编码产品（GSLC、GCOV、GUNW、GOFF）无缝镶嵌输出，优先选取研究区重叠最大的主参考帧并保持相位基准一致。",
          "新增中国行政区本地秒级地名检索，海外行政区边界查询默认走系统代理，提升定位响应速度。",
        ],
        itemsEn: [
          "Added along-track frame concatenation for adjacent NISAR L1 RSLC scenes into a single continuous output with full metadata preserved and automatic retry continuation.",
          "Added automatic NISAR cross-frame grouping and seamless L2 mosaicking (GSLC, GCOV, GUNW, GOFF), selecting the highest AOI-overlap anchor while keeping phase references aligned.",
          "Added instant local place-name search for China administrative divisions and defaulted overseas boundary lookups to the system proxy.",
        ],
        itemsJa: [
          "隣接する NISAR L1 RSLC シーンの軌道方向連結切り出しに対応し、メタデータを完全に保持した単一連続ファイルの出力と再試行時の自動連携を実現しました。",
          "NISAR 同一パス多シーンの自動グループ化と L2 地理参照プロダクト（GSLC、GCOV、GUNW、GOFF）のシームレスモザイク出力を追加し、対象領域との重複が最大の基準フレーム選択と位相基準整合に対応しました。",
          "中国行政区のローカル即時地名検索を追加し、海外行政境界の検索で既定のシステムプロキシ利用に対応しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "自动更新检测默认开启并每 6 小时静默检查一次，失败不会锁定后续检测；消息中心与顶部栏同步展示新版本提示。",
          "全数据源统一采用外接矩形远端检索并在本地执行精确多边形相交筛选，兼顾复杂边界稳定性与结果准确性。",
          "升级双平台并行发布流程，同步产出 Windows 与 macOS 安装包及统一校验摘要。",
        ],
        itemsEn: [
          "Enabled automatic update checks by default on a 6-hour interval without locking cooldown after failures, surfacing new releases in both the Notification Center and top bar.",
          "Unified bounding-box remote queries with exact local polygon filtering across providers for reliable complex-boundary matching.",
          "Upgraded the release workflow to build Windows and macOS installers in parallel with unified checksum verification.",
        ],
        itemsJa: [
          "自動更新チェックを既定で有効化し、6 時間ごとにバックグラウンド確認（失敗時に待機ロックなし）して、通知センターと上部バーの両方に新バージョンを表示します。",
          "全データソースで外接矩形によるリモート検索とローカルでの厳密なポリゴン交差フィルタリングを統一し、複雑な境界の検索安定性と精度を向上しました。",
          "Windows と macOS インストーラーの並列ビルドと統合チェックサム検証に対応したリリースワークフローへ刷新しました。",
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
