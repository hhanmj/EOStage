import type {
  DesktopS1BurstSafeEsdWarning,
  DesktopS1BurstSafePlanBurstInput,
  DesktopS1BurstSafePlanReport,
  DesktopS1BurstSafePlanRequest,
  DesktopS1BurstSafeSbasIncompleteDate,
  DesktopS1BurstSafeSbasTrackSummary,
} from "./desktopShellBridge";

interface ParsedLocalBurst {
  burst_id: string;
  platform: string;
  relative_orbit: number;
  relative_burst_id: number;
  subswath: string;
  polarization: string;
  acquisition_date: string;
  group_key: string;
}

const BURST_ID_RE =
  /^(S1[A-D]?)[-_](\d+)[-_](IW[123])[-_](\d{8})T(\d{6})[-_](VV|VH|HH|HV)[-_][A-Za-z0-9]+(?:-BURST)?$/i;

function parseLocalBurst(input: DesktopS1BurstSafePlanBurstInput): ParsedLocalBurst | null {
  const id = input.burst_id.trim().replace(/^ASF::SLC-BURST::/i, "").trim();
  if (!id) return null;
  const match = BURST_ID_RE.exec(id);
  if (match) {
    const platform = (input.platform ?? match[1]).toUpperCase();
    const relative_burst_id = input.relative_burst_id ?? Number.parseInt(match[2], 10);
    const subswath = (input.subswath ?? match[3]).toUpperCase();
    const rawDate = match[4];
    const acquisition_date =
      input.acquisition_date && input.acquisition_date.trim().length >= 10
        ? input.acquisition_date.trim().slice(0, 10)
        : `${rawDate.slice(0, 4)}-${rawDate.slice(4, 6)}-${rawDate.slice(6, 8)}`;
    const polarization = (input.polarization ?? match[6]).toUpperCase();
    const relative_orbit = input.relative_orbit ?? 0;
    const group_key =
      typeof input.mission_data_take_id === "number"
        ? `${platform}:${String(input.mission_data_take_id).padStart(6, "0")}`
        : `${platform}:${String(relative_orbit).padStart(3, "0")}:${acquisition_date}`;
    return {
      burst_id: id,
      platform,
      relative_orbit,
      relative_burst_id,
      subswath,
      polarization,
      acquisition_date,
      group_key,
    };
  }
  if (
    input.subswath &&
    input.polarization &&
    typeof input.relative_burst_id === "number" &&
    input.acquisition_date &&
    input.acquisition_date.trim().length >= 10
  ) {
    const platform = (input.platform ?? "S1A").toUpperCase();
    const subswath = input.subswath.toUpperCase();
    const polarization = input.polarization.toUpperCase();
    const acquisition_date = input.acquisition_date.trim().slice(0, 10);
    const relative_orbit = input.relative_orbit ?? 0;
    const group_key =
      typeof input.mission_data_take_id === "number"
        ? `${platform}:${String(input.mission_data_take_id).padStart(6, "0")}`
        : `${platform}:${String(relative_orbit).padStart(3, "0")}:${acquisition_date}`;
    return {
      burst_id: id,
      platform,
      relative_orbit,
      relative_burst_id: input.relative_burst_id,
      subswath,
      polarization,
      acquisition_date,
      group_key,
    };
  }
  return null;
}

function longestContiguousRun(sortedIds: number[]): number[] {
  if (sortedIds.length === 0) return [];
  let bestStart = 0;
  let bestLen = 1;
  let curStart = 0;
  let curLen = 1;
  for (let i = 1; i < sortedIds.length; i += 1) {
    if (sortedIds[i] === sortedIds[i - 1] + 1) {
      curLen += 1;
      if (curLen > bestLen) {
        bestLen = curLen;
        bestStart = curStart;
      }
    } else {
      curStart = i;
      curLen = 1;
    }
  }
  return sortedIds.slice(bestStart, bestStart + bestLen);
}

/**
 * Deterministic browser/test fallback mirror of `application_plan_s1_burst_safe`.
 */
