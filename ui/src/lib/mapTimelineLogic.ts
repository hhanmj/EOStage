import type { SceneRow } from "./bridge.ts";
import { extractCloudCover } from "../shell/api/rowProjection.ts";
import type { WaybackScanResult, WaybackVersion } from "./waybackLogic.ts";

export type MapTimelineMode = "wayback" | "scenes";

export interface MapTimelineItem {
  id: string;
  dateLabel: string;
  timestampMs: number;
  title: string;
  subtitle?: string;
  isChanged?: boolean;
  isSelectedForDownload?: boolean;
  canSwipe?: boolean;
  waybackReleaseNum?: string;
  sceneId?: string;
  platform?: string;
  orbitDirection?: string;
  relativeOrbit?: number | null;
  cloudCover?: number | null;
}

export interface MapTimelineTick {
  item: MapTimelineItem;
  index: number;
  positionPct: number;
}

export interface MapTimelineYearMarker {
  year: string;
  index: number;
  positionPct: number;
}

export function parseTimelineDateMs(
  raw: string | null | undefined,
): { dateLabel: string; timestampMs: number } | null {
  const text = String(raw ?? "").trim();
  if (!text) return null;

  const ymdMatch = text.match(/^(\d{4})-(\d{2})-(\d{2})/);
  if (ymdMatch) {
    const year = Number(ymdMatch[1]);
    const month = Number(ymdMatch[2]);
    const day = Number(ymdMatch[3]);
    const ms = Date.UTC(year, month - 1, day);
    if (!Number.isFinite(ms)) return null;
    const probe = new Date(ms);
    if (
      probe.getUTCFullYear() !== year ||
      probe.getUTCMonth() + 1 !== month ||
      probe.getUTCDate() !== day
    ) {
      return null;
    }
    return {
      dateLabel: `${ymdMatch[1]}-${ymdMatch[2]}-${ymdMatch[3]}`,
      timestampMs: ms,
    };
  }

  const parsedMs = Date.parse(text);
  if (!Number.isFinite(parsedMs)) return null;
  const dt = new Date(parsedMs);
  const yyyy = String(dt.getUTCFullYear()).padStart(4, "0");
  const mm = String(dt.getUTCMonth() + 1).padStart(2, "0");
  const dd = String(dt.getUTCDate()).padStart(2, "0");
  return {
    dateLabel: `${yyyy}-${mm}-${dd}`,
    timestampMs: Date.UTC(dt.getUTCFullYear(), dt.getUTCMonth(), dt.getUTCDate()),
  };
}

function compareReleaseNumAsc(a: string, b: string): number {
  const numA = Number(a);
  const numB = Number(b);
  if (Number.isFinite(numA) && Number.isFinite(numB) && numA !== numB) {
    return numA - numB;
  }
  return a.localeCompare(b);
}

export function buildWaybackTimelineItems(input: {
  versions: readonly WaybackVersion[];
  scanResult: WaybackScanResult | null;
  onlyChanged: boolean;
  selectedReleaseNums: ReadonlySet<string>;
}): MapTimelineItem[] {
  const { versions, scanResult, onlyChanged, selectedReleaseNums } = input;
  const items: MapTimelineItem[] = [];

  if (scanResult && Array.isArray(scanResult.release_summaries) && scanResult.release_summaries.length > 0) {
    const hasAnyChange = scanResult.release_summaries.some((r) => r.has_local_change);
    const sourceSummaries =
      onlyChanged && hasAnyChange
        ? scanResult.release_summaries.filter((r) => r.has_local_change)
        : scanResult.release_summaries;

    for (const rel of sourceSummaries) {
      const parsed =
        parseTimelineDateMs(rel.release_date) ?? parseTimelineDateMs(rel.capture_dates[0]);
      if (!parsed) continue;
      const captureSnippet =
        rel.capture_dates.length > 0 ? rel.capture_dates.slice(0, 2).join(", ") : undefined;
      items.push({
        id: rel.release_num,
        dateLabel: parsed.dateLabel,
        timestampMs: parsed.timestampMs,
        title: rel.label || `Wayback #${rel.release_num}`,
        subtitle: captureSnippet,
        isChanged: rel.has_local_change,
        isSelectedForDownload: selectedReleaseNums.has(rel.release_num),
        canSwipe: true,
        waybackReleaseNum: rel.release_num,
      });
    }
  } else {
    for (const ver of versions) {
      const parsed = parseTimelineDateMs(ver.release_date);
      if (!parsed) continue;
      items.push({
        id: ver.release_num,
        dateLabel: parsed.dateLabel,
        timestampMs: parsed.timestampMs,
        title: ver.label || `Wayback #${ver.release_num}`,
        isSelectedForDownload: selectedReleaseNums.has(ver.release_num),
        canSwipe: true,
        waybackReleaseNum: ver.release_num,
      });
    }
  }

  items.sort((a, b) => {
    if (a.timestampMs !== b.timestampMs) return a.timestampMs - b.timestampMs;
    return compareReleaseNumAsc(a.waybackReleaseNum ?? a.id, b.waybackReleaseNum ?? b.id);
  });
  return items;
}

