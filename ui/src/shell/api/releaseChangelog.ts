/**
 * releaseChangelog.ts
 * 应用内置更新日志数据源与未读版本红点追踪（供左上角消息中心「更新日志」页签展示）。
 */
import type { SimpleStorage } from "./shellRoutes.ts";

export interface ReleaseChangelogEntry {
  version: string;
  date: string;
  title: string;
  highlights: readonly string[];
}

export const RELEASE_CHANGELOG_STORAGE_KEY = "eostage.changelog.lastSeenVersion";

export const RELEASE_CHANGELOG_ENTRIES: readonly ReleaseChangelogEntry[] = [
  {
    version: "0.1.1",
    date: "2026-12-17",
    title: "EOStage v0.1.1 正式版：NISAR 全类型在线裁剪、受控联网检索与体验打磨",
    highlights: [
      "NISAR L/S 波段 16/16 官方产品类型（RSLC/GSLC/GCOV/GUNW/GOFF/RIFG/RUNW/ROFF）在线空间裁剪全面就绪，按研究区范围与产品类型通过 HTTP Range 显著减少传输体积，保留 _SUBSET.h5 规范命名与标准 HDF5/元数据布局（在各工具支持的 NISAR 产品与波段边界内验证兼容 isce3、GMTSAR、GDAL、MintPy L 波段 GUNW 与 GAMMA）。",
      "新增 ISRO Bhoonidhi 元数据 Range 合并请求与有界限流退避，接入整景 NISAR Store 异步队列与建单失败重试。",
      "智能体新增受控 web_search/web_fetch：免密钥兜底与系统凭据库 BYOK、直连及用户提供 URL 的预解析 DNS IP 钉扎 SSRF 防护、SourceLedger 可点击引用、粘性网页污染确认门控及三语设置页。",
      "3D 地球与工作台优化：消除 3D 方位角回北跳变并解耦平滑 3D 缩放速度，修复 ASF 250 景截断、同幅空间归组与 macOS WKWebView 引导页黑屏。",
      "稳定性加固：修复 100% 落盘卡顿、RevisionConflict 状态丢失与流中 TLS 重置未重试问题，完善 macOS exFAT 兼容性与 Earthdata 认证错误本地化提示。",
    ],
  },
  {
    version: "0.1.1-beta.1",
    date: "2026-12-12",
    title: "EOStage Beta 新功能与稳定性增强",
    highlights: [
      "接入 Bhoonidhi、OPERA RTC-S1、MPC S1 RTC 精正射影像与 GEM 活动断层参考层等新数据源。",
      "新增统一 GIS 图层管理器与纯 2D/3D 地球底图切换，内置免费 3D 地形与研究区绘制。",
      "智能体新增安全本地文件工具、导出预览与严格数据准备工具，支持免登录使用官方免费模型。",
      "DEM 交付解耦：WGS84 椭球高转换与 SARscape 导出相互独立，并完整展示全部交付物详情。",
      "高对比度深浅色主题体系升级与界面工艺细节打磨，全面消除布局偏移（CLS），完成日文（ja）全量本地化。",
      "下载链路加固：实时代理感知与恢复、Range 停滞自愈、批次末尾尾部重试与跨页目录预检。",
      "Windows 品牌统一并无缝兼容旧版数据目录；修复 SAR Path/Frame 区间输入等稳定性问题。",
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
