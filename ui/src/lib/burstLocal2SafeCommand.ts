import type { ApplicationTask } from "../shell/api/types.ts";

export type BurstCommandShell = "posix" | "powershell";

export interface BurstLocal2SafeCommandResult {
  ok: true;
  shell: BurstCommandShell;
  command: string;
  outputDir: string;
  safeOutputDir: string;
  burstCount: number;
  preservesSourceFiles: true;
}

export interface BurstLocal2SafeCommandError {
  ok: false;
  code: "INVALID_OUTPUT_DIR" | "UNSAFE_CONTROL_CHARS" | "NOT_COMPLETED_BURST_TASK";
  reason: string;
}

type CommandOutcome = BurstLocal2SafeCommandResult | BurstLocal2SafeCommandError;

const BURST_SCENE_ID = /^S1[ABC]?_.*-BURST$/i;
const CONTROL_CHAR = /[\u0000-\u001f\u007f]/;

/**
 * The upstream CLI accidentally binds --work_dir to keep_files. Always call
 * local2safe() with keywords so keep_files=True and work_dir are unambiguous.
 * The script deliberately uses only local TIFF/XML pairs: no network lookup.
 */
const LOCAL2SAFE_SCRIPT = String.raw`import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path

if len(sys.argv) != 3:
    raise SystemExit("expected burst directory and SAFE output directory")
burst_dir = Path(sys.argv[1]).expanduser().resolve()
out_dir = Path(sys.argv[2]).expanduser().resolve()
if not burst_dir.is_dir():
    raise SystemExit("burst directory does not exist: " + str(burst_dir))

folder_pattern = re.compile(
    r"^(S1[ABC]?)_(?:\d{6}_)?(IW[123]|EW[1-5])_(\d{8}T\d{6})_(VV|VH|HV|HH)_([0-9A-F]{4})-BURST$",
    re.IGNORECASE,
)
slc_pattern = re.compile(r"^S1[ABC]?_(?:IW|EW)_SLC__[^/\\]+$", re.IGNORECASE)
slc_tree = {}
seen = set()
for tiff_path in sorted(burst_dir.rglob("*-BURST/*.tiff")):
    xml_path = tiff_path.with_suffix(".xml")
    if not xml_path.is_file():
        continue
    match = folder_pattern.fullmatch(tiff_path.parent.name)
    if match is None or not tiff_path.stem.isdigit():
        continue
    _, swath, _, polarization, _ = match.groups()
    swath = swath.upper()
    polarization = polarization.upper()
    try:
        root = ET.parse(xml_path).getroot()
    except ET.ParseError as exc:
        raise SystemExit("invalid burst metadata XML " + str(xml_path) + ": " + str(exc)) from exc
    slc_names = set()
    for element in root.iter():
        if element.tag.rsplit("}", 1)[-1] != "resource":
            continue
        name = (element.get("name") or "").replace("\\", "/").rsplit("/", 1)[-1]
        if name.upper().endswith(".SAFE"):
            name = name[:-5]
        if slc_pattern.fullmatch(name):
            slc_names.add(name.upper())
    if len(slc_names) != 1:
        raise SystemExit("cannot identify one parent SLC in " + str(xml_path))
    slc_name = slc_names.pop()
    burst_index = str(int(tiff_path.stem))
    key = (slc_name, swath, polarization, burst_index)
    if key in seen:
        raise SystemExit("duplicate local burst identity: " + repr(key))
    seen.add(key)
    bursts = slc_tree.setdefault(slc_name, {}).setdefault(swath, {}).setdefault(polarization, {})
    bursts[burst_index] = {"DATA": str(tiff_path.resolve()), "METADATA": str(xml_path.resolve())}

if not seen:
    raise SystemExit(
        "no valid local .tiff + sibling .xml pairs found under *-BURST directories: " + str(burst_dir)
    )
from burst2safe.local2safe import local2safe

out_dir.mkdir(parents=True, exist_ok=True)
safe_path = local2safe(slc_tree, all_anns=__ALL_ANNS__, keep_files=True, work_dir=out_dir)
print(str(safe_path))
`;

function error(code: BurstLocal2SafeCommandError["code"], reason: string): BurstLocal2SafeCommandError {
  return { ok: false, code, reason };
}

function validatePath(value: string, label: string): BurstLocal2SafeCommandError | null {
  if (typeof value !== "string" || value.trim().length === 0) {
    return error("INVALID_OUTPUT_DIR", `${label} must be a non-empty directory path.`);
  }
  if (CONTROL_CHAR.test(value)) {
    return error("UNSAFE_CONTROL_CHARS", `${label} contains a control character.`);
  }
  return null;
}

function shellQuote(value: string, shell: BurstCommandShell): string {
  if (shell === "powershell") return `'${value.replace(/'/g, "''")}'`;
  return `'${value.replace(/'/g, "'\\''")}'`;
}

