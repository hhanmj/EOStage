import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { LocalBurstSafePanel } from "./LocalBurstSafePanel";
import {
  selectDesktopShellBridge,
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopLocalBurstSafePlanRequest,
  type DesktopLocalBurstSafeReconstructRequest,
} from "../../lib/desktopShellBridge";

test("LocalBurstSafePanel scans, displays orphans & ESD status, reconstructs safely, and opens output folder", async () => {
  const planCalls: DesktopLocalBurstSafePlanRequest[] = [];
  const reconstructCalls: DesktopLocalBurstSafeReconstructRequest[] = [];
  const openedPaths: string[] = [];

  const baseBridge = selectDesktopShellBridge({ runtime: "browser" });
  registerTestDesktopShellBridge({
    ...baseBridge,
    kind: "tauri",
    dialog: {
      ...baseBridge.dialog,
      pickDirectory: async () => ({ ok: true, path: "/data/s1-bursts" }),
    },
    application: {
      ...baseBridge.application,
      revealLocalDirectory: async (path: string) => {
        openedPaths.push(path);
        return { ok: true, path };
      },
      planLocalS1BurstSafe: async (request) => {
        planCalls.push(request);
        return {
          input_dir: request.input_dir,
          output_dir: request.output_dir || request.input_dir,
          discovered_pair_count: 3,
          valid_burst_count: 3,
          orphan_files: [
            {
              path: "/data/s1-bursts/orphan_only.tiff",
              kind: "missing_xml",
              reason: "No matching sibling .xml annotation file found",
            },
          ],
          planned_safe_count: 1,
          existing_safe_count: 0,
          groups: [
            {
              group_key: "S1A:327029",
              planned_safe_name:
                "S1A_IW_SLC__1SDV_20220110T111520_20220110T111526_041398_04FD75_1A2B.SAFE",
              platform: "S1A",
              mission_data_take_id: 327029,
              absolute_orbit: 41398,
              acquisition_date: "2022-01-10",
              start_time_utc: "2022-01-10T11:15:20.000000",
              stop_time_utc: "2022-01-10T11:15:26.000000",
              swaths: ["IW2"],
              polarizations: ["VV"],
              burst_count: 3,
              esd_ok: true,
              esd_warnings: [],
              already_exists: false,
              existing_safe_path: null,
            },
          ],
          planning_errors: [
            {
              group_key: "S1A_04A1B3",
              platform: "S1A",
              mission_data_take_id: 0x04a1b3,
              burst_count: 2,
              error: "burst gap 12.5s exceeds the 3s maximum",
            },
          ],
          source_files_preserved: true,
        };
      },
      reconstructLocalS1BurstSafe: async (request) => {
        reconstructCalls.push(request);
        return {
          input_dir: request.input_dir,
          output_dir: request.output_dir || request.input_dir,
          discovered_pair_count: 3,
          orphan_files: [],
          created_safe_dirs: [
            {
              group_key: "S1A:327029",
              safe_name:
                "S1A_IW_SLC__1SDV_20220110T111520_20220110T111526_041398_04FD75_1A2B.SAFE",
              safe_dir:
                "/data/s1-bursts/S1A_IW_SLC__1SDV_20220110T111520_20220110T111526_041398_04FD75_1A2B.SAFE",
              platform: "S1A",
              mission_data_take_id: 327029,
              acquisition_date: "2022-01-10",
              swaths: ["IW2"],
              polarizations: ["VV"],
              burst_count: 3,
              stream_count: 1,
              manifest_md5_hex: "0123456789abcdef0123456789abcdef",
              esd_ok: true,
              esd_warnings: [],
              overwritten_existing: Boolean(request.overwrite_existing),
            },
          ],
          skipped_existing: [
            {
              group_key: "S1A_04A1B4",
              safe_name:
                "S1A_IW_SLC__1SSV_20220110T111520_20220110T111526_041398_04FD76_CDEF.SAFE",
              existing_safe_dir:
                "/data/s1-bursts/S1A_IW_SLC__1SSV_20220110T111520_20220110T111526_041398_04FD76_CDEF.SAFE",
              reason: "target .SAFE directory already exists and overwrite_existing is false",
            },
          ],
          failed_groups: [
            {
              group_key: "S1A_04A1B5",
              platform: "S1A",
              mission_data_take_id: 0x04a1b5,
              burst_count: 1,
              error: "planned group contains no bursts",
            },
          ],
          elapsed_ms: 142,
          source_files_preserved: true,
        };
      },
    },
  });

  try {
    const view = render(<LocalBurstSafePanel />);
    assert.ok(view.getByTestId("burst-safe-nondestructive-note"));

    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-pick-input-btn"));
    });

    assert.equal(planCalls.length, 1);
    assert.equal(planCalls[0]?.input_dir, "/data/s1-bursts");
    assert.ok(view.getByTestId("burst-safe-plan-summary"));
    assert.ok(view.getByTestId("burst-safe-orphan-warning"));
    assert.equal(view.getAllByTestId("burst-safe-group-item").length, 1);

    // Structured planning_errors (Rust FailedSafeGroupEntry) render as
    // `${group_key}: ${error}` instead of crashing on an object child.
    const planningErrors = view.getByTestId("burst-safe-planning-errors");
    assert.ok(
      planningErrors.textContent?.includes(
        "S1A_04A1B3: burst gap 12.5s exceeds the 3s maximum",
      ),
      `unexpected planning error text: ${planningErrors.textContent}`,
    );

    const reconstructBtn = view.getByTestId("burst-safe-reconstruct-btn") as HTMLButtonElement;
    assert.equal(reconstructBtn.disabled, false);

    await act(async () => {
      fireEvent.click(reconstructBtn);
    });

    assert.equal(reconstructCalls.length, 1);
    assert.equal(reconstructCalls[0]?.overwrite_existing, false);
    assert.ok(view.getByTestId("burst-safe-result-summary"));

    // Structured skipped_existing (Rust SkippedSafeEntry) renders its safe_name
    // and reason, and failed_groups renders `${group_key}: ${error}`.
    const skippedList = view.getByTestId("burst-safe-skipped-list");
    assert.ok(
      skippedList.textContent?.includes(
        "S1A_IW_SLC__1SSV_20220110T111520_20220110T111526_041398_04FD76_CDEF.SAFE",
      ),
      `unexpected skipped list text: ${skippedList.textContent}`,
    );
    assert.ok(
      skippedList.textContent?.includes(
        "target .SAFE directory already exists and overwrite_existing is false",
      ),
    );
    assert.ok(
      view.getByTestId("burst-safe-result-summary").textContent?.includes(
        "S1A_04A1B5: planned group contains no bursts",
      ),
    );

    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-open-output-btn"));
    });
    assert.deepEqual(openedPaths, ["/data/s1-bursts"]);
    assert.equal(view.queryByTestId("burst-safe-error"), null);
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("LocalBurstSafePanel keeps an advisory same-ID .SAFE reconstructable and sends overwrite only after explicit opt-in", async () => {
  const reconstructCalls: DesktopLocalBurstSafeReconstructRequest[] = [];
  const baseBridge = selectDesktopShellBridge({ runtime: "browser" });
  const plannedName =
    "S1A_IW_SLC__1SSV_20250501T000500_20250501T000502_052001_04A1B2_XXXX.SAFE";
  const exactName =
    "S1A_IW_SLC__1SSV_20250501T000500_20250501T000502_052001_04A1B2_1A2B.SAFE";
  registerTestDesktopShellBridge({
    ...baseBridge,
    kind: "tauri",
    application: {
      ...baseBridge.application,
      planLocalS1BurstSafe: async (request) => ({
        input_dir: request.input_dir,
        output_dir: request.output_dir || request.input_dir,
        discovered_pair_count: 2,
        valid_burst_count: 2,
        orphan_files: [],
        orphan_files_truncated: 0,
        planned_safe_count: 1,
        existing_safe_count: 1,
        groups: [
          {
            group_key: "S1A_04A1B2",
            planned_safe_name: plannedName,
            platform: "S1A",
            mission_data_take_id: 0x04a1b2,
            absolute_orbit: 52001,
            acquisition_date: "2025-05-01",
            start_time_utc: "2025-05-01T00:05:00.000000",
            stop_time_utc: "2025-05-01T00:05:02.000000",
            swaths: ["IW2"],
            polarizations: ["VV"],
            burst_count: 2,
            esd_ok: true,
            esd_warnings: [],
            // Advisory only: a same-prefix/different-CRC sibling is on disk.
            already_exists: true,
            existing_safe_path:
              "/data/s1-bursts/S1A_IW_SLC__1SSV_20250501T000500_20250501T000502_052001_04A1B2_FFFF.SAFE",
          },
        ],
        planning_errors: [],
        source_files_preserved: true,
      }),
      reconstructLocalS1BurstSafe: async (request) => {
        reconstructCalls.push(request);
        return {
          input_dir: request.input_dir,
          output_dir: request.output_dir || request.input_dir,
          discovered_pair_count: 2,
          orphan_files: [],
          orphan_files_truncated: 0,
          created_safe_dirs: request.overwrite_existing
            ? [
                {
                  group_key: "S1A_04A1B2",
                  safe_name: exactName,
                  safe_dir: `/data/s1-bursts/${exactName}`,
                  platform: "S1A",
                  mission_data_take_id: 0x04a1b2,
                  acquisition_date: "2025-05-01",
                  swaths: ["IW2"],
                  polarizations: ["VV"],
                  burst_count: 2,
                  stream_count: 1,
                  manifest_md5_hex: "0123456789abcdef0123456789abcdef",
                  esd_ok: true,
                  esd_warnings: [],
                  overwritten_existing: true,
                },
              ]
            : [],
          skipped_existing: request.overwrite_existing
            ? []
            : [
                {
                  group_key: "S1A_04A1B2",
                  safe_name: exactName,
                  existing_safe_dir: `/data/s1-bursts/${exactName}`,
                  reason:
                    "target .SAFE directory already exists and overwrite_existing is false",
                },
              ],
          failed_groups: [],
          elapsed_ms: 40,
          source_files_preserved: true,
        };
      },
    },
  });

  try {
    const view = render(<LocalBurstSafePanel />);
    const inputEl = view.getByTestId("burst-safe-input-dir") as HTMLInputElement;
    fireEvent.change(inputEl, { target: { value: "/data/s1-bursts" } });

    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-scan-btn"));
    });

    // An advisory same-ID match must NOT hide the reconstruct button.
    const reconstructBtn = view.getByTestId("burst-safe-reconstruct-btn") as HTMLButtonElement;
    assert.equal(reconstructBtn.disabled, false);
    assert.ok(view.getByTestId("burst-safe-existing-badge"));
    // The advisory notice explains the match is identity-only (locale-agnostic
    // check: the notice is rendered and carries the explanatory copy).
    const advisory = view.getByTestId("burst-safe-existing-advisory");
    assert.ok((advisory.textContent ?? "").trim().length > 0);
    assert.equal(advisory.getAttribute("data-testid"), "burst-safe-existing-advisory");

    // Overwrite consent is off by default: the first run must be non-overwrite
    // and the exact skipped target is reported back from the assembler.
    const overwriteCheckbox = view.getByTestId(
      "burst-safe-overwrite-checkbox",
    ) as HTMLInputElement;
    assert.equal(overwriteCheckbox.checked, false);

    await act(async () => {
      fireEvent.click(reconstructBtn);
    });
    assert.equal(reconstructCalls.length, 1);
    assert.equal(reconstructCalls[0]?.overwrite_existing, false);
    assert.ok(
      view.getByTestId("burst-safe-skipped-list").textContent?.includes(exactName),
    );
    assert.ok(
      view
        .getByTestId("burst-safe-skipped-list")
        .textContent?.includes(
          "target .SAFE directory already exists and overwrite_existing is false",
        ),
    );

    // Only the explicit opt-in sends overwrite_existing = true.
    fireEvent.click(overwriteCheckbox);
    assert.equal(view.queryByTestId("burst-safe-existing-advisory"), null);
    await act(async () => {
      fireEvent.click(reconstructBtn);
    });
    assert.equal(reconstructCalls.length, 2);
    assert.equal(reconstructCalls[1]?.overwrite_existing, true);
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("LocalBurstSafePanel invalidates the plan and overwrite consent whenever a directory changes", async () => {
  const planCalls: DesktopLocalBurstSafePlanRequest[] = [];
  const reconstructCalls: DesktopLocalBurstSafeReconstructRequest[] = [];
  const baseBridge = selectDesktopShellBridge({ runtime: "browser" });
  registerTestDesktopShellBridge({
    ...baseBridge,
    kind: "tauri",
    application: {
      ...baseBridge.application,
      planLocalS1BurstSafe: async (request) => {
        planCalls.push(request);
        return {
          input_dir: request.input_dir,
          output_dir: request.output_dir || request.input_dir,
          discovered_pair_count: 2,
          valid_burst_count: 2,
          orphan_files: [],
          orphan_files_truncated: 0,
          planned_safe_count: 1,
          existing_safe_count: 1,
          groups: [
            {
              group_key: "S1A_04A1B2",
              planned_safe_name:
                "S1A_IW_SLC__1SSV_20250501T000500_20250501T000502_052001_04A1B2_XXXX.SAFE",
              platform: "S1A",
              mission_data_take_id: 0x04a1b2,
              absolute_orbit: 52001,
              acquisition_date: "2025-05-01",
              start_time_utc: "2025-05-01T00:05:00.000000",
              stop_time_utc: "2025-05-01T00:05:02.000000",
              swaths: ["IW2"],
              polarizations: ["VV"],
              burst_count: 2,
              esd_ok: true,
              esd_warnings: [],
              already_exists: true,
              existing_safe_path:
                "/data/s1-bursts/S1A_IW_SLC__1SSV_20250501T000500_20250501T000502_052001_04A1B2_FFFF.SAFE",
            },
          ],
          planning_errors: [],
          source_files_preserved: true,
        };
      },
      reconstructLocalS1BurstSafe: async (request) => {
        reconstructCalls.push(request);
        return {
          input_dir: request.input_dir,
          output_dir: request.output_dir || request.input_dir,
          discovered_pair_count: 2,
          orphan_files: [],
          orphan_files_truncated: 0,
          created_safe_dirs: [],
          skipped_existing: [],
          failed_groups: [],
          elapsed_ms: 10,
          source_files_preserved: true,
        };
      },
    },
  });

  try {
    const view = render(<LocalBurstSafePanel />);
    const inputEl = view.getByTestId("burst-safe-input-dir") as HTMLInputElement;
    const outputEl = view.getByTestId("burst-safe-output-dir") as HTMLInputElement;
    fireEvent.change(inputEl, { target: { value: "/data/a" } });
    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-scan-btn"));
    });
    assert.ok(view.getByTestId("burst-safe-plan-summary"));

    // Grant overwrite consent for the scanned destination.
    fireEvent.click(view.getByTestId("burst-safe-overwrite-checkbox"));
    assert.equal(
      (view.getByTestId("burst-safe-overwrite-checkbox") as HTMLInputElement).checked,
      true,
    );

    // Editing the input directory drops the stale plan, its button and consent.
    fireEvent.change(inputEl, { target: { value: "/data/b" } });
    assert.equal(view.queryByTestId("burst-safe-plan-summary"), null);
    assert.equal(view.queryByTestId("burst-safe-reconstruct-btn"), null);
    assert.equal(view.queryByTestId("burst-safe-overwrite-checkbox"), null);
    assert.ok(view.getByTestId("burst-safe-rescan-hint"));

    // A fresh scan re-enables reconstruction with overwrite consent reset.
    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-scan-btn"));
    });
    assert.equal(planCalls.length, 2);
    assert.equal(planCalls[1]?.input_dir, "/data/b");
    assert.equal(
      (view.getByTestId("burst-safe-overwrite-checkbox") as HTMLInputElement).checked,
      false,
    );
    assert.equal(view.queryByTestId("burst-safe-rescan-hint"), null);

    // Editing the custom output directory invalidates the plan as well.
    fireEvent.click(view.getByTestId("burst-safe-overwrite-checkbox"));
    fireEvent.change(outputEl, { target: { value: "/data/out" } });
    assert.equal(view.queryByTestId("burst-safe-plan-summary"), null);
    assert.equal(view.queryByTestId("burst-safe-reconstruct-btn"), null);
    assert.ok(view.getByTestId("burst-safe-rescan-hint"));

    // Clearing the custom output directory invalidates it too.
    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-scan-btn"));
    });
    assert.equal(planCalls.length, 3);
    assert.equal(planCalls[2]?.output_dir, "/data/out");
    assert.ok(view.getByTestId("burst-safe-plan-summary"));
    fireEvent.click(view.getByTestId("burst-safe-clear-output-btn"));
    assert.equal(outputEl.value, "");
    assert.equal(view.queryByTestId("burst-safe-plan-summary"), null);
    assert.ok(view.getByTestId("burst-safe-rescan-hint"));

    // No reconstruction ever ran against a plan for other directories.
    assert.equal(reconstructCalls.length, 0);
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("LocalBurstSafePanel surfaces a host refusal when the output folder cannot be opened", async () => {
  const baseBridge = selectDesktopShellBridge({ runtime: "browser" });
  registerTestDesktopShellBridge({
    ...baseBridge,
    kind: "tauri",
    application: {
      ...baseBridge.application,
      revealLocalDirectory: async () => ({
        ok: false,
        code: "V3_LOCAL_FILE_ERROR",
        error: "V3_LOCAL_DIRECTORY_ROOT_DENIED",
      }),
      planLocalS1BurstSafe: async (request) => ({
        input_dir: request.input_dir,
        output_dir: request.output_dir || request.input_dir,
        discovered_pair_count: 1,
        valid_burst_count: 1,
        orphan_files: [],
        orphan_files_truncated: 0,
        planned_safe_count: 1,
        existing_safe_count: 0,
        groups: [
          {
            group_key: "S1A:327029",
            planned_safe_name:
              "S1A_IW_SLC__1SDV_20220110T111520_20220110T111526_041398_04FD75_1A2B.SAFE",
            platform: "S1A",
            mission_data_take_id: 327029,
            absolute_orbit: 41398,
            acquisition_date: "2022-01-10",
            start_time_utc: "2022-01-10T11:15:20.000000",
            stop_time_utc: "2022-01-10T11:15:26.000000",
            swaths: ["IW2"],
            polarizations: ["VV"],
            burst_count: 1,
            esd_ok: true,
            esd_warnings: [],
            already_exists: false,
            existing_safe_path: null,
          },
        ],
        planning_errors: [],
        source_files_preserved: true,
      }),
      reconstructLocalS1BurstSafe: async (request) => ({
        input_dir: request.input_dir,
        output_dir: request.output_dir || request.input_dir,
        discovered_pair_count: 1,
        orphan_files: [],
        orphan_files_truncated: 0,
        created_safe_dirs: [],
        skipped_existing: [],
        failed_groups: [],
        elapsed_ms: 12,
        source_files_preserved: true,
      }),
    },
  });

  try {
    const view = render(<LocalBurstSafePanel />);
    const inputEl = view.getByTestId("burst-safe-input-dir") as HTMLInputElement;
    fireEvent.change(inputEl, { target: { value: "/data/s1-bursts" } });

    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-scan-btn"));
    });
    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-reconstruct-btn"));
    });
    assert.ok(view.getByTestId("burst-safe-result-summary"));

    await act(async () => {
      fireEvent.click(view.getByTestId("burst-safe-open-output-btn"));
    });
    const banner = view.getByTestId("burst-safe-error");
    assert.ok(
      banner.textContent?.includes("V3_LOCAL_DIRECTORY_ROOT_DENIED"),
      `expected the host refusal to surface, got: ${banner.textContent}`,
    );
  } finally {
    cleanup();
    clearTestDesktopShellBridge();
  }
});
