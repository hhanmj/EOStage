import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import type { SceneRow } from "../../shell/api/types";
import {
  extractNisarSubsetDownloadUrl,
  NisarMultiLevelSubsetModal,
} from "./NisarMultiLevelSubsetModal";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "../../lib/desktopShellBridge";
import {
  computeUnifiedNisarSceneTransferEstimate,
  lookupSubsetSizeEstimate,
  NISAR_SUBSET_METADATA_OVERHEAD_BYTES,
} from "../../lib/subsetSizeEstimateRegistry.ts";
import { taskCardSizeLine } from "../../shell/api/taskCardLogic.ts";
import { formatBytes } from "../../shell/api/rowProjection.ts";

test.afterEach(() => cleanup());

function makeNisarScene(index: number, overrides: Partial<SceneRow> = {}): SceneRow {
  const sceneId = `NISAR_S4_ST_RSLC_2026_${String(index).padStart(2, "0")}`;
  return {
    product_key: sceneId,
    product_id: sceneId,
    scene_id: `PROVIDER::bhoonidhi::ITEM::${sceneId}`,
    provider: "ISRO Bhoonidhi",
    dataset: "nisar-s-rslc",
    file_name: `${sceneId}.h5`,
    platform: "NISAR",
    product_type: "RSLC",
    beam_mode: "ST",
    polarization: "RH+RV",
    acquisition_datetime: "2026-10-07T13:29:48Z",
    absolute_orbit: 100 + index,
    relative_orbit: 98,
    path: 98,
    frame: 70 + index,
    orbit_direction: "DESCENDING",
    file_size_remote: 2_600_000_000,
    footprint_bbox: { west: 81.5, south: 32.3, east: 83.6, north: 33.2, crs: "EPSG:4326" },
    footprint_geojson: null,
    has_url: true,
    download_url: "",
    assets: [
      {
        role: "thumbnail",
        url: `https://bhoonidhi.nrsc.gov.in/img/JPG/${sceneId}.jpg`,
        file_name: `${sceneId}.jpg`,
        media_type: "image/jpeg",
        size_bytes: null,
      },
    ],
    native_metadata: {
      bbox: [81.5, 32.3, 83.6, 33.2],
    },
    ...overrides,
  };
}

test("NisarMultiLevelSubsetModal renders all 28 selected scene names visibly without flex collapse", () => {
  const scenes = Array.from({ length: 28 }, (_, i) => makeNisarScene(i + 1));
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="S"
      scenes={scenes}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="地图绘制矩形"
      initialOutputRoot="/Users/demo/Downloads/EOStage"
      rslcSelections={[{ frequency: "A", polarizations: ["RH", "RV"] }]}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  const list = view.getByTestId("nisar-multilevel-scene-list");
  assert.ok(!list.className.includes("flex flex-col"), "Scroll list must not flex-shrink 28 rows to zero height");
  assert.equal(list.children.length, 28);
  assert.ok(list.textContent?.includes("NISAR_S4_ST_RSLC_2026_01.h5"));
  assert.ok(list.textContent?.includes("NISAR_S4_ST_RSLC_2026_28.h5"));
  // No broken probe button when Bhoonidhi S-Band scenes only carry .jpg quicklooks and no RSLC batch preflight callback
  assert.equal(view.queryByTestId("nisar-multilevel-preflight-btn"), null);
});

test("extractNisarSubsetDownloadUrl ignores quicklook .jpg thumbnails and accepts genuine .h5 URLs", () => {
  const thumbOnly = makeNisarScene(1);
  assert.equal(extractNisarSubsetDownloadUrl(thumbOnly), "");

  const withH5 = makeNisarScene(2, {
    assets: [
      {
        role: "thumbnail",
        url: "https://bhoonidhi.nrsc.gov.in/img/JPG/preview.jpg",
        file_name: "preview.jpg",
        media_type: "image/jpeg",
        size_bytes: null,
      },
      {
        role: "data",
        url: "https://datapool.asf.alaska.edu/NISAR/NISAR_L1_PR_RSLC.h5",
        file_name: "NISAR_L1_PR_RSLC.h5",
        media_type: "application/x-hdf5",
        size_bytes: 2_000_000_000,
      },
    ],
  });
  assert.equal(
    extractNisarSubsetDownloadUrl(withH5),
    "https://datapool.asf.alaska.edu/NISAR/NISAR_L1_PR_RSLC.h5",
  );
});

test("NisarMultiLevelSubsetModal runs RSLC V2 preflight summary and formats structured error objects without [object Object]", async () => {
  const scenes = [makeNisarScene(1), makeNisarScene(2)];
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="S"
      scenes={scenes}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/Users/demo/Downloads/EOStage"
      rslcSelections={[{ frequency: "A", polarizations: ["RH", "RV"] }]}
      onPreflightRslcBatch={async () => ({
        eligibleCount: 2,
        excludedCount: 0,
        commonFrequencies: ["Frequency A"],
        commonPolarizations: ["RH", "RV"],
      })}
      onSubmitRslcBatch={async () => {
        throw {
          code: "NISAR_SUBSET_REJECTED",
          error: "当前账户尚未完成 ISRO Bhoonidhi 会话登录",
          context: "请先在设置中测试连接",
        };
      }}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  const preflightBtn = view.getByTestId("nisar-multilevel-preflight-btn");
  assert.ok(preflightBtn.textContent?.includes("校验研究区与波段可用性"));
  fireEvent.click(preflightBtn);
  const summaryEl = await waitFor(() => view.getByTestId("nisar-multilevel-rslc-preflight-info"));
  assert.ok(summaryEl.textContent?.includes("2/2 景"));

  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => {
    const text = view.getByTestId("nisar-multilevel-subset-modal").textContent ?? "";
    assert.ok(text.includes("ISRO Bhoonidhi"), `Expected formatted error message, got: ${text}`);
    assert.doesNotMatch(text, /\[object Object\]/);
  });
});

