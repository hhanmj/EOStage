import type { SceneRow } from "./bridge";
import type {
  DesktopS1BurstEsdAnchorInput,
  DesktopS1BurstEsdNeighborItem,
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
  pass_direction: string;
  group_key: string;
}

const BURST_ID_RE =
  /^(S1[A-D]?)[-_](\d+)[-_](IW[123])[-_](\d{8})T(\d{6})[-_](VV|VH|HH|HV)[-_][A-Za-z0-9]+(?:-BURST)?$/i;

export function normalizeS1Platform(raw?: string | null): string {
  const cleaned = (raw ?? "").trim().toUpperCase().replace(/[\s_-]+/g, "");
  if (!cleaned) return "";
  if (cleaned === "S1A" || cleaned === "SENTINEL1A") return "S1A";
  if (cleaned === "S1B" || cleaned === "SENTINEL1B") return "S1B";
  if (cleaned === "S1C" || cleaned === "SENTINEL1C") return "S1C";
  if (cleaned === "S1D" || cleaned === "SENTINEL1D") return "S1D";
  if (cleaned === "S1" || cleaned === "SENTINEL1") return "S1";
  return cleaned;
}

export function normalizeOrbitDirection(raw?: string | null): string {
  const cleaned = (raw ?? "").trim().toUpperCase();
  if (!cleaned) return "";
  if (cleaned === "ASC" || cleaned === "ASCENDING") return "ASCENDING";
  if (cleaned === "DESC" || cleaned === "DESCENDING") return "DESCENDING";
  return cleaned;
}

function platformsCompatible(a: string, b: string): boolean {
  if (!a || !b) return true;
  if (a === b) return true;
  return a === "S1" || b === "S1";
}

function stripBurstPrefix(raw: string): string {
  return raw.trim().replace(/^ASF::SLC-BURST::/i, "").trim();
}

function parseLocalBurst(input: DesktopS1BurstSafePlanBurstInput): ParsedLocalBurst | null {
  const id = stripBurstPrefix(input.burst_id);
  if (!id) return null;
  const match = BURST_ID_RE.exec(id);
  if (match) {
    const platform = normalizeS1Platform(input.platform) || normalizeS1Platform(match[1]) || match[1].toUpperCase();
    const relative_burst_id = input.relative_burst_id ?? Number.parseInt(match[2], 10);
    const subswath = (input.subswath ?? match[3]).toUpperCase();
    const rawDate = match[4];
    const acquisition_date =
      input.acquisition_date && input.acquisition_date.trim().length >= 10
        ? input.acquisition_date.trim().slice(0, 10)
        : `${rawDate.slice(0, 4)}-${rawDate.slice(4, 6)}-${rawDate.slice(6, 8)}`;
    const polarization = (input.polarization ?? match[6]).toUpperCase();
    const relative_orbit = input.relative_orbit ?? 0;
    const pass_direction = normalizeOrbitDirection(input.pass_direction);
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
      pass_direction,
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
    const platform = normalizeS1Platform(input.platform) || "S1A";
    const subswath = input.subswath.toUpperCase();
    const polarization = input.polarization.toUpperCase();
    const acquisition_date = input.acquisition_date.trim().slice(0, 10);
    const relative_orbit = input.relative_orbit ?? 0;
    const pass_direction = normalizeOrbitDirection(input.pass_direction);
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
      pass_direction,
      group_key,
    };
  }
  return null;
}

export interface S1BurstEsdAutoCompletedGroup {
  group_key: string;
  acquisition_date: string;
  subswath: string;
  polarization: string;
  added_burst_ids: string[];
}

export interface S1BurstEsdUnresolvedGroup {
  group_key: string;
  acquisition_date: string;
  subswath: string;
  polarization: string;
  burst_count: number;
}

export interface S1BurstEsdAutoCompletionResult {
  autoCompletedScenes: SceneRow[];
  autoCompletedProductIds: string[];
  effectiveScenes: SceneRow[];
  effectiveProductIds: string[];
  autoCompletedGroups: S1BurstEsdAutoCompletedGroup[];
  unresolvedSingleBurstGroups: S1BurstEsdUnresolvedGroup[];
}

