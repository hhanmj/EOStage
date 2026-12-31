/**
 * Pure SVG geometry and scientific color helpers for MintPy velocity previews
 * and single-pixel displacement time-series curves.
 * Keeps literal hex palette tokens out of TSX components (`w545SettingsTokens` clean).
 */

import {
  CRAMERI_CANONICAL_BASES,
  CRAMERI_LEGACY_ALIASES,
  getCrameriLegendGradient,
  getCrameriPresetMeta,
  isCrameriZeroAnchored,
  toggleCrameriReverse,
  type CrameriBaseName,
  type CrameriCategory,
} from "./crameriColormaps.ts";

export const MINTPY_PLOT_COLORS = {
  grid: "#e2e8f0",
  axis: "#64748b",
  zeroLine: "#94a3b8",
  rawStroke: "#94a3b8",
  correctedStroke: "#0f766e",
  correctedFill: "#0f766e",
  fittedStroke: "#c2410c",
  crosshair: "#111827",
  crosshairRing: "#ffffff",
  weatherRiskBand: "rgba(217, 119, 6, 0.14)",
  weatherRiskStroke: "#d97706",
  referenceStar: "#d97706",
  referenceStarStroke: "#ffffff",
  hoverLine: "#64748b",
} as const;

export const PINNED_SERIES_COLORS = [
  "#2563eb",
  "#d97706",
  "#9333ea",
  "#e11d48",
] as const;

export type InsarVelocityColormap =
  | CrameriBaseName
  | `${CrameriBaseName}_r`
  | (string & {});

export const DEFAULT_VELOCITY_COLORMAP: InsarVelocityColormap = "roma";

/**
 * 17-stop Fabio Crameri v8.0.1 `roma` diverging colormap derived from SSOT:
 * 0% (negative = subsidence / away) = `#7e1700` (deep red-brown),
 * 50% (zero = stable) = `#c1eac3` (soft neutral),
 * 100% (positive = uplift / toward) = `#033198` (deep blue).
 */
export const ROMA_LEGEND_GRADIENT = getCrameriLegendGradient("roma");

/**
 * 17-stop Fabio Crameri v8.0.1 `vik_r` diverging colormap derived from SSOT:
 * 0% (negative = subsidence / away) = `#590008` (deep red),
 * 50% (zero = stable) = `#ece6e1` (pure warm white),
 * 100% (positive = uplift / toward) = `#001261` (deep blue).
 */
export const VIK_R_LEGEND_GRADIENT = getCrameriLegendGradient("vik_r");

export const ROMAO_LEGEND_GRADIENT = getCrameriLegendGradient("romaO");

export const BATLOW_LEGEND_GRADIENT = getCrameriLegendGradient("batlow");

export const OSLO_LEGEND_GRADIENT = getCrameriLegendGradient("oslo");

export const GRAYC_LEGEND_GRADIENT =
  "linear-gradient(90deg, rgb(0, 0, 0) 0%, rgb(64, 64, 64) 25%, rgb(128, 128, 128) 50%, rgb(191, 191, 191) 75%, rgb(255, 255, 255) 100%)";

export const CLASSIC_FRINGE_LEGEND_GRADIENT =
  "linear-gradient(90deg, rgb(255, 0, 0) 0%, rgb(255, 255, 0) 17%, rgb(0, 255, 0) 33%, rgb(0, 255, 255) 50%, rgb(0, 0, 255) 67%, rgb(255, 0, 255) 83%, rgb(255, 0, 0) 100%)";

export function getDinsarColormapGradient(
  raw?: string | null,
  layerKind?: string | null,
  stretchSpec?: InsarStretchSpec | null,
): string {
  const key = (raw ?? "").trim().toLowerCase();
  if (key === "grayc" || key === "gray_c" || key === "gray") {
    return GRAYC_LEGEND_GRADIENT;
  }
  if (key === "classic_fringe") {
    return CLASSIC_FRINGE_LEGEND_GRADIENT;
  }
  if (!key) {
    if (layerKind === "wrapped_phase") return ROMAO_LEGEND_GRADIENT;
    if (layerKind === "coherence") return GRAYC_LEGEND_GRADIENT;
    return getCrameriLegendGradient("vik");
  }
  return getVelocityColormapGradient(raw, stretchSpec);
}

