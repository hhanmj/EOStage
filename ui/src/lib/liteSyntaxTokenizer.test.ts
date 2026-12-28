import assert from "node:assert/strict";
import test from "node:test";
import {
  CODE_RUNNER_MAX_HIGHLIGHT_BYTES,
  CODE_RUNNER_MAX_HIGHLIGHT_LINES,
  parsePythonTracebackLine,
  shouldDegradeToPlainText,
  tokenizeCodeLines,
} from "../components/desktop/codeRunner/liteSyntaxTokenizer.ts";
import {
  buildCodeRunnerLayerId,
  buildCompactUnifiedDiff,
  reconcileInlineParamsFromCode,
  redactCodeRunnerDiagnosticText,
  syncInlineParamInCode,
  type ScriptParameterBinding,
} from "../shell/api/codeRunnerTypes.ts";

test("tokenizeCodeLines highlights Python keywords, triple-quoted multiline strings, comments, numbers, and calls", () => {
  const src = [
    "# compute ndvi",
    "def calc(x=1.5e-2):",
    '    doc = """line one',
    '    line two"""',
    '    return print(x, "ok")',
  ].join("\n");
  const lines = tokenizeCodeLines(src, "python");
  assert.equal(lines.length, 5);
  assert.deepEqual(lines[0], [{ kind: "comment", text: "# compute ndvi" }]);
  assert.equal(lines[1].find((t) => t.text === "def")?.kind, "keyword");
  assert.equal(lines[1].find((t) => t.text === "calc")?.kind, "fn");
  assert.equal(lines[1].find((t) => t.text === "1.5e-2")?.kind, "number");
  assert.equal(lines[2].some((t) => t.kind === "string" && t.text.includes('"""line one')), true);
  assert.equal(lines[3].some((t) => t.kind === "string" && t.text.includes('line two"""')), true);
  assert.equal(lines[4].find((t) => t.text === "print")?.kind, "fn");
});

test("tokenizeCodeLines highlights JavaScript line/block comments and template strings", () => {
  const src = ["/* multi", "comment */", "const s = `hi`; // tail", "fn(42)"].join("\n");
  const lines = tokenizeCodeLines(src, "javascript");
  assert.equal(lines[0][0].kind, "comment");
  assert.equal(lines[1][0].kind, "comment");
  assert.equal(lines[2].find((t) => t.text === "const")?.kind, "keyword");
  assert.equal(lines[2].find((t) => t.text === "`hi`")?.kind, "string");
  assert.equal(lines[2].find((t) => t.text === "// tail")?.kind, "comment");
  assert.equal(lines[3].find((t) => t.text === "fn")?.kind, "fn");
});

test("tokenizeCodeLines preserves XSS-like markup verbatim as safe text tokens", () => {
  const payload = 'msg = "<script>alert(1)</script><img src=x onerror=alert(2)>"';
  const [line] = tokenizeCodeLines(payload, "python");
  const joined = line.map((t) => t.text).join("");
  assert.equal(joined, payload);
  assert.equal(line.find((t) => t.kind === "string")?.text, '"<script>alert(1)</script><img src=x onerror=alert(2)>"');
});

test("shouldDegradeToPlainText triggers above 2000 lines or 128 KiB", () => {
  const overLines = Array.from({ length: CODE_RUNNER_MAX_HIGHLIGHT_LINES + 1 }, () => "x = 1").join("\n");
  assert.equal(shouldDegradeToPlainText(overLines), true);
  const degraded = tokenizeCodeLines(overLines, "python");
  assert.equal(degraded[0].length, 1);
  assert.equal(degraded[0][0].kind, "plain");

  const overBytes = "a".repeat(CODE_RUNNER_MAX_HIGHLIGHT_BYTES + 1);
  assert.equal(shouldDegradeToPlainText(overBytes), true);
});

test("parsePythonTracebackLine extracts latest user-script line and ignores stdlib/runner frames", () => {
  const multi = [
    "Traceback (most recent call last):",
    '  File "/app/_eostage_runner.py", line 88, in <module>',
    '  File "/ws/scripts/ndvi.py", line 14, in run',
    '  File "/ws/scripts/ndvi.py", line 27, in compute_index',
    '  File "/usr/lib/python3.11/json/decoder.py", line 355, in raw_decode',
    '  File "C:\\Python311\\Lib\\pathlib.py", line 1044, in open',
    '  File "/venv/lib/site-packages/ee/image.py", line 102, in median',
    '  File "<string>", line 1, in <module>',
    "EEException: Band mismatch",
  ].join("\n");
  assert.equal(parsePythonTracebackLine(multi, "scripts/ndvi.py"), 27);
  assert.equal(parsePythonTracebackLine("ValueError: no file line here"), null);

  const runnerOnly = [
    "Traceback (most recent call last):",
    '  File "/app/_eostage_runner.py", line 42, in main',
    '  File "/venv/lib/site-packages/rasterio/__init__.py", line 19, in open',
    "RuntimeError: init failed",
  ].join("\n");
  assert.equal(parsePythonTracebackLine(runnerOnly, "scripts/ndvi.py"), null);
});