function sceneRowProductId(scene: SceneRow): string {
  return scene.product_key?.trim() || scene.scene_id?.trim() || "";
}

function sceneRowToBurstInput(scene: SceneRow): DesktopS1BurstSafePlanBurstInput {
  return {
    burst_id: scene.scene_id,
    acquisition_date: scene.acquisition_datetime?.slice(0, 10) ?? null,
    subswath: null,
    polarization: scene.polarization ?? null,
    relative_orbit: typeof scene.relative_orbit === "number" ? scene.relative_orbit : null,
    platform: scene.platform ?? null,
    pass_direction: scene.orbit_direction ?? null,
  };
}

/**
 * When Sentinel-1 `.SAFE` reconstruction is enabled and any `(acquisition, subswath, polarization)`
 * group has only 1 selected burst, automatically pick an adjacent consecutive neighbor burst
 * (`burstId + 1` or `burstId - 1`) from `candidateScenes` so TOPS ESD coregistration has >= 2
 * consecutive bursts per subswath.
 */
export function autoCompleteS1BurstSafeEsdNeighbors(params: {
  reconstructSafe: boolean;
  selectedScenes?: readonly SceneRow[];
  selectedProductIds?: readonly string[];
  candidateScenes?: readonly SceneRow[];
}): S1BurstEsdAutoCompletionResult {
  const baseScenes = [...(params.selectedScenes ?? [])];
  const baseProductIds = Array.from(
    new Set(
      (params.selectedProductIds && params.selectedProductIds.length > 0
        ? params.selectedProductIds
        : baseScenes.map(sceneRowProductId)
      )
        .map((id) => id.trim())
        .filter(Boolean),
    ),
  );

  if (!params.reconstructSafe) {
    return {
      autoCompletedScenes: [],
      autoCompletedProductIds: [],
      effectiveScenes: baseScenes,
      effectiveProductIds: baseProductIds,
      autoCompletedGroups: [],
      unresolvedSingleBurstGroups: [],
    };
  }

  const selectedParsed: ParsedLocalBurst[] = [];
  const seenBurstIds = new Set<string>();
  const seenProductIds = new Set<string>(baseProductIds);
  const seenSceneIds = new Set<string>();

  for (const scene of baseScenes) {
    const pid = sceneRowProductId(scene);
    if (pid) seenProductIds.add(pid);
    if (scene.scene_id.trim()) seenSceneIds.add(scene.scene_id.trim());
    const parsed = parseLocalBurst(sceneRowToBurstInput(scene));
    if (parsed && !seenBurstIds.has(parsed.burst_id)) {
      seenBurstIds.add(parsed.burst_id);
      selectedParsed.push(parsed);
    }
  }

  for (const rawId of baseProductIds) {
    const parsed = parseLocalBurst({ burst_id: rawId });
    if (parsed && !seenBurstIds.has(parsed.burst_id)) {
      seenBurstIds.add(parsed.burst_id);
      selectedParsed.push(parsed);
    }
  }

  const candidateEntries: Array<{ scene: SceneRow; productId: string; parsed: ParsedLocalBurst }> = [];
  const seenCandidateKeys = new Set<string>();
  for (const scene of params.candidateScenes ?? []) {
    const productId = sceneRowProductId(scene);
    const parsed = parseLocalBurst(sceneRowToBurstInput(scene));
    if (!parsed || !productId) continue;
    const dedupKey = `${parsed.burst_id}|${productId}`;
    if (seenCandidateKeys.has(dedupKey)) continue;
    seenCandidateKeys.add(dedupKey);
    candidateEntries.push({ scene, productId, parsed });
  }

  const acqGroups = new Map<string, ParsedLocalBurst[]>();
  for (const b of selectedParsed) {
    const arr = acqGroups.get(b.group_key) ?? [];
    arr.push(b);
    acqGroups.set(b.group_key, arr);
  }

  const autoCompletedScenes: SceneRow[] = [];
  const autoCompletedProductIds: string[] = [];
  const autoCompletedGroups: S1BurstEsdAutoCompletedGroup[] = [];
  const unresolvedSingleBurstGroups: S1BurstEsdUnresolvedGroup[] = [];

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
      if (distinctRelIds.size >= 2) continue;
      const anchor = streamBursts[0];
      const matchingNeighbors = candidateEntries
        .filter(({ scene, productId, parsed }) => {
          if (
            seenBurstIds.has(parsed.burst_id) ||
            seenProductIds.has(productId) ||
            seenSceneIds.has(scene.scene_id.trim())
          ) {
            return false;
          }
          if (!platformsCompatible(parsed.platform, anchor.platform)) return false;
          if (parsed.acquisition_date !== anchor.acquisition_date) return false;
          if (parsed.subswath !== anchor.subswath) return false;
          if (parsed.polarization !== anchor.polarization) return false;
          if (
            anchor.relative_orbit > 0 &&
            parsed.relative_orbit > 0 &&
            parsed.relative_orbit !== anchor.relative_orbit
          ) {
            return false;
          }
          if (
            anchor.pass_direction &&
            parsed.pass_direction &&
            parsed.pass_direction !== anchor.pass_direction
          ) {
            return false;
          }
          return Math.abs(parsed.relative_burst_id - anchor.relative_burst_id) === 1;
        })
        .sort((a, b) => {
          // Prefer next burst (+1) over previous burst (-1), then deterministic burst_id order.
          const aPref = a.parsed.relative_burst_id === anchor.relative_burst_id + 1 ? 0 : 1;
          const bPref = b.parsed.relative_burst_id === anchor.relative_burst_id + 1 ? 0 : 1;
          if (aPref !== bPref) return aPref - bPref;
          return a.parsed.burst_id.localeCompare(b.parsed.burst_id);
        });

      const chosen = matchingNeighbors[0];
      if (chosen) {
        seenBurstIds.add(chosen.parsed.burst_id);
        seenProductIds.add(chosen.productId);
        if (chosen.scene.scene_id.trim()) seenSceneIds.add(chosen.scene.scene_id.trim());
        autoCompletedScenes.push(chosen.scene);
        autoCompletedProductIds.push(chosen.productId);
        autoCompletedGroups.push({
          group_key,
          acquisition_date: anchor.acquisition_date,
          subswath: anchor.subswath,
          polarization: anchor.polarization,
          added_burst_ids: [chosen.parsed.burst_id],
        });
      } else {
        unresolvedSingleBurstGroups.push({
          group_key,
          acquisition_date: anchor.acquisition_date,
          subswath: anchor.subswath,
          polarization: anchor.polarization,
          burst_count: distinctRelIds.size,
        });
      }
    }
  }

  return {
    autoCompletedScenes,
    autoCompletedProductIds,
    effectiveScenes: [...baseScenes, ...autoCompletedScenes],
    effectiveProductIds: [...baseProductIds, ...autoCompletedProductIds],
    autoCompletedGroups,
    unresolvedSingleBurstGroups,
  };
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
      const tk = `${b.relative_orbit}|${b.pass_direction}|${b.subswath}|${b.polarization}`;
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
        pass_direction: sample.pass_direction || null,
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

