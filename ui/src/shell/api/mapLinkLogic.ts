import type { Bbox, SceneRow } from "../../lib/bridge.ts";
import { sceneProductKey } from "../../lib/sarProduct.ts";
import { RESULT_PAGE_SIZE } from "./batchDeliveryLogic.ts";
import { t } from "../../i18n/index.ts";

/**
 * 获取场景在地图内部使用的身份标识（与 WorkbenchMap 保持完全一致）。
 */
export function mapIdentityOf(row: SceneRow): string {
  return sceneProductKey(row);
}

/**
 * 构建 scene_id 与地图 identity 的双向索引映射。
 */
export function buildIdentityIndex(rows: SceneRow[]): {
  toIdentity: Map<string, string>;
  toSceneId: Map<string, string>;
} {
  const toIdentity = new Map<string, string>();
  const toSceneId = new Map<string, string>();
  for (const r of rows) {
    if (!r.scene_id) continue;
    const identity = mapIdentityOf(r);
    toIdentity.set(r.scene_id, identity);
    toSceneId.set(identity, r.scene_id);
  }
  return { toIdentity, toSceneId };
}

export type StackableRowInput = {
  scene_id?: string | null;
  product_id?: string | null;
  file_name?: string | null;
  product_name?: string | null;
  dataset?: string | null;
  platform?: string | null;
  beam_mode?: string | null;
  look_direction?: string | null;
  band?: string | null;
  polarization?: string | null;
  orbit_direction?: string | null;
  relative_orbit?: number | null;
  path?: number | null;
  track?: number | null;
  frame?: number | null;
  asf_frame?: string | number | null;
  burst_id?: string | null;
  full_burst_id?: string | null;
  frame_coverage?: string | null;
  cloud_cover?: number | null;
  footprint_bbox?: Bbox | null;
  footprint_geojson?: unknown;
  native_metadata?: unknown;
};

function recordObject(val: unknown): Record<string, unknown> | null {
  return val && typeof val === "object" && !Array.isArray(val)
    ? (val as Record<string, unknown>)
    : null;
}

/**
 * Canonical burst key parts: optional `T` prefix, 3-digit track (zero-padded),
 * 6-digit burst number and beam mode, e.g. `T040-084321-IW1` / `040_084321_IW1`.
 */
const BURST_ID_TEXT_PATTERN = /^(?:T)?(\d{1,3})[_-](\d{6})[_-](IW|EW|SM|WV)(\d)$/i;
/** Burst id without its track prefix (ASF burst scene ids). */
const BURST_ID_WITHOUT_TRACK_PATTERN = /^(\d{6})[_-](IW|EW|SM|WV)(\d)$/i;
/** OPERA Frame id segment inside granule ids such as `OPERA_L3_DISP-S1_IW_F11116_VV_...`. */
const OPERA_FRAME_SEGMENT_PATTERN = /^F(\d{3,5})$/;

function isOperaContext(row: StackableRowInput, meta: Record<string, unknown> | null): boolean {
  const hints = [row.dataset, row.platform, row.scene_id, row.file_name, row.product_id, row.product_name]
    .filter((s): s is string => typeof s === "string" && s.trim().length > 0)
    .join(" ")
    .toUpperCase();
  const metaText = strField(meta, ["dataset", "resource_id", "collection_short_name"]) ?? "";
  return hints.includes("OPERA") || metaText.toUpperCase().includes("OPERA");
}

/**
 * Normalize a provider burst id to the canonical `TRACK_BURST_BEAM` text form.
 * `T040-084321-IW1`、`040_084321_IW1` 与 `40_084321_IW1` 全部规范化为同一键
 * `040_084321_IW1`，避免可选 `T` 前缀与前导零漂移拆散同一空间单元。
 */
function canonicalBurstText(raw: string, trackHint: string | null | undefined): string | null {
  const value = raw.trim().replace(/[-\s]+/g, "_").toUpperCase();
  const full = BURST_ID_TEXT_PATTERN.exec(value);
  if (full) return `${full[1].padStart(3, "0")}_${full[2]}_${full[3]}${full[4]}`;
  const partial = BURST_ID_WITHOUT_TRACK_PATTERN.exec(value);
  if (partial) {
    const track = (trackHint ?? "").trim();
    const trackDigits = /^\d{1,3}$/.test(track) ? track.padStart(3, "0") : null;
    return trackDigits ? `${trackDigits}_${partial[1]}_${partial[2]}${partial[3]}` : null;
  }
  return null;
}