test("buildCodeRunnerLayerId isolates geo_compute from gee: prefix deterministically", () => {
  const localId = buildCodeRunnerLayerId("geo_compute", "scr_9a4f1c", "ndvi_map");
  const geeId = buildCodeRunnerLayerId("gee_cloud", "scr_9a4f1c", "tile");
  assert.equal(localId, "geo-compute:scr_9a4f1c:ndvi_map");
  assert.equal(localId.startsWith("gee:"), false);
  assert.equal(localId.startsWith("gee-cloud:"), false);
  assert.equal(geeId, "gee-cloud:scr_9a4f1c:tile");
});

test("redactCodeRunnerDiagnosticText strips dotted ya29 tokens, dict env secrets, and cross-platform home paths", () => {
  const dottedToken = "ya29.c." + "b0Aaekm1" + "SyntheticPayload999";
  const sample = [
    `{'EOSTAGE_GEE_ACCESS_TOKEN': '${dottedToken}'}`,
    `Bearer ${"tok_123456"}`,
    "/Users/alice/secret.py",
    "/home/bob/work/ndvi.py",
    ["C:", "Users", "carol", "proj", "run.py"].join("\\"),
    ["C:", "Users", "dave", "proj", "run.py"].join("/"),
  ].join(" ");
  const redacted = redactCodeRunnerDiagnosticText(sample);
  assert.equal(redacted.includes("ya29."), false);
  assert.equal(redacted.includes("b0Aaekm1"), false);
  assert.equal(redacted.includes("tok_123456"), false);
  assert.equal(redacted.includes("/Users/alice"), false);
  assert.equal(redacted.includes("/home/bob"), false);
  assert.equal(redacted.includes("carol"), false);
  assert.equal(redacted.includes("dave"), false);
  assert.ok(redacted.includes("/Users/[USER]"));
  assert.ok(redacted.includes("/home/[USER]"));
  assert.ok(redacted.includes("C:/Users/[USER]"));
});

test("syncInlineParamInCode preserves next line on blank assignment, handles $$1 verbatim, and serializes bbox arrays", () => {
  const intParam: ScriptParameterBinding = {
    key: "CLOUD_MAX", label: "CLOUD_MAX", value_type: "integer", value: 15, default_value: 15, bind_mode: "inline_const",
  };
  const codeWithEmpty = "# @param CLOUD_MAX = \nCLOUD_MAX = \nimport ee\nprint(CLOUD_MAX)";
  const updatedInt = syncInlineParamInCode(codeWithEmpty, intParam, 20);
  assert.equal(updatedInt, "# @param CLOUD_MAX = 20\nCLOUD_MAX = 20\nimport ee\nprint(CLOUD_MAX)");

  const strParam: ScriptParameterBinding = {
    key: "TAG", label: "TAG", value_type: "string", value: "v1", default_value: "v1", bind_mode: "inline_const",
  };
  const updatedStr = syncInlineParamInCode('TAG = "v1"\nprint(TAG)', strParam, "cost $$1 $& done");
  assert.equal(updatedStr, 'TAG = "cost $$1 $& done"\nprint(TAG)');

  const bboxParam: ScriptParameterBinding = {
    key: "AOI", label: "AOI", value_type: "bbox", value: [120, 30, 121, 31], default_value: [120, 30, 121, 31], bind_mode: "inline_const",
  };
  const updatedBbox = syncInlineParamInCode("AOI = [120, 30, 121, 31]\n", bboxParam, [120.5, 30.5, 121.5, 31.5]);
  assert.equal(updatedBbox, "AOI = [120.5,30.5,121.5,31.5]\n");

  const reconciled = reconcileInlineParamsFromCode("CLOUD_MAX = 42\nimport ee", [intParam]);
  assert.equal(reconciled[0].value, 42);
});

test("buildCompactUnifiedDiff summarizes line changes and respects byte cap", () => {
  const diff = buildCompactUnifiedDiff("a = 1\nb = 2\n", "a = 1\nb = 99\nc = 3\n", 4096);
  assert.ok(diff.includes("-L2: b = 2"));
  assert.ok(diff.includes("+L2: b = 99"));
  assert.ok(diff.includes("+L3: c = 3"));
  assert.equal(buildCompactUnifiedDiff("same", "same"), "");
});

test("syncInlineParamInCode and reconcileInlineParamsFromCode support JavaScript declarations, booleans, and semicolons", () => {
  const boolParam: ScriptParameterBinding = {
    key: "ENABLED", label: "ENABLED", value_type: "boolean", value: true, default_value: true, bind_mode: "inline_const",
  };
  const jsSrc = "// @param ENABLED = true\nvar ENABLED = true;\nMap.addLayer(img);";
  const updated = syncInlineParamInCode(jsSrc, boolParam, false, "javascript");
  assert.equal(updated, "// @param ENABLED = false\nvar ENABLED = false;\nMap.addLayer(img);");

  const reconciled = reconcileInlineParamsFromCode(updated, [boolParam], "javascript");
  assert.equal(reconciled[0].value, false);

  const constNum: ScriptParameterBinding = {
    key: "SCALE", label: "SCALE", value_type: "integer", value: 10, default_value: 10, bind_mode: "inline_const",
  };
  const updatedConst = syncInlineParamInCode("const SCALE = 10;\n", constNum, 30, "javascript");
  assert.equal(updatedConst, "const SCALE = 30;\n");
  assert.equal(reconcileInlineParamsFromCode(updatedConst, [constNum], "javascript")[0].value, 30);
});