test("Item 4: NisarMultiLevelSubsetModal map disables legacy Leaflet attribution, places legend bottom-left, and provides bottom-right circular i popover", () => {
  const scenes = [
    makeNisarScene(1, {
      footprint_geojson: {
        type: "Polygon",
        coordinates: [[[81.5, 32.3], [83.6, 32.3], [83.6, 33.2], [81.5, 33.2], [81.5, 32.3]]],
      },
    }),
  ];
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={scenes}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  // Zero legacy bottom-right Leaflet attribution bar
  assert.equal(view.container.querySelector(".leaflet-control-attribution"), null);

  // Legend pill sits at bottom-left, not bottom-right
  const legend = view.getByTestId("aoi-draw-map-legend");
  assert.ok(legend.className.includes("bottom-3"));
  assert.ok(legend.className.includes("left-3"));
  assert.equal(legend.className.includes("right-3"), false);

  // Circular i button in bottom-right toggles attribution popover
  const attrBtn = view.getByTestId("aoi-draw-map-attribution-btn");
  assert.ok(attrBtn.className.includes("rounded-full"));
  assert.equal(attrBtn.getAttribute("aria-expanded"), "false");
  assert.equal(view.queryByTestId("aoi-draw-map-attribution-popover"), null);

  fireEvent.click(attrBtn);
  assert.equal(attrBtn.getAttribute("aria-expanded"), "true");
  const popover = view.getByTestId("aoi-draw-map-attribution-popover");
  assert.ok(popover.textContent?.includes("MapLibre"));

  fireEvent.click(attrBtn);
  assert.equal(attrBtn.getAttribute("aria-expanded"), "false");
  assert.equal(view.queryByTestId("aoi-draw-map-attribution-popover"), null);
});

test("Bug 1: RSLC without a V2 batch callback must NOT fall back to an inline remote download — it fails closed with a clear message", async () => {
  const scenes = [makeNisarScene(1, {
    assets: [
      {
        role: "data",
        url: "https://datapool.asf.alaska.edu/NISAR/NISAR_L1_PR_RSLC.h5",
        file_name: "NISAR_L1_PR_RSLC.h5",
        media_type: "application/x-hdf5",
        size_bytes: 2_000_000_000,
      },
    ],
  })];
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={scenes}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => {
    const text = view.getByTestId("nisar-multilevel-subset-modal").textContent ?? "";
    assert.ok(
      text.includes("V2 裁剪任务通道") || text.includes("批次或版本缺失"),
      `Expected a fail-closed message about the missing V2 batch path, got: ${text}`,
    );
  });
});

test("Bug 1: non-RSLC GSLC submit enqueues background jobs via onSubmitBackgroundSubset and closes the modal immediately (never an inline download)", async () => {
  const scenes = [makeNisarScene(1, {
    assets: [
      {
        role: "data",
        url: "https://datapool.asf.alaska.edu/NISAR/NISAR_L2_GSLC.h5",
        file_name: "NISAR_L2_GSLC.h5",
        media_type: "application/x-hdf5",
        size_bytes: 2_000_000_000,
      },
    ],
  })];
  const submitted: Array<{ sceneId: string; url: string; estimatedBytes: number; frequencies: string[] }> = [];
  let closed = 0;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="GSLC"
      band="L"
      scenes={scenes}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      onSubmitBackgroundSubset={async (req) => {
        submitted.push({ sceneId: req.scene.scene_id, url: req.url, estimatedBytes: req.estimatedSubsetBytes, frequencies: req.frequencies });
        return { ok: true, queued: true };
      }}
      onClose={() => {
        closed += 1;
      }}
      onSubmitted={() => {}}
    />,
  );

  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => assert.equal(closed, 1));
  assert.equal(submitted.length, 1);
  assert.equal(submitted[0].url, "https://datapool.asf.alaska.edu/NISAR/NISAR_L2_GSLC.h5");
  assert.ok(submitted[0].estimatedBytes > 0, "modal must bridge its estimated subset bytes");
  assert.deepEqual(submitted[0].frequencies, ["frequencyA"]);
  const text = view.getByTestId("nisar-multilevel-subset-modal").textContent ?? "";
  assert.ok(text.includes("已创建") && text.includes("下载中心"), `Expected a Download Center notice, got: ${text}`);
});

test("Bug 2: dual-frequency default (A+B) + HH-only default polarization", () => {
  const scenes = [makeNisarScene(1)];
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={scenes}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[
        { frequency: "A", polarizations: ["HH", "HV"] },
        { frequency: "B", polarizations: ["HH"] },
      ]}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  // Both frequencies checked by default (owner-approved Option A)
  const freqA = view.getByTestId("nisar-multilevel-frequency-frequencyA") as HTMLInputElement;
  const freqB = view.getByTestId("nisar-multilevel-frequency-frequencyB") as HTMLInputElement;
  assert.strictEqual(freqA.checked, true, "frequencyA must default to checked");
  assert.strictEqual(freqB.checked, true, "frequencyB must default to checked");

  // HH-only default polarization (not HH+HV)
  const hh = view.getByTestId("nisar-multilevel-submit-btn")?.parentElement;
  const labels = Array.from(view.container.querySelectorAll("label"));
  const hhLabel = labels.find((l) => l.textContent?.includes("HH 同极化") || l.textContent?.startsWith("HH "))!;
  const hhInput = hhLabel.querySelector("input[type=checkbox]") as HTMLInputElement;
  const hvLabel = labels.find((l) => l.textContent?.includes("HV"))!;
  const hvInput = hvLabel.querySelector("input[type=checkbox]") as HTMLInputElement;
  assert.strictEqual(hhInput.checked, true, "HH must be the default polarization");
  assert.strictEqual(hvInput.checked, false, "HV must NOT be default");
});


test("Bug 4: multi-scene polarization default prefers the common HH channel", () => {
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={[makeNisarScene(1), makeNisarScene(2)]}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[{ frequency: "A", polarizations: ["HH", "HV"] }]}
      commonRslcSelections={[{ frequency: "A", polarizations: ["HH"] }]}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );
  const labels = Array.from(view.container.querySelectorAll("label"));
  const hh = labels.find((label) => label.textContent?.includes("HH 同极化"))!.querySelector('input[type="checkbox"]') as HTMLInputElement;
  const hv = labels.find((label) => label.textContent?.includes("HV"))!.querySelector('input[type="checkbox"]') as HTMLInputElement;
  assert.equal(hh.checked, true);
  assert.equal(hv.checked, false);
});