/** 从规范 Burst 键中提取内嵌 Track 号（如 `040_084321_IW1` -> 40）。 */
function embeddedTrackFromBurst(value: string): number | null {
  const match = /^(\d{1,3})_(\d{6})[_-](IW|EW|SM|WV)(\d)$/i.exec(value.trim());
  if (!match) return null;
  const track = Number.parseInt(match[1], 10);
  return Number.isFinite(track) ? track : null;
}

/** 从 scene_id / file_name 中解析 OPERA Frame 号（按 `_` / `-` 分段找 `Fxxxxx`）。 */
function parseOperaFrameFromName(upper: string): string | null {
  for (const segment of upper.split(/[_-]/)) {
    const frame = OPERA_FRAME_SEGMENT_PATTERN.exec(segment);
    if (frame) return String(Number.parseInt(frame[1], 10));
  }
  return null;
}

/**
 * 解析原生同幅空间单元（Frame 或 Burst）：
 * - 顶层行字段、`native_metadata`、`properties` 中的权威字段优先；
 * - Burst 产品的嵌套 `burst` 对象（`burst.full_id` 等）与 OPERA `OPERA_BURST_ID` 属性；
 * - 仍无权威字段时，从 scene_id / file_name / product_id 解析
 *   ASF `Txxx_xxxxxx_IWx` / `xxx_xxxxxx_IWx` 与 OPERA `Txxx-xxxxxx-IWx`、`Fxxxxx` 标识，
 *   绝不凭空编造缺失的图幅号。
 * `operaFrameNoTrack`：OPERA DISP `Fxxxxx` 图幅号全局权威，即使行上无数值 Track 也可确认同幅。
 */
function extractSarSpatialUnit(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): { kind: "F" | "B"; value: string; operaFrameNoTrack?: boolean } | null {
  const opera = isOperaContext(row, meta);
  if (typeof row.frame === "number" && Number.isFinite(row.frame)) {
    return { kind: "F", value: String(Math.trunc(row.frame)) };
  }
  const trackHint =
    (typeof row.relative_orbit === "number" && Number.isFinite(row.relative_orbit)
      ? String(Math.trunc(row.relative_orbit))
      : null) ??
    (typeof row.path === "number" && Number.isFinite(row.path) ? String(Math.trunc(row.path)) : null) ??
    strField(meta, ["relative_orbit", "track", "trackNumber"]);

  const rawAsfFrame =
    (row.asf_frame !== undefined && row.asf_frame !== null ? String(row.asf_frame).trim() : "") ||
    strField(meta, ["asf_frame", "frame_number", "frameNumber", "frame", "frame_id"]) ||
    strField(props, ["asf_frame", "frame_number", "frameNumber", "frame", "Frame", "frame_id"]);
  if (rawAsfFrame) {
    const operaBurst = canonicalBurstText(rawAsfFrame, trackHint);
    if (operaBurst) return { kind: "B", value: operaBurst };
    // Frame 标识统一为无前导零的纯数字（`F` 前缀由分组标题渲染），
    // OPERA `F11116` 与数值 Frame `11116` 必须落到同一键。
    const frameDigits = /^F?0*(\d{1,5})$/i.exec(rawAsfFrame.trim());
    if (frameDigits) {
      return opera
        ? { kind: "F", value: frameDigits[1], operaFrameNoTrack: true }
        : { kind: "F", value: frameDigits[1] };
    }
    return { kind: "F", value: rawAsfFrame };
  }

  const nestedBurst = (obj: unknown): string | null => {
    const record = recordObject(obj);
    if (!record) return null;
    return (
      strField(record, ["full_id", "full_burst_id", "fullBurstID", "burst_id", "burstId", "id"]) ??
      null
    );
  };
  const metaBurst = recordObject(meta?.burst);
  const propsBurst = recordObject(props?.burst);
  const nestedBurstId =
    nestedBurst(recordObject(meta?.native_metadata)?.burst) ??
    nestedBurst(metaBurst) ??
    nestedBurst(propsBurst);

  const rawBurst =
    (typeof row.full_burst_id === "string" && row.full_burst_id.trim()) ||
    (typeof row.burst_id === "string" && row.burst_id.trim()) ||
    nestedBurstId ||
    strField(meta, ["full_burst_id", "fullBurstID", "OPERA_BURST_ID", "opera_burst_id", "burst_id", "burstId"]) ||
    strField(props, ["full_burst_id", "fullBurstID", "OPERA_BURST_ID", "opera_burst_id", "burst_id", "burstId"]);
  if (rawBurst) {
    const canonical = canonicalBurstText(rawBurst, trackHint);
    if (canonical) return { kind: "B", value: canonical };
    return { kind: "B", value: rawBurst.trim().replace(/[-\s]+/g, "_").toUpperCase() };
  }

  const nameHints = [row.scene_id, row.file_name, row.product_id, row.product_name].filter(
    (s): s is string => typeof s === "string" && s.trim().length > 0,
  );
  const joinedNames = nameHints.join(" ").toUpperCase();
  const burstProduct = /BURST/i.test(`${row.dataset ?? ""} ${joinedNames}`);
  if (opera || burstProduct) {
    for (const name of nameHints) {
      const upper = name.trim().toUpperCase().replace(/[-\s]+/g, "_");
      const burstName = /(?:T)?(\d{1,3})[_-](\d{6})[_-](IW|EW|SM|WV)(\d)/i.exec(upper);
      if (burstName) {
        const canonical = canonicalBurstText(burstName[0], trackHint);
        return { kind: "B", value: canonical ?? burstName[0] };
      }
      if (burstProduct && trackHint) {
        const partial = /(\d{6})[_-](IW|EW|SM|WV)(\d)/i.exec(upper);
        if (partial) {
          return {
            kind: "B",
            value: canonicalBurstText(`${partial[1]}_${partial[2]}${partial[3]}`, trackHint) ??
              `${trackHint.trim().padStart(3, "0")}_${partial[1]}_${partial[2]}${partial[3]}`,
          };
        }
      }
      if (opera) {
        const frame = parseOperaFrameFromName(upper);
        if (frame) return { kind: "F", value: frame, operaFrameNoTrack: true };
      }
    }
  }
  return null;
}

