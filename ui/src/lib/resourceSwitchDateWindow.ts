export interface DateRange {
  start: string;
  end: string;
}

interface HistoricalEraWindow {
  min: string;
  max: string;
  defaultStart: string;
  defaultEnd: string;
}

const HISTORICAL_ARCHIVE_ERA_WINDOWS: Record<string, HistoricalEraWindow> = {
  "science.usgs.declass.v1": {
    min: "1960-01-01",
    max: "1984-12-31",
    defaultStart: "1960-01-01",
    defaultEnd: "1984-12-31",
  },
  "science.isro.irs1a.liss.v1": {
    min: "1988-01-01",
    max: "1996-12-31",
    defaultStart: "1989-01-01",
    defaultEnd: "1989-12-31",
  },
};

const CLAMPED_SERIES_WINDOWS: Record<string, HistoricalEraWindow> = {
  "science.whu.clcd.v1": {
    min: "1985-01-01",
    max: "2025-12-31",
    defaultStart: "2020-01-01",
    defaultEnd: "2025-12-31",
  },
};

export function defaultRecentDateRange(now: Date = new Date()): DateRange {
  const end = now.toISOString().split("T")[0];
  const start = new Date(now.getTime());
  start.setMonth(start.getMonth() - 3);
  return {
    start: start.toISOString().split("T")[0],
    end,
  };
}

export interface ResolveDateWindowInput {
  prevResourceId: string;
  nextResourceId: string;
  current: DateRange;
  savedPreHistorical: DateRange | null;
  fallbackModern: DateRange;
}

export interface ResolveDateWindowOutput {
  next: DateRange;
  nextSavedPreHistorical: DateRange | null;
  changed: boolean;
}

export function resolveDateWindowOnResourceSwitch({
  prevResourceId,
  nextResourceId,
  current,
  savedPreHistorical,
  fallbackModern,
}: ResolveDateWindowInput): ResolveDateWindowOutput {
  const histTarget = HISTORICAL_ARCHIVE_ERA_WINDOWS[nextResourceId];
  if (histTarget) {
    // Preserve the caller's original modern window across consecutive historical switches (e.g. modern -> IRS-1A -> Declass).
    const prevIsHistorical = Boolean(HISTORICAL_ARCHIVE_ERA_WINDOWS[prevResourceId]);
    const nextSaved =
      savedPreHistorical ??
      (!prevIsHistorical && current.end > "1996-12-31" ? { ...current } : null);

    const outOfRange =
      !current.start ||
      !current.end ||
      current.start < histTarget.min ||
      current.start > histTarget.max ||
      current.end < histTarget.min ||
      current.end > histTarget.max ||
      current.start > current.end;

    const next: DateRange = outOfRange
      ? { start: histTarget.defaultStart, end: histTarget.defaultEnd }
      : { ...current };

    return {
      next,
      nextSavedPreHistorical: nextSaved,
      changed: next.start !== current.start || next.end !== current.end,
    };
  }

  let base: DateRange = { ...current };
  let nextSaved: DateRange | null = savedPreHistorical;

  if (HISTORICAL_ARCHIVE_ERA_WINDOWS[prevResourceId]) {
    if (savedPreHistorical) {
      base = { ...savedPreHistorical };
      nextSaved = null;
    } else if (current.end <= "1996-12-31") {
      base = { ...fallbackModern };
      nextSaved = null;
    }
  }

  const clampedTarget = CLAMPED_SERIES_WINDOWS[nextResourceId];
  if (clampedTarget) {
    const startInvalid =
      !base.start ||
      base.start < clampedTarget.min ||
      base.start > clampedTarget.max;
    const endInvalid =
      !base.end ||
      base.end < clampedTarget.min ||
      base.end > clampedTarget.max;
    const inverted = Boolean(base.start && base.end && base.start > base.end);
    if (inverted) {
      base = {
        start: clampedTarget.defaultStart,
        end: clampedTarget.defaultEnd,
      };
    } else {
      base = {
        start: startInvalid ? clampedTarget.defaultStart : base.start,
        end: endInvalid ? clampedTarget.defaultEnd : base.end,
      };
    }
  }

  return {
    next: base,
    nextSavedPreHistorical: nextSaved,
    changed: base.start !== current.start || base.end !== current.end,
  };
}