/** Back-compat aliases locked 100% to Crameri `roma` / `vik_r` (no green-core turbo, no inverted RdBu). */
export const TURBO_R_LEGEND_GRADIENT = ROMA_LEGEND_GRADIENT;
export const JET_R_LEGEND_GRADIENT = ROMA_LEGEND_GRADIENT;
export const RDBU_R_LEGEND_GRADIENT = VIK_R_LEGEND_GRADIENT;

export type InsarStretchMode = "auto" | "symmetric" | "asymmetric";

export interface InsarStretchSpec {
  mode: InsarStretchMode;
  vabs?: number | null;
  vmin?: number | null;
  vmax?: number | null;
}

export interface InsarColormapPolarityInfo {
  canonicalId: InsarVelocityColormap;
  base: CrameriBaseName;
  category: CrameriCategory;
  isReversed: boolean;
  zeroAnchored: boolean;
  recommendedDarkMode: boolean;
  negativeColorKey: string | null;
  neutralColorKey: string | null;
  positiveColorKey: string | null;
}

export function isValidAsymmetricRange(
  vmin?: number | null,
  vmax?: number | null,
): boolean {
  return (
    typeof vmin === "number" &&
    typeof vmax === "number" &&
    Number.isFinite(vmin) &&
    Number.isFinite(vmax) &&
    vmin < vmax
  );
}

/**
 * Returns the exact CSS horizontal percentage position of value `0` for a
 * straddling asymmetric range (`vmin < 0 < vmax`), or `null` otherwise.
 */
export function computeAsymmetricZeroPct(
  vmin?: number | null,
  vmax?: number | null,
): number | null {
  if (!isValidAsymmetricRange(vmin, vmax)) return null;
  const lo = vmin as number;
  const hi = vmax as number;
  if (!(lo < 0 && hi > 0)) return null;
  return (-lo / (hi - lo)) * 100;
}

export function isReversedVelocityColormap(raw?: string | null): boolean {
  return normalizeVelocityColormap(raw).endsWith("_r");
}

export function toggleVelocityColormapReverse(raw?: string | null): InsarVelocityColormap {
  return normalizeVelocityColormap(toggleCrameriReverse(normalizeVelocityColormap(raw)));
}

export function getColormapPolarityInfo(raw?: string | null): InsarColormapPolarityInfo {
  const canonicalId = normalizeVelocityColormap(raw);
  const meta = getCrameriPresetMeta(canonicalId);
  const isReversed = canonicalId.endsWith("_r");
  const pol = meta.polarity;
  // preset.polarity describes the canonical preset direction (which may itself be reversed, e.g. vik_r).
  const flippedFromPreset = Boolean(isReversed !== meta.reversed);
  const negKey = pol ? (flippedFromPreset ? pol.positiveColorKey : pol.negativeColorKey) : null;
  const posKey = pol ? (flippedFromPreset ? pol.negativeColorKey : pol.positiveColorKey) : null;
  return {
    canonicalId,
    base: meta.base,
    category: meta.category,
    isReversed,
    zeroAnchored: meta.zeroAnchored,
    recommendedDarkMode: meta.recommendedDarkMode,
    negativeColorKey: negKey,
    neutralColorKey: pol?.neutralColorKey ?? null,
    positiveColorKey: posKey,
  };
}

export function normalizeVelocityColormap(raw?: string | null): InsarVelocityColormap {
  const key = (raw ?? DEFAULT_VELOCITY_COLORMAP).trim().toLowerCase();
  if (!key) return DEFAULT_VELOCITY_COLORMAP;
  const alias = CRAMERI_LEGACY_ALIASES[key];
  if (alias) return alias;
  if (key.endsWith("_r")) {
    const base = CRAMERI_CANONICAL_BASES[key.slice(0, -2)];
    if (base) return `${base}_r`;
  }
  const direct = CRAMERI_CANONICAL_BASES[key];
  if (direct) return direct;
  return DEFAULT_VELOCITY_COLORMAP;
}

