import test from "node:test";
import assert from "node:assert/strict";

import {
  ALLOWED_RESULT_METRIC_KEYS,
  INSAR_LIVE_CONTEXT_MAX_BYTES,
  INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS,
  INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS,
  buildInsarLiveContextSnapshot,
  insarLiveContextByteLength,
  serializeInsarLiveContext,
  validateInsarLiveContextSnapshot,
  type InsarLiveContextInput,
  type InsarRecentErrorInput,
} from "./insarLiveContext.ts";

const CAPTURED_AT = "2026-10-01T00:00:00Z";

function baseInput(overrides: Partial<InsarLiveContextInput> = {}): InsarLiveContextInput {
  return {
    capturedAt: CAPTURED_AT,
    activeModule: "01",
    stageLabel: "Step 01",
    earthdataReady: true,
    earthdataStatus: "ready",
    mintpyReady: true,
    mintpyVersion: "mintpy-1.5",
    remainingCredits: 42,
    quotaLimit: 100,
    estimatedPendingCost: 3,
    currencyUnit: "credits",
    sceneCount: 4,
    pairCount: 3,
    multiBurstPairCount: 0,
    samplePairs: [
      { reference: "2026-01-01", secondary: "2026-01-13" },
      { reference: "2026-01-13", secondary: "2026-01-25" },
    ],
    countsByStatus: { SUCCEEDED: 2, RUNNING: 1 },
    recentJobs: [
      { jobId: "job-1", jobType: "INSAR_GAMMA", status: "SUCCEEDED", deployment: "basic" },
    ],
    stackReady: true,
    networkSummary: "4 scenes / 3 pairs",
    pipelineStatus: "idle",
    completedSteps: ["load_data"],
    resultMetrics: {
      rows: 10,
      cols: 12,
      epochs: 5,
      summary: "10 x 12 over 5 epochs",
      pairs: "wrong-type",
      note: "metric-canary",
    },
    recentErrors: [],
    ...overrides,
  };
}

test("produces every required section with the closed whitelist shape", () => {
  const snapshot = buildInsarLiveContextSnapshot(baseInput());

  assert.equal(snapshot.schema_version, 1);
  assert.equal(snapshot.captured_at, CAPTURED_AT);

  assert.deepEqual(Object.keys(snapshot.workflow ?? {}).sort(), [
    "active_module",
    "stage",
    "stage_label",
  ]);
  assert.deepEqual(Object.keys(snapshot.readiness ?? {}).sort(), [
    "earthdata_ready",
    "earthdata_status",
    "mintpy_ready",
    "mintpy_version",
  ]);
  assert.deepEqual(Object.keys(snapshot.credits ?? {}).sort(), [
    "currency_unit",
    "estimated_pending_cost",
    "quota_limit",
    "remaining_credits",
  ]);
  assert.deepEqual(Object.keys(snapshot.staged ?? {}).sort(), [
    "multi_burst_pair_count",
    "pair_count",
    "sample_pairs",
    "scene_count",
  ]);
  assert.deepEqual(Object.keys(snapshot.cloud_jobs ?? {}).sort(), [
    "counts_by_status",
    "recent_jobs",
  ]);
  assert.deepEqual(Object.keys(snapshot.inversion ?? {}).sort(), [
    "completed_steps",
    "network_summary",
    "pipeline_status",
    "result_metrics",
    "stack_ready",
  ]);

  assert.equal(snapshot.workflow?.active_module, "01");
  assert.equal(snapshot.readiness?.earthdata_status, "ready");
  assert.equal(snapshot.credits?.remaining_credits, 42);
  assert.equal(snapshot.inversion?.pipeline_status, "idle");
  assert.deepEqual(snapshot.inversion?.result_metrics, {
    rows: 10,
    cols: 12,
    epochs: 5,
    summary: "10 x 12 over 5 epochs",
  });
  assert.equal(snapshot.truncated, false);

  const validation = validateInsarLiveContextSnapshot(snapshot);
  assert.equal(validation.ok, true, validation.errors.join("; "));
});

