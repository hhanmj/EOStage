import "../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";

import { createDownloadAcquisitionDraft } from "../lib/downloadDestinationConfirmation";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../lib/desktopShellBridge";
import {
  readLastDownloadDir,
  resetLastDownloadDirCacheForTests,
  writeLastDownloadDir,
} from "../lib/lastDownloadDir";
import { DownloadDestinationConfirmation } from "./DownloadDestinationConfirmation";
import { NisarSubsetConfirmation } from "./NisarSubsetConfirmation";
import { NisarMultiLevelSubsetModal } from "./desktop/NisarMultiLevelSubsetModal";
import { OpticalAoiClipModal } from "./desktop/OpticalAoiClipModal";

const { cleanup, fireEvent, render, screen, waitFor } = await import("@testing-library/react");
test.afterEach(() => {
  cleanup();
  resetLastDownloadDirCacheForTests();
});

function makeDraft(destinationPrefill: string) {
  return createDownloadAcquisitionDraft({
    sourceBatchId: "batch-last-dir",
    sourceBatchRevision: 1,
    selectionScope: "checked",
    selectedProductIds: ["SCENE-1"],
    selectedProductCount: 1,
    acquisition: { kind: "sentinel1", frozenParameters: {} },
    destinationPrefill,
    layout: "direct",
    taskPolicy: "manual",
    concurrency: 2,
  });
}

test("DownloadDestinationConfirmation forwards currentDir, ignores cancelled browse, and resets to default without mutating last_output_dir", async () => {
  writeLastDownloadDir("/data/last-campaign");
  const seenDefaultPaths: Array<string | undefined> = [];
  const changedDirs: string[] = [];

  render(
    <DownloadDestinationConfirmation
      draft={makeDraft("/data/last-campaign")}
      defaultOutputRoot="/data/settings-default"
      chooseDirectory={async (currentDir) => {
        seenDefaultPaths.push(currentDir);
        return null; // User cancelled the dialog
      }}
      onOutputRootChange={(dir) => { changedDirs.push(dir); }}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );

  // Browse forwards current displayed path; cancel does NOT mutate last_output_dir.
  const browseBtn = screen.getByRole("button", { name: "选择目录" }) as HTMLButtonElement;
  fireEvent.click(browseBtn);
  await waitFor(() => {
    assert.deepEqual(seenDefaultPaths, ["/data/last-campaign"]);
    assert.equal(browseBtn.disabled, false);
  });
  assert.equal(readLastDownloadDir(), "/data/last-campaign");

  // Reset button is visible because current dir != defaultOutputRoot.
  const resetBtn = screen.getByTestId("reset-default-download-dir") as HTMLButtonElement;
  assert.ok(resetBtn !== null);
  await waitFor(() => assert.equal(resetBtn.disabled, false));
  fireEvent.click(resetBtn);

  assert.equal(screen.getByLabelText("目的目录").getAttribute("value"), "/data/settings-default");
  assert.ok(changedDirs.includes("/data/settings-default"));
  // Resetting inside the modal must NOT overwrite last_output_dir before confirm.
  assert.equal(readLastDownloadDir(), "/data/last-campaign");
  // Reset button hides once input matches defaultOutputRoot.
  assert.ok(screen.queryByTestId("reset-default-download-dir") === null);
});