export function getVelocityColormapGradient(
  raw?: string | null,
  stretchSpec?: InsarStretchSpec | null,
): string {
  const cmap = normalizeVelocityColormap(raw);
  if (
    stretchSpec?.mode === "asymmetric" &&
    isCrameriZeroAnchored(cmap) &&
    isValidAsymmetricRange(stretchSpec.vmin, stretchSpec.vmax)
  ) {
    const zeroPct = computeAsymmetricZeroPct(stretchSpec.vmin, stretchSpec.vmax);
    if (zeroPct !== null) {
      return getCrameriLegendGradient(cmap, zeroPct);
    }
  }
  return getCrameriLegendGradient(cmap);
}

export const TWILIGHT_SHIFTED_LEGEND_GRADIENT =
  "linear-gradient(90deg, rgb(47, 20, 54) 0%, rgb(98, 62, 146) 12.5%, rgb(89, 134, 198) 25%, rgb(152, 193, 217) 37.5%, rgb(226, 217, 226) 50%, rgb(216, 165, 128) 62.5%, rgb(191, 92, 82) 75%, rgb(123, 38, 74) 87.5%, rgb(47, 20, 54) 100%)";

export const VIRIDIS_LEGEND_GRADIENT =
  "linear-gradient(90deg, rgb(68, 1, 84) 0%, rgb(72, 40, 120) 12.5%, rgb(62, 74, 137) 25%, rgb(49, 104, 142) 37.5%, rgb(38, 130, 142) 50%, rgb(31, 158, 137) 62.5%, rgb(53, 183, 121) 75%, rgb(109, 205, 89) 87.5%, rgb(253, 231, 37) 100%)";

export interface MintpyPixelTimeSeriesInput {
  dates: readonly string[];
  raw_mm: readonly number[];
  corrected_mm: readonly number[];
  fitted_mm: readonly number[];
  residual_mm?: readonly number[];
}

export interface PinnedPixelSeriesInput {
  id: string;
  label: string;
  color: string;
  row: number;
  col: number;
  lat?: number | null;
  lon?: number | null;
  velocityMmYr?: number | null;
  velocityStdMmYr?: number | null;
  temporalCoherence?: number | null;
  demHeightM?: number | null;
  dates: readonly string[];
  correctedMm: readonly number[];
}

export interface MintpySeriesPoint {
  date: string;
  dateKey: string;
  label: string;
  x: number;
  yRaw: number;
  yCorrected: number;
  yFitted: number;
  rawMm: number;
  correctedMm: number;
  fittedMm: number;
  residualMm: number;
  weatherRisk: boolean;
}

export interface PinnedSeriesGeometry {
  id: string;
  label: string;
  color: string;
  polyline: string;
  points: Array<{ date: string; x: number; y: number; valueMm: number }>;
}

export interface MintpyTimeSeriesGeometry {
  width: number;
  height: number;
  plotBox: { x0: number; y0: number; x1: number; y1: number };
  yMinMm: number;
  yMaxMm: number;
  yZeroY: number | null;
  yTicks: Array<{ valueMm: number; y: number; label: string }>;
  points: MintpySeriesPoint[];
  rawPolyline: string;
  correctedPolyline: string;
  fittedPolyline: string;
  pinnedPolylines: PinnedSeriesGeometry[];
}

export interface BuildMintpySeriesOptions {
  flaggedDates?: readonly string[];
  pinnedSeries?: readonly PinnedPixelSeriesInput[];
}

export function normalizeDateKey(raw: string): string {
  const digits = raw.replace(/[^0-9]/g, "");
  return digits.length >= 8 ? digits.slice(0, 8) : raw.trim();
}

function formatShortDate(raw: string): string {
  const digits = raw.replace(/[^0-9]/g, "");
  if (digits.length >= 8) {
    return `${digits.slice(2, 4)}-${digits.slice(4, 6)}-${digits.slice(6, 8)}`;
  }
  return raw;
}

function formatFullDate(digits: string): string {
  return `${digits.slice(0, 4)}-${digits.slice(4, 6)}-${digits.slice(6, 8)}`;
}