test("projects the canonical mode-quality verdict into the Agent whitelist summary", () => {
  const verdictId = "b".repeat(64);
  const snapshot = buildInsarLiveContextSnapshot(baseInput({
    modeQuality: {
      status: "RISK",
      base_mode: "no",
      corrected_mode: "height_correlation",
      verdict_id: verdictId,
      reasons: [
        { code: "STABLE_RMS_MEDIAN_WORSE" },
        { code: "DEM_CORRELATION_INCREASE" },
        { code: "SIGNAL_RETENTION_UNVERIFIED" },
        { code: "VALID_MASK_UNAVAILABLE" },
        { code: "FIFTH_REASON_MUST_BE_BOUNDED" },
      ],
    },
  }));
  const summary = String(snapshot.inversion?.result_metrics?.summary ?? "");
  assert.match(summary, /mode_quality=RISK/);
  assert.match(summary, /base_mode=no/);
  assert.match(summary, /corrected_mode=height_correlation/);
  assert.ok(summary.includes(`verdict_id=${verdictId}`));
  assert.match(summary, /reason_codes=STABLE_RMS_MEDIAN_WORSE,DEM_CORRELATION_INCREASE,SIGNAL_RETENTION_UNVERIFIED/);
  assert.doesNotMatch(summary, /VALID_MASK_UNAVAILABLE|FIFTH_REASON/);
  assert.equal(snapshot.truncated, true);
  assert.equal(validateInsarLiveContextSnapshot(snapshot).ok, true);
});

test("builds a valid snapshot for every module 01-05 and the empty state", () => {
  for (const module of ["01", "02", "03", "04", "05"] as const) {
    const snapshot = buildInsarLiveContextSnapshot(
      baseInput({ activeModule: module, stageLabel: `Step ${module}` }),
    );
    assert.equal(snapshot.workflow?.active_module, module);
    assert.ok(snapshot.workflow?.stage);
    assert.equal(snapshot.workflow?.stage_label, `Step ${module}`);
    assert.equal(validateInsarLiveContextSnapshot(snapshot).ok, true);
  }

  const empty = buildInsarLiveContextSnapshot({
    capturedAt: CAPTURED_AT,
    activeModule: "01",
    stageLabel: "Step 01",
    earthdataReady: false,
    earthdataStatus: "missing",
    mintpyReady: false,
    mintpyVersion: null,
    remainingCredits: null,
    quotaLimit: null,
    estimatedPendingCost: 0,
    sceneCount: 0,
    pairCount: 0,
    samplePairs: [],
    countsByStatus: {},
    recentJobs: [],
    stackReady: false,
    pipelineStatus: null,
    recentErrors: [],
  });

  assert.equal(empty.schema_version, 1);
  assert.equal(empty.staged?.scene_count, 0);
  assert.deepEqual(empty.staged?.sample_pairs, []);
  assert.deepEqual(empty.cloud_jobs?.recent_jobs, []);
  assert.deepEqual(empty.recent_errors, []);
  assert.equal(empty.inversion?.pipeline_status, "idle");
  assert.equal(empty.credits?.remaining_credits, null);
  assert.equal(empty.truncated, false);
  assert.equal(validateInsarLiveContextSnapshot(empty).ok, true);
  assert.ok(insarLiveContextByteLength(empty) <= INSAR_LIVE_CONTEXT_MAX_BYTES);
});

