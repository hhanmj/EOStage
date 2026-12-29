import "@/test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "@/i18n";
import { InsarMintpyResultPanel, type MintpyOverviewData } from "./InsarMintpyResultPanel";
import { InsarSyncedViewport } from "./InsarSyncedViewport";
import type { QgisExportRequest, QgisExportResponse } from "@/lib/qgisInteropClient";

const SAMPLE_OVERVIEW: MintpyOverviewData = {
  preview_png_data_url: "data:image/png;base64,iVBORw0KGgo=",
  shape: [120, 160],
  crs_epsg: 32614,
  dates: ["20240101", "20240113", "20240125"],
  unit: "mm/yr",
  colormap: "roma",
  reference_date: "20240101",
  stats: {
    min_mm_yr: -85.2,
    max_mm_yr: 18.4,
    mean_mm_yr: -4.1,
    p98_abs_mm_yr: 60,
    display_vabs_mm_yr: 60,
    stretch_mode: "auto",
    valid_sampled_pixels: 4200,
  },
};

function makeFakeQgisResponse(req: QgisExportRequest): QgisExportResponse {
  return {
    qgz_path: `${req.output_dir}/${req.project_slug}.qgz`,
    qgs_rel: `${req.project_slug}.qgs`,
    deformation_qml_rel: `${req.project_slug}_def.qml`,
    included_layers: ["deformation"],
    colormap_id: req.colormap_id || "roma",
    deformation_v_min: req.deformation_v_min ?? -(req.deformation_v_max ?? 20),
    deformation_v_max: req.deformation_v_max ?? 20,
    warnings: [],
    checksums: {},
  } as QgisExportResponse;
}

test("Step 05 InsarMintpyResultPanel renders Crameri picker, StretchRangeControl, and 1-click QGIS export", async () => {
  cleanup();
  const displayPatches: Array<Record<string, unknown>> = [];
  const qgisRequests: QgisExportRequest[] = [];
  const revealedPaths: string[] = [];

  const { getByTestId, findByTestId } = render(
    <I18nProvider>
      <InsarMintpyResultPanel
        workspaceDir="/tmp/ws_mexico"
        overview={SAMPLE_OVERVIEW}
        pixelData={null}
        correctionsReport={null}
        weatherReport={null}
        queryingPixel={false}
        applyingCorrections={false}
        checkingWeather={false}
        exportingFormat={null}
        deramp="linear"
        troposphere="height_correlation"
        topographicResidual={true}
        tempCohThreshold="0.60"
        referenceLalo="auto"
        referenceDate="auto"
        fitModel="linear"
        onChangeDeramp={() => {}}
        onChangeTroposphere={() => {}}
        onChangeTopographicResidual={() => {}}
        onChangeTempCohThreshold={() => {}}
        onChangeReferenceLalo={() => {}}
        onChangeReferenceDate={() => {}}
        onChangeFitModel={() => {}}
        onPickPixel={() => {}}
        onApplyCorrections={() => {}}
        onCheckWeather={() => {}}
        onExportFormat={() => {}}
        velocityColormap="vik_r"
        velocityStretchMode="asymmetric"
        velocityVminOverride={-80}
        velocityVmaxOverride={20}
        deformationTifPath="/tmp/ws_mexico/exports/velocity.tif"
        stackId="mexico-s1"
        stackName="Mexico City SBAS"
        onChangeVelocityDisplay={(patch) => displayPatches.push(patch)}
        qgisInvoker={async (_cmd, args) => {
          const req = (args as { request: QgisExportRequest }).request;
          qgisRequests.push(req);
          return makeFakeQgisResponse(req);
        }}
        onRevealExportPath={(p) => {
          revealedPaths.push(p);
        }}
      />
    </I18nProvider>,
  );

  // Crameri picker + coherence filter + stretch controls are visible in Step 05.
  assert.ok(getByTestId("insar-result-display-controls"));
  assert.ok(getByTestId("insar-result-cmap-trigger"));
  assert.ok(getByTestId("insar-result-stretch-mode-asymmetric"));

  // Switch coherence filter to strict (0.55)
  fireEvent.click(getByTestId("insar-result-filter-0.55"));
  assert.equal(displayPatches.length, 1);
  assert.equal(displayPatches[0].minSpatialCoh, 0.55);

  // Click 1-click QGIS export button
  fireEvent.click(getByTestId("insar-result-qgis-export-btn"));
  await findByTestId("insar-result-qgis-export-card");

  assert.equal(qgisRequests.length, 1);
  assert.equal(qgisRequests[0].deformation_tif, "/tmp/ws_mexico/exports/velocity.tif");
  assert.equal(qgisRequests[0].colormap_id, "vik_r");
  assert.equal(qgisRequests[0].deformation_v_min, -80);
  assert.equal(qgisRequests[0].deformation_v_max, 20);

  fireEvent.click(getByTestId("insar-result-qgis-reveal-btn"));
  assert.equal(revealedPaths.length, 1);
  assert.match(revealedPaths[0], /\.qgz$/);
});

