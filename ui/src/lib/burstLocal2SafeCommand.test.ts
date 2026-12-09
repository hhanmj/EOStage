import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, mkdirSync, readFileSync, realpathSync, rmSync, writeFileSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import type { ApplicationTask, TaskLifecycleStatus } from "../shell/api/types.ts";
import {
  buildLocal2SafeCommand,
  buildLocal2SafeCommandForTask,
  isCompletedAsfBurstTask,
  type BurstCommandShell,
  type BurstLocal2SafeCommandResult,
} from "./burstLocal2SafeCommand.ts";

function task(overrides: Partial<ApplicationTask> = {}): ApplicationTask {
  return {
    task_id: "task-1",
    revision: 1,
    category: "scene_download",
    name: "Sentinel-1 Burst",
    provider: "ASF",
    task_type: "DOWNLOAD_BURST",
    dataset: "SLC-BURST",
    status: "completed",
    done_bytes: 100,
    output_dir: "downloads/bursts",
    scene_ids: ["S1_301495_IW3_20141003T054235_VV_D5C8-BURST"],
    items_count: 1,
    items_unit: "scenes",
    ...overrides,
  };
}

function success(input: Parameters<typeof buildLocal2SafeCommand>[0], shell: BurstCommandShell): BurstLocal2SafeCommandResult {
  const result = buildLocal2SafeCommand(input, shell);
  assert.equal(result.ok, true);
  if (!result.ok) throw new Error(result.reason);
  return result;
}