/** SAR 极化模式（单极化 Burst / OPERA 产品需要与 Burst 一起隔离命名空间）。 */
function extractSarPolarization(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): string | null {
  const raw =
    (typeof row.polarization === "string" ? row.polarization : "") ||
    strField(meta, ["polarization"]) ||
    strField(props, ["polarization"]) ||
    "";
  const value = raw.trim().toUpperCase();
  if (!value || value === "ALL") return null;
  return value;
}

function extractMgrsTile(row: StackableRowInput, meta: Record<string, unknown> | null): string | null {
  const props = recordObject(meta?.properties);
  const direct = [
    props?.mgrs_tile,
    props?.["mgrs:tile"],
    props?.tile_id,
    props?.grid_code,
    meta?.mgrs_tile,
    meta?.["mgrs:tile"],
    meta?.tile_id,
  ];
  for (const val of direct) {
    if (typeof val === "string") {
      const m = /\b(T?\d{2}[A-Z]{3})\b/i.exec(val.trim());
      if (m) {
        const raw = m[1].toUpperCase();
        return raw.startsWith("T") ? raw : `T${raw}`;
      }
    }
  }
  const names = [row.file_name, row.scene_id, row.product_id, row.product_name];
  for (const name of names) {
    if (typeof name !== "string" || !name.trim()) continue;
    const underscored = /(?:^|_)(T\d{2}[A-Z]{3})(?:_|\.|$)/i.exec(name.trim());
    if (underscored) return underscored[1].toUpperCase();
    const standalone = /\b(T\d{2}[A-Z]{3})\b/i.exec(name.trim());
    if (standalone) return standalone[1].toUpperCase();
  }
  return null;
}

function extractWrsPathRow(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
): { path: string; row: string } | null {
  const props = recordObject(meta?.properties);
  const pRaw = props?.wrs_path ?? props?.["landsat:wrs_path"] ?? meta?.wrs_path ?? meta?.["landsat:wrs_path"];
  const rRaw = props?.wrs_row ?? props?.["landsat:wrs_row"] ?? meta?.wrs_row ?? meta?.["landsat:wrs_row"];
  const parsePart = (v: unknown): string | null => {
    if (typeof v === "number" && Number.isFinite(v) && v >= 0) {
      return String(Math.trunc(v)).padStart(3, "0");
    }
    if (typeof v === "string" && /^\d{1,3}$/.test(v.trim())) {
      return v.trim().padStart(3, "0");
    }
    return null;
  };
  const pStr = parsePart(pRaw);
  const rStr = parsePart(rRaw);
  if (pStr && rStr) return { path: pStr, row: rStr };

  const names = [row.scene_id, row.file_name, row.product_id, row.product_name];
  for (const name of names) {
    if (typeof name !== "string" || !name.trim()) continue;
    const m = /\bL[CEOT]\d{2}_L\d[A-Z0-9]+_(\d{3})(\d{3})_/i.exec(name.trim());
    if (m) return { path: m[1], row: m[2] };
  }
  return null;
}

function strField(obj: Record<string, unknown> | null, keys: readonly string[]): string | null {
  if (!obj) return null;
  for (const key of keys) {
    const val = obj[key];
    if (typeof val === "string" && val.trim()) return val.trim();
    if (typeof val === "number" && Number.isFinite(val)) return String(val);
  }
  return null;
}