test("Bug 2: RSLC defaults both frequencies even when no scene advertises explicit B metadata", () => {
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={[makeNisarScene(1), makeNisarScene(2)]}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[{ frequency: "A", polarizations: ["HH"] }]}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  const freqA = view.getByTestId("nisar-multilevel-frequency-frequencyA") as HTMLInputElement;
  const freqB = view.getByTestId("nisar-multilevel-frequency-frequencyB") as HTMLInputElement;
  assert.strictEqual(freqA.checked, true, "frequencyA must default to checked");
  assert.strictEqual(freqB.checked, true, "frequencyB must default to checked without explicit metadata");
});


test("m1: the last remaining frequency cannot be unchecked", () => {
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={[makeNisarScene(1)]}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[{ frequency: "A", polarizations: ["HH"] }]}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );
  const frequency = view.getByTestId("nisar-multilevel-frequency-frequencyA") as HTMLInputElement;
  const frequencyB = view.getByTestId("nisar-multilevel-frequency-frequencyB") as HTMLInputElement;
  assert.equal(frequency.checked, true);
  assert.equal(frequencyB.checked, true);
  fireEvent.click(frequencyB);
  fireEvent.click(frequency);
  assert.equal(frequency.checked, true, "at least one frequency must remain selected");
});

test("M5: dual-frequency RSLC uses the V2 callback and never the V1 background path", async () => {
  const submitted: Array<{ frequencies: string[] }> = [];
  let backgroundCalls = 0;
  let closed = 0;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={[makeNisarScene(1)]}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[
        { frequency: "A", polarizations: ["HH"] },
        { frequency: "B", polarizations: ["HH"] },
      ]}
      onSubmitRslcBatch={async (request) => {
        submitted.push({ frequencies: request.frequencies ?? [] });
        return { ok: true };
      }}
      onSubmitBackgroundSubset={async () => {
        backgroundCalls += 1;
        return { ok: true, queued: true };
      }}
      onClose={() => { closed += 1; }}
      onSubmitted={() => {}}
    />,
  );
  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => assert.equal(closed, 1));
  assert.deepEqual(submitted, [{ frequencies: ["A", "B"] }]);
  assert.equal(backgroundCalls, 0, "RSLC must never bypass the Store-backed V2 lifecycle");
});

test("M3/m3: DesktopWorkbench bridges estimated bytes and preflight sends every selected frequency", () => {
  const desktop = readFileSync(new URL("./DesktopWorkbench.tsx", import.meta.url), "utf8");
  assert.match(desktop, /estimated_subset_bytes:\s*req\.estimatedSubsetBytes/);
  const modal = readFileSync(new URL("./NisarMultiLevelSubsetModal.tsx", import.meta.url), "utf8");
  assert.match(modal, /frequencies:\s*selectedFrequencies/);
});


test("non-RSLC two-scene submit calls the batch bridge exactly once", async () => {
  const scenes = [1, 2].map((index) => makeNisarScene(index, {
    assets: [{ role: "data", url: `https://example.test/NISAR_L2_GSLC_${index}.h5`, file_name: `NISAR_L2_GSLC_${index}.h5`, media_type: "application/x-hdf5", size_bytes: 2_000_000_000 }],
  }));
  let batchCalls = 0;
  let submittedCount = 0;
  let singleCalls = 0;
  let closed = 0;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="GSLC"
      band="L"
      scenes={scenes}
      aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      onSubmitBackgroundBatchSubset={async ({ requests }) => {
        batchCalls += 1;
        submittedCount = requests.length;
        return { ok: true, queued: true };
      }}
      onSubmitBackgroundSubset={async () => { singleCalls += 1; return { ok: true, queued: true }; }}
      onClose={() => { closed += 1; }}
      onSubmitted={() => {}}
    />,
  );
  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => assert.equal(closed, 1));
  assert.equal(batchCalls, 1);
  assert.equal(submittedCount, 2);
  assert.equal(singleCalls, 0);
});

test("NISAR S-Band (ISRO Bhoonidhi) RSLC defaults only to frequencyA and omits frequencyB", async () => {
  const submitted: Array<{ frequencies: string[]; polarizations: string[] }> = [];
  let closed = 0;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="S"
      scenes={[makeNisarScene(1, { scene_id: "NISAR_S1_PR_RSLC_2026345T132156" })]}
      aoiBbox={{ west: 75.1, south: 5.6, east: 75.9, north: 6.4, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[{ frequency: "A", polarizations: ["RH"] }]}
      onSubmitRslcBatch={async (request) => {
        submitted.push({ frequencies: request.frequencies ?? [], polarizations: request.polarizations });
        return { ok: true };
      }}
      onClose={() => { closed += 1; }}
      onSubmitted={() => {}}
    />,
  );
  const freqA = view.getByTestId("nisar-multilevel-frequency-frequencyA") as HTMLInputElement;
  assert.equal(freqA.checked, true);
  assert.ok(view.queryByTestId("nisar-multilevel-frequency-frequencyB") === null);

  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => assert.equal(closed, 1));
  assert.deepEqual(submitted, [{ frequencies: ["A"], polarizations: ["RH"] }]);
});

test("Plan B: NisarMultiLevelSubsetModal and Download Center share unified total transfer estimate including metadata overhead", async () => {
  const submittedBytes: number[] = [];
  let closed = 0;
  const sceneId = "NISAR_S1_PR_RSLC_PLAN_B_TEST";
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="S"
      scenes={[
        makeNisarScene(1, {
          scene_id: sceneId,
          file_size_remote: 37_961_198_973,
        }),
      ]}
      aoiBbox={{ west: 82.0, south: 32.5, east: 82.25, north: 32.7, crs: "EPSG:4326" }}
      aoiLabel="Ahmedabad"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[{ frequency: "A", polarizations: ["HH"] }]}
      onSubmitRslcBatch={async (request) => {
        submittedBytes.push(request.estimatedSubsetBytes);
        return { ok: true };
      }}
      onClose={() => {
        closed += 1;
      }}
      onSubmitted={() => {}}
    />,
  );

  assert.ok(view.getByText(/预计总传输量（含元数据）/));
  const totalEl = view.getByTestId("nisar-multilevel-unified-estimate");
  assert.equal(view.queryByTestId("nisar-multilevel-estimate-breakdown"), null);
  const modalTotalText = (totalEl.textContent ?? "").trim();

  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => assert.equal(closed, 1));
  assert.equal(submittedBytes.length, 1);
  assert.ok(
    submittedBytes[0] > NISAR_SUBSET_METADATA_OVERHEAD_BYTES,
    `Unified Plan B estimate must include 186 MiB metadata overhead, got ${submittedBytes[0]}`,
  );
  assert.equal(lookupSubsetSizeEstimate(undefined, [sceneId]), submittedBytes[0]);

  const cardLine = taskCardSizeLine(
    {
      task_id: "plan-b-task-1",
      task_type: "nisar_subset",
      dataset: "NISAR_HDF5_SUBSET",
      scene_ids: [sceneId],
      status: "running",
      done_bytes: 150_994_944,
      total_bytes: null,
      source_total_bytes: 37_961_198_973,
    },
    formatBytes,
  );
  assert.equal(cardLine, `规划裁剪中 · 预计总传输 ${modalTotalText}`);
});

