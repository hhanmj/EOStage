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

const BURST_SCENE_ID = /^(?:ASF::SLC-BURST::)?S1[ABCD]?(?:_\d{6})?_.*-BURST$/i;
const CONTROL_CHAR = /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/;
const POWERSHELL_QUOTES = /['\u2018\u2019\u201a\u201b]/g;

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
    raise SystemExit('expected burst directory and SAFE output directory')
burst_dir = Path(sys.argv[1]).expanduser().resolve()
out_dir = Path(sys.argv[2]).expanduser().resolve()
if not burst_dir.is_dir():
    raise SystemExit('burst directory does not exist: ' + str(burst_dir))

folder_pattern = re.compile(
    r'^(S1[ABCD]?)_(?:\d{6}_)?(IW[123]|EW[1-5])_(\d{8}T\d{6})_(VV|VH|HV|HH)_([0-9A-F]{4})-BURST$',
    re.IGNORECASE,
)
slc_pattern = re.compile(r'^S1[ABCD]?_(?:IW|EW)_SLC__[^/\\]+$', re.IGNORECASE)
pol_codes = {'HH': 'SH', 'VV': 'SV', 'VH': 'VH', 'HV': 'HV', 'HH_HV': 'DH', 'VV_VH': 'DV', 'VH_VV': 'DV'}
trees_by_orbit = {}
seen = set()

def local_name(element):
    return element.tag.rsplit('}', 1)[-1]

def metadata_object(root, object_id):
    for element in root.iter():
        if local_name(element) == 'metadataObject' and element.get('ID') == object_id:
            return element
    return None

def first_text(element, name):
    for child in element.iter():
        if local_name(child) == name and child.text:
            return child.text.strip()
    return None

def compact_time(value):
    return value[:19].replace('-', '').replace(':', '')

def parent_identity(root, folder_crc):
    def canonical_fallback():
        names = set()
        for element in root.iter():
            if local_name(element) != 'resource':
                continue
            name = (element.get('name') or '').replace('\\', '/').rsplit('/', 1)[-1]
            if name.upper().endswith('.SAFE'):
                name = name[:-5]
            if slc_pattern.fullmatch(name):
                names.add(name.upper())
        if len(names) != 1:
            raise SystemExit('cannot reconstruct parent SLC from ASF burst manifest')
        name = names.pop()
        return name, int(name.split('_')[7])

    platform_obj = metadata_object(root, 'platform')
    product_obj = metadata_object(root, 'generalProductInformation')
    period_obj = metadata_object(root, 'acquisitionPeriod')
    orbit_obj = metadata_object(root, 'measurementOrbitReference')
    if any(obj is None for obj in [platform_obj, product_obj, period_obj, orbit_obj]):
        return canonical_fallback()
    platform = first_text(platform_obj, 'number')
    mode = first_text(platform_obj, 'mode')
    product_type = first_text(product_obj, 'productType')
    product_class = first_text(product_obj, 'productClass')
    mission_data_take = first_text(product_obj, 'missionDataTakeID')
    polarizations = [element.text.strip().upper() for element in product_obj.iter()
                     if local_name(element) == 'transmitterReceiverPolarisation' and element.text]
    start = first_text(period_obj, 'startTime')
    stop = first_text(period_obj, 'stopTime')
    orbit_number = first_text(orbit_obj, 'orbitNumber')
    if not all([platform, mode, product_type, product_class, mission_data_take, start, stop, orbit_number]) or not polarizations:
        return canonical_fallback()
    if platform.upper() not in ['A', 'B', 'C', 'D'] or mode.upper() not in ['IW', 'EW'] or product_type.upper() != 'SLC':
        return canonical_fallback()
    pol_code = pol_codes.get('_'.join(sorted(set(polarizations))))
    if pol_code is None or product_class.upper() != 'S' or not re.fullmatch(r'[0-9A-F]{4}', folder_crc, re.IGNORECASE):
        return canonical_fallback()
    absolute_orbit = int(orbit_number)
    slc_name = 'S1{}_{}_SLC__1{}{}_{}_{}_{:06d}_{:06X}_{}'.format(
        platform.upper(), mode.upper(), product_class.upper(), pol_code,
        compact_time(start), compact_time(stop), absolute_orbit,
        int(mission_data_take), folder_crc.upper(),
    )
    return slc_name, absolute_orbit

for tiff_path in sorted(burst_dir.rglob('*-BURST/*.tiff')):
    xml_path = tiff_path.with_suffix('.xml')
    if not xml_path.is_file():
        continue
    match = folder_pattern.fullmatch(tiff_path.parent.name)
    if match is None or not tiff_path.stem.isdigit():
        continue
    _, swath, _, polarization, folder_crc = match.groups()
    swath = swath.upper()
    polarization = polarization.upper()
    try:
        root = ET.parse(xml_path).getroot()
    except ET.ParseError as exc:
        raise SystemExit('invalid burst metadata XML ' + str(xml_path) + ': ' + str(exc)) from exc
    slc_name, absolute_orbit = parent_identity(root, folder_crc)
    burst_index = str(int(tiff_path.stem))
    key = (absolute_orbit, slc_name, swath, polarization, burst_index)
    if key in seen:
        raise SystemExit('duplicate local burst identity: ' + repr(key))
    seen.add(key)
    bursts = trees_by_orbit.setdefault(absolute_orbit, {}).setdefault(slc_name, {}).setdefault(swath, {}).setdefault(polarization, {})
    bursts[burst_index] = {'DATA': str(tiff_path.resolve()), 'METADATA': str(xml_path.resolve())}

if not seen:
    raise SystemExit('no valid local .tiff + sibling .xml pairs found under *-BURST directories: ' + str(burst_dir))
from burst2safe.local2safe import local2safe

out_dir.mkdir(parents=True, exist_ok=True)
for absolute_orbit in sorted(trees_by_orbit):
    safe_path = local2safe(trees_by_orbit[absolute_orbit], all_anns=__ALL_ANNS__, keep_files=True, work_dir=out_dir)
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
  if (shell === "powershell") return `'${value.replace(POWERSHELL_QUOTES, "$&$&")}'`;
  return `'${value.replace(/'/g, "'\\''")}'`;
}