function normalizeSarMissionFamily(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): string | null {
  const hints = [
    row.dataset,
    row.platform,
    strField(meta, ["dataset", "resource_id", "platform", "short_name", "collection_short_name"]),
    strField(props, ["dataset", "platform", "spacecraft", "short_name", "collection_short_name"]),
    row.scene_id,
    row.file_name,
    row.product_id,
    row.product_name,
  ]
    .filter((s): s is string => typeof s === "string" && s.trim().length > 0)
    .join(" ")
    .toUpperCase();

  if (!hints) return null;
  if (hints.includes("NISAR")) {
    const bandRaw = (
      row.band ||
      strField(meta, ["band", "frequency", "instrument"]) ||
      strField(props, ["band", "frequency"]) ||
      ""
    ).toUpperCase();
    if (bandRaw === "S" || hints.includes("SSAR") || hints.includes("NISAR-S") || hints.includes("NISAR.S.")) {
      return "NISAR-S";
    }
    if (bandRaw === "L" || hints.includes("LSAR") || hints.includes("NISAR-L") || hints.includes("NISAR.L.")) {
      return "NISAR-L";
    }
    return "NISAR";
  }
  if (
    hints.includes("SENTINEL-1") ||
    hints.includes("SENTINEL1") ||
    /(?:^|[\s/:-])S1[ABCD]_/.test(hints)
  ) {
    return "S1";
  }
  if (hints.includes("ALOS-2") || hints.includes("ALOS2") || hints.includes("PALSAR-2")) {
    return "ALOS2";
  }
  if (hints.includes("ALOS") || hints.includes("PALSAR")) {
    return "ALOS1";
  }
  if (hints.includes("RADARSAT-2")) return "RS2";
  if (hints.includes("TERRASAR") || hints.includes("TSX")) return "TSX";
  const raw = (row.dataset || row.platform || "").trim().toUpperCase().replace(/[^A-Z0-9-]+/g, "_");
  return raw || null;
}

function extractSarGeometrySuffix(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): string {
  const beam = (row.beam_mode || strField(meta, ["beam_mode", "beamMode"]) || strField(props, ["beam_mode", "beamMode"]) || "")
    .trim()
    .toUpperCase();
  const look = (
    row.look_direction ||
    strField(meta, ["look_direction", "lookDirection"]) ||
    strField(props, ["look_direction", "lookDirection"]) ||
    ""
  )
    .trim()
    .toUpperCase();
  const parts: string[] = [];
  if (beam && beam !== "ALL") parts.push(beam);
  if (look && look !== "ALL") parts.push(look.startsWith("L") ? "L" : look.startsWith("R") ? "R" : look);
  return parts.join(":");
}

/**
 * 计算严格、可验证的场景同幅归组键（消除 LatSlot 0.1° 纬度分箱与 BBOX 伪同幅）：
 * - SAR：仅在存在原生 Frame (`asf_frame`/`frame`) 或原生 Burst (`full_burst_id`/`burst_id`) 时归组，
 *   并通过任务族、轨道方向、相对轨道、空间单元类型 (`F:` / `B:`) 与观测几何隔离命名空间；
 *   缺失原生图幅标识时严格返回 null。
 * - 无独立数值轨道号时：从规范 Burst ID 提取内嵌 Track（`040_084321_IW1` -> 40）；
 *   OPERA DISP `Fxxxxx` 图幅号全局权威，无需冗余数值 Track 也可确认同幅。
 * - 单极化 Burst / OPERA 产品额外按极化隔离（VV 与 VH 不合并），双极化经典 S1 SLC 保持一致。
 * - 光学：保留 Sentinel-2 MGRS 图幅与 Landsat WRS-2 条带号原生归组。
 */