test("never lets local paths, geometry or secrets into the snapshot", () => {
  const snapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "03",
      stageLabel: "Step 03 /Users/demo/eostage/out",
      mintpyVersion: "conda env at C:\\Users\\demo\\miniconda3\\envs\\mintpy",
      networkSummary: "network written to /home/demo/eostage/runs/r1/network.txt",
      recentErrors: [
        {
          module: "03",
          errorCode: "AUTH",
          message:
            "Authorization: Bearer fixture-bearer-token owner@example.com api_key=example-api-key fetch https://example.com/job?id=7&api_key=example-url-secret&page=2 sk-test-fixture-abcdef",
          occurredAt: CAPTURED_AT,
        },
        {
          module: "03",
          errorCode: "TB",
          message:
            'Traceback (most recent call last):\n  File "/Users/demo/app.py", line 12, in run\n    raise RuntimeError("boom")\n  File "/home/demo/app.py", line 9\n',
          occurredAt: CAPTURED_AT,
        },
      ],
    }),
  );

  const text = serializeInsarLiveContext(snapshot);
  for (const forbidden of [
    "/Users/demo",
    "/home/demo",
    "C:\\\\Users\\\\demo",
    "fixture-bearer-token",
    "owner@example.com",
    "sk-test-fixture-abcdef",
    "example-api-key",
    "example-url-secret",
    "raise RuntimeError",
    "Traceback (most recent call last)",
  ]) {
    assert.ok(!text.includes(forbidden), `${forbidden} leaked: ${text}`);
  }

  // sample_pairs carry identity strings only — no geometry/footprint keys.
  const samplePairs = snapshot.staged?.sample_pairs as Array<Record<string, unknown>>;
  for (const pair of samplePairs) {
    assert.deepEqual(Object.keys(pair).sort(), ["reference", "secondary"]);
  }
  assert.ok(!text.includes("geometry"));
  assert.ok(!text.includes("geojson"));
  assert.ok(!text.includes("footprint"));

  assert.equal(validateInsarLiveContextSnapshot(snapshot).ok, true);
});

test("caps sample pairs to 8 and recent jobs to 8", () => {
  const samplePairs = Array.from({ length: 30 }, (_, i) => ({
    reference: `r-${i}`,
    secondary: `s-${i}`,
  }));
  const recentJobs = Array.from({ length: 30 }, (_, i) => ({
    jobId: `job-${i}`,
    jobType: "INSAR_GAMMA",
    status: "SUCCEEDED",
    deployment: "basic",
  }));
  const snapshot = buildInsarLiveContextSnapshot(
    baseInput({ samplePairs, recentJobs }),
  );
  assert.equal((snapshot.staged?.sample_pairs as unknown[]).length, 8);
  assert.equal((snapshot.cloud_jobs?.recent_jobs as unknown[]).length, 8);
});

test("trims each recent error summary to <=240 chars and keeps at most 3", () => {
  const longMessage = "诊断信息".repeat(400); // far longer than 240 chars
  const errors: InsarRecentErrorInput[] = Array.from({ length: 5 }, (_, i) => ({
    module: "03",
    errorCode: `E${i}`,
    message: `${i === 4 ? "newest" : "old"} ${i} ${longMessage}`,
    occurredAt: CAPTURED_AT,
  })).reverse();
  const snapshot = buildInsarLiveContextSnapshot(baseInput({ recentErrors: errors }));

  assert.ok(snapshot.recent_errors);
  assert.equal(snapshot.recent_errors.length, INSAR_LIVE_CONTEXT_MAX_RECENT_ERRORS);
  assert.deepEqual(
    snapshot.recent_errors.map((entry) => entry.slice(0, 8)),
    ["[03/E4] ", "[03/E3] ", "[03/E2] "],
    "recent_errors must be newest-first so the first entry is the latest issue",
  );
  for (const entry of snapshot.recent_errors) {
    assert.equal(typeof entry, "string");
    assert.ok(
      Array.from(entry).length <= INSAR_LIVE_CONTEXT_MAX_MESSAGE_CHARS,
      `entry too long (${Array.from(entry).length})`,
    );
    // Identity is preserved inside the bounded string.
    assert.ok(entry.includes("03/"));
    assert.ok(entry.includes("E"));
  }
  assert.equal(validateInsarLiveContextSnapshot(snapshot).ok, true);
});

test("cuts the serialized snapshot to 6KB by priority and marks truncated", () => {
  const longBlob = "x".repeat(4_000);
  const recentJobs = Array.from({ length: 8 }, (_, i) => ({
    jobId: `job-${i}-${longBlob}`,
    jobType: `INSAR_GAMMA-${longBlob}`,
    status: `SUCCEEDED-${longBlob}`,
    deployment: `basic-${longBlob}`,
  }));
  const snapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "03",
      pipelineStatus: "running",
      networkSummary: longBlob,
      recentJobs,
      recentErrors: [
        { module: "03", errorCode: "E", message: longBlob, occurredAt: CAPTURED_AT },
      ],
    }),
  );

  assert.ok(
    insarLiveContextByteLength(snapshot) <= INSAR_LIVE_CONTEXT_MAX_BYTES,
    `serialized ${insarLiveContextByteLength(snapshot)} bytes`,
  );
  assert.equal(snapshot.truncated, true);

  // Mandatory fields survive trimming unchanged.
  assert.equal(snapshot.workflow?.active_module, "03");
  assert.equal(snapshot.readiness?.earthdata_status, "ready");
  assert.equal(snapshot.credits?.remaining_credits, 42);
  assert.equal(snapshot.inversion?.pipeline_status, "running");

  const validation = validateInsarLiveContextSnapshot(snapshot);
  assert.equal(validation.ok, true, validation.errors.join("; "));
});