export function extractPairDatesFromFilename(
  filename: string
): { refDate: string; secDate: string; temporalDays: number | null } | null {
  const match = filename.match(/(?:^|[_-])(20\d{6})(?:T\d{6})?[_-](20\d{6})(?:T\d{6})?(?:[_.-]|$)/);
  if (!match) return null;
  const d1 = match[1];
  const d2 = match[2];
  const ms1 = Date.UTC(
    Number(d1.slice(0, 4)),
    Number(d1.slice(4, 6)) - 1,
    Number(d1.slice(6, 8))
  );
  const ms2 = Date.UTC(
    Number(d2.slice(0, 4)),
    Number(d2.slice(4, 6)) - 1,
    Number(d2.slice(6, 8))
  );
  const temporalDays =
    Number.isFinite(ms1) && Number.isFinite(ms2)
      ? Math.abs(Math.round((ms2 - ms1) / 86400000))
      : null;
  return {
    refDate: formatFullDate(d1),
    secDate: formatFullDate(d2),
    temporalDays,
  };
}

export interface NiceAxisTicksResult {
  min: number;
  max: number;
  step: number;
  ticks: number[];
}

/**
 * Computes clean rounded 1-2-5 axis ticks covering [rawMin, rawMax],
 * always including exact 0 when the interval spans zero.
 */
export function computeNiceTimeSeriesTicks(
  rawMin: number,
  rawMax: number,
  targetTickCount = 5,
): NiceAxisTicksResult {
  let lo = Number.isFinite(rawMin) ? rawMin : -5;
  let hi = Number.isFinite(rawMax) ? rawMax : 5;
  if (lo > hi) [lo, hi] = [hi, lo];
  if (Math.abs(hi - lo) < 1e-6) {
    lo -= 5;
    hi += 5;
  }
  const desiredIntervals = Math.max(2, targetTickCount - 1);
  const roughStep = (hi - lo) / desiredIntervals;
  const pow10 = Math.pow(10, Math.floor(Math.log10(roughStep)));
  const fraction = roughStep / pow10;
  let niceBase = 10;
  if (fraction <= 1) niceBase = 1;
  else if (fraction <= 2) niceBase = 2;
  else if (fraction <= 2.5) niceBase = 2.5;
  else if (fraction <= 5) niceBase = 5;
  const step = niceBase * pow10;

  const niceMin = Math.floor(lo / step) * step;
  const niceMax = Math.ceil(hi / step) * step;
  const ticks: number[] = [];
  const count = Math.min(12, Math.max(2, Math.round((niceMax - niceMin) / step) + 1));
  for (let i = 0; i < count; i += 1) {
    const rawVal = niceMin + i * step;
    const cleaned = Math.abs(rawVal) < step * 1e-6 ? 0 : Number(rawVal.toFixed(6));
    ticks.push(cleaned);
  }
  if (niceMin <= 0 && niceMax >= 0 && !ticks.some((v) => Math.abs(v) < 1e-9)) {
    ticks.push(0);
    ticks.sort((a, b) => a - b);
  }
  return {
    min: ticks[0] ?? niceMin,
    max: ticks[ticks.length - 1] ?? niceMax,
    step,
    ticks,
  };
}

export function formatNiceTickLabel(val: number, step?: number): string {
  if (Math.abs(val) < 1e-9) return "0";
  if (typeof step === "number" && Number.isFinite(step) && step > 0) {
    let decimals = 0;
    if (step < 1) {
      const baseDecimals = Math.ceil(-Math.log10(step));
      const scaled = step * Math.pow(10, baseDecimals);
      const needsExtra = Math.abs(scaled - Math.round(scaled)) > 1e-4;
      decimals = Math.min(4, baseDecimals + (needsExtra ? 1 : 0));
    } else if (Math.abs(step - Math.round(step)) > 1e-4) {
      decimals = 1;
    }
    if (decimals === 0) return String(Math.round(val));
    return val.toFixed(decimals);
  }
  if (Math.abs(val - Math.round(val)) < 1e-6) return String(Math.round(val));
  return val.toFixed(1);
}