export function stackKey(row?: StackableRowInput | null): string | null {
  if (!row) return null;
  const meta = recordObject(row.native_metadata);
  const props = recordObject(meta?.properties);
  const metaTrack = meta && typeof meta.track === "number" ? meta.track : null;
  const orbit = [row.relative_orbit, row.path, row.track, metaTrack].find(
    (v): v is number => typeof v === "number" && Number.isFinite(v),
  );
  const unit = extractSarSpatialUnit(row, meta, props);
  if (unit) {
    const dirRaw = typeof row.orbit_direction === "string" ? row.orbit_direction.trim().toUpperCase() : "";
    const dir = dirRaw.startsWith("A") ? "ASC" : dirRaw.startsWith("D") ? "DESC" : "ORBIT";
    const mission = normalizeSarMissionFamily(row, meta, props) ?? "SAR";
    const opera = isOperaContext(row, meta);
    const pol = extractSarPolarization(row, meta, props);
    // M2：无独立数值轨道号时从规范 Burst ID 提取内嵌 Track；OPERA DISP 图幅号全局权威可确认。
    const embeddedTrack = unit.kind === "B" ? embeddedTrackFromBurst(unit.value) : undefined;
    const orbitPart = orbit ?? embeddedTrack;
    const operaFrameNoTrack = unit.operaFrameNoTrack === true && orbit === undefined;
    if (orbitPart != null || operaFrameNoTrack) {
      const polSuffix = pol && (unit.kind === "B" || opera) ? `:${pol}` : "";
      const resolvedOrbit = orbitPart ?? "OPERA";
      const geom = extractSarGeometrySuffix(row, meta, props);
      return geom
        ? `SAR:${mission}:${dir}:${resolvedOrbit}:${unit.kind}:${unit.value}${polSuffix}:${geom}`
        : `SAR:${mission}:${dir}:${resolvedOrbit}:${unit.kind}:${unit.value}${polSuffix}`;
    }
  }

  const mgrs = extractMgrsTile(row, meta);
  if (mgrs) return `MGRS:${mgrs}`;

  const wrs = extractWrsPathRow(row, meta);
  if (wrs) return `WRS:${wrs.path}:${wrs.row}`;

  return null;
}

export function describeSceneStack(row: StackableRowInput): {
  groupLabel: string;
  shortTag: string;
} {
  const meta = recordObject(row.native_metadata);
  const props = recordObject(meta?.properties);
  const metaTrack = meta && typeof meta.track === "number" ? meta.track : null;
  const orbit = [row.relative_orbit, row.path, row.track, metaTrack].find(
    (v): v is number => typeof v === "number" && Number.isFinite(v),
  );
  const dirRaw = typeof row.orbit_direction === "string" ? row.orbit_direction.trim().toUpperCase() : "";
  const directionTag = dirRaw.startsWith("A") ? "ASC" : dirRaw.startsWith("D") ? "DESC" : "ORBIT";
  const unit = extractSarSpatialUnit(row, meta, props);
  if (unit) {
    const opera = isOperaContext(row, meta);
    const pol = extractSarPolarization(row, meta, props);
    const embeddedTrack = unit.kind === "B" ? embeddedTrackFromBurst(unit.value) : undefined;
    const orbitPart = orbit ?? embeddedTrack;
    const operaFrameNoTrack = unit.operaFrameNoTrack === true && orbit === undefined;
    if (orbitPart != null || operaFrameNoTrack) {
      const coverage =
        (typeof row.frame_coverage === "string" && row.frame_coverage.trim()) ||
        strField(meta, ["frame_coverage", "frameCoverage"]) ||
        strField(props, ["frame_coverage", "frameCoverage"]);
      const coverageTag = coverage ? ` (${coverage.toUpperCase()})` : "";
      const polTag = pol && (unit.kind === "B" || opera) ? ` · ${pol}` : "";
      const spatial = unit.kind === "F" ? `F${unit.value}` : unit.value;
      if (orbitPart != null) {
        const compactPrefix = `${directionTag} · P${orbitPart}`;
        return {
          groupLabel: `${compactPrefix} · ${spatial}${coverageTag}${polTag}`,
          shortTag: `P${orbitPart}/${spatial}`,
        };
      }
      // OPERA DISP 图幅号全局权威：无数值轨道号时直接展示图幅号
      return { groupLabel: `${spatial}${coverageTag}${polTag}`, shortTag: spatial };
    }
  }

  const opticalFallback = describeOpticalStack(row, meta);
  if (opticalFallback) return opticalFallback;

  const orbitPrefix = orbit !== undefined ? `${directionTag} · P${orbit} · ` : "";
  return { groupLabel: `${orbitPrefix}${unconfirmedStackLabel()}`, shortTag: "" };
}

/** 同幅未确认标记文案（zh-CN / en / ja 单一真源）。 */
export function unconfirmedStackLabel(): string {
  return t("mapWorkbench.results.unconfirmedStack");
}

/** 分组标题是否已自带「未确认同幅」标记（用于避免徽章与标题重复渲染）。 */
export function isUnconfirmedStackLabel(label: string | null | undefined): boolean {
  if (!label) return false;
  return (
    label === unconfirmedStackLabel() ||
    label.endsWith(` · ${unconfirmedStackLabel()}`)
  );
}

/** 同轨未确认标记文案（zh-CN / en / ja 单一真源）。 */
export function unconfirmedTrackLabel(): string {
  return t("mapWorkbench.results.unconfirmedTrack");
}