function base64Utf8(value: string): string {
  const bytes = new TextEncoder().encode(value);
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary);
}

function isAsfProvider(value: string | undefined): boolean {
  const provider = value?.trim().toLowerCase() ?? "";
  return provider === "asf" || provider.startsWith("asf ") || provider.startsWith("asf.")
    || provider.startsWith("asf_") || provider.includes("alaska satellite");
}

function burstDatasetToken(value: string | undefined): boolean {
  const token = value?.trim().toUpperCase().replace(/[\s_]+/g, "-") ?? "";
  return token === "SLC-BURST" || token === "BURST" || token === "SENTINEL1-BURST"
    || token === "SENTINEL-1-BURST" || token === "SENTINEL-1-BURSTS"
    || token === "SENTINEL-1-SLC-BURST" || token === "SCIENCE.SENTINEL-1.SLC-BURST.V1"
    || token.startsWith("ASF::SLC-BURST::");
}

function excludedFamily(value: string | undefined): boolean {
  const token = value?.trim().toUpperCase() ?? "";
  return /OPERA|CSLC|DISP(?:-|_|\b)|NISAR|ALOS|GACOS/.test(token)
    || ["SLC", "GRD", "SENTINEL-1", "SENTINEL1"].includes(token)
    || /^DEM[.\s_-]|^OPTICAL[.\s_-]/.test(token)
    || /^SENTINEL-?1[\s_-]+(?:SLC|GRD|RAW|OCN)$/.test(token);
}

function hasBurstIdentity(task: ApplicationTask): boolean {
  if (task.category !== "scene_download" || task.auxiliary_kind || task.source_task_id) return false;
  const explicitProvider = [task.provider, task.source_provider_id]
    .some((value) => typeof value === "string" && value.trim().length > 0);
  if (explicitProvider && ![task.provider, task.source_provider_id].some(isAsfProvider)) return false;
  if (task.scene_items?.some((item) => item.resolved_orbit_type)) return false;
  const taskType = task.task_type?.trim().toUpperCase() ?? "";
  if (/ORBIT|POEORB|RESORB|\bAUX\b|DEM|OPTICAL|GACOS|NISAR|REMOTE_DERIVED_SUBSET|OPERA|CSLC|DISP/.test(taskType)) return false;
  if (/SENTINEL1_(?:SLC|GRD|RAW|OCN)|DOWNLOAD_(?:SLC|GRD)(?:_|$)/.test(taskType)) return false;

  const dataset = task.dataset?.trim() ?? "";
  const frozen = task.frozen_search_params;
  const resource = frozen?.resource_id?.trim() ?? "";
  if (excludedFamily(dataset) || excludedFamily(resource)) return false;
  const sceneIds = [
    ...(task.scene_ids ?? []),
    ...(task.scene_items ?? []).map((item) => item.scene_id),
  ];
  let positiveIdentity = sceneIds.some((sceneId) => BURST_SCENE_ID.test(sceneId))
    || taskType.includes("BURST") || burstDatasetToken(dataset) || burstDatasetToken(resource);
  if (!positiveIdentity && frozen?.filters) {
    for (const [key, value] of Object.entries(frozen.filters)) {
      if (!/dataset|product|collection|beam|burst|processing/i.test(key) || typeof value !== "string") continue;
      const token = value.trim().toUpperCase();
      if (/NO[-_ ]?BURST|NON[-_ ]?BURST/.test(token) || excludedFamily(token)) continue;
      if (burstDatasetToken(token)) positiveIdentity = true;
    }
  }
  return positiveIdentity;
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
  if (task.items_unit === "files" && typeof task.items_count === "number") {
    return Math.ceil(task.items_count / 2);
  }
  return task.items_count ?? 0;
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
  const payload = base64Utf8(JSON.stringify({
    burst_dir: input.outputDir,
    out_dir: safeOutputDir,
  }));
  // The bootstrap and every native argv token are ASCII base64. This avoids
  // PowerShell 5.1 Legacy quote mangling, embedded double quotes, curly-quote
  // delimiters, and CommandLineToArgvW trailing-backslash hazards.
  const bootstrap = `import base64,json,sys;p=json.loads(base64.b64decode('${payload}').decode('utf-8'));sys.argv=['local2safe',p['burst_dir'],p['out_dir']];exec(base64.b64decode('${base64Utf8(script)}'))`;
  const python = shell === "powershell" ? "python" : "python3";
  const command = `${python} -c ${shellQuote(bootstrap, shell)}`;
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