function isAsfProvider(value: string | undefined): boolean {
  const provider = value?.trim().toLowerCase() ?? "";
  return provider === "" || provider === "asf" || provider.startsWith("asf ")
    || provider.startsWith("asf.") || provider.startsWith("asf_") || provider.includes("alaska satellite");
}

function hasBurstIdentity(task: ApplicationTask): boolean {
  if (task.category !== "scene_download" || task.auxiliary_kind || task.source_task_id) return false;
  if (!isAsfProvider(task.provider) || !isAsfProvider(task.source_provider_id)) return false;
  if (task.scene_items?.some((item) => item.resolved_orbit_type)) return false;
  const taskType = task.task_type?.trim().toUpperCase() ?? "";
  if (/ORBIT|POEORB|RESORB|\bAUX\b|DEM|OPTICAL/.test(taskType)) return false;
  if (/DOWNLOAD_(?:SLC|GRD)(?:_|$)/.test(taskType)) return false;

  const dataset = task.dataset?.trim().toUpperCase() ?? "";
  if (["SLC", "GRD", "SENTINEL-1", "SENTINEL-1_GRD"].includes(dataset)) return false;
  if (taskType.includes("BURST")) return true;
  if (dataset === "SLC-BURST" || dataset === "SENTINEL1_BURST" || dataset === "SENTINEL-1_BURSTS") {
    return true;
  }

  const frozen = task.frozen_search_params;
  const resource = frozen?.resource_id?.trim().toUpperCase() ?? "";
  if (/SLC[-_]BURST|SENTINEL[-_]?1[-_]BURST/.test(resource)) return true;
  const filters = frozen?.filters;
  if (filters) {
    for (const [key, value] of Object.entries(filters)) {
      if (!/dataset|product|collection|beam|burst|processing/i.test(key)) continue;
      if (typeof value === "string" && /SLC[-_]BURST|SENTINEL[-_]?1[-_]BURST|\bBURST\b/i.test(value)) {
        return true;
      }
    }
  }
  return (task.scene_ids ?? []).some((sceneId) => BURST_SCENE_ID.test(sceneId))
    || (task.scene_items ?? []).some((item) => BURST_SCENE_ID.test(item.scene_id));
}

function taskOutputDirectory(task: ApplicationTask): string | null {
  // output_path is supplied by some restored/fixture projections even though
  // ApplicationTask's current canonical field is output_dir.
  const restoredPath = (task as ApplicationTask & { output_path?: unknown }).output_path;
  for (const candidate of [task.output_dir, restoredPath]) {
    if (typeof candidate === "string" && candidate.trim().length > 0) return candidate;
  }
  return null;
}

function taskBurstCount(task: ApplicationTask): number {
  const sceneIds = new Set([
    ...(task.scene_ids ?? []),
    ...(task.scene_items ?? []).map((item) => item.scene_id),
  ].filter((id) => BURST_SCENE_ID.test(id)));
  if (sceneIds.size > 0) return sceneIds.size;
  if (task.items_count !== undefined) return task.items_count;
  return 0;
}

export function isCompletedAsfBurstTask(task: ApplicationTask): boolean {
  return task.status === "completed"
    && taskOutputDirectory(task) !== null
    && hasBurstIdentity(task);
}

export function buildLocal2SafeCommand(
  input: {
    outputDir: string;
    safeOutputDir?: string;
    allAnns?: boolean;
    burstCount?: number;
  },
  shell: BurstCommandShell,
): CommandOutcome {
  const outputError = validatePath(input.outputDir, "outputDir");
  if (outputError) return outputError;
  const separator = shell === "powershell" ? "\\" : "/";
  const defaultOutput = `${input.outputDir.replace(/[\\/]+$/, "")}${separator}SAFE`;
  const safeOutputDir = input.safeOutputDir ?? defaultOutput;
  const safeError = validatePath(safeOutputDir, "safeOutputDir");
  if (safeError) return safeError;

  const count = input.burstCount;
  const burstCount = typeof count === "number" && Number.isSafeInteger(count) && count >= 0 ? count : 0;
  const script = LOCAL2SAFE_SCRIPT.replace("__ALL_ANNS__", input.allAnns === false ? "False" : "True");
  const python = shell === "powershell" ? "python" : "python3";
  const command = `${python} -c ${shellQuote(script, shell)} ${shellQuote(input.outputDir, shell)} ${shellQuote(safeOutputDir, shell)}`;
  return {
    ok: true,
    shell,
    command,
    outputDir: input.outputDir,
    safeOutputDir,
    burstCount,
    preservesSourceFiles: true,
  };
}

export function buildLocal2SafeCommandForTask(
  task: ApplicationTask,
  shell: BurstCommandShell,
): CommandOutcome {
  if (!isCompletedAsfBurstTask(task)) {
    return error(
      "NOT_COMPLETED_BURST_TASK",
      "SAFE conversion requires a completed ASF Sentinel-1 SLC-BURST download with a known output directory.",
    );
  }
  return buildLocal2SafeCommand({
    outputDir: taskOutputDirectory(task)!,
    burstCount: taskBurstCount(task),
  }, shell);
}
