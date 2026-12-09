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
        if (shell === "powershell" && command[index + 1] === "'") {
          value += "'";
          index += 2;
          continue;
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

function scriptFrom(result: BurstLocal2SafeCommandResult): string {
  const args = commandArgs(result.command, result.shell);
  assert.equal(args.length, 3);
  return args[0];
}

function parsePython(script: string): void {
  const parsed = spawnSync("python3", ["-c", "import ast,sys; ast.parse(sys.stdin.read())"], {
    input: script,
    encoding: "utf8",
  });
  assert.equal(parsed.status, 0, parsed.stderr);
}

test("isCompletedAsfBurstTask accepts completed ASF burst downloads", () => {
  assert.equal(isCompletedAsfBurstTask(task()), true);
  assert.equal(isCompletedAsfBurstTask(task({ provider: undefined, dataset: undefined, task_type: null })), true);
  assert.equal(isCompletedAsfBurstTask(task({ dataset: "sentinel1_burst", task_type: null })), true);
  assert.equal(isCompletedAsfBurstTask(task({
    dataset: undefined,
    task_type: null,
    frozen_search_params: { resource_id: "science.sentinel-1.burst.v1", aoi_name: "AOI" },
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
];

for (const shell of ["posix", "powershell"] as const) {
  test(`${shell}: hostile paths stay literal single-quoted arguments`, () => {
    for (const path of hostilePaths) {
      const result = success({ outputDir: path, safeOutputDir: `${path}-safe` }, shell);
      const args = commandArgs(result.command, shell);
      assert.deepEqual(args.slice(1), [path, `${path}-safe`]);
      assert.ok(!result.command.includes(`\"${path}\"`), "hostile paths are never double quoted");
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
    assert.deepEqual(commandArgs(explicit.command, shell).slice(1), [" source ", " safe "]);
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
    for (const control of ["\0", "\r", "\n", "\x1b", "\x01", "\x1f", "\x7f"]) {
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
    assert.ok(script.includes("rglob(\"*-BURST/*.tiff\")"));
    assert.ok(script.includes("tiff_path.with_suffix(\".xml\")"));
    assert.ok(script.includes("out_dir.mkdir(parents=True, exist_ok=True)"));
    assert.ok(script.includes("all_anns=True, keep_files=True, work_dir=out_dir"));
    assert.ok(script.includes("if not seen:"));
    assert.ok(!/local2safe\s+[^\n]*\.json/.test(result.command), "never invoke the buggy local2safe CLI");
    assert.ok(!script.includes("requests") && !script.includes("urllib"), "never re-download source assets");
  }
});

test("embedded Python scans local pairs, extracts metadata, and preserves sources at runtime", () => {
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
    Path(os.environ["BURST_TEST_CAPTURE"]).write_text(json.dumps(data), encoding="utf-8")
    return Path(work_dir) / "test.SAFE"
`);
    const burstDir = join(root, "downloads");
    const sceneDir = join(burstDir, "S1_301495_IW3_20141003T054235_VV_D5C8-BURST");
    mkdirSync(sceneDir, { recursive: true });
    const tiff = join(sceneDir, "6.tiff");
    const xml = join(sceneDir, "6.xml");
    writeFileSync(tiff, "local tiff sentinel");
    writeFileSync(xml, `<burst><manifest><xfdu:XFDU xmlns:xfdu="urn:ccsds:schema:xfdu:1"><metadataSection><metadataObject><metadataWrap><xmlData><safe:processing xmlns:safe="http://www.esa.int/safe/sentinel-1.0"><safe:resource name="S1A_IW_SLC__1SDV_20240408T015045_20240408T015113_053336_06778C_CB5D.SAFE" role="Level-1 Intermediate SLC Product"/></safe:processing></xmlData></metadataWrap></metadataObject></metadataSection></xfdu:XFDU></manifest></burst>`);
    const outputDir = join(root, "safe output");
    const capture = join(root, "capture.json");
    const result = success({ outputDir: burstDir, safeOutputDir: outputDir }, "posix");
    const run = spawnSync("/bin/sh", ["-c", result.command], {
      encoding: "utf8",
      env: { ...process.env, PYTHONPATH: stub, BURST_TEST_CAPTURE: capture },
    });
    assert.equal(run.status, 0, run.stderr);
    const call = JSON.parse(readFileSync(capture, "utf8"));
    assert.equal(call.all_anns, true);
    assert.equal(call.keep_files, true);
    assert.equal(call.work_dir, realpathSync(outputDir));
    assert.deepEqual(call.tree, {
      S1A_IW_SLC__1SDV_20240408T015045_20240408T015113_053336_06778C_CB5D: {
        IW3: { VV: { "6": { DATA: realpathSync(tiff), METADATA: realpathSync(xml) } } },
      },
    });
    assert.equal(readFileSync(tiff, "utf8"), "local tiff sentinel");
    assert.ok(existsSync(xml));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("POSIX shell metacharacters cannot execute a second command", () => {
  const root = mkdtempSync(join(tmpdir(), "burst-shell-"));
  try {
    const marker = join(root, "injected");
    const burstDir = join(root, `bursts ' " \` $(id) ; printf injected > ${marker} | & %APPDATA% $env:PATH`);
    mkdirSync(burstDir, { recursive: true });
    const sceneDir = join(burstDir, "S1_301495_IW3_20141003T054235_VV_D5C8-BURST");
    mkdirSync(sceneDir, { recursive: true });
    writeFileSync(join(sceneDir, "6.tiff"), "local tiff sentinel");
    writeFileSync(join(sceneDir, "6.xml"), `<burst><manifest><safe:processing xmlns:safe="http://www.esa.int/safe/sentinel-1.0"><safe:resource name="S1A_IW_SLC__1SDV_20240408T015045_20240408T015113_053336_06778C_CB5D.SAFE"/></safe:processing></manifest></burst>`);
    const outputDir = join(root, "safe ' output");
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
    const result = success({ outputDir: burstDir, safeOutputDir: outputDir }, "posix");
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
    const run = spawnSync("python3", ["-c", scriptFrom(result), burstDir, outputDir], { encoding: "utf8" });
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /no valid local/);
    assert.equal(existsSync(outputDir), false);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