export type S1PassDirectionNormalized = "ASCENDING" | "DESCENDING" | "";

export function normalizeS1PassDirection(raw?: string | null): S1PassDirectionNormalized {
  const upper = (raw ?? "").trim().toUpperCase();
  if (!upper) return "";
  if (upper.startsWith("ASC")) return "ASCENDING";
  if (upper.startsWith("DESC")) return "DESCENDING";
  return "";
}

/**
 * Deterministic, cross-platform safe track subdirectory name mirroring Rust `format_s1_track_subdir`.
 * Examples: `(84, "ASCENDING") -> "T084_ASC"`, `(11, "DESCENDING") -> "T011_DESC"`,
 * `(84, "") -> "T084"`, `(0, "") -> "Track_Unknown"`.
 */
export function formatS1TrackSubdir(
  trackNumber?: number | null,
  passDirection?: string | null,
): string {
  const track = typeof trackNumber === "number" && Number.isFinite(trackNumber) && trackNumber > 0
    ? Math.trunc(trackNumber)
    : 0;
  if (track <= 0) {
    return "Track_Unknown";
  }
  const padded = String(track).padStart(3, "0");
  const pass = normalizeS1PassDirection(passDirection);
  if (pass === "ASCENDING") return `T${padded}_ASC`;
  if (pass === "DESCENDING") return `T${padded}_DESC`;
  return `T${padded}`;
}