test("Bhoonidhi S-Band RSLC without remote size uses ~35GB S-SAR full default and planar footprint area without breakdown line", async () => {
  const submittedBytes: number[] = [];
  let closed = 0;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="S"
      scenes={[
        makeNisarScene(1, {
          scene_id: "PROVIDER::isro.nrsc.bhoonidhi::COLLECTION::NISAR_SSAR_RSLC::ITEM::NISAR_S1_PR_RSLC_TEST",
          dataset: "sar.nisar.s.ssar.rslc.v1",
          file_size_remote: null,
          footprint_geojson: {
            type: "Polygon",
            coordinates: [[[73.658, 21.965], [71.304, 21.387], [70.667, 23.551], [73.053, 24.141], [73.658, 21.965]]],
          },
          native_metadata: {},
        }),
      ]}
      aoiBbox={{ west: 72.047, south: 22.753, east: 72.399, north: 23.076, crs: "EPSG:4326" }}
      aoiLabel="Ahmedabad"
      initialOutputRoot="/data/eostage-test-output"
      rslcSelections={[{ frequency: "A", polarizations: ["HH", "HV"] }]}
      onSubmitRslcBatch={async (request) => {
        submittedBytes.push(request.estimatedSubsetBytes);
        return { ok: true };
      }}
      onClose={() => {
        closed += 1;
      }}
      onSubmitted={() => {}}
    />,
  );

  assert.equal(view.queryByTestId("nisar-multilevel-estimate-breakdown"), null);
  assert.ok(!view.getByTestId("nisar-multilevel-subset-modal").textContent?.includes("2.6 GB"));

  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => assert.equal(closed, 1));
  assert.equal(submittedBytes.length, 1);
  // 37.5 GB * ~1.9% tilted-swath overlap * 0.5 pol * 1.1 + 195 MB metadata > 450 MB
  assert.ok(
    submittedBytes[0] > 450 * 1024 * 1024,
    `Expected realistic S-Band estimate (>450 MiB), got ${submittedBytes[0]}`,
  );
});