test("NisarSubsetConfirmation forwards currentDir and supports Reset to default", async () => {
  const seenDefaultPaths: Array<string | undefined> = [];
  render(
    <NisarSubsetConfirmation
      prepared={{
        source_batch_id: "batch-nisar",
        workbench_revision: 1,
        excluded_items: [],
        intents: [
          {
            source_item_id: "nisar-1",
            intent: {
              selected_frequency: "A",
              selected_polarizations: ["HH"],
              requested_geometry: {
                type: "Polygon",
                coordinates: [[[117, 31], [118, 31], [118, 32], [117, 32], [117, 31]]],
              },
              effective_geometry: {
                type: "Polygon",
                coordinates: [[[117, 31], [118, 31], [118, 32], [117, 32], [117, 31]]],
              },
            },
          },
        ],
      }}
      outputRoot="/data/last-nisar"
      defaultOutputRoot="/data/settings-default"
      taskRequest={{
        source_batch_id: "batch-nisar",
        expected_workbench_revision: 1,
        items: [],
        task_id: "task-nisar-1",
        output_root: "/data/last-nisar",
        layout: "direct",
        concurrency: 2,
        created_at: "2026-12-19T00:00:00Z",
      }}
      onChooseDirectory={async (currentDir) => {
        seenDefaultPaths.push(currentDir);
        return null;
      }}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );

  fireEvent.click(screen.getByRole("button", { name: "选择目录" }));
  await waitFor(() => {
    assert.deepEqual(seenDefaultPaths, ["/data/last-nisar"]);
  });

  const resetBtn = screen.getByTestId("nisar-confirm-reset-default-download-dir");
  assert.ok(resetBtn !== null);
  fireEvent.click(resetBtn);
  assert.ok(screen.getByText("/data/settings-default") !== null);
  assert.ok(screen.queryByTestId("nisar-confirm-reset-default-download-dir") === null);
});

test("OpticalAoiClipModal forwards currentDir and supports Reset to default", async () => {
  const seenDefaultPaths: Array<string | undefined> = [];
  render(
    <OpticalAoiClipModal
      sourceBatchId="batch-opt"
      expectedWorkbenchRevision={1}
      scenes={[
        {
          scene_id: "S2A_MSIL2A_TEST",
          dataset: "sentinel-2-l2a",
          provider: "cdse",
          footprint_bbox: { west: 117, south: 31, east: 118, north: 32, crs: "EPSG:4326" },
        },
      ]}
      initialOutputRoot="/data/last-optical"
      defaultOutputRoot="/data/settings-default"
      initialConcurrency={2}
      aoiBbox={{ west: 117.1, south: 31.1, east: 117.2, north: 31.2, crs: "EPSG:4326" }}
      onClose={() => {}}
      onPrecheck={async () => ({
        ok: true,
        report: {
          ok: true,
          mode: "per_scene_clip",
          scene_coverages: [],
          combined_aoi_coverage_fraction: 1,
          recommended_utm_epsg: 32650,
          estimated_output_pixels_per_band: 1000,
          warnings: [],
        },
      })}
      onPickDirectory={async (currentDir) => {
        seenDefaultPaths.push(currentDir);
        return null;
      }}
      onSubmit={async () => {}}
    />,
  );

  const input = screen.getByTestId("optical-clip-output-dir") as HTMLInputElement;
  assert.equal(input.value, "/data/last-optical");

  fireEvent.click(screen.getByRole("button", { name: "选择目录" }));
  await waitFor(() => {
    assert.deepEqual(seenDefaultPaths, ["/data/last-optical"]);
  });

  const resetBtn = screen.getByTestId("optical-reset-default-download-dir");
  assert.ok(resetBtn !== null);
  fireEvent.click(resetBtn);
  assert.equal(input.value, "/data/settings-default");
  assert.ok(screen.queryByTestId("optical-reset-default-download-dir") === null);
});