export function joinPreviewSubdirPath(outputRoot: string, subdirName: string): string {
  const trimmed = outputRoot.trim();
  const sep = trimmed.includes("\\") ? "\\" : "/";
  const cleanRoot = trimmed.replace(/[\\/]+$/, "");
  if (!cleanRoot) {
    return `${subdirName}${sep}`;
  }
  return `${cleanRoot}${sep}${subdirName}${sep}`;
}

export interface S1BurstTrackGroupSummary {
  trackKey: string;
  trackNumber: number;
  passDirection: S1PassDirectionNormalized;
  subdirName: string;
  burstCount: number;
  predictedSafeCount: number;
  productIds: string[];
  scenes: SceneRow[];
}

export function summarizeS1BurstTracks(
  scenes: readonly SceneRow[],
): S1BurstTrackGroupSummary[] {
  const groups = new Map<
    string,
    {
      trackNumber: number;
      passDirection: S1PassDirectionNormalized;
      subdirName: string;
      safeKeys: Set<string>;
      productIds: string[];
      seenProductIds: Set<string>;
      scenes: SceneRow[];
    }
  >();

  for (const scene of scenes) {
    const parsed = parseLocalBurst(sceneRowToBurstInput(scene));
    const trackNumber =
      parsed && parsed.relative_orbit > 0
        ? parsed.relative_orbit
        : typeof scene.relative_orbit === "number" && scene.relative_orbit > 0
          ? Math.trunc(scene.relative_orbit)
          : 0;
    const passDirection = normalizeS1PassDirection(
      parsed?.pass_direction || scene.orbit_direction,
    );
    const trackKey = `${trackNumber}|${passDirection}`;
    const subdirName = formatS1TrackSubdir(trackNumber, passDirection);
    let entry = groups.get(trackKey);
    if (!entry) {
      entry = {
        trackNumber,
        passDirection,
        subdirName,
        safeKeys: new Set<string>(),
        productIds: [],
        seenProductIds: new Set<string>(),
        scenes: [],
      };
      groups.set(trackKey, entry);
    }
    const pid = sceneRowProductId(scene);
    if (pid && !entry.seenProductIds.has(pid)) {
      entry.seenProductIds.add(pid);
      entry.productIds.push(pid);
    }
    entry.scenes.push(scene);
    if (parsed) {
      entry.safeKeys.add(parsed.group_key);
    } else if (scene.acquisition_datetime) {
      entry.safeKeys.add(scene.acquisition_datetime.slice(0, 10));
    }
  }

  return Array.from(groups.entries())
    .map(([trackKey, entry]) => ({
      trackKey,
      trackNumber: entry.trackNumber,
      passDirection: entry.passDirection,
      subdirName: entry.subdirName,
      burstCount: entry.scenes.length,
      predictedSafeCount: entry.safeKeys.size,
      productIds: entry.productIds,
      scenes: entry.scenes,
    }))
    .sort((a, b) => {
      if (b.burstCount !== a.burstCount) return b.burstCount - a.burstCount;
      if (a.trackNumber !== b.trackNumber) return a.trackNumber - b.trackNumber;
      return a.passDirection.localeCompare(b.passDirection);
    });
}

