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
          "修复 NISAR L/S 双波段在 ExFAT 外置盘裁剪失败、Bhoonidhi 会话过期中断、限流冷却缺少提示以及暂停续传进度回退的问题。",
          "修复切换数据源或重启后 NISAR 与 GEE 检索结果丢失，以及重新检索后过期提示残留或 RSLC 裁剪提交误报失败的问题。",
          "修复更新弹窗校验卡住、后台下载与跳过此版本无响应、深色模式勾选框对比度不足，以及 Sentinel-1 Burst 伴随精密轨道与 GACOS 缺失的问题。",
          "修复含连续重复顶点的研究区矢量导入失败、切换区域后错误提示残留，以及下载子项顺序跳动、详情刷新闪烁和历史拼接图标缺失的问题。",
          "修复浮动进度卡片取消缺少即时反馈的问题，同步伴随数据勾选偏好，并将显式勾选下载上限提升至 10,000 景且细化校验提示。",
        ],
        itemsEn: [
          "Fixed NISAR L/S dual-band cropping failures on ExFAT external drives, Bhoonidhi session interruptions, missing rate-limit cooldown hints, and resume progress regressions.",
          "Fixed lost NISAR and GEE search results across source switches or restarts, stale result banners, and false RSLC subset creation errors.",
          "Fixed update dialog verification stalls, unresponsive Background Download and Skip Version controls, dark-mode checkbox contrast, and missing companion precise orbit or GACOS support for Sentinel-1 Burst.",
          "Fixed vector study-area import failures with duplicate vertices, stuck spatial-scope error banners, jumping download child rows, flickering detail refreshes, and missing concat/mosaic history icons.",
          "Fixed unresponsive cancel feedback on floating progress cards, unified companion selection preferences, raised explicit selection cap to 10,000 scenes, and clarified validation error messages.",
        ],
        itemsJa: [
          "ExFAT 外付けドライブでの NISAR L/S デュアルバンド切り出し失敗、Bhoonidhi のセッション切れ中断、レート制限待機案内の不足、および一時停止再開時の進捗巻き戻りを修正しました。",
          "データソース切替や再起動後に NISAR・GEE の検索結果が失われる問題、古い結果バナーの残留、および RSLC 切り出し送信時の誤エラーを修正しました。",
          "更新ダイアログの検証停止、バックグラウンドダウンロードやスキップ操作の無応答、ダークモード時のチェックボックス視認性、および Sentinel-1 Burst の精密軌道・GACOS 連携不足を修正しました。",
          "連続重複頂点を含む解析領域ベクターの読み込み失敗、エラーバナーの残留、ダウンロード子項目の並び順変化、詳細画面のちらつき、および連結・モザイク履歴アイコンの欠落を修正しました。",
          "フローティング進捗カードのキャンセル反応不足を修正し、同梱データの選択設定を統一するとともに、手動選択上限を 10,000 シーンへ引き上げて検証エラー案内を明確化しました。",
        ],
      },
      {
        category: "features",
        items: [
          "新增本地栅格与矢量文件拖拽加载，可直接拖入地图图层栈、绑定研究区，或作为智能体对话中的参考卡片。",
          "新增 NISAR L1 RSLC 同轨相邻多景沿轨拼接与 L2（GSLC、GCOV、GUNW、GOFF）无缝镶嵌，输出单一完整的 HDF5 结果文件。",
          "下载中心卡片新增独立的跨帧拼接图标标识，并在任务详情中清晰展示合成模式与涉及的帧信息。",
          "支持默认开启的后台自动检查更新，提供实时下载进度、后台下载与网络受限时的代理回退能力。",
        ],
        itemsEn: [
          "Added local raster and vector drag-and-drop directly into the unified map layer stack, study-area import, and Agent chat reference cards.",
          "Added NISAR cross-frame along-track concatenation (L1 RSLC) and seamless multi-frame mosaic (L2 GSLC/GCOV/GUNW/GOFF) into single self-contained HDF5 outputs.",
          "Added independent cross-frame stitch icons on Download Center cards and synthesis details in the task inspector.",
          "Enabled automatic background update checks with real-time download progress, background download, and proxy fallback.",
        ],
        itemsJa: [
          "ローカルのラスター・ベクターファイルを地図レイヤースタック、解析領域設定、エージェント対話の参照カードへ直接ドラッグ＆ドロップで読み込めるようになりました。",
          "NISAR の同一パス沿軌道連結切り出し（L1 RSLC）と複数フレームのシームレスモザイク（L2 GSLC/GCOV/GUNW/GOFF）に対応し、単一の自己完結型 HDF5 ファイルとして出力できるようになりました。",
          "ダウンロードセンターのカードに独立したフレーム連結アイコンを追加し、タスク詳細で合成モードと対象フレーム情報を確認できるようにしました。",
          "バックグラウンドでの自動更新チェックを有効化し、リアルタイムのダウンロード進捗、バックグラウンドダウンロード、プロキシフォールバックに対応しました。",
        ],
      },
      {
        category: "improvements",
        items: [
          "支持中国行政区本地秒级地名检索，并提升复杂或高顶点研究区在各数据源下的检索稳定性与空间边界匹配精度。",
          "独立记忆上次确认的下载目录，支持目录选择器默认定位至上次位置并可一键恢复为设置默认目录，同时让下载确认返回更流畅。",
          "支持在 2D 与 3D 地图工作台中双击检索结果行快速缩放定位至影像足迹范围。",
          "优化 Sentinel-1 Burst 卡片展示（规范编号、.tiff + .xml 成对归组与实时进度），并稳定关于页面更新检查状态布局。",
        ],
        itemsEn: [
          "Added instant place-name search for Chinese administrative regions and improved search reliability and accuracy for complex study areas.",
          "Remembered the last confirmed download directory separately from the default setting with one-click reset, and kept download confirmation handoff non-blocking.",
          "Added double-click zoom-to-footprint for search result rows in both 2D and 3D map workbenches.",
          "Polished Sentinel-1 Burst download cards with canonical Burst IDs, paired .tiff + .xml grouping, and real-time child progress, and stabilized About page update status layout.",
        ],
        itemsJa: [
          "中国行政区のローカル即時地名検索に対応し、複雑なポリゴン領域でも各データソースの検索安定性と境界一致精度を向上しました。",
          "前回確認したダウンロード先を既定フォルダーと別管理で記憶してワンクリックで既定に戻せるようにし、ダウンロード確認後の遷移をノンブロッキング化しました。",
          "2D・3D マップワークベンチで検索結果行をダブルクリックして画像フットプリントへ素早くズームできるようになりました。",
          "Sentinel-1 Burst ダウンロードカードを正規 Burst ID・.tiff + .xml のペア化・リアルタイム進捗表示で改善し、アプリ情報画面の更新確認レイアウトを安定化しました。",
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