// Parse the three shell arguments without evaluating them. This mirrors the
// two quoting rules and lets tests inspect the exact Python program.
function commandArgs(command: string, shell: BurstCommandShell): string[] {
  const prefix = shell === "powershell" ? "python -c " : "python3 -c ";
  assert.ok(command.startsWith(prefix));
  const args: string[] = [];
  let index = prefix.length;
  while (index < command.length) {
    assert.equal(command[index], "'", "every argument must be single quoted");
    index += 1;
    let value = "";
    let closed = false;
    while (index < command.length) {
      if (command[index] === "'") {
        if (shell === "posix" && command.startsWith("'\\''", index)) {
          value += "'";
          index += 4;
          continue;
        }
        if (shell === "powershell" && /['\u2018\u2019\u201a\u201b]/.test(command[index]) && command[index + 1] === command[index]) {
          value += command[index];
          index += 2;
          continue;
        }
        if (shell === "powershell" && /[\u2018\u2019\u201a\u201b]/.test(command[index])) {
          index += 1;
          closed = true;
          break;
        }
        index += 1;
        closed = true;
        break;
      }
      value += command[index];
      index += 1;
    }
    assert.ok(closed, "unterminated shell quote");
    args.push(value);
    if (index < command.length) assert.equal(command[index++], " ");
  }
  return args;
}

function payloadFrom(result: BurstLocal2SafeCommandResult): { burst_dir: string; out_dir: string } {
  const args = commandArgs(result.command, result.shell);
  assert.equal(args.length, 1, "paths travel inside the base64 payload, not native argv");
  const match = /b64decode\('([A-Za-z0-9+/=]+)'\)/.exec(args[0]);
  assert.ok(match);
  return JSON.parse(Buffer.from(match[1], "base64").toString("utf8"));
}

function scriptFrom(result: BurstLocal2SafeCommandResult): string {
  const args = commandArgs(result.command, result.shell);
  assert.equal(args.length, 1);
  const matches = [...args[0].matchAll(/b64decode\('([A-Za-z0-9+/=]+)'\)/g)];
  assert.equal(matches.length, 2);
  return Buffer.from(matches[1][1], "base64").toString("utf8");
}

const PYTHON_BIN = (
  process.platform === "win32" ? ["python", "python3"] : ["python3", "python"]
).find((candidate) => spawnSync(candidate, ["--version"]).status === 0) ?? "python";

function parsePython(script: string): void {
  const parsed = spawnSync(PYTHON_BIN, ["-c", "import ast,sys; ast.parse(sys.stdin.read())"], {
    input: script,
    encoding: "utf8",
  });
  assert.equal(parsed.status, 0, parsed.stderr);
}

function asfManifest(options: {
  orbit: number;
  start: string;
  stop: string;
  missionDataTake: number;
  crc: string;
  platform?: string;
  mode?: string;
  polarizations?: string[];
}): string {
  const platform = options.platform ?? "D";
  const mode = options.mode ?? "IW";
  const polarizations = options.polarizations ?? ["VV", "VH"];
  return `<burst><manifest><xfdu:XFDU xmlns:xfdu="urn:ccsds:schema:xfdu:1" xmlns:safe="http://www.esa.int/safe/sentinel-1.0" xmlns:s1="http://www.esa.int/safe/sentinel-1.0/sentinel-1"><metadataSection>
<metadataObject ID="platform"><metadataWrap><xmlData><safe:platform><safe:number>${platform}</safe:number><safe:instrument><safe:extension><s1:instrumentMode><s1:mode>${mode}</s1:mode></s1:instrumentMode></safe:extension></safe:instrument></safe:platform></xmlData></metadataWrap></metadataObject>
<metadataObject ID="generalProductInformation"><metadataWrap><xmlData><s1:standAloneProductInformation><s1:missionDataTakeID>${options.missionDataTake}</s1:missionDataTakeID>${polarizations.map((pol) => `<s1:transmitterReceiverPolarisation>${pol}</s1:transmitterReceiverPolarisation>`).join("")}<s1:productClass>S</s1:productClass><s1:productType>SLC</s1:productType></s1:standAloneProductInformation></xmlData></metadataWrap></metadataObject>
<metadataObject ID="acquisitionPeriod"><metadataWrap><xmlData><safe:acquisitionPeriod><safe:startTime>${options.start}</safe:startTime><safe:stopTime>${options.stop}</safe:stopTime></safe:acquisitionPeriod></xmlData></metadataWrap></metadataObject>
<metadataObject ID="measurementOrbitReference"><metadataWrap><xmlData><safe:orbitReference><safe:orbitNumber type="start">${options.orbit}</safe:orbitNumber><safe:orbitNumber type="stop">${options.orbit}</safe:orbitNumber></safe:orbitReference></xmlData></metadataWrap></metadataObject>
<metadataObject ID="processing"><metadataWrap><xmlData><safe:processing><safe:resource name="S1${platform}_${mode}_SL1__1_DV_${options.start.replace(/[-:]/g, "")}_${options.stop.replace(/[-:]/g, "")}_${String(options.orbit).padStart(6, "0")}_${options.missionDataTake.toString(16).toUpperCase().padStart(6, "0")}_${options.crc}.SAFE" role="Level-1 Intermediate SLC Product"/><safe:resource name="S1${platform}_${mode}_SL2__1_DV_${options.start.replace(/[-:]/g, "")}_${options.stop.replace(/[-:]/g, "")}_${String(options.orbit).padStart(6, "0")}_${options.missionDataTake.toString(16).toUpperCase().padStart(6, "0")}_${options.crc}.SAFE" role="Level-1 SLC Datastrip Product"/></safe:processing></xmlData></metadataWrap></metadataObject>
</metadataSection></xfdu:XFDU></manifest></burst>`;
}

test("isCompletedAsfBurstTask accepts completed ASF burst downloads", () => {
  assert.equal(isCompletedAsfBurstTask(task()), true);
  assert.equal(isCompletedAsfBurstTask(task({ provider: undefined, dataset: undefined, task_type: null })), true);
  assert.equal(isCompletedAsfBurstTask(task({ dataset: "sentinel1_burst", task_type: null })), true);
  assert.equal(isCompletedAsfBurstTask(task({ dataset: "Sentinel-1 SLC Burst", task_type: null })), true);
  assert.equal(isCompletedAsfBurstTask(task({ dataset: "science.sentinel-1.slc-burst.v1", task_type: null })), true);
  assert.equal(isCompletedAsfBurstTask(task({
    dataset: undefined,
    task_type: null,
    frozen_search_params: { resource_id: "science.sentinel-1.slc-burst.v1", aoi_name: "AOI" },
  })), true);
  assert.equal(isCompletedAsfBurstTask(task({
    dataset: undefined,
    task_type: null,
    scene_ids: ["ASF::SLC-BURST::S1D_136231_IW2_20250101T022312_VV_7C85-BURST"],
  })), true);
  assert.equal(isCompletedAsfBurstTask(task({
    dataset: undefined,
    task_type: null,
    scene_ids: [],
    frozen_search_params: {
      resource_id: "science.sentinel-1.standard.v1",
      aoi_name: "AOI",
      filters: { product_type: "BURST" },
    },
  })), true);
  assert.equal(isCompletedAsfBurstTask(task({ output_dir: undefined, output_path: "restored/bursts" } as Partial<ApplicationTask>)), true);
  assert.equal(isCompletedAsfBurstTask(task({ provider: "ASF Earthdata", source_provider_id: "asf.sentinel1" })), true);
  assert.equal(isCompletedAsfBurstTask(task({
    dataset: undefined,
    task_type: null,
    scene_ids: [],
    scene_items: [{
      scene_id: "S1_301495_IW3_20141003T054235_VV_D5C8-BURST",
      status: "completed",
      done_bytes: 1,
    }],
  })), true);
});

test("isCompletedAsfBurstTask rejects every non-completed lifecycle", () => {
  for (const status of ["queued", "running", "paused", "failed", "cancelled", "interrupted"] satisfies TaskLifecycleStatus[]) {
    assert.equal(isCompletedAsfBurstTask(task({ status })), false, status);
  }
  assert.equal(isCompletedAsfBurstTask(task({ status: "pending" as TaskLifecycleStatus })), false);
});

test("isCompletedAsfBurstTask rejects orbit companions even with burst-like labels", () => {
  assert.equal(isCompletedAsfBurstTask(task({ task_type: "AUX_POEORB", dataset: "SLC-BURST" })), false);
  assert.equal(isCompletedAsfBurstTask(task({ task_type: "DOWNLOAD_ORBIT" })), false);
  assert.equal(isCompletedAsfBurstTask(task({ task_type: "DOWNLOAD_SLC", dataset: "SLC-BURST" })), false);
  assert.equal(isCompletedAsfBurstTask(task({ task_type: "DOWNLOAD_BURST", dataset: "GRD" })), false);
  assert.equal(isCompletedAsfBurstTask(task({ auxiliary_kind: "AUX_POEORB" })), false);
  assert.equal(isCompletedAsfBurstTask(task({ source_task_id: "parent" })), false);
  assert.equal(isCompletedAsfBurstTask(task({
    scene_items: [{
      scene_id: "S1_301495_IW3_20141003T054235_VV_D5C8-BURST",
      status: "completed",
      done_bytes: 1,
      resolved_orbit_type: "POEORB",
    }],
  })), false);
});

test("isCompletedAsfBurstTask rejects DEM, optical, full-frame SLC/GRD, and other providers", () => {
  assert.equal(isCompletedAsfBurstTask(task({ category: "dem_convert" })), false);
  assert.equal(isCompletedAsfBurstTask(task({ task_type: "DEM_CONVERT" })), false);
  assert.equal(isCompletedAsfBurstTask(task({ provider: "Copernicus", dataset: "S2_L2A" })), false);
  for (const dataset of ["SLC", "GRD", "SENTINEL-1", "SENTINEL-1_GRD"]) {
    assert.equal(isCompletedAsfBurstTask(task({
      dataset,
      task_type: null,
      scene_ids: ["S1A_IW_SLC__1SDV_20240408T015045_20240408T015113_053336_06778C_CB5D.SAFE"],
    })), false, dataset);
  }
  for (const family of ["OPERA-S1", "CSLC-S1", "DISP-S1", "NISAR_RSLC", "ALOS2_PALSAR", "DEM.COP30", "OPTICAL.S2"]) {
    assert.equal(isCompletedAsfBurstTask(task({ dataset: family, task_type: null, scene_ids: [] })), false, family);
  }
  for (const task_type of ["sentinel1_slc", "sentinel1_grd", "sentinel1_raw", "sentinel1_ocn", "nisar_subset", "remote_derived_subset_v2"]) {
    assert.equal(isCompletedAsfBurstTask(task({ task_type, dataset: undefined, scene_ids: [] })), false, task_type);
  }
  for (const product_type of ["NO-BURST", "NON-BURST", "NO_BURST"]) {
    assert.equal(isCompletedAsfBurstTask(task({
      dataset: undefined,
      task_type: null,
      scene_ids: [],
      frozen_search_params: { resource_id: "asf.search", aoi_name: "AOI", filters: { product_type } },
    })), false, product_type);
  }
  assert.equal(isCompletedAsfBurstTask(task({ provider: undefined, source_provider_id: undefined, dataset: undefined, task_type: null, scene_ids: [] })), false);
});

test("isCompletedAsfBurstTask requires a resolvable non-empty output directory", () => {
  for (const output_dir of [undefined, "", "   ", "\t"]) {
    assert.equal(isCompletedAsfBurstTask(task({ output_dir })), false);
  }
});

const hostilePaths = [
  "downloads/my bursts",
  "downloads/雷达 数据/é",
  "downloads/it's a burst",
  `downloads/"quoted"`,
  "downloads/`id`",
  "downloads/$(id)",
  "downloads/; rm -rf /",
  "downloads/a|b",
  "downloads/a&b",
  "downloads/%APPDATA%",
  "downloads/$env:PATH",
  "C:\\Data\\bursts\\",
  "C:\\My Data\\bursts\\",
  "downloads/\u2018\u2019\u201a\u201b",
  "-v",
  "--help",
];

for (const shell of ["posix", "powershell"] as const) {
  test(`${shell}: hostile paths stay literal single-quoted arguments`, () => {
    for (const path of hostilePaths) {
      const result = success({ outputDir: path, safeOutputDir: `${path}-safe` }, shell);
      const args = commandArgs(result.command, shell);
      assert.deepEqual(payloadFrom(result), { burst_dir: path, out_dir: `${path}-safe` });
      assert.equal(args.length, 1);
      assert.ok(!result.command.includes(`\"${path}\"`), "hostile paths are never double quoted");
      assert.ok(!result.command.includes('"'), "native command contains zero double quotes");
      if (shell === "powershell") assert.ok(!result.command.includes("\\"), "native command contains zero backslashes");
      if (shell === "posix" && path.includes("'")) {
        assert.ok(result.command.includes("'\\''"), "apostrophes use the POSIX close/escape/reopen form");
      }
      if (shell === "powershell" && path.includes("'")) {
        assert.ok(result.command.includes("''"), "PowerShell apostrophes are doubled");
      }
    }
  });

  test(`${shell}: default and explicit output directories are preserved exactly`, () => {
    const defaults = success({ outputDir: "C:\\Data\\bursts\\", burstCount: 7 }, shell);
    assert.equal(defaults.safeOutputDir, shell === "powershell" ? "C:\\Data\\bursts\\SAFE" : "C:\\Data\\bursts/SAFE");
    assert.equal(defaults.burstCount, 7);
    assert.equal(defaults.preservesSourceFiles, true);
    const explicit = success({ outputDir: " source ", safeOutputDir: " safe " }, shell);
    assert.deepEqual(payloadFrom(explicit), { burst_dir: " source ", out_dir: " safe " });
  });

  test(`${shell}: blank paths fail closed`, () => {
    for (const outputDir of ["", " ", "\t\n"]) {
      const result = buildLocal2SafeCommand({ outputDir }, shell);
      assert.equal(result.ok, false);
      if (!result.ok) assert.equal(result.code, "INVALID_OUTPUT_DIR");
    }
    for (const safeOutputDir of ["", "   "]) {
      const result = buildLocal2SafeCommand({ outputDir: "valid", safeOutputDir }, shell);
      assert.equal(result.ok, false);
      if (!result.ok) assert.equal(result.code, "INVALID_OUTPUT_DIR");
    }
  });

  test(`${shell}: all required control characters are rejected, never stripped`, () => {
    for (const control of ["\0", "\r", "\n", "\x1b", "\x01", "\x1f", "\x7f", "\u0085", "\u009b", "\u2028", "\u2029"]) {
      for (const input of [
        { outputDir: `before${control}after` },
        { outputDir: "valid", safeOutputDir: `before${control}after` },
      ]) {
        const result = buildLocal2SafeCommand(input, shell);
        assert.equal(result.ok, false);
        if (!result.ok) {
          assert.equal(result.code, "UNSAFE_CONTROL_CHARS");
          assert.ok(!result.reason.includes(control));
        }
      }
    }
  });
}

test("command result metadata and task-derived burst counts are accurate", () => {
  const result = success({ outputDir: "downloads", burstCount: 3, allAnns: false }, "posix");
  assert.equal(result.shell, "posix");
  assert.equal(result.outputDir, "downloads");
  assert.equal(result.safeOutputDir, "downloads/SAFE");
  assert.equal(result.burstCount, 3);
  assert.equal(result.preservesSourceFiles, true);
  assert.ok(scriptFrom(result).includes("all_anns=False, keep_files=True, work_dir=out_dir"));
  const forTask = buildLocal2SafeCommandForTask(task({ items_count: 99 }), "posix");
  assert.equal(forTask.ok, true);
  if (forTask.ok) assert.equal(forTask.burstCount, 1);
  const canonical = buildLocal2SafeCommandForTask(task({
    scene_ids: ["ASF::SLC-BURST::S1D_136231_IW2_20250101T022312_VV_7C85-BURST"],
    items_count: 2,
  }), "posix");
  assert.equal(canonical.ok, true);
  if (canonical.ok) assert.equal(canonical.burstCount, 1);
  const fileCount = buildLocal2SafeCommandForTask(task({ scene_ids: [], items_count: 6, items_unit: "files" }), "posix");
  assert.equal(fileCount.ok, true);
  if (fileCount.ok) assert.equal(fileCount.burstCount, 3);
});

test("task builder refuses unsupported tasks before considering their paths", () => {
  const result = buildLocal2SafeCommandForTask(task({
    status: "failed",
    output_dir: "bad\npath",
  }), "posix");
  assert.equal(result.ok, false);
  if (!result.ok) assert.equal(result.code, "NOT_COMPLETED_BURST_TASK");
});

test("both shell commands contain a parseable, data-loss-safe Python program", () => {
  for (const shell of ["posix", "powershell"] as const) {
    const result = success({ outputDir: "downloads", safeOutputDir: "safe" }, shell);
    const script = scriptFrom(result);
    parsePython(script);
    assert.ok(script.includes("rglob('*-BURST/*.tiff')"));
    assert.ok(script.includes("tiff_path.with_suffix('.xml')"));
    assert.ok(script.includes("out_dir.mkdir(parents=True, exist_ok=True)"));
    assert.ok(script.includes("all_anns=True, keep_files=True, work_dir=out_dir"));
    assert.ok(script.includes("if not seen:"));
    assert.ok(script.includes("for absolute_orbit in sorted(trees_by_orbit):"));
    assert.ok(!result.command.includes('"'));
    if (shell === "powershell") assert.ok(!result.command.includes("\\"));
    assert.ok(!/local2safe\s+[^\n]*\.json/.test(result.command), "never invoke the buggy local2safe CLI");
    assert.ok(!script.includes("requests") && !script.includes("urllib"), "never re-download source assets");
  }
});

test("embedded Python reconstructs real SL1/SL2 manifests and converts once per orbit", () => {
  const root = mkdtempSync(join(tmpdir(), "burst-command-"));
  try {
    const stub = join(root, "stub");
    mkdirSync(join(stub, "burst2safe"), { recursive: true });
    writeFileSync(join(stub, "burst2safe", "__init__.py"), "");
    writeFileSync(join(stub, "burst2safe", "local2safe.py"), `
import json
import os
from pathlib import Path

def local2safe(slc_tree, all_anns=False, keep_files=False, work_dir=None):
    data = {"tree": slc_tree, "all_anns": all_anns, "keep_files": keep_files, "work_dir": str(work_dir)}
    with Path(os.environ["BURST_TEST_CAPTURE"]).open("a", encoding="utf-8") as stream:
        stream.write(json.dumps(data) + "\\n")
    return Path(work_dir) / "test.SAFE"
`);
    const burstDir = join(root, "downloads");
    const fixtures = [
      {
        folder: "S1D_078090_IW3_20240408T015045_VV_A25C-BURST",
        stem: "6",
        orbit: 53336,
        start: "2024-04-08T01:50:45.343649",
        stop: "2024-04-08T01:51:13.245770",
        missionDataTake: 423820,
        crc: "A25C",
        slcName: "S1D_IW_SLC__1SDV_20240408T015045_20240408T015113_053336_06778C_A25C",
      },
      {
        folder: "S1D_078090_IW3_20240415T015046_VV_F6D9-BURST",
        stem: "7",
        orbit: 53343,
        start: "2024-04-15T01:50:46.123456",
        stop: "2024-04-15T01:51:14.123456",
        missionDataTake: 423851,
        crc: "F6D9",
        slcName: "S1D_IW_SLC__1SDV_20240415T015046_20240415T015114_053343_0677AB_F6D9",
      },
    ];
    const sourceFiles: Array<{ path: string; content: string }> = [];
    for (const fixture of fixtures) {
      const sceneDir = join(burstDir, fixture.folder);
      mkdirSync(sceneDir, { recursive: true });
      const tiff = join(sceneDir, `${fixture.stem}.tiff`);
      const xml = join(sceneDir, `${fixture.stem}.xml`);
      writeFileSync(tiff, `tiff-${fixture.crc}`);
      writeFileSync(xml, asfManifest(fixture));
      assert.ok(readFileSync(xml, "utf8").includes("SL1__"));
      assert.ok(readFileSync(xml, "utf8").includes("SL2__"));
      sourceFiles.push({ path: tiff, content: `tiff-${fixture.crc}` }, { path: xml, content: readFileSync(xml, "utf8") });
    }
    const outputDir = join(root, "safe output");
    const capture = join(root, "capture.jsonl");
    const result = success({ outputDir: burstDir, safeOutputDir: outputDir }, "posix");
    const run = spawnSync(PYTHON_BIN, ["-c", scriptFrom(result), burstDir, outputDir], {
      encoding: "utf8",
      env: { ...process.env, PYTHONPATH: stub, BURST_TEST_CAPTURE: capture },
    });
    assert.equal(run.status, 0, run.stderr);
    const calls = readFileSync(capture, "utf8").trim().split("\n").map((line) => JSON.parse(line));
    assert.equal(calls.length, 2, "local2safe is called once per absolute orbit");
    assert.deepEqual(calls.map((call) => Object.keys(call.tree)[0]), fixtures.map((fixture) => fixture.slcName));
    for (const [index, call] of calls.entries()) {
      const fixture = fixtures[index];
      assert.equal(call.all_anns, true);
      assert.equal(call.keep_files, true);
      assert.equal(call.work_dir, realpathSync(outputDir));
      assert.deepEqual(call.tree, {
        [fixture.slcName]: {
          IW3: { VV: { [fixture.stem]: {
            DATA: realpathSync(join(burstDir, fixture.folder, `${fixture.stem}.tiff`)),
            METADATA: realpathSync(join(burstDir, fixture.folder, `${fixture.stem}.xml`)),
          } } },
        },
      });
    }
    for (const source of sourceFiles) {
      assert.equal(readFileSync(source.path, "utf8"), source.content);
      assert.ok(existsSync(source.path));
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("POSIX shell metacharacters cannot execute a second command", () => {
  const root = mkdtempSync(join(tmpdir(), "burst-shell-"));
  try {
    const marker = join(root, "injected");
    const burstDir = join(root, `bursts ' " \` $(id) ; printf injected > ${marker} | & %APPDATA% $env:PATH`);
    const outputDir = join(root, "safe ' output");
    const result = success({ outputDir: burstDir, safeOutputDir: outputDir }, "posix");
    assert.deepEqual(payloadFrom(result), { burst_dir: burstDir, out_dir: outputDir });
    if (process.platform === "win32") return;

    mkdirSync(burstDir, { recursive: true });
    const sceneDir = join(burstDir, "S1_301495_IW3_20141003T054235_VV_D5C8-BURST");
    mkdirSync(sceneDir, { recursive: true });
    writeFileSync(join(sceneDir, "6.tiff"), "local tiff sentinel");
    writeFileSync(join(sceneDir, "6.xml"), `<burst><manifest><safe:processing xmlns:safe="http://www.esa.int/safe/sentinel-1.0"><safe:resource name="S1A_IW_SLC__1SDV_20240408T015045_20240408T015113_053336_06778C_CB5D.SAFE"/></safe:processing></manifest></burst>`);
    const stub = join(root, "stub");
    mkdirSync(join(stub, "burst2safe"), { recursive: true });
    writeFileSync(join(stub, "burst2safe", "__init__.py"), "");
    writeFileSync(join(stub, "burst2safe", "local2safe.py"), `
import json
import os
import sys
from pathlib import Path

def local2safe(slc_tree, all_anns=False, keep_files=False, work_dir=None):
    Path(os.environ["BURST_TEST_CAPTURE"]).write_text(json.dumps([sys.argv[1], sys.argv[2]]), encoding="utf-8")
    return Path(work_dir) / "test.SAFE"
`);
    const capture = join(root, "capture.json");
    const run = spawnSync("/bin/sh", ["-c", result.command], {
      encoding: "utf8",
      env: { ...process.env, PYTHONPATH: stub, BURST_TEST_CAPTURE: capture },
    });
    assert.equal(run.status, 0, run.stderr);
    assert.equal(existsSync(marker), false);
    assert.deepEqual(JSON.parse(readFileSync(capture, "utf8")), [burstDir, outputDir]);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("embedded Python rejects zero valid pairs before creating output", () => {
  const root = mkdtempSync(join(tmpdir(), "burst-empty-"));
  try {
    const burstDir = join(root, "bursts");
    mkdirSync(join(burstDir, "S1_301495_IW3_20141003T054235_VV_D5C8-BURST"), { recursive: true });
    const outputDir = join(root, "must-not-exist");
    const result = success({ outputDir: burstDir, safeOutputDir: outputDir }, "posix");
    const run = spawnSync(PYTHON_BIN, ["-c", scriptFrom(result), burstDir, outputDir], { encoding: "utf8" });
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /no valid local/);
    assert.equal(existsSync(outputDir), false);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