test("output is deterministic for the same input", () => {
  const input = baseInput({ activeModule: "02", recentErrors: [
    { module: "02", errorCode: "E1", message: "submit failed", occurredAt: CAPTURED_AT },
  ] });
  const first = serializeInsarLiveContext(buildInsarLiveContextSnapshot(input));
  const second = serializeInsarLiveContext(buildInsarLiveContextSnapshot(input));
  assert.equal(first, second);
});

test("redacts quoted keys, cookie segments, multi-space bearer, percent-encoded keys, arbitrary absolute paths and trailing-dot emails", () => {
  const cases: Array<{
    message: string;
    forbidden: string[];
    placeholder: string;
  }> = [
    {
      message: 'config {"api_key":"fixture-json-secret-value"}',
      forbidden: ["fixture-json-secret-value"],
      placeholder: "[redacted]",
    },
    {
      message: "token: 'fixture-single-secret-value'",
      forbidden: ["fixture-single-secret-value"],
      placeholder: "[redacted]",
    },
    {
      message: "Cookie: sessionid=cookie-seg-1; csrftoken=cookie-seg-2; theme=dark",
      forbidden: ["cookie-seg-1", "cookie-seg-2"],
      placeholder: "[redacted]",
    },
    {
      message: "Authorization header Bearer      multi-space-bearer-secret",
      forbidden: ["multi-space-bearer-secret"],
      placeholder: "Bearer [redacted]",
    },
    {
      message: "fetch https://example.test/job?%74oken=percent-token-secret&page=2",
      forbidden: ["percent-token-secret"],
      placeholder: "https://example.test/job",
    },
    {
      message: "input at /data/project/input.h5 done",
      forbidden: ["/data/project/input.h5"],
      placeholder: "[local-path]",
    },
    {
      message: 'saved "/data/my project/input file.h5", ok',
      forbidden: ["/data/my project/input file.h5"],
      placeholder: "[local-path]",
    },
    {
      message: "contact owner@example.test. now",
      forbidden: ["owner@example.test"],
      placeholder: "[redacted-email]",
    },
  ];

  for (const { message, forbidden, placeholder } of cases) {
    const snapshot = buildInsarLiveContextSnapshot(
      baseInput({
        activeModule: "03",
        stageLabel: "Step 03",
        recentErrors: [
          { module: "03", errorCode: "E", message, occurredAt: CAPTURED_AT },
        ],
      }),
    );
    const text = serializeInsarLiveContext(snapshot);
    for (const needle of forbidden) {
      assert.ok(!text.includes(needle), `${needle} leaked: ${text}`);
    }
    assert.ok(text.includes(placeholder), `missing ${placeholder}: ${text}`);
    assert.equal(validateInsarLiveContextSnapshot(snapshot).ok, true);
  }
});

test("marks truncated for any list or per-field string trimming", () => {
  const manyPairs = Array.from({ length: 10 }, (_, i) => ({
    reference: `r-${i}`,
    secondary: `s-${i}`,
  }));
  assert.equal(
    buildInsarLiveContextSnapshot(baseInput({ samplePairs: manyPairs })).truncated,
    true,
  );

  const manyErrors = Array.from({ length: 5 }, (_, i) => ({
    module: "03",
    errorCode: `E${i}`,
    message: `error ${i}`,
  }));
  assert.equal(
    buildInsarLiveContextSnapshot(baseInput({ recentErrors: manyErrors })).truncated,
    true,
  );

  assert.equal(
    buildInsarLiveContextSnapshot(baseInput({ stageLabel: "s".repeat(200) })).truncated,
    true,
  );
  assert.equal(
    buildInsarLiveContextSnapshot(baseInput({ networkSummary: "n".repeat(400) })).truncated,
    true,
  );
});