/** 分组标题是否已自带「未确认同轨」标记。 */
export function isUnconfirmedTrackLabel(label: string | null | undefined): boolean {
  if (!label) return false;
  return (
    label === unconfirmedTrackLabel() ||
    label.endsWith(` · ${unconfirmedTrackLabel()}`)
  );
}

function parseFiniteOrbit(val: unknown): number | null {
  if (typeof val === "number" && Number.isFinite(val)) return Math.trunc(val);
  if (typeof val === "string" && /^\d{1,4}$/.test(val.trim())) {
    const parsed = Number.parseInt(val.trim(), 10);
    return Number.isFinite(parsed) ? parsed : null;
  }
  return null;
}

function extractSarOrbitNumber(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): number | null {
  const candidates: unknown[] = [
    row.relative_orbit,
    row.path,
    row.track,
    meta?.relative_orbit,
    meta?.path,
    meta?.track,
    meta?.trackNumber,
    props?.relative_orbit,
    props?.path,
    props?.track,
    props?.trackNumber,
  ];
  for (const candidate of candidates) {
    const num = parseFiniteOrbit(candidate);
    if (num !== null) return num;
  }
  const unit = extractSarSpatialUnit(row, meta, props);
  if (unit?.kind === "B") {
    return embeddedTrackFromBurst(unit.value);
  }
  return null;
}

function collectSceneHints(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): string {
  return [
    row.dataset,
    row.platform,
    strField(meta, ["dataset", "resource_id", "platform", "short_name", "collection_short_name"]),
    strField(props, ["dataset", "platform", "spacecraft", "short_name", "collection_short_name"]),
    row.scene_id,
    row.file_name,
    row.product_id,
    row.product_name,
  ]
    .filter((s): s is string => typeof s === "string" && s.trim().length > 0)
    .join(" ")
    .toUpperCase();
}

function isSarTrackScene(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): boolean {
  if (extractSarSpatialUnit(row, meta, props) !== null) return true;
  const hints = collectSceneHints(row, meta, props);
  if (!hints) return false;
  return (
    hints.includes("SENTINEL-1") ||
    hints.includes("SENTINEL_1") ||
    hints.includes("SENTINEL1") ||
    /(?:^|[\s/:-])S1[ABCD]_/.test(hints) ||
    hints.includes("NISAR") ||
    hints.includes("ALOS") ||
    hints.includes("PALSAR") ||
    hints.includes("RADARSAT") ||
    hints.includes("TERRASAR") ||
    /(?:^|[\s/_:-])TSX/.test(hints) ||
    hints.includes("SEASAT") ||
    hints.includes("OPERA") ||
    hints.includes("EOS-04") ||
    hints.includes("EOS04") ||
    hints.includes("S1-GUNW") ||
    /(?:^|[\s._/-])SAR(?:$|[\s._/-])/.test(hints)
  );
}

function isSentinel2SceneHint(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): boolean {
  const hints = collectSceneHints(row, meta, props);
  if (!hints) return false;
  return (
    hints.includes("SENTINEL-2") ||
    hints.includes("SENTINEL_2") ||
    hints.includes("SENTINEL2") ||
    /(?:^|[\s/:-])S2[ABCD]_/.test(hints) ||
    hints.includes(".S2.") ||
    hints.includes("HLS.S30") ||
    hints.includes("HLS_S30") ||
    hints.includes("HLS S30")
  );
}

function isKnownOpticalNonSarScene(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): boolean {
  if (meta?.product_kind === "optical_scene") return true;
  const hints = collectSceneHints(row, meta, props);
  if (!hints) return false;
  return (
    isSentinel2SceneHint(row, meta, props) ||
    hints.includes("LANDSAT") ||
    /\bL[CEOT]\d{2}_L\d/.test(hints) ||
    hints.includes("HLS") ||
    hints.includes("SENTINEL-3") ||
    hints.includes("SENTINEL_3") ||
    hints.includes("MODIS") ||
    hints.includes("EMIT") ||
    hints.includes("ENMAP") ||
    hints.includes("ECOSTRESS") ||
    hints.includes("BLACK-MARBLE") ||
    hints.includes("RESOURCESAT") ||
    hints.includes("IRS1A") ||
    hints.includes("OPTICAL.")
  );
}