test("InsarSyncedViewport renders 1-click QGIS export, AI diagnose action, and clickable preview hint", async () => {
  cleanup();
  let openedStep: string | null = null;
  let aiDiagnoseCalls = 0;
  let qgisCalls = 0;

  const { getByTestId, findByTestId } = render(
    <I18nProvider>
      <InsarSyncedViewport
        activeNodeId="l3_mintpy_inversion"
        compareMode={false}
        runs={[]}
        selectedCompareRunIds={[]}
        scenes={[]}
        pairingNetwork={null}
        linkedStack={null}
        jobsPanelNode={null}
        hasResults={true}
        resultMeta="EPSG:32614 · 3 epochs"
        overviewPreviewDataUrl="data:image/png;base64,iVBORw0KGgo="
        overviewStats={{
          min_mm_yr: -50,
          max_mm_yr: 12,
          p98_abs_mm_yr: 50,
          display_vabs_mm_yr: 50,
          stretch_mode: "auto",
          valid_sampled_pixels: 3000,
        }}
        velocityColormap="roma"
        deformationTifPath="/tmp/ws_vp/exports/velocity.tif"
        logs={[]}
        workspaceDir="/tmp/ws_vp"
        onOpenClassicStep={(step) => {
          openedStep = step;
        }}
        onInterpretResults={() => {
          aiDiagnoseCalls += 1;
        }}
        qgisInvoker={async (_cmd, args) => {
          qgisCalls += 1;
          const req = (args as { request: QgisExportRequest }).request;
          if (qgisCalls === 1) {
            throw new Error("QGIS disk busy");
          }
          return makeFakeQgisResponse(req);
        }}
      />
    </I18nProvider>,
  );

  // AI diagnose button is accessible right in the viewport header.
  fireEvent.click(getByTestId("insar-viewport-ai-diagnose-btn"));
  assert.equal(aiDiagnoseCalls, 1);

  // Clicking the velocity preview navigates straight to Step 05 time-series.
  assert.ok(getByTestId("insar-viewport-preview-click-hint"));
  fireEvent.click(getByTestId("insar-viewport-velocity-preview-trigger"));
  assert.equal(openedStep, "05");

  // First QGIS export attempt surfaces error + retry; retry succeeds cleanly.
  fireEvent.click(getByTestId("insar-viewport-qgis-export-btn"));
  await findByTestId("insar-viewport-qgis-error");
  fireEvent.click(getByTestId("insar-viewport-qgis-retry-btn"));
  await waitFor(() => {
    assert.ok(getByTestId("insar-viewport-qgis-export-card"));
  });
  assert.equal(qgisCalls, 2);
});