export function buildSceneTimelineItems(
  scenes: readonly SceneRow[],
  options?: { canSwipeScene?: (scene: SceneRow) => boolean },
): MapTimelineItem[] {
  const entries: Array<{ item: MapTimelineItem; rawDatetime: string }> = [];
  for (const scene of scenes) {
    const parsed = parseTimelineDateMs(scene.acquisition_datetime);
    if (!parsed) continue;
    const cloud = extractCloudCover(scene);
    const orbitRaw = String(scene.orbit_direction ?? "").trim();
    const canSwipe = options?.canSwipeScene ? Boolean(options.canSwipeScene(scene)) : false;
    entries.push({
      rawDatetime: String(scene.acquisition_datetime ?? ""),
      item: {
        id: scene.scene_id,
        dateLabel: parsed.dateLabel,
        timestampMs: parsed.timestampMs,
        title: scene.file_name || scene.scene_id,
        subtitle: scene.beam_mode || scene.product_type || undefined,
        canSwipe,
        sceneId: scene.scene_id,
        platform: String(scene.platform ?? "").trim() || undefined,
        orbitDirection: orbitRaw || undefined,
        relativeOrbit: typeof scene.relative_orbit === "number" ? scene.relative_orbit : null,
        cloudCover: typeof cloud === "number" && Number.isFinite(cloud) ? cloud : null,
      },
    });
  }

  entries.sort((a, b) => {
    if (a.item.timestampMs !== b.item.timestampMs) {
      return a.item.timestampMs - b.item.timestampMs;
    }
    const rawCmp = a.rawDatetime.localeCompare(b.rawDatetime);
    if (rawCmp !== 0) return rawCmp;
    return a.item.id.localeCompare(b.item.id);
  });

  return entries.map((e) => e.item);
}

export function computeTimelineTicks(items: readonly MapTimelineItem[]): MapTimelineTick[] {
  if (items.length === 0) return [];
  if (items.length === 1) {
    return [{ item: items[0]!, index: 0, positionPct: 50 }];
  }
  const minMs = items[0]!.timestampMs;
  const maxMs = items[items.length - 1]!.timestampMs;
  const span = maxMs - minMs;

  return items.map((item, index) => {
    const positionPct =
      span <= 0
        ? (index / (items.length - 1)) * 100
        : ((item.timestampMs - minMs) / span) * 100;
    return {
      item,
      index,
      positionPct: Math.min(100, Math.max(0, positionPct)),
    };
  });
}

export function computeTemporalBaselineDays(
  active: MapTimelineItem | null | undefined,
  reference: MapTimelineItem | null | undefined,
): number | null {
  if (!active || !reference) return null;
  if (!Number.isFinite(active.timestampMs) || !Number.isFinite(reference.timestampMs)) return null;
  return Math.round((active.timestampMs - reference.timestampMs) / 86_400_000);
}

export function computeTimelineYearMarkers(
  items: readonly MapTimelineItem[],
  minGapPct = 4.5,
): MapTimelineYearMarker[] {
  if (items.length === 0) return [];
  const total = items.length;
  const denom = Math.max(1, total - 1);
  const firstByYear: Array<{ year: string; index: number; positionPct: number }> = [];
  let prevYear = "";
  for (let i = 0; i < total; i += 1) {
    const year = items[i]!.dateLabel.slice(0, 4);
    if (!/^\d{4}$/.test(year)) continue;
    if (year !== prevYear) {
      prevYear = year;
      firstByYear.push({
        year,
        index: i,
        positionPct: total === 1 ? 50 : (i / denom) * 100,
      });
    }
  }
  if (firstByYear.length <= 2) return firstByYear;

  const lastIdx = firstByYear.length - 1;
  const lastMarker = firstByYear[lastIdx]!;
  const kept: MapTimelineYearMarker[] = [firstByYear[0]!];
  for (let i = 1; i < lastIdx; i += 1) {
    const cand = firstByYear[i]!;
    const prevKept = kept[kept.length - 1]!;
    if (
      cand.positionPct - prevKept.positionPct >= minGapPct &&
      lastMarker.positionPct - cand.positionPct >= minGapPct
    ) {
      kept.push(cand);
    }
  }
  if (lastMarker.year !== kept[kept.length - 1]!.year) {
    kept.push(lastMarker);
  }
  return kept;
}

export function stepTimelineIndex(
  currentIndex: number,
  total: number,
  delta: -1 | 1,
  wrap = false,
): number {
  if (total <= 0) return 0;
  const safeIdx = Number.isFinite(currentIndex)
    ? Math.min(total - 1, Math.max(0, Math.trunc(currentIndex)))
    : 0;
  const next = safeIdx + delta;
  if (wrap) {
    return ((next % total) + total) % total;
  }
  return Math.min(total - 1, Math.max(0, next));
}