test("Preflight probe on first scene reconciles multi-scene display and per-scene submission identically", async () => {
  const preflightBytes = 12_000_000;
  const fullBytes = 2_600_000_000;
  const scene1 = makeNisarScene(1, {
    file_size_remote: fullBytes,
    assets: [
      {
        role: "data",
        url: "https://datapool.asf.alaska.edu/NISAR/NISAR_L1_PR_GSLC_01.h5",
        file_name: "NISAR_L1_PR_GSLC_01.h5",
        media_type: "application/x-hdf5",
        size_bytes: fullBytes,
      },
    ],
  });
  const scene2 = makeNisarScene(2, {
    file_size_remote: fullBytes,
    assets: [
      {
        role: "data",
        url: "https://datapool.asf.alaska.edu/NISAR/NISAR_L1_PR_GSLC_02.h5",
        file_name: "NISAR_L1_PR_GSLC_02.h5",
        media_type: "application/x-hdf5",
        size_bytes: fullBytes,
      },
    ],
  });
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      openGeodataQuery: async () => ({
        ok: true,
        grid_kind: "geocoded_grid",
        projection_epsg: 32643,
        source_dims: [10_000, 10_000],
        subset_dims: [1_000, 1_000],
        estimated_subset_bytes: preflightBytes,
        available_datasets: ["HH"],
      }),
    },
  } as any);
  try {
    const submitted: Array<{ sceneId: string; estimatedBytes: number }> = [];
    let closed = 0;
    const view = render(
      <NisarMultiLevelSubsetModal
        productLevel="GSLC"
        band="L"
        scenes={[scene1, scene2]}
        aoiBbox={{ west: 82.0, south: 32.5, east: 82.25, north: 32.7, crs: "EPSG:4326" }}
        aoiLabel="PreflightReconcile"
        initialOutputRoot="/data/eostage-test-output"
        onSubmitBackgroundSubset={async (req) => {
          submitted.push({ sceneId: req.scene.scene_id, estimatedBytes: req.estimatedSubsetBytes });
          return { ok: true, queued: true };
        }}
        onClose={() => {
          closed += 1;
        }}
        onSubmitted={() => {}}
      />,
    );

    fireEvent.click(view.getByTestId("nisar-multilevel-preflight-btn"));
    await waitFor(() => assert.ok(view.getByText(/EPSG:32643/)));

    const totalText = (view.getByTestId("nisar-multilevel-unified-estimate").textContent ?? "").trim();
    fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
    await waitFor(() => assert.equal(closed, 1));

    assert.equal(submitted.length, 2);
    const expectedFirst = computeUnifiedNisarSceneTransferEstimate({
      scienceBytes: preflightBytes,
      sceneFullBytes: fullBytes,
    }).totalTransferBytes;
    assert.equal(submitted[0].estimatedBytes, expectedFirst);
    const sumSubmitted = submitted[0].estimatedBytes + submitted[1].estimatedBytes;
    assert.equal(totalText, `~${formatBytes(sumSubmitted)}`);
    assert.equal(lookupSubsetSizeEstimate(undefined, [scene1.scene_id]), expectedFirst);
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Zero-overlap scene keeps 0 estimate on submit and layer changes invalidate stale preflight", async () => {
  const preflightBytes = 12_000_000;
  const fullBytes = 2_600_000_000;
  const scene1 = makeNisarScene(1, {
    file_size_remote: fullBytes,
    assets: [
      {
        role: "data",
        url: "https://datapool.asf.alaska.edu/NISAR/NISAR_L1_PR_GSLC_OVERLAP.h5",
        file_name: "NISAR_L1_PR_GSLC_OVERLAP.h5",
        media_type: "application/x-hdf5",
        size_bytes: fullBytes,
      },
    ],
  });
  // Disjoint footprint outside AOI (82.0..82.25, 32.5..32.7) -> zero-overlap scene
  const zeroOverlapScene = makeNisarScene(2, {
    file_size_remote: fullBytes,
    footprint_bbox: { west: 10.0, south: 10.0, east: 11.0, north: 11.0, crs: "EPSG:4326" },
    native_metadata: { bbox: [10.0, 10.0, 11.0, 11.0] },
    assets: [
      {
        role: "data",
        url: "https://datapool.asf.alaska.edu/NISAR/NISAR_L1_PR_GSLC_DISJOINT.h5",
        file_name: "NISAR_L1_PR_GSLC_DISJOINT.h5",
        media_type: "application/x-hdf5",
        size_bytes: fullBytes,
      },
    ],
  });
  registerTestDesktopShellBridge({
    kind: "tauri",
    application: {
      openGeodataQuery: async () => ({
        ok: true,
        grid_kind: "geocoded_grid",
        projection_epsg: 32643,
        source_dims: [10_000, 10_000],
        subset_dims: [1_000, 1_000],
        estimated_subset_bytes: preflightBytes,
        available_datasets: ["HH", "HV"],
      }),
    },
  } as any);
  try {
    const submitted: Array<{ sceneId: string; estimatedBytes: number }> = [];
    let closed = 0;
    const view = render(
      <NisarMultiLevelSubsetModal
        productLevel="GSLC"
        band="L"
        scenes={[scene1, zeroOverlapScene]}
        aoiBbox={{ west: 82.0, south: 32.5, east: 82.25, north: 32.7, crs: "EPSG:4326" }}
        aoiLabel="ZeroOverlapAndStalePreflight"
        initialOutputRoot="/data/eostage-test-output"
        onSubmitBackgroundSubset={async (req) => {
          submitted.push({ sceneId: req.scene.scene_id, estimatedBytes: req.estimatedSubsetBytes });
          return { ok: true, queued: true };
        }}
        onClose={() => {
          closed += 1;
        }}
        onSubmitted={() => {}}
      />,
    );

    const beforePreflightText = (view.getByTestId("nisar-multilevel-unified-estimate").textContent ?? "").trim();
    fireEvent.click(view.getByTestId("nisar-multilevel-preflight-btn"));
    await waitFor(() => assert.ok(view.getByText(/EPSG:32643/)));
    const withPreflightText = (view.getByTestId("nisar-multilevel-unified-estimate").textContent ?? "").trim();
    assert.notEqual(withPreflightText, beforePreflightText);

    // Toggling polarization/layer selection invalidates stale first-scene preflight immediately
    const hvCheckbox = view
      .getAllByRole("checkbox")
      .find((el) => (el.parentElement?.textContent ?? "").includes("HV"))!;
    fireEvent.click(hvCheckbox);
    await waitFor(() => {
      assert.equal(view.queryByText(/EPSG:32643/), null);
    });
    const afterChangeText = (view.getByTestId("nisar-multilevel-unified-estimate").textContent ?? "").trim();
    assert.notEqual(afterChangeText, withPreflightText);

    fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
    await waitFor(() => assert.equal(closed, 1));
    assert.equal(submitted.length, 2);
    assert.ok(submitted[0].estimatedBytes > 0);
    assert.equal(
      submitted[1].estimatedBytes,
      0,
      "zero-overlap scene must keep 0 estimate instead of inheriting an invented average",
    );
  } finally {
    clearTestDesktopShellBridge();
  }
});

test("Pending RSLC preflight discards late summary when AOI changes mid-flight", async () => {
  const previousFileReader = Object.getOwnPropertyDescriptor(globalThis, "FileReader");
  const win = window as unknown as Record<string, unknown>;
  const previousDesktopCompat = win.__insarDesktopCompatibility;
  class TestFileReader {
    result: string | ArrayBuffer | null = null;
    error: DOMException | null = null;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    readAsDataURL(file: File) {
      void file.text().then((text) => {
        this.result = `data:application/octet-stream;base64,${Buffer.from(text).toString("base64")}`;
        this.onload?.();
      });
    }
  }
  const shiftedGeometry = {
    type: "Polygon",
    coordinates: [
      [
        [82.0, 32.6],
        [82.4, 32.6],
        [82.4, 32.9],
        [82.0, 32.9],
        [82.0, 32.6],
      ],
    ],
  };
  const shiftedBbox = { west: 82.0, south: 32.6, east: 82.4, north: 32.9, crs: "EPSG:4326" };
  Object.defineProperty(globalThis, "FileReader", { configurable: true, value: TestFileReader });
  win.__insarDesktopCompatibility = {
    api: {
      preview_aoi_file_bytes: async () => ({
        ok: true,
        path: "shifted-aoi.geojson",
        file_name: "shifted-aoi.geojson",
        source_kind: "content",
        geojson: {
          type: "FeatureCollection",
          features: [
            {
              type: "Feature",
              id: "f0",
              properties: { name: "Shifted AOI" },
              geometry: shiftedGeometry,
            },
          ],
        },
        total_features: 1,
        fields: ["name"],
        display_field: "name",
        features: [
          {
            id: "f0",
            index: 1,
            name: "Shifted AOI",
            properties: { name: "Shifted AOI" },
            bbox: shiftedBbox,
          },
        ],
      }),
    },
  };

  try {
    let resolvePreflight!: (summary: {
      eligibleCount: number;
      excludedCount: number;
      commonFrequencies: string[];
      commonPolarizations: string[];
    }) => void;
    const view = render(
      <NisarMultiLevelSubsetModal
        productLevel="RSLC"
        band="S"
        scenes={[makeNisarScene(1), makeNisarScene(2)]}
        aoiBbox={{ west: 81.73, south: 32.53, east: 83.46, north: 33.02, crs: "EPSG:4326" }}
        aoiLabel="PendingAoiChange"
        initialOutputRoot="/data/eostage-test-output"
        rslcSelections={[{ frequency: "A", polarizations: ["RH", "RV"] }]}
        onPreflightRslcBatch={
          () =>
            new Promise((resolve) => {
              resolvePreflight = resolve;
            })
        }
        onSubmitRslcBatch={async () => {}}
        onClose={() => {}}
        onSubmitted={() => {}}
      />,
    );

    fireEvent.click(view.getByTestId("nisar-multilevel-preflight-btn"));
    await waitFor(() => {
      assert.equal(typeof resolvePreflight, "function");
    });

    // Change the AOI via GeoJSON drop while the RSLC preflight request is still pending.
    const mapDropTarget = view.getByTestId("aoi-draw-map-legend").parentElement!;
    const shiftedGeoJson = new File(
      [JSON.stringify(shiftedGeometry)],
      "shifted-aoi.geojson",
      { type: "application/geo+json" },
    );
    fireEvent.drop(mapDropTarget, {
      dataTransfer: {
        files: [shiftedGeoJson],
        types: ["Files"],
      },
    });
    await waitFor(() => {
      assert.ok(view.getAllByText(/82\.0000°E/).length > 0);
    });

    // Resolve the superseded preflight request and verify stale eligibility/bands stay hidden.
    resolvePreflight({
      eligibleCount: 2,
      excludedCount: 0,
      commonFrequencies: ["Frequency A"],
      commonPolarizations: ["RH", "RV"],
    });
    await new Promise((resolve) => setTimeout(resolve, 25));
    assert.equal(view.queryByTestId("nisar-multilevel-rslc-preflight-info"), null);
  } finally {
    if (previousFileReader) {
      Object.defineProperty(globalThis, "FileReader", previousFileReader);
    } else {
      Reflect.deleteProperty(globalThis, "FileReader");
    }
    if (previousDesktopCompat !== undefined) {
      win.__insarDesktopCompatibility = previousDesktopCompat;
    } else {
      Reflect.deleteProperty(win, "__insarDesktopCompatibility");
    }
  }
});