export function computeLocalS1BurstSafePlan(
  request: DesktopS1BurstSafePlanRequest,
): DesktopS1BurstSafePlanReport {
  const selected: ParsedLocalBurst[] = [];
  const unparseable_burst_ids: string[] = [];
  for (const item of request.selected_bursts) {
    const parsed = parseLocalBurst(item);
    if (parsed) selected.push(parsed);
    else if (item.burst_id.trim()) unparseable_burst_ids.push(item.burst_id.trim());
  }
  const candidates = (request.candidate_batch_bursts ?? [])
    .map(parseLocalBurst)
    .filter((b): b is ParsedLocalBurst => b !== null);

  const subswaths = new Set<string>();
  const polarizations = new Set<string>();
  const selectedIds = new Set<string>();
  const acqGroups = new Map<string, ParsedLocalBurst[]>();

  for (const b of selected) {
    subswaths.add(b.subswath);
    polarizations.add(b.polarization);
    selectedIds.add(b.burst_id);
    const arr = acqGroups.get(b.group_key) ?? [];
    arr.push(b);
    acqGroups.set(b.group_key, arr);
  }

  const esd_warnings: DesktopS1BurstSafeEsdWarning[] = [];
  for (const [group_key, groupBursts] of Array.from(acqGroups.entries()).sort(([a], [b]) =>
    a.localeCompare(b),
  )) {
    const byStream = new Map<string, ParsedLocalBurst[]>();
    for (const b of groupBursts) {
      const sk = `${b.subswath}|${b.polarization}`;
      const arr = byStream.get(sk) ?? [];
      arr.push(b);
      byStream.set(sk, arr);
    }
    for (const [, streamBursts] of Array.from(byStream.entries()).sort(([a], [b]) =>
      a.localeCompare(b),
    )) {
      const distinctRelIds = new Set(streamBursts.map((b) => b.relative_burst_id));
      if (distinctRelIds.size < 2) {
        const anchor = streamBursts[0];
        const neighbors = candidates
          .filter(
            (c) =>
              c.platform === anchor.platform &&
              c.acquisition_date === anchor.acquisition_date &&
              c.subswath === anchor.subswath &&
              c.polarization === anchor.polarization &&
              !selectedIds.has(c.burst_id) &&
              !distinctRelIds.has(c.relative_burst_id) &&
              Array.from(distinctRelIds).some((id) => Math.abs(id - c.relative_burst_id) === 1),
          )
          .sort((a, b) => a.relative_burst_id - b.relative_burst_id || a.burst_id.localeCompare(b.burst_id));
        const seenNeighborIds = new Set<string>();
        const suggested_neighbor_burst_ids: string[] = [];
        for (const n of neighbors) {
          if (!seenNeighborIds.has(n.burst_id)) {
            seenNeighborIds.add(n.burst_id);
            suggested_neighbor_burst_ids.push(n.burst_id);
          }
        }
        esd_warnings.push({
          group_key,
          acquisition_date: anchor.acquisition_date,
          subswath: anchor.subswath,
          polarization: anchor.polarization,
          burst_count: distinctRelIds.size,
          min_required: 2,
          suggested_neighbor_burst_ids,
        });
      }
    }
  }

  const distinctDates = new Set(selected.map((b) => b.acquisition_date));
  const sbas_tracks: DesktopS1BurstSafeSbasTrackSummary[] = [];
  if (distinctDates.size >= 2) {
    const byTrack = new Map<string, ParsedLocalBurst[]>();
    for (const b of selected) {
      const tk = `${b.relative_orbit}|${b.subswath}|${b.polarization}`;
      const arr = byTrack.get(tk) ?? [];
      arr.push(b);
      byTrack.set(tk, arr);
    }
    for (const [, trackBursts] of Array.from(byTrack.entries()).sort(([a], [b]) =>
      a.localeCompare(b),
    )) {
      const byDate = new Map<string, Set<number>>();
      for (const b of trackBursts) {
        const set = byDate.get(b.acquisition_date) ?? new Set<number>();
        set.add(b.relative_burst_id);
        byDate.set(b.acquisition_date, set);
      }
      if (byDate.size < 2) continue;
      const dates = Array.from(byDate.keys()).sort();
      const firstSet = byDate.get(dates[0])!;
      const intersection = Array.from(firstSet)
        .filter((id) => dates.every((d) => byDate.get(d)!.has(id)))
        .sort((a, b) => a - b);
      let recommended = longestContiguousRun(intersection);
      if (recommended.length === 0) {
        const allIds = Array.from(new Set(trackBursts.map((b) => b.relative_burst_id))).sort(
          (a, b) => a - b,
        );
        recommended = longestContiguousRun(allIds);
      }
      let complete_date_count = 0;
      const incomplete_dates: DesktopS1BurstSafeSbasIncompleteDate[] = [];
      for (const d of dates) {
        const present = byDate.get(d)!;
        const missing = recommended.filter((id) => !present.has(id));
        if (missing.length === 0) {
          complete_date_count += 1;
        } else {
          incomplete_dates.push({
            acquisition_date: d,
            missing_relative_burst_ids: missing,
          });
        }
      }
      const sample = trackBursts[0];
      sbas_tracks.push({
        track_number: sample.relative_orbit,
        subswath: sample.subswath,
        polarization: sample.polarization,
        recommended_common_burst_ids: recommended,
        total_dates: dates.length,
        complete_date_count,
        incomplete_dates,
      });
    }
  }

  return {
    acquisition_group_count: acqGroups.size,
    predicted_safe_count: acqGroups.size,
    selected_burst_count: selected.length,
    subswaths: Array.from(subswaths).sort(),
    polarizations: Array.from(polarizations).sort(),
    esd_warnings,
    sbas_tracks,
    requires_paired_assets: true,
    unparseable_burst_ids,
  };
}

/**
 * When Sentinel-1 `.SAFE` reconstruction is enabled with `duplicatePolicy === "skip"`,
 * keep all selected burst IDs in `itemIds` (with `reacquire_requested: false`) so
 * scheduler D3 `local_scan` reuses existing on-disk bursts in-task (`Skipped`) and
 * assembles the complete `.SAFE` without false `S1_BURST_SAFE_GAP` or 0-item aborts.
 */
export function resolveS1SafeDuplicateSkipSelection(params: {
  candidateProductIds: string[];
  resolvedItemIds: string[];
  resolvedSkipIds: string[];
  reconstructSafe: boolean;
  duplicatePolicy: string;
}): { itemIds: string[]; skipIds: string[] } {
  if (params.reconstructSafe && params.duplicatePolicy === "skip") {
    return {
      itemIds: [...params.candidateProductIds],
      skipIds: [],
    };
  }
  return {
    itemIds: params.resolvedItemIds,
    skipIds: params.resolvedSkipIds,
  };
}
