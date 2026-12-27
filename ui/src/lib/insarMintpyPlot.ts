/**
 * Pure SVG geometry and scientific color helpers for MintPy velocity previews
 * and single-pixel displacement time-series curves.
 * Keeps literal hex palette tokens out of TSX components (`w545SettingsTokens` clean).
 */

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

export type InsarVelocityColormap = "turbo_r" | "jet_r" | "rdbu_r";

/**
 * Exact 17-stop Google `turbo_r` colormap (reversed Turbo):
 * 0% (negative = subsidence / away) = `#7a0403` (deep red),
 * 50% (zero = stable) = `#a4fc3c` (green),
 * 100% (positive = uplift / toward) = `#30123b` (deep blue).
 */
export const TURBO_R_LEGEND_GRADIENT =
  "linear-gradient(90deg, #7a0403 0%, #a31201 6.25%, #c72703 12.5%, #e2430a 18.75%, #f46516 25%, #fb8c27 31.25%, #f9b538 37.5%, #ead939 43.75%, #a4fc3c 50%, #6dfe62 56.25%, #32f298 62.5%, #18d7cb 68.75%, #1eb2ec 75%, #3e86fa 81.25%, #465acd 87.5%, #3e358e 93.75%, #30123b 100%)";

/**
 * Classic matplotlib `jet_r` rainbow colormap:
 * 0% (negative = subsidence / away) = `#7f0000` (dark red),
 * 50% (zero = stable) = `#7cff7a` (green),
 * 100% (positive = uplift / toward) = `#00007f` (dark blue).
 */
export const JET_R_LEGEND_GRADIENT =
  "linear-gradient(90deg, #7f0000 0%, #df0000 12.5%, #ff6800 25%, #ffda00 37.5%, #7cff7a 50%, #00e8d4 62.5%, #007cff 75%, #0000f1 87.5%, #00007f 100%)";

export const RDBU_R_LEGEND_GRADIENT =
  "linear-gradient(90deg, #053061 0%, #2166ac 17%, #4393c3 33%, #92c5de 42%, #f7f7f7 50%, #f4a582 58%, #d6604d 67%, #b2182b 83%, #67001f 100%)";

export function normalizeVelocityColormap(raw?: string | null): InsarVelocityColormap {
  const key = (raw ?? "turbo_r").trim().toLowerCase();
  if (key === "jet_r" || key === "rdbu_r" || key === "turbo_r") return key;
  return "turbo_r";
}

export function getVelocityColormapGradient(raw?: string | null): string {
  const cmap = normalizeVelocityColormap(raw);
  if (cmap === "jet_r") return JET_R_LEGEND_GRADIENT;
  if (cmap === "rdbu_r") return RDBU_R_LEGEND_GRADIENT;
  return TURBO_R_LEGEND_GRADIENT;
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

  let vMin = Math.min(...allVals, 0);
  let vMax = Math.max(...allVals, 0);
  if (Math.abs(vMax - vMin) < 1e-3) {
    vMin -= 5;
    vMax += 5;
  } else {
    const pad = (vMax - vMin) * 0.12;
    vMin -= pad;
    vMax += pad;
  }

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

  const tickCount = 5;
  const yTicks: Array<{ valueMm: number; y: number; label: string }> = [];
  for (let i = 0; i < tickCount; i += 1) {
    const frac = i / (tickCount - 1);
    const val = vMin + frac * (vMax - vMin);
    yTicks.push({
      valueMm: val,
      y: mapY(val),
      label: Math.abs(val) >= 100 ? val.toFixed(0) : val.toFixed(1),
    });
  }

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
    const corr = params.correctedMm[i] ?? 0;
    const raw = params.rawMm[i] ?? corr;
    const fit = params.fittedMm[i] ?? corr;
    const res = params.residualMm?.[i] ?? corr - fit;
    const risk = flaggedSet.has(normalizeDateKey(d)) ? "high_rain_or_wind" : "normal";
    return `${d}\t${raw.toFixed(2)}\t${corr.toFixed(2)}\t${fit.toFixed(2)}\t${res.toFixed(2)}\t${risk}`;
  });
  return [header, ...rows].join("\n");
}