export function buildMintpyTimeSeriesGeometry(
  input: MintpyPixelTimeSeriesInput,
  width = 520,
  height = 220,
  options?: BuildMintpySeriesOptions
): MintpyTimeSeriesGeometry | null {
  const n = input.dates.length;
  if (n === 0 || input.corrected_mm.length !== n) {
    return null;
  }

  const plotBox = { x0: 54, y0: 20, x1: width - 32, y1: height - 34 };
  const flaggedSet = new Set((options?.flaggedDates ?? []).map(normalizeDateKey));
  const pinnedSeries = options?.pinnedSeries ?? [];

  const allVals: number[] = [];
  for (let i = 0; i < n; i += 1) {
    for (const arr of [input.raw_mm, input.corrected_mm, input.fitted_mm]) {
      const v = arr[i];
      if (typeof v === "number" && Number.isFinite(v)) {
        allVals.push(v);
      }
    }
  }
  for (const pin of pinnedSeries) {
    for (const v of pin.correctedMm) {
      if (typeof v === "number" && Number.isFinite(v)) {
        allVals.push(v);
      }
    }
  }
  if (allVals.length === 0) {
    return null;
  }

  const dataMin = Math.min(...allVals, 0);
  const dataMax = Math.max(...allVals, 0);
  const niceAxis = computeNiceTimeSeriesTicks(dataMin, dataMax, 5);
  const vMin = niceAxis.min;
  const vMax = niceAxis.max;

  const mapX = (idx: number) =>
    n === 1
      ? (plotBox.x0 + plotBox.x1) * 0.5
      : plotBox.x0 + (idx / (n - 1)) * (plotBox.x1 - plotBox.x0);
  const mapY = (val: number) =>
    plotBox.y1 - ((val - vMin) / (vMax - vMin)) * (plotBox.y1 - plotBox.y0);

  const dateToIndex = new Map<string, number>();
  const points: MintpySeriesPoint[] = [];
  for (let i = 0; i < n; i += 1) {
    const corr = Number.isFinite(input.corrected_mm[i]) ? input.corrected_mm[i] : 0;
    const raw = Number.isFinite(input.raw_mm[i]) ? input.raw_mm[i] : corr;
    const fit = Number.isFinite(input.fitted_mm[i]) ? input.fitted_mm[i] : corr;
    const residualCandidate = input.residual_mm?.[i];
    const residual =
      typeof residualCandidate === "number" && Number.isFinite(residualCandidate)
        ? residualCandidate
        : corr - fit;
    const key = normalizeDateKey(input.dates[i]);
    dateToIndex.set(key, i);
    points.push({
      date: input.dates[i],
      dateKey: key,
      label: formatShortDate(input.dates[i]),
      x: mapX(i),
      yRaw: mapY(raw),
      yCorrected: mapY(corr),
      yFitted: mapY(fit),
      rawMm: raw,
      correctedMm: corr,
      fittedMm: fit,
      residualMm: residual,
      weatherRisk: flaggedSet.has(key),
    });
  }

  const yTicks: Array<{ valueMm: number; y: number; label: string }> = niceAxis.ticks.map(
    (val) => ({
      valueMm: val,
      y: mapY(val),
      label: formatNiceTickLabel(val, niceAxis.step),
    }),
  );

  const yZeroY = vMin <= 0 && vMax >= 0 ? mapY(0) : null;
  const toPolyline = (getter: (p: MintpySeriesPoint) => number) =>
    points.map((p) => `${p.x.toFixed(1)},${getter(p).toFixed(1)}`).join(" ");

  const pinnedPolylines: PinnedSeriesGeometry[] = [];
  for (const pin of pinnedSeries) {
    const pts: Array<{ date: string; x: number; y: number; valueMm: number }> = [];
    for (let j = 0; j < pin.dates.length; j += 1) {
      const val = pin.correctedMm[j];
      if (!Number.isFinite(val)) continue;
      const idx = dateToIndex.get(normalizeDateKey(pin.dates[j]));
      if (idx === undefined) continue;
      pts.push({
        date: pin.dates[j],
        x: mapX(idx),
        y: mapY(val),
        valueMm: val,
      });
    }
    if (pts.length > 0) {
      pinnedPolylines.push({
        id: pin.id,
        label: pin.label,
        color: pin.color,
        polyline: pts.map((p) => `${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(" "),
        points: pts,
      });
    }
  }

  return {
    width,
    height,
    plotBox,
    yMinMm: vMin,
    yMaxMm: vMax,
    yZeroY,
    yTicks,
    points,
    rawPolyline: toPolyline((p) => p.yRaw),
    correctedPolyline: toPolyline((p) => p.yCorrected),
    fittedPolyline: toPolyline((p) => p.yFitted),
    pinnedPolylines,
  };
}

/**
 * Choose X-axis date-label indexes for the MintPy time-series SVG without
 * letting interior ticks collide with the final date label (or each other).
 * The last date is always kept and any candidate closer than `minGapPx` to
 * the last date (or to the previous kept label) is suppressed.
 */
export function selectTimeSeriesXAxisLabelIndexes(
  points: readonly { x: number }[],
  options?: { minGapPx?: number; maxLabels?: number }
): number[] {
  const n = points.length;
  if (n <= 0) return [];
  const minGap = options?.minGapPx ?? 60;
  const maxLabels = options?.maxLabels ?? 6;
  const last = n - 1;
  const candidates = new Set<number>();
  if (n <= 8) {
    for (let i = 0; i < n; i += 1) candidates.add(i);
  } else {
    candidates.add(0);
    const step = Math.max(1, Math.ceil(n / Math.max(1, maxLabels - 1)));
    for (let i = step; i < last; i += step) candidates.add(i);
  }
  const sorted = [...candidates].sort((a, b) => a - b);
  const selected: number[] = [];
  const lastX = points[last].x;
  for (const idx of sorted) {
    if (idx === last) continue;
    if (n > 1 && Math.abs(points[idx].x - lastX) < minGap) continue;
    const prev = selected[selected.length - 1];
    if (prev !== undefined && Math.abs(points[idx].x - points[prev].x) < minGap) continue;
    selected.push(idx);
  }
  if (n === 1) {
    if (selected.length === 0) selected.push(0);
  } else {
    selected.push(last);
  }
  return selected;
}

export function formatPixelSeriesTsv(params: {
  row: number;
  col: number;
  lat?: number | null;
  lon?: number | null;
  dates: readonly string[];
  rawMm: readonly number[];
  correctedMm: readonly number[];
  fittedMm: readonly number[];
  residualMm?: readonly number[];
  flaggedDates?: readonly string[];
}): string {
  const flaggedSet = new Set((params.flaggedDates ?? []).map(normalizeDateKey));
  const loc =
    params.lat != null && params.lon != null
      ? `lat=${params.lat.toFixed(5)} lon=${params.lon.toFixed(5)}`
      : `row=${params.row} col=${params.col}`;
  const header = `# EOStage MintPy Time Series (${loc}, row=${params.row}, col=${params.col})\ndate\traw_mm\tcorrected_mm\tfitted_mm\tresidual_mm\tweather_risk`;
  const rows = params.dates.map((d, i) => {
    const corr = params.correctedMm[i];
    const raw = params.rawMm[i];
    const hasFit = params.fittedMm.length === params.dates.length;
    const fit = hasFit ? params.fittedMm[i] : undefined;
    const res =
      params.residualMm && params.residualMm.length === params.dates.length
        ? params.residualMm[i]
        : hasFit && typeof corr === "number" && Number.isFinite(corr) && typeof fit === "number" && Number.isFinite(fit)
          ? corr - fit
          : undefined;
    const fmtNum = (v: number | undefined): string =>
      typeof v === "number" && Number.isFinite(v) ? v.toFixed(2) : "";
    const risk = flaggedSet.has(normalizeDateKey(d)) ? "high_rain_or_wind" : "normal";
    return `${d}\t${fmtNum(raw)}\t${fmtNum(corr)}\t${fmtNum(fit)}\t${fmtNum(res)}\t${risk}`;
  });
  return [header, ...rows].join("\n");
}
