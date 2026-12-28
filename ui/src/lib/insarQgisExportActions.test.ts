import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  canExportInsarQgisBundle,
  exportInsarQgisBundle,
  isLikelyAbsolutePath,
  isNonDeformationAuxiliaryLayer,
  resolveInsarCoherenceTifPath,
  resolveInsarDeformationKind,
  resolveInsarDeformationTifPath,
  resolveInsarExportsDir,
  resolveInsarSymmetricVmax,
  stripWindowsVerbatimDiskPrefix,
} from "./insarQgisExportActions.ts";
import type { InsarMapOverlayLayer } from "./insarMapOverlay.ts";
import type { QgisExportResponse, QgisInteropInvoker } from "./qgisInteropClient.ts";

function makeMintpyLayer(overrides: Partial<InsarMapOverlayLayer> = {}): InsarMapOverlayLayer {
  return {
    id: "insar-mintpy-1",
    stackId: "stack-jakarta",
    title: "Jakarta Subsidence",
    workspaceDir: "/data/projects/jakarta/mintpy",
    condaEnvPath: "/opt/conda/envs/mintpy",
    pngDataUrl: "data:image/png;base64,iVBORw0KGgo=",
    boundsWgs84: { west: 106.7, south: -6.3, east: 106.95, north: -6.05 },
    nativeCrsEpsg: 32748,
    overlayCrs: "EPSG:3857",
    alignmentError: null,
    p98AbsMmYr: 42.5,
    unit: "mm/yr",
    visible: true,
    opacity: 0.85,
    referenceLat: -6.18,
    referenceLon: 106.82,
    dates: ["20240101", "20240113"],
    colormap: "turbo_r",
    provenance: {
      sourceKind: "hyp3",
      engine: "MintPy",
      engineVersion: "1.6.1",
      algorithm: "SBAS",
      activeVelocityFile: "velocity.h5",
      timeseriesBaseSha8: "deadbeef",
    },
    ...overrides,
  };
}

function makeLocalBurstLayer(overrides: Partial<InsarMapOverlayLayer> = {}): InsarMapOverlayLayer {
  return {
    id: "insar-burst-1",
    stackId: "proj-kunming",
    title: "Kunming Burst · LOS (mm)",
    workspaceDir: "/data/projects/kunming",
    condaEnvPath: null,
    deformationTifPath: "/data/projects/kunming/03_Ifg_Stacks/pair_01/los_displacement_wgs84.tif",
    coherenceTifPath: "/data/projects/kunming/03_Ifg_Stacks/pair_01/coherence_wgs84.tif",
    pngDataUrl: "data:image/png;base64,iVBORw0KGgo=",
    boundsWgs84: { west: 102.6, south: 24.9, east: 102.9, north: 25.1 },
    nativeCrsEpsg: 4326,
    overlayCrs: "EPSG:3857",
    alignmentError: null,
    p98AbsMmYr: 18.4,
    unit: "mm",
    visible: true,
    opacity: 0.85,
    referenceLat: 25.02,
    referenceLon: 102.71,
    dates: ["20240101", "20240113"],
    layerKind: "los_displacement",
    provenance: {
      sourceKind: "local_burst_dinsar",
      engine: "insar-burst-l2",
      algorithm: "TOPS D-InSAR",
    },
    ...overrides,
  };
}