export function buildS1BurstEsdAnchorsFromGroups(
  scenes: readonly SceneRow[],
  unresolvedGroups: readonly S1BurstEsdUnresolvedGroup[],
): DesktopS1BurstEsdAnchorInput[] {
  if (unresolvedGroups.length === 0 || scenes.length === 0) return [];
  const unresolvedKeys = new Set(
    unresolvedGroups.map(
      (g) => `${g.group_key}|${g.subswath.toUpperCase()}|${g.polarization.toUpperCase()}`,
    ),
  );
  const anchors: DesktopS1BurstEsdAnchorInput[] = [];
  const seen = new Set<string>();
  for (const scene of scenes) {
    const parsed = parseLocalBurst(sceneRowToBurstInput(scene));
    if (!parsed) continue;
    const key = `${parsed.group_key}|${parsed.subswath.toUpperCase()}|${parsed.polarization.toUpperCase()}`;
    if (!unresolvedKeys.has(key) || seen.has(key)) continue;
    const sourceItemId = sceneRowProductId(scene);
    if (!sourceItemId || parsed.relative_orbit <= 0) continue;
    seen.add(key);
    anchors.push({
      source_item_id: sourceItemId,
      product_id: parsed.burst_id,
      track_number: parsed.relative_orbit,
      pass_direction: parsed.pass_direction || "",
      subswath: parsed.subswath,
      polarization: parsed.polarization,
      relative_burst_id: parsed.relative_burst_id,
      acquisition_date: parsed.acquisition_date,
      acquisition_datetime: scene.acquisition_datetime?.trim() || null,
      platform: parsed.platform || null,
    });
  }
  return anchors;
}

function bboxFromNeighborItem(item: DesktopS1BurstEsdNeighborItem): import("./bridge").Bbox | null {
  if (
    Array.isArray(item.bbox) &&
    item.bbox.length >= 4 &&
    item.bbox.every((v) => typeof v === "number" && Number.isFinite(v)) &&
    item.bbox[0] < item.bbox[2] &&
    item.bbox[1] < item.bbox[3]
  ) {
    return {
      west: item.bbox[0],
      south: item.bbox[1],
      east: item.bbox[2],
      north: item.bbox[3],
      crs: "EPSG:4326",
    };
  }
  const geom = item.footprint_geojson;
  if (!geom || typeof geom !== "object") return null;
  let minLon = Infinity;
  let minLat = Infinity;
  let maxLon = -Infinity;
  let maxLat = -Infinity;
  let count = 0;
  const visit = (node: unknown): void => {
    if (!Array.isArray(node)) return;
    if (
      node.length >= 2 &&
      typeof node[0] === "number" &&
      typeof node[1] === "number" &&
      Number.isFinite(node[0]) &&
      Number.isFinite(node[1])
    ) {
      minLon = Math.min(minLon, node[0]);
      maxLon = Math.max(maxLon, node[0]);
      minLat = Math.min(minLat, node[1]);
      maxLat = Math.max(maxLat, node[1]);
      count += 1;
      return;
    }
    for (const child of node) visit(child);
  };
  visit((geom as Record<string, unknown>).coordinates);
  if (count > 0 && minLon < maxLon && minLat < maxLat) {
    return { west: minLon, south: minLat, east: maxLon, north: maxLat, crs: "EPSG:4326" };
  }
  return null;
}