test("P1-2: Step 05 Symmetric -> Auto clears stale vabsOverrideMmYr and exports p98_abs_mm_yr", async () => {
  cleanup();
  const qgisRequests: QgisExportRequest[] = [];
  const staleSymmetricOverview: MintpyOverviewData = {
    ...SAMPLE_OVERVIEW,
    colormap: "roma",
    stats: {
      ...SAMPLE_OVERVIEW.stats,
      p98_abs_mm_yr: 60,
      display_vabs_mm_yr: 50,
      vabs_override_mm_yr: 50,
      stretch_mode: "symmetric",
    },
  };

  const { getByTestId, findByTestId } = render(
    <I18nProvider>
      <InsarMintpyResultPanel
        workspaceDir="/tmp/ws_auto"
        overview={staleSymmetricOverview}
        pixelData={null}
        correctionsReport={null}
        weatherReport={null}
        queryingPixel={false}
        applyingCorrections={false}
        checkingWeather={false}
        exportingFormat={null}
        deramp="linear"
        troposphere="height_correlation"
        topographicResidual={true}
        tempCohThreshold="0.60"
        referenceLalo="auto"
        referenceDate="auto"
        fitModel="linear"
        onChangeDeramp={() => {}}
        onChangeTroposphere={() => {}}
        onChangeTopographicResidual={() => {}}
        onChangeTempCohThreshold={() => {}}
        onChangeReferenceLalo={() => {}}
        onChangeReferenceDate={() => {}}
        onChangeFitModel={() => {}}
        onPickPixel={() => {}}
        onApplyCorrections={() => {}}
        onCheckWeather={() => {}}
        onExportFormat={() => {}}
        velocityColormap="roma"
        velocityStretchMode="auto"
        velocityVabsOverride={null}
        requestedVelocityColormap="vik_r"
        requestedVelocityStretchMode="auto"
        requestedVelocityVabsOverride={null}
        deformationTifPath="/tmp/ws_auto/exports/velocity.tif"
        qgisInvoker={async (_cmd, args) => {
          const req = (args as { request: QgisExportRequest }).request;
          qgisRequests.push(req);
          return makeFakeQgisResponse(req);
        }}
      />
    </I18nProvider>,
  );

  fireEvent.click(getByTestId("insar-result-qgis-export-btn"));
  await findByTestId("insar-result-qgis-export-card");

  assert.equal(qgisRequests.length, 1);
  assert.equal(qgisRequests[0].colormap_id, "vik_r");
  assert.equal(qgisRequests[0].deformation_v_max, 60);
});

test("P1-2: InsarSyncedViewport QGIS export forwards condaEnvPath, referenceLatLon, and latest requested display params", async () => {
  cleanup();
  const exporterCalls: Array<Record<string, unknown>> = [];
  const qgisRequests: QgisExportRequest[] = [];

  const { getByTestId, findByTestId } = render(
    <I18nProvider>
      <InsarSyncedViewport
        activeNodeId="l3_mintpy_inversion"
        compareMode={false}
        runs={[]}
        selectedCompareRunIds={[]}
        scenes={[]}
        pairingNetwork={null}
        linkedStack={null}
        jobsPanelNode={null}
        hasResults={true}
        resultMeta="EPSG:32614 · 3 epochs"
        overviewPreviewDataUrl="data:image/png;base64,iVBORw0KGgo="
        overviewStats={{
          min_mm_yr: -70,
          max_mm_yr: 15,
          p98_abs_mm_yr: 50,
          display_vabs_mm_yr: 50,
          stretch_mode: "auto",
          valid_sampled_pixels: 3000,
        }}
        velocityColormap="roma"
        velocityStretchMode="auto"
        requestedVelocityColormap="berlin_r"
        requestedVelocityStretchMode="asymmetric"
        requestedVelocityVminOverride={-65}
        requestedVelocityVmaxOverride={15}
        condaEnvPath="/opt/miniforge3/envs/mintpy"
        referenceLat={19.4326}
        referenceLon={-99.1332}
        logs={[]}
        workspaceDir="/tmp/ws_vp_env"
        onOpenClassicStep={() => {}}
        mintpyExporter={async (req) => {
          exporterCalls.push(req as unknown as Record<string, unknown>);
          return { output_path: "/tmp/ws_vp_env/exports/velocity.tif" };
        }}
        qgisInvoker={async (_cmd, args) => {
          const req = (args as { request: QgisExportRequest }).request;
          qgisRequests.push(req);
          return makeFakeQgisResponse(req);
        }}
      />
    </I18nProvider>,
  );

  fireEvent.click(getByTestId("insar-viewport-qgis-export-btn"));
  await findByTestId("insar-viewport-qgis-export-card");

  assert.equal(exporterCalls.length, 1);
  assert.equal(exporterCalls[0].conda_env_path, "/opt/miniforge3/envs/mintpy");
  assert.equal(qgisRequests.length, 1);
  assert.equal(qgisRequests[0].colormap_id, "berlin_r");
  assert.equal(qgisRequests[0].deformation_v_min, -65);
  assert.equal(qgisRequests[0].deformation_v_max, 15);
  assert.deepEqual(qgisRequests[0].reference_lat_lon, [19.4326, -99.1332]);
});