test("Rapid double-click on RSLC submit button dispatches only once while in flight, then allows retry after an error", async () => {
  let resolveAttempt: (() => void) | null = null;
  let rejectAttempt: ((err: Error) => void) | null = null;
  let calls = 0;
  let closed = 0;
  let submitted = 0;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={[
        makeNisarScene(1, { frequency_a_polarization: "HH+HV", provider_id: "asf.nasa.earthdata" }),
        makeNisarScene(2, { frequency_a_polarization: "HH+HV", provider_id: "asf.nasa.earthdata" }),
      ]}
      aoiBbox={{ west: 117.1, south: 31.7, east: 117.3, north: 31.9, crs: "EPSG:4326" }}
      aoiLabel="研究区"
      initialOutputRoot="E:\\浏览器下载"
      rslcSelections={[{ frequency: "A", polarizations: ["HH"] }]}
      onSubmitRslcBatch={async () => {
        calls += 1;
        return new Promise<void>((resolve, reject) => {
          resolveAttempt = resolve;
          rejectAttempt = reject;
        });
      }}
      onClose={() => {
        closed += 1;
      }}
      onSubmitted={() => {
        submitted += 1;
      }}
    />,
  );

  const submitBtn = view.getByTestId("nisar-multilevel-submit-btn") as HTMLButtonElement;
  assert.equal(submitBtn.disabled, false);

  fireEvent.click(submitBtn);
  fireEvent.click(submitBtn);
  assert.equal(calls, 1, "rapid double click before re-render must not dispatch a second submit");

  assert.ok(rejectAttempt);
  rejectAttempt(new Error("网络暂不可用，请重试"));
  await waitFor(() => {
    assert.ok(view.container.textContent?.includes("网络暂不可用，请重试"));
    assert.equal(submitBtn.disabled, false);
  });
  assert.equal(closed, 0);
  assert.equal(submitted, 0);

  fireEvent.click(submitBtn);
  assert.equal(calls, 2);
  assert.ok(resolveAttempt);
  resolveAttempt();
  await waitFor(() => {
    assert.equal(closed, 1);
    assert.equal(submitted, 1);
  });
  assert.doesNotMatch(view.container.textContent ?? "", /NISAR 裁剪任务尚未进入可调度状态/);
  cleanup();
});

