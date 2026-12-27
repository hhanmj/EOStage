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
  redactCodeRunnerDiagnosticText,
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

test("parsePythonTracebackLine extracts latest user-script line across multi-frame tracebacks", () => {
  const multi = [
    "Traceback (most recent call last):",
    '  File "/app/_eostage_runner.py", line 88, in <module>',
    '  File "/ws/scripts/ndvi.py", line 14, in run',
    '  File "/ws/scripts/ndvi.py", line 27, in compute_index',
    '  File "/venv/lib/site-packages/ee/image.py", line 102, in median',
    "EEException: Band mismatch",
  ].join("\n");
  assert.equal(parsePythonTracebackLine(multi), 27);
  assert.equal(parsePythonTracebackLine("ValueError: no file line here"), null);
});

test("buildCodeRunnerLayerId isolates geo_compute from gee: prefix deterministically", () => {
  const localId = buildCodeRunnerLayerId("geo_compute", "scr_9a4f1c", "ndvi_map");
  const geeId = buildCodeRunnerLayerId("gee_cloud", "scr_9a4f1c", "tile");
  assert.equal(localId, "geo-compute:scr_9a4f1c:ndvi_map");
  assert.equal(localId.startsWith("gee:"), false);
  assert.equal(localId.startsWith("gee-cloud:"), false);
  assert.equal(geeId, "gee-cloud:scr_9a4f1c:tile");
});

test("redactCodeRunnerDiagnosticText strips OAuth tokens, Bearer headers, and user home paths", () => {
  const sample = `EOSTAGE_GEE_ACCESS_TOKEN=ya29.invalid_expired_token_abc Bearer ${"tok_123456"} /Users/alice/secret.py`;
  const redacted = redactCodeRunnerDiagnosticText(sample);
  assert.equal(redacted.includes("ya29."), false);
  assert.equal(redacted.includes("tok_123456"), false);
  assert.equal(redacted.includes("/Users/alice"), false);
  assert.ok(redacted.includes("/Users/[USER]"));
});