describe("insarQgisExportActions", () => {
  it("strips Windows verbatim drive prefixes while preserving POSIX paths", () => {
    assert.equal(
      stripWindowsVerbatimDiskPrefix("\\\\?\\C:\\Users\\demo\\proj\\los.tif"),
      "C:\\Users\\demo\\proj\\los.tif",
    );
    assert.equal(stripWindowsVerbatimDiskPrefix("  /data/a/b.tif  "), "/data/a/b.tif");
    assert.equal(isLikelyAbsolutePath("\\\\?\\D:\\insar\\ws"), true);
    assert.equal(isLikelyAbsolutePath("relative/path"), false);
  });

  it("blocks wrapped_phase and coherence auxiliary layers from QGIS deformation export", () => {
    const phaseLayer = makeLocalBurstLayer({ layerKind: "wrapped_phase" });
    const cohLayer = makeLocalBurstLayer({ layerKind: "coherence" });
    assert.equal(isNonDeformationAuxiliaryLayer(phaseLayer), true);
    assert.equal(isNonDeformationAuxiliaryLayer(cohLayer), true);
    assert.equal(resolveInsarDeformationTifPath(phaseLayer), null);
    assert.equal(canExportInsarQgisBundle(phaseLayer), false);
    assert.equal(canExportInsarQgisBundle(cohLayer), false);
  });

  it("resolves export dir, symmetric vmax, and deformation kind for MintPy vs local burst", () => {
    const mintpy = makeMintpyLayer({ vabsOverrideMmYr: 55 });
    const burst = makeLocalBurstLayer();

    assert.equal(resolveInsarExportsDir(mintpy), "/data/projects/jakarta/mintpy/exports");
    assert.equal(resolveInsarSymmetricVmax(mintpy), 55);
    assert.equal(resolveInsarDeformationKind(mintpy), "velocity_mm_yr");
    assert.equal(canExportInsarQgisBundle(mintpy), true);

    assert.equal(resolveInsarSymmetricVmax(burst), 18.4);
    assert.equal(resolveInsarDeformationKind(burst), "los_displacement_mm");
    assert.equal(
      resolveInsarCoherenceTifPath(burst),
      "/data/projects/kunming/03_Ifg_Stacks/pair_01/coherence_wgs84.tif",
    );
    assert.equal(canExportInsarQgisBundle(burst), true);
  });

  it("exports local burst LOS + coherence bundle directly via qgisInvoker without MDOW fields", async () => {
    const calls: Array<{ cmd: string; payload: Record<string, unknown> }> = [];
    const mockInvoker: QgisInteropInvoker = async <T,>(
      cmd: string,
      payload: Record<string, unknown>,
    ) => {
      calls.push({ cmd, payload });
      const res: QgisExportResponse = {
        qgz_path: "/data/projects/kunming/exports/proj-kunming.qgz",
        output_dir: "/data/projects/kunming/exports",
        deformation_qml_rel: "styles/los_displacement_mm.qml",
        included_layers: ["los_displacement_mm", "coherence", "reference_point"],
        deformation_v_max: 18.4,
      };
      return res as unknown as T;
    };

    const result = await exportInsarQgisBundle({
      layer: makeLocalBurstLayer(),
      invoker: mockInvoker,
    });

    assert.equal(result.qgz_path, "/data/projects/kunming/exports/proj-kunming.qgz");
    assert.equal(calls.length, 1);
    assert.equal(calls[0].cmd, "export_insar_qgis_project");
    const req = calls[0].payload.request as Record<string, unknown>;
    assert.equal(req.deformation_kind, "los_displacement_mm");
    assert.equal(req.deformation_v_max, 18.4);
    assert.equal(
      req.coherence_tif,
      "/data/projects/kunming/03_Ifg_Stacks/pair_01/coherence_wgs84.tif",
    );
    assert.equal("mdow_hillshade_tif" in req, false);
    assert.deepEqual(req.reference_lat_lon, [25.02, 102.71]);
  });

  it("materializes MintPy velocity GeoTIFF on demand before calling export_insar_qgis_project", async () => {
    const exportedReqs: Array<Record<string, unknown>> = [];
    const invokerCalls: Array<{ cmd: string; payload: Record<string, unknown> }> = [];

    const result = await exportInsarQgisBundle({
      layer: makeMintpyLayer(),
      mintpyExporter: async (request) => {
        exportedReqs.push(request as unknown as Record<string, unknown>);
        return { output_path: "/data/projects/jakarta/mintpy/exports/stack-jakarta_velocity.tif" };
      },
      invoker: async <T,>(cmd: string, payload: Record<string, unknown>) => {
        invokerCalls.push({ cmd, payload });
        const res: QgisExportResponse = {
          qgz_path: "/data/projects/jakarta/mintpy/exports/stack-jakarta.qgz",
          output_dir: "/data/projects/jakarta/mintpy/exports",
          deformation_qml_rel: "styles/velocity_mm_yr.qml",
          included_layers: ["velocity_mm_yr", "reference_point"],
          deformation_v_max: 42.5,
        };
        return res as unknown as T;
      },
    });

    assert.equal(exportedReqs.length, 1);
    assert.equal(exportedReqs[0].format, "geotiff");
    assert.equal(invokerCalls.length, 1);
    const req = invokerCalls[0].payload.request as Record<string, unknown>;
    assert.equal(
      req.deformation_tif,
      "/data/projects/jakarta/mintpy/exports/stack-jakarta_velocity.tif",
    );
    assert.equal(req.deformation_kind, "velocity_mm_yr");
    assert.equal(result.included_layers.length, 2);
  });

  it("passes colormap_id and valid asymmetric bounds when stretchMode is asymmetric", async () => {
    const calls: Array<Record<string, unknown>> = [];
    const mockInvoker: QgisInteropInvoker = async <T,>(
      _cmd: string,
      payload: Record<string, unknown>,
    ) => {
      calls.push(payload.request as Record<string, unknown>);
      const res: QgisExportResponse = {
        package_dir: "/data/projects/kunming/exports/proj_kunming_qgis",
        qgz_path: "/data/projects/kunming/exports/proj_kunming_qgis/proj_kunming.qgz",
        deformation_layer_rel: "layers/los_displacement_mm.tif",
        deformation_qml_rel: "styles/los_displacement_mm.qml",
        deformation_v_min: -50,
        deformation_v_max: 10,
        colormap_id: "vik_r",
        blend_mode: 1,
        included_layers: ["los_displacement_mm"],
      };
      return res as unknown as T;
    };

    await exportInsarQgisBundle({
      layer: makeLocalBurstLayer({
        colormap: "vik_r",
        stretchMode: "asymmetric",
        vminMmYr: -50,
        vmaxMmYr: 10,
      }),
      invoker: mockInvoker,
    });

    assert.equal(calls.length, 1);
    assert.equal(calls[0].colormap_id, "vik_r");
    assert.equal(calls[0].deformation_v_min, -50);
    assert.equal(calls[0].deformation_v_max, 10);

    // Invalid asymmetric bounds (vmin >= vmax) must fall back to symmetric vmax without deformation_v_min.
    await exportInsarQgisBundle({
      layer: makeLocalBurstLayer({
        colormap: "roma",
        stretchMode: "asymmetric",
        vminMmYr: 15,
        vmaxMmYr: 10,
      }),
      invoker: mockInvoker,
    });

    assert.equal(calls.length, 2);
    assert.equal(calls[1].colormap_id, "roma");
    assert.equal("deformation_v_min" in calls[1], false);
    assert.equal(calls[1].deformation_v_max, 18.4);
  });

  it("rejects non-deformation auxiliary layers and relative workspace directories", async () => {
    await assert.rejects(
      () => exportInsarQgisBundle({ layer: makeLocalBurstLayer({ layerKind: "wrapped_phase" }) }),
      /only supported for velocity or LOS displacement/,
    );
    await assert.rejects(
      () => exportInsarQgisBundle({ layer: makeMintpyLayer({ workspaceDir: "relative/ws" }) }),
      /absolute path/,
    );
  });
});