test("Item 95: L2 adjacent same-pass frames show mosaic toggle defaulting ON and forward choice on submit", async () => {
  const f73 = makeNisarScene(1);
  f73.scene_id =
    "NISAR_L2_PR_GSLC_037_163_D_073_2005_DHDH_A_20261206T225743_20261206T225818_P05036_N_F_J_001";
  f73.product_id = f73.scene_id;
  f73.dataset = "nisar_l2_gslc";
  const f74 = makeNisarScene(2);
  f74.scene_id =
    "NISAR_L2_PR_GSLC_037_163_D_074_2005_DHDH_A_20261206T225818_20261206T225853_P05036_N_F_J_001";
  f74.product_id = f74.scene_id;
  f74.dataset = "nisar_l2_gslc";

  let capturedMosaicFlag: boolean | undefined;
  let modalCloseCount = 0;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="GSLC"
      band="L"
      scenes={[f73, f74]}
      aoiBbox={{ west: 94.0, south: 29.0, east: 95.0, north: 30.0, crs: "EPSG:4326" }}
      aoiLabel="Nyingchi"
      initialOutputRoot="/data/eostage-test-output"
      onSubmitBackgroundBatchSubset={async ({ mosaicAdjacentFrames }) => {
        capturedMosaicFlag = mosaicAdjacentFrames;
        return { ok: true, queued: true };
      }}
      onClose={() => {
        modalCloseCount += 1;
      }}
      onSubmitted={() => {}}
    />,
  );

  assert.ok(view.getByTestId("nisar-multiframe-l2-card") !== null);
  assert.ok(view.queryByTestId("nisar-multiframe-l1-banner") === null);
  const l2TooltipBtn = view.getByTestId("nisar-multiframe-l2-tooltip");
  const toggle = view.getByTestId("nisar-multiframe-mosaic-toggle") as HTMLInputElement;
  assert.equal(toggle.checked, true);
  // Keyboard focus opens accessible role="tooltip" linked via aria-describedby; Escape closes it.
  fireEvent.focus(l2TooltipBtn);
  const l2Tooltip = view.getByRole("tooltip");
  assert.equal(l2TooltipBtn.getAttribute("aria-describedby"), l2Tooltip.getAttribute("id"));
  assert.match(l2Tooltip.textContent ?? "", /_MOSAIC_SUBSET\.h5/);
  assert.match(l2Tooltip.textContent ?? "", /multiframe_manifest\.json/);
  fireEvent.keyDown(l2TooltipBtn, { key: "Escape" });
  assert.equal(view.queryByRole("tooltip") === null, true);
  assert.equal(modalCloseCount, 0);
  // Window Escape while tooltip is opened via hover closes tooltip WITHOUT closing modal.
  fireEvent.mouseEnter(l2TooltipBtn.parentElement!);
  assert.ok(view.getByRole("tooltip") !== null);
  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(view.queryByRole("tooltip") === null, true);
  assert.equal(modalCloseCount, 0);
  // Pressing Escape again with no open tooltip closes the modal.
  fireEvent.keyDown(window, { key: "Escape" });
  assert.equal(modalCloseCount, 1);
  // Clicking the info icon opens the tooltip without toggling the checkbox.
  fireEvent.click(l2TooltipBtn);
  assert.ok(view.getByRole("tooltip") !== null);
  assert.equal(toggle.checked, true);
  fireEvent.click(l2TooltipBtn);
  const l2Summary = view.getByText(/F073\+F074/);
  assert.ok(l2Summary.className.includes("truncate"));

  fireEvent.click(toggle);
  assert.equal(toggle.checked, false);
  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => {
    assert.equal(capturedMosaicFlag, false);
  });
});

test("Item 102: L1 RSLC adjacent same-pass frames show along-track concat toggle defaulting ON and forward choice on submit", async () => {
  const f16 = makeNisarScene(1);
  f16.scene_id =
    "NISAR_L1_PR_RSLC_037_112_A_016_4005_DHDH_A_20261206T225743_P05036_N_P_J_001";
  f16.product_id = f16.scene_id;
  const f17 = makeNisarScene(2);
  f17.scene_id =
    "NISAR_L1_PR_RSLC_037_112_A_017_4005_DHDH_A_20261206T225818_P05036_N_P_J_001";
  f17.product_id = f17.scene_id;

  let capturedConcatFlag: boolean | undefined;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={[f16, f17]}
      aoiBbox={{ west: 94.0, south: 29.0, east: 95.0, north: 30.0, crs: "EPSG:4326" }}
      aoiLabel="Nyingchi"
      initialOutputRoot="/data/eostage-test-output"
      onSubmitRslcBatch={async ({ concatAdjacentFrames }) => {
        capturedConcatFlag = concatAdjacentFrames;
      }}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  assert.ok(view.getByTestId("nisar-multiframe-rslc-card") !== null);
  assert.ok(view.queryByTestId("nisar-multiframe-l2-card") === null);
  assert.ok(view.queryByTestId("nisar-multiframe-l1-banner") === null);
  const rslcTooltipBtn = view.getByTestId("nisar-multiframe-rslc-tooltip");
  const toggle = view.getByTestId("nisar-multiframe-rslc-concat-toggle") as HTMLInputElement;
  assert.equal(toggle.checked, true);
  fireEvent.focus(rslcTooltipBtn);
  const rslcTooltip = view.getByRole("tooltip");
  assert.equal(rslcTooltipBtn.getAttribute("aria-describedby"), rslcTooltip.getAttribute("id"));
  assert.match(rslcTooltip.textContent ?? "", /_CONCAT_SUBSET\.h5/);
  fireEvent.keyDown(rslcTooltipBtn, { key: "Escape" });
  assert.equal(view.queryByRole("tooltip") === null, true);
  fireEvent.click(rslcTooltipBtn);
  assert.equal(toggle.checked, true);
  const rslcSummary = view.getByText(/F016\+F017/);
  assert.ok(rslcSummary.className.includes("truncate"));
  assert.equal(
    rslcSummary.textContent,
    "已检测到 1 组相邻帧（F016+F017）· *_CONCAT_SUBSET.h5",
  );

  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => {
    assert.equal(capturedConcatFlag, true);
  });
  view.unmount();

  let capturedOffFlag: boolean | undefined;
  const viewOff = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="L"
      scenes={[f16, f17]}
      aoiBbox={{ west: 94.0, south: 29.0, east: 95.0, north: 30.0, crs: "EPSG:4326" }}
      aoiLabel="Nyingchi"
      initialOutputRoot="/data/eostage-test-output"
      onSubmitRslcBatch={async ({ concatAdjacentFrames }) => {
        capturedOffFlag = concatAdjacentFrames;
      }}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );
  const toggleOff = viewOff.getByTestId("nisar-multiframe-rslc-concat-toggle") as HTMLInputElement;
  assert.equal(toggleOff.checked, true);
  fireEvent.click(toggleOff);
  assert.equal(toggleOff.checked, false);
  fireEvent.click(viewOff.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => {
    assert.equal(capturedOffFlag, false);
  });
});

test("Item 102: non-RSLC L1 adjacent same-pass frames (RIFG) keep pass-grouped banner without concat/mosaic toggle", () => {
  const r73 = makeNisarScene(1);
  r73.scene_id =
    "NISAR_L1_PR_RIFG_037_163_D_073_038_2005_SH_A_20261206T225743_20261206T225818_20261218T225743_20261218T225818_P05036_N_F_J_001";
  r73.product_id = r73.scene_id;
  const r74 = makeNisarScene(2);
  r74.scene_id =
    "NISAR_L1_PR_RIFG_037_163_D_074_038_2005_SH_A_20261206T225818_20261206T225853_20261218T225818_20261218T225853_P05036_N_F_J_001";
  r74.product_id = r74.scene_id;

  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RIFG"
      band="L"
      scenes={[r73, r74]}
      aoiBbox={{ west: 94.0, south: 29.0, east: 95.0, north: 30.0, crs: "EPSG:4326" }}
      aoiLabel="Nyingchi"
      initialOutputRoot="/data/eostage-test-output"
      onSubmitBackgroundBatchSubset={async () => ({ ok: true, queued: true })}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );

  assert.ok(view.getByTestId("nisar-multiframe-l1-banner") !== null);
  assert.ok(view.queryByTestId("nisar-multiframe-rslc-card") === null);
  assert.ok(view.queryByTestId("nisar-multiframe-l2-card") === null);
  assert.ok(view.getByText(/F073\+F074/) !== null);
});