test("unknown error occurrence time stays unknown and never borrows captured_at", () => {
  const snapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "04",
      recentErrors: [{ module: "04", errorCode: "E", message: "boom" }],
    }),
  );
  assert.ok(snapshot.recent_errors);
  assert.equal(snapshot.recent_errors.length, 1);
  assert.ok(snapshot.recent_errors[0].includes("@unknown"), snapshot.recent_errors[0]);
  assert.ok(!snapshot.recent_errors[0].includes(CAPTURED_AT));
});

test("recent_errors is optional for validation", () => {
  const snapshot = buildInsarLiveContextSnapshot(baseInput());
  const { recent_errors: _omit, ...withoutErrors } = snapshot;
  const validation = validateInsarLiveContextSnapshot(
    withoutErrors as unknown as Parameters<typeof validateInsarLiveContextSnapshot>[0],
  );
  assert.equal(validation.ok, true, validation.errors.join("; "));
});

test("a 230-char diagnostic trimmed to 211 chars still marks truncated", () => {
  const message = "d".repeat(230);
  const snapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "03",
      recentErrors: [
        { module: "03", errorCode: "E", message, occurredAt: CAPTURED_AT },
      ],
    }),
  );
  assert.equal(snapshot.truncated, true);
  assert.ok(snapshot.recent_errors);
  const entry = snapshot.recent_errors[0];
  // prefix "[03/E] " (7) + 211-char body + suffix " @2026-10-01T00:00:00Z" (22) = 240
  assert.equal(Array.from(entry).length, 240);
  const body = entry.slice(
    "[03/E] ".length,
    entry.length - " @2026-10-01T00:00:00Z".length,
  );
  assert.equal(Array.from(body).length, 211);
  assert.equal(validateInsarLiveContextSnapshot(snapshot).ok, true);
});

test("preserves real Hyp3/MintPy error codes in the recent_errors identity", () => {
  const snapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "04",
      recentErrors: [
        { module: "01", errorCode: "HYP3_UNAUTHORIZED", message: "认证无效", occurredAt: CAPTURED_AT },
        { module: "04", errorCode: "MINTPY_ENV_MISSING", message: "未找到 MintPy 环境", occurredAt: CAPTURED_AT },
        { module: "03", errorCode: "INSAR_DISCONNECTED_NETWORK", message: "干涉网络断链", occurredAt: CAPTURED_AT },
      ],
    }),
  );
  assert.ok(snapshot.recent_errors);
  const entries = snapshot.recent_errors ?? [];
  assert.equal(entries.length, 3);
  assert.ok(entries.some((e) => e.includes("[01/HYP3_UNAUTHORIZED]")), entries.join(" | "));
  assert.ok(entries.some((e) => e.includes("[04/MINTPY_ENV_MISSING]")), entries.join(" | "));
  assert.ok(
    entries.some((e) => e.includes("[03/INSAR_DISCONNECTED_NETWORK]")),
    entries.join(" | "),
  );
});