function extractSentinel2RelativeOrbit(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
  props: Record<string, unknown> | null,
): number | null {
  const candidates: unknown[] = [
    row.relative_orbit,
    row.path,
    row.track,
    meta?.relative_orbit,
    meta?.relative_orbit_number,
    meta?.["sat:relative_orbit"],
    props?.relative_orbit,
    props?.relative_orbit_number,
    props?.["sat:relative_orbit"],
  ];
  for (const candidate of candidates) {
    const num = parseFiniteOrbit(candidate);
    if (num !== null && num > 0) return num;
  }
  const names = [row.file_name, row.scene_id, row.product_id, row.product_name];
  for (const name of names) {
    if (typeof name !== "string" || !name.trim()) continue;
    const m = /_R(\d{3})_/i.exec(name.trim());
    if (m) {
      const parsed = Number.parseInt(m[1], 10);
      if (Number.isFinite(parsed) && parsed > 0) return parsed;
    }
  }
  return null;
}

/** 提取单景影像的紧凑图幅/Burst/WRS Row/MGRS 展示标签（供同轨分组标题汇总相邻图幅）。 */
export function extractSceneFrameTag(row?: StackableRowInput | null): string | null {
  if (!row) return null;
  const meta = recordObject(row.native_metadata);
  const props = recordObject(meta?.properties);
  const unit = extractSarSpatialUnit(row, meta, props);
  if (unit) return unit.kind === "F" ? `F${unit.value}` : unit.value;
  if (isSarTrackScene(row, meta, props)) return null;

  const wrs = extractWrsPathRow(row, meta);
  if (wrs) return `R${wrs.row}`;

  const mgrs = extractMgrsTile(row, meta);
  if (mgrs) return mgrs;

  return null;
}

/**
 * 计算同轨（Same-Track）归组键：
 * - SAR：按任务族 + 轨道方向 + 相对轨道号（Path/Track）聚合沿轨相邻图幅；
 * - Landsat WRS-2：按 `WRS-PATH:<path>` 聚合沿轨相邻 Row；
 * - Sentinel-2（及含相对轨道元数据的光学 MGRS 瓦片）：按 `S2-TRACK:<orbit>` 聚合沿轨相邻 MGRS 图幅；
 * 缺失确认轨道/条带号时返回 null（不错误合并）。
 */
export function trackKey(row?: StackableRowInput | null): string | null {
  if (!row) return null;
  const meta = recordObject(row.native_metadata);
  const props = recordObject(meta?.properties);

  if (!isSarTrackScene(row, meta, props)) {
    const wrs = extractWrsPathRow(row, meta);
    if (wrs) return `WRS-PATH:${wrs.path}`;

    const mgrs = extractMgrsTile(row, meta);
    if (mgrs || isSentinel2SceneHint(row, meta, props)) {
      const s2Orbit = extractSentinel2RelativeOrbit(row, meta, props);
      return s2Orbit !== null ? `S2-TRACK:${s2Orbit}` : null;
    }

    if (isKnownOpticalNonSarScene(row, meta, props)) {
      return null;
    }
  }

  const orbitPart = extractSarOrbitNumber(row, meta, props);
  if (orbitPart === null) return null;
  const dirRaw = typeof row.orbit_direction === "string" ? row.orbit_direction.trim().toUpperCase() : "";
  const dir = dirRaw.startsWith("A") ? "ASC" : dirRaw.startsWith("D") ? "DESC" : "ORBIT";
  const mission = normalizeSarMissionFamily(row, meta, props) ?? "SAR";
  return `SAR-TRACK:${mission}:${dir}:${orbitPart}`;
}

function summarizeTrackFrames(frameTags: readonly string[]): string {
  const unique = Array.from(new Set(frameTags.map((tag) => tag.trim()).filter(Boolean)));
  if (unique.length === 0) return "";
  unique.sort((a, b) => {
    const ma = /^([FR])(\d+)$/i.exec(a);
    const mb = /^([FR])(\d+)$/i.exec(b);
    if (ma && mb && ma[1].toUpperCase() === mb[1].toUpperCase()) {
      return Number.parseInt(ma[2], 10) - Number.parseInt(mb[2], 10);
    }
    return a.localeCompare(b, undefined, { numeric: true });
  });
  if (unique.length <= 3) return unique.join("/");
  return `${unique[0]}/${unique[1]} +${unique.length - 2}`;
}

/**
 * 生成同轨分组的本地化标题：
 * - SAR：`Track 113 · 升轨 · F19/F20` / `Track 113 · Ascending · F19/F20`
 * - Landsat WRS-2：`WRS-2 Path 121 · R034/R035`
 * - Sentinel-2：`Track 104 · T47SQU/T47SQV`
 */