test("Item 112: Bhoonidhi S-Band scenes with wrapper/nested canonical IDs activate concat toggle and flag ambiguous duplicates", () => {
  const s74 =
    "NISAR_S1_PR_RSLC_032_077_D_074_3700_CRNA_A_20261005T131450_20261005T131527_P00500_M_F_I_001";
  const s75 =
    "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131559_P00500_M_F_I_001";
  const s75Conflict =
    "NISAR_S1_PR_RSLC_032_077_D_075_3700_CRNA_A_20261005T131523_20261005T131559_P00501_M_F_I_001";

  const wrappedA = makeNisarScene(1);
  wrappedA.scene_id = "bhoonidhi-item-074";
  wrappedA.product_id = "opaque-074";
  wrappedA.native_metadata = { properties: { ID: `bhoonidhi:${s74}` } };

  const wrappedB = makeNisarScene(2);
  wrappedB.scene_id = "bhoonidhi-item-075";
  wrappedB.product_id = `isro.nrsc.bhoonidhi/${s75}.h5`;
  wrappedB.native_metadata = {};

  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="S"
      scenes={[wrappedA, wrappedB]}
      aoiBbox={{ west: 74.0, south: 18.0, east: 76.0, north: 20.0, crs: "EPSG:4326" }}
      aoiLabel="Deccan"
      initialOutputRoot="/data/eostage-test-output"
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );
  assert.ok(view.getByTestId("nisar-multiframe-rslc-concat-toggle") !== null);
  assert.ok(view.queryByTestId("nisar-multiframe-ambiguous-warning") === null);
  view.unmount();

  // Adding a conflicting duplicate version on frame 75 suppresses concat toggle and shows warning.
  const wrappedBConflict = makeNisarScene(3);
  wrappedBConflict.scene_id = "bhoonidhi-item-075-v2";
  wrappedBConflict.product_id = s75Conflict;
  wrappedBConflict.native_metadata = {};

  const viewConflict = render(
    <NisarMultiLevelSubsetModal
      productLevel="RSLC"
      band="S"
      scenes={[wrappedA, wrappedB, wrappedBConflict]}
      aoiBbox={{ west: 74.0, south: 18.0, east: 76.0, north: 20.0, crs: "EPSG:4326" }}
      aoiLabel="Deccan"
      initialOutputRoot="/data/eostage-test-output"
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );
  assert.ok(viewConflict.queryByTestId("nisar-multiframe-rslc-concat-toggle") === null);
  assert.ok(viewConflict.getByTestId("nisar-multiframe-ambiguous-warning") !== null);
  viewConflict.unmount();
});

test("Item 112 P1-2: L2 opaque Bhoonidhi scene_id keeps Store identity and forwards query-free canonicalSceneId", async () => {
  const c11 =
    "NISAR_S2_UR_GCOV_038_127_A_011_3700_DHNA_A_20261219T235311_20261219T235348_P00500_N_F_I_001";
  const c12 =
    "NISAR_S2_UR_GCOV_038_127_A_012_3700_DHNA_A_20261219T235344_20261219T235421_P00500_N_F_I_001";
  const sc11 = makeNisarScene(1);
  sc11.scene_id = "bhoonidhi-opaque-011";
  sc11.product_id = "bhoonidhi-opaque-011";
  sc11.native_metadata = { properties: { ID: `bhoonidhi:${c11}?token=SECRET` } };
  sc11.assets = [
    {
      role: "data",
      url: `https://bhoonidhi-api.nrsc.gov.in/download/${c11}.h5?token=SECRET`,
      file_name: `${c11}.h5`,
      media_type: "application/x-hdf5",
      size_bytes: 2_000_000_000,
    },
  ];
  const sc12 = makeNisarScene(2);
  sc12.scene_id = "bhoonidhi-opaque-012";
  sc12.product_id = "bhoonidhi-opaque-012";
  sc12.native_metadata = { properties: { ID: c12 } };
  sc12.assets = [
    {
      role: "data",
      url: `https://bhoonidhi-api.nrsc.gov.in/download/${c12}.h5?token=SECRET`,
      file_name: `${c12}.h5`,
      media_type: "application/x-hdf5",
      size_bytes: 2_000_000_000,
    },
  ];

  let captured: {
    mosaicAdjacentFrames?: boolean;
    requests: Array<{ sceneId: string; canonicalSceneId?: string }>;
  } | null = null;
  const view = render(
    <NisarMultiLevelSubsetModal
      productLevel="GCOV"
      band="S"
      scenes={[sc11, sc12]}
      aoiBbox={{ west: 74.0, south: 18.0, east: 76.0, north: 20.0, crs: "EPSG:4326" }}
      aoiLabel="Deccan"
      initialOutputRoot="/data/eostage-test-output"
      onSubmitBackgroundBatchSubset={async (payload) => {
        captured = {
          mosaicAdjacentFrames: payload.mosaicAdjacentFrames,
          requests: payload.requests.map((r) => ({
            sceneId: r.scene.scene_id,
            canonicalSceneId: r.canonicalSceneId,
          })),
        };
        return { ok: true, queued: true };
      }}
      onClose={() => {}}
      onSubmitted={() => {}}
    />,
  );
  assert.ok(view.getByTestId("nisar-multiframe-mosaic-toggle") !== null);
  fireEvent.click(view.getByTestId("nisar-multilevel-submit-btn"));
  await waitFor(() => assert.ok(captured !== null));
  assert.equal(captured!.mosaicAdjacentFrames, true);
  assert.deepEqual(captured!.requests, [
    { sceneId: "bhoonidhi-opaque-011", canonicalSceneId: c11 },
    { sceneId: "bhoonidhi-opaque-012", canonicalSceneId: c12 },
  ]);
  view.unmount();
});