export function s1BurstEsdNeighborToSceneRow(
  item: DesktopS1BurstEsdNeighborItem,
): SceneRow {
  const footprintBbox = bboxFromNeighborItem(item);
  return {
    scene_id: item.product_id,
    product_key: item.product_id,
    product_id: item.product_id,
    dataset: "SLC-BURST",
    provider: "asf.catalog",
    platform: item.platform || "S1A",
    product_type: "BURST",
    beam_mode: "IW",
    polarization: item.polarization,
    acquisition_datetime: item.acquisition_datetime || `${item.acquisition_date}T00:00:00Z`,
    absolute_orbit: null,
    relative_orbit: item.relative_orbit,
    path: item.relative_orbit,
    frame: null,
    orbit_direction: item.pass_direction || "",
    full_burst_id: item.full_burst_id ?? null,
    burst_id: item.product_id,
    has_url: Boolean(item.tiff_url),
    file_name: item.tiff_file_name,
    file_size_remote:
      typeof item.tiff_size_bytes === "number"
        ? item.tiff_size_bytes + (item.xml_size_bytes ?? 0)
        : undefined,
    footprint_geojson: item.footprint_geojson ?? null,
    footprint_bbox: footprintBbox,
    ...(typeof item.anchor_source_item_id === "string" && item.anchor_source_item_id.trim()
      ? { anchor_source_item_id: item.anchor_source_item_id.trim() }
      : {}),
    ...(item.parent_scene_id
      ? {
          native_metadata: {
            raw_authority: {
              umm: {
                InputGranules: [item.parent_scene_id],
              },
            },
          },
        }
      : {}),
  } as SceneRow;
}

/**
 * Resolves the canonical final set of participating Sentinel-1 burst scenes for
 * companion Orbit / GACOS / DEM spatial & temporal synchronization:
 * - starts from the active base scenes (already narrowed to the selected track if
 *   a single-track quick filter or `allMatchPredicate` is active),
 * - when `reconstructSafe` is true, appends both local `autoCompletedScenes` and
 *   on-demand ASF `extraS1EsdBursts` (preserving their footprint_geojson & footprint_bbox).
 */
export function resolveFinalCompanionBurstScenes(params: {
  baseScenes: readonly SceneRow[];
  reconstructSafe?: boolean;
  selectedProductIds?: readonly string[];
  selectionScope?: "checked" | "exact_item" | "all_matching";
  allMatchPredicate?: {
    relative_orbit?: number | null;
    orbit_direction?: "ascending" | "descending" | null;
  } | null;
  autoCompletedScenes?: readonly SceneRow[];
  extraS1EsdBursts?: readonly DesktopS1BurstEsdNeighborItem[];
}): SceneRow[] {
  let filteredBase = [...params.baseScenes];
  if (params.selectionScope === "all_matching" && params.allMatchPredicate) {
    const targetOrbit = params.allMatchPredicate.relative_orbit;
    const targetDir = normalizeS1PassDirection(params.allMatchPredicate.orbit_direction);
    filteredBase = filteredBase.filter((scene) => {
      if (typeof targetOrbit === "number" && targetOrbit > 0) {
        const sceneOrbit =
          typeof scene.relative_orbit === "number" && scene.relative_orbit > 0
            ? Math.trunc(scene.relative_orbit)
            : 0;
        if (sceneOrbit > 0 && sceneOrbit !== targetOrbit) return false;
      }
      if (targetDir) {
        const sceneDir = normalizeS1PassDirection(scene.orbit_direction);
        if (sceneDir && sceneDir !== targetDir) return false;
      }
      return true;
    });
  } else if (
    params.selectionScope !== "all_matching" &&
    params.selectedProductIds &&
    params.selectedProductIds.length > 0
  ) {
    const allowed = new Set(params.selectedProductIds.map((id) => id.trim()).filter(Boolean));
    const narrowed = filteredBase.filter((scene) => {
      const pid = sceneRowProductId(scene);
      return allowed.has(pid) || allowed.has(scene.scene_id.trim());
    });
    if (narrowed.length > 0) {
      filteredBase = narrowed;
    }
  }

  const seen = new Set<string>();
  const result: SceneRow[] = [];
  const pushUnique = (scene: SceneRow) => {
    const key = sceneRowProductId(scene) || scene.scene_id.trim();
    if (!key || seen.has(key)) return;
    seen.add(key);
    result.push(scene);
  };

  for (const s of filteredBase) pushUnique(s);
  if (params.reconstructSafe) {
    for (const s of params.autoCompletedScenes ?? []) pushUnique(s);
    for (const extra of params.extraS1EsdBursts ?? []) {
      pushUnique(s1BurstEsdNeighborToSceneRow(extra));
    }
  }
  return result;
}