export function describeSceneTrack(
  row: StackableRowInput,
  frameTags: readonly string[] = [],
): {
  groupLabel: string;
  shortTag: string;
} {
  const meta = recordObject(row.native_metadata);
  const props = recordObject(meta?.properties);

  if (!isSarTrackScene(row, meta, props)) {
    const wrs = extractWrsPathRow(row, meta);
    if (wrs) {
      const fallbackTag = `R${wrs.row}`;
      const frameSummary = summarizeTrackFrames(
        frameTags.length > 0 ? frameTags : [fallbackTag],
      );
      const parts = [`WRS-2 Path ${wrs.path}`, frameSummary].filter(Boolean);
      return {
        groupLabel: parts.join(" · "),
        shortTag: `P${wrs.path}`,
      };
    }

    const mgrs = extractMgrsTile(row, meta);
    if (mgrs || isSentinel2SceneHint(row, meta, props)) {
      const s2Orbit = extractSentinel2RelativeOrbit(row, meta, props);
      if (s2Orbit === null) {
        return { groupLabel: unconfirmedTrackLabel(), shortTag: "" };
      }
      const frameSummary = summarizeTrackFrames(
        frameTags.length > 0 ? frameTags : mgrs ? [mgrs] : [],
      );
      const parts = [`Track ${s2Orbit}`, frameSummary].filter(Boolean);
      return {
        groupLabel: parts.join(" · "),
        shortTag: `R${String(s2Orbit).padStart(3, "0")}`,
      };
    }

    if (isKnownOpticalNonSarScene(row, meta, props)) {
      return { groupLabel: unconfirmedTrackLabel(), shortTag: "" };
    }
  }

  const orbitPart = extractSarOrbitNumber(row, meta, props);
  if (orbitPart === null) {
    return { groupLabel: unconfirmedTrackLabel(), shortTag: "" };
  }
  const dirRaw = typeof row.orbit_direction === "string" ? row.orbit_direction.trim().toUpperCase() : "";
  const localizedDir = dirRaw.startsWith("A")
    ? t("mapWorkbench.results.quickFilterAsc")
    : dirRaw.startsWith("D")
      ? t("mapWorkbench.results.quickFilterDesc")
      : "";
  const fallbackTag = extractSceneFrameTag(row);
  const frameSummary = summarizeTrackFrames(
    frameTags.length > 0 ? frameTags : fallbackTag ? [fallbackTag] : [],
  );
  const parts = [`Track ${orbitPart}`, localizedDir, frameSummary].filter(Boolean);
  return {
    groupLabel: parts.join(" · "),
    shortTag: `T${orbitPart}`,
  };
}

function describeOpticalStack(
  row: StackableRowInput,
  meta: Record<string, unknown> | null,
): { groupLabel: string; shortTag: string } | null {
  const mgrs = extractMgrsTile(row, meta);
  if (mgrs) {
    return {
      groupLabel: t("mapWorkbench.results.mgrsTileGroup", { tile: mgrs }),
      shortTag: mgrs,
    };
  }

  const wrs = extractWrsPathRow(row, meta);
  if (wrs) {
    return {
      groupLabel: t("mapWorkbench.results.wrsPathRowGroup", { path: wrs.path, row: wrs.row }),
      shortTag: `${wrs.path}/${wrs.row}`,
    };
  }

  return null;
}

/**
 * 从场景列表中构建分堆映射。
 * 仅包含成员数量 >= 2 的堆。
 */
export function buildStacks(rows: SceneRow[]): Map<string, string[]> {
  const candidateMap = new Map<string, string[]>();
  for (const r of rows) {
    const k = stackKey(r);
    if (!k) continue;
    const list = candidateMap.get(k);
    if (list) {
      list.push(r.scene_id);
    } else {
      candidateMap.set(k, [r.scene_id]);
    }
  }
  const result = new Map<string, string[]>();
  for (const [k, list] of candidateMap.entries()) {
    if (list.length >= 2) {
      result.set(k, list);
    }
  }
  return result;
}

/**
 * 查询指定场景所在的分堆场景 ID 列表。
 * 若所属分堆成员 >= 2，返回分堆所有场景 ID；否则返回仅包含该 sceneId 自身的数组。
 */
export function stackFor(rows: SceneRow[], sceneId: string): string[] {
  const target = rows.find((r) => r.scene_id === sceneId);
  if (!target) return [sceneId];
  const k = stackKey(target);
  if (!k) return [sceneId];
  const matching = rows.filter((r) => stackKey(r) === k).map((r) => r.scene_id);
  return matching.length >= 2 ? matching : [sceneId];
}

/**
 * 查询指定场景在排序列表中的页码（1-based）。
 * 若不存在返回 null。
 */
export function pageForScene(
  sortedIds: string[],
  sceneId: string,
  pageSize = RESULT_PAGE_SIZE
): number | null {
  const index = sortedIds.indexOf(sceneId);
  if (index === -1) return null;
  return Math.floor(index / pageSize) + 1;
}