test("preserves strict 10-key v3 result_metrics schema while encoding velocity, coherence, RMS, DEM corr, resultMeta, and safe project_id", () => {
  const snapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "05",
      activeProjectId: "proj_mexico_2025",
      overviewMetrics: {
        min_mm_yr: -144.42,
        max_mm_yr: 18.6,
        mean_mm_yr: -22.3,
        p98_abs_mm_yr: 121.5,
        sigma_mad_mm_yr: 4.8,
        valid_pixels: 84210,
        min_spatial_coh: 0.45,
      },
      modeQuality: {
        status: "PASS",
        base_mode: "no",
        corrected_mode: "pyaps",
        verdict_id: "c".repeat(64),
        reasons: [],
        metrics: {
          stable_rms: { no_median_mm: 5.12, corrected_median_mm: 2.84 },
          dem_correlation: { no: 0.41, corrected: 0.12 },
          valid_pixels: { retention_ratio: 0.962 },
          high_signal_retention: { retention_ratio: 0.915 },
        },
      },
      resultMetrics: {
        epochs: 11,
        pairs: 24,
        summary: "40x50 · 11 epochs",
        min_mm_yr: -144.42,
        project_id: "undeclared-must-drop",
        secret_field: "must-be-dropped",
      },
    }),
  );

  // Strict v3 contract parity: ONLY the 10 declared AgentInsarResultMetrics keys may exist.
  const metricKeys = Object.keys(snapshot.inversion?.result_metrics ?? {});
  assert.ok(metricKeys.length > 0);
  for (const key of metricKeys) {
    assert.ok(
      ALLOWED_RESULT_METRIC_KEYS.has(key),
      `Undeclared v3 key leaked onto result_metrics: ${key}`,
    );
  }
  assert.equal(snapshot.inversion?.result_metrics?.epochs, 11);
  assert.equal(snapshot.inversion?.result_metrics?.pairs, 24);

  // resultMeta survives alongside modeQuality inside result_metrics.summary.
  const resultSummary = String(snapshot.inversion?.result_metrics?.summary ?? "");
  assert.ok(resultSummary.includes("mode_quality=PASS"), resultSummary);
  assert.ok(resultSummary.includes("40x50 · 11 epochs"), resultSummary);
  assert.ok(resultSummary.includes("rms=5.12->2.84mm"), resultSummary);

  // Full compact scientific digest survives in inversion.network_summary.
  const netSummary = String(snapshot.inversion?.network_summary ?? "");
  assert.ok(netSummary.includes("proj=proj_mexico_2025"), netSummary);
  assert.ok(netSummary.includes("vel=[-144.4..18.6,mean=-22.3,p98=121.5,mad=4.8]mm/yr"), netSummary);
  assert.ok(netSummary.includes("valid_px=84210"), netSummary);
  assert.ok(netSummary.includes("min_coh=0.45"), netSummary);
  assert.ok(netSummary.includes("rms=5.12->2.84mm"), netSummary);
  assert.ok(netSummary.includes("dem_r=0.41->0.12"), netSummary);
  assert.ok(netSummary.includes("valid_ret=96.2%"), netSummary);
  assert.ok(netSummary.includes("sig_ret=91.5%"), netSummary);

  assert.equal(validateInsarLiveContextSnapshot(snapshot).ok, true);

  // Without modeQuality, result_metrics.summary carries proj + resultMeta + velocity stats.
  const noMqSnapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "05",
      activeProjectId: "proj_cdmx_clean",
      overviewMetrics: {
        min_mm_yr: -80.2,
        max_mm_yr: 9.5,
        valid_pixels: 12000,
        min_spatial_coh: 0.4,
      },
      resultMetrics: {
        epochs: 8,
        summary: "32x32 · 8 epochs",
      },
    }),
  );
  const noMqSummary = String(noMqSnapshot.inversion?.result_metrics?.summary ?? "");
  assert.ok(noMqSummary.includes("proj=proj_cdmx_clean"), noMqSummary);
  assert.ok(noMqSummary.includes("32x32 · 8 epochs"), noMqSummary);
  assert.ok(noMqSummary.includes("vel=[-80.2..9.5]mm/yr"), noMqSummary);
  assert.equal(validateInsarLiveContextSnapshot(noMqSnapshot).ok, true);

  // Local filesystem paths supplied via activeProjectId or summary must always be redacted.
  const leakedPathSnapshot = buildInsarLiveContextSnapshot(
    baseInput({
      activeModule: "05",
      activeProjectId: "/Users/demo/eostage/mexico-city",
      overviewMetrics: { min_mm_yr: -120.5, max_mm_yr: 5.0 },
      resultMetrics: {
        summary: "output at C:\\Users\\demo\\eostage\\mexico-city",
      },
    }),
  );
  const serialized = serializeInsarLiveContext(leakedPathSnapshot);
  assert.ok(!serialized.includes("/Users/demo"), `POSIX path leaked: ${serialized}`);
  assert.ok(!serialized.includes("C:\\\\Users\\\\demo"), `Windows path leaked: ${serialized}`);
  assert.ok(serialized.includes("vel=[-120.5..5]mm/yr"), serialized);
  assert.equal(validateInsarLiveContextSnapshot(leakedPathSnapshot).ok, true);
});