test("NisarMultiLevelSubsetModal forwards currentDir to pickDirectory and supports Reset to default", async () => {
  const seenDefaultPaths: Array<string | undefined> = [];
  registerTestDesktopShellBridge({
    kind: "fixture",
    capabilities: {} as never,
    application: {} as never,
    window: {} as never,
    dialog: {
      pickOpenFile: async () => ({ ok: true, path: "" }),
      pickOpenFiles: async () => ({ ok: true, path: "", paths: [] }),
      pickDirectory: async (_title?: string, defaultPath?: string) => {
        seenDefaultPaths.push(defaultPath);
        return { ok: true, path: "" };
      },
    },
  });
  try {
    render(
      <NisarMultiLevelSubsetModal
        productLevel="GSLC"
        band="L"
        scenes={[
          {
            scene_id: "NISAR_L2_PR_GSLC_TEST",
            file_name: "NISAR_L2_PR_GSLC_TEST.h5",
            footprint_bbox: { west: 117, south: 31, east: 118, north: 32, crs: "EPSG:4326" },
          } as never,
        ]}
        aoiBbox={{ west: 117.1, south: 31.1, east: 117.2, north: 31.2, crs: "EPSG:4326" }}
        aoiLabel="Test AOI"
        initialOutputRoot="/data/last-nisar-ml"
        defaultOutputRoot="/data/settings-default"
        onClose={() => {}}
        onSubmitted={() => {}}
      />,
    );

    const input = screen.getByTestId("nisar-multilevel-output-input") as HTMLInputElement;
    assert.equal(input.value, "/data/last-nisar-ml");

    fireEvent.click(screen.getByRole("button", { name: "浏览" }));
    await waitFor(() => {
      assert.deepEqual(seenDefaultPaths, ["/data/last-nisar-ml"]);
    });

    const resetBtn = screen.getByTestId("nisar-reset-default-download-dir");
    assert.ok(resetBtn !== null);
    fireEvent.click(resetBtn);
    assert.equal(input.value, "/data/settings-default");
    assert.ok(screen.queryByTestId("nisar-reset-default-download-dir") === null);
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("DownloadDestinationConfirmation syncs untouched prefill on hydration update without clobbering manual edit", async () => {
  const changedDirs: string[] = [];
  const { rerender } = render(
    <DownloadDestinationConfirmation
      draft={makeDraft("/data/settings-default")}
      defaultOutputRoot="/data/settings-default"
      chooseDirectory={async () => null}
      onOutputRootChange={(dir) => { changedDirs.push(dir); }}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );

  const input = screen.getByLabelText("目的目录") as HTMLInputElement;
  assert.equal(input.value, "/data/settings-default");

  // Hydration resolves with last_output_dir while dialog is untouched -> updates cleanly.
  rerender(
    <DownloadDestinationConfirmation
      draft={makeDraft("/data/hydrated-last")}
      defaultOutputRoot="/data/settings-default"
      chooseDirectory={async () => null}
      onOutputRootChange={(dir) => { changedDirs.push(dir); }}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );
  await waitFor(() => assert.equal(input.value, "/data/hydrated-last"));
  assert.ok(changedDirs.includes("/data/hydrated-last"));

  // Once the user edits the field, a later prefill update MUST NOT overwrite their edit.
  fireEvent.change(input, { target: { value: "/data/user-typed" } });
  rerender(
    <DownloadDestinationConfirmation
      draft={makeDraft("/data/late-hydration")}
      defaultOutputRoot="/data/settings-default"
      chooseDirectory={async () => null}
      onOutputRootChange={(dir) => { changedDirs.push(dir); }}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(input.value, "/data/user-typed");
});

test("DownloadDestinationConfirmation defers incoming prefill while picker is open and applies after cancel", async () => {
  const changedDirs: string[] = [];
  let resolvePicker!: (val: string | null) => void;
  const chooseDirectory = () =>
    new Promise<string | null>((resolve) => {
      resolvePicker = resolve;
    });

  const { rerender } = render(
    <DownloadDestinationConfirmation
      draft={makeDraft("/data/settings-default")}
      defaultOutputRoot="/data/settings-default"
      chooseDirectory={chooseDirectory}
      onOutputRootChange={(dir) => { changedDirs.push(dir); }}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );

  const input = screen.getByLabelText("目的目录") as HTMLInputElement;
  assert.equal(input.value, "/data/settings-default");

  // Open the native directory picker (status -> choosing_directory).
  const browseBtn = screen.getByRole("button", { name: "选择目录" }) as HTMLButtonElement;
  fireEvent.click(browseBtn);
  await waitFor(() => assert.equal(browseBtn.disabled, true));

  // Hydration arrives while picker is open -> deferred, not dropped.
  rerender(
    <DownloadDestinationConfirmation
      draft={makeDraft("/data/hydrated-during-picker")}
      defaultOutputRoot="/data/settings-default"
      chooseDirectory={chooseDirectory}
      onOutputRootChange={(dir) => { changedDirs.push(dir); }}
      onCancel={() => {}}
      onConfirm={async () => {}}
    />,
  );
  assert.equal(input.value, "/data/settings-default");

  // User cancels the picker -> reviewing resumes and deferred prefill applies.
  resolvePicker(null);
  await waitFor(() => {
    assert.equal(browseBtn.disabled, false);
    assert.equal(input.value, "/data/hydrated-during-picker");
  });
  assert.ok(changedDirs.includes("/data/hydrated-during-picker"));
});
