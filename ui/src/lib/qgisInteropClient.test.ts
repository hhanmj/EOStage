import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  exportInsarQgisProject,
  generateMdowHillshade,
  type MdowHillshadeResponse,
  type QgisExportResponse,
} from "./qgisInteropClient.ts";

describe("qgisInteropClient", () => {
  it("invokes generate_mdow_hillshade with typed request payload", async () => {
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockResponse: MdowHillshadeResponse = {
      png_path: "/proj/.eostage/mdow_hillshade_3857.png",
      png_data_url: "data:image/png;base64,iVBORw0KGgo=",
      geotiff_path: "/proj/.eostage/mdow_hillshade.tif",
      wgs84_bbox: [117.1, 31.7, 117.4, 32.0],
      width: 512,
      height: 512,
      azimuths_deg: [225, 270, 315, 360],
      altitude_deg: 35,
      z_factor: 1.5,
    };

    const res = await generateMdowHillshade(
      {
        dem_path: "/proj/01_DEM/copernicus_dem.tif",
        output_dir: "/proj/.eostage",
        target_wgs84_bbox: [117.1, 31.7, 117.4, 32.0],
        max_dim_px: 1024,
        target_width: 512,
        target_height: 512,
        z_factor: 1.5,
        write_geotiff: true,
      },
      async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
        captured.push({ command, args });
        return mockResponse as T;
      },
    );

    assert.equal(captured.length, 1);
    assert.equal(captured[0]?.command, "generate_mdow_hillshade");
    assert.deepEqual(captured[0]?.args, {
      request: {
        dem_path: "/proj/01_DEM/copernicus_dem.tif",
        output_dir: "/proj/.eostage",
        target_wgs84_bbox: [117.1, 31.7, 117.4, 32.0],
        max_dim_px: 1024,
        target_width: 512,
        target_height: 512,
        z_factor: 1.5,
        write_geotiff: true,
      },
    });
    assert.equal(res.altitude_deg, 35);
    assert.deepEqual(res.azimuths_deg, [225, 270, 315, 360]);
  });

  it("invokes export_insar_qgis_project with typed request payload", async () => {
    const captured: Array<{ command: string; args: Record<string, unknown> | undefined }> = [];
    const mockResponse: QgisExportResponse = {
      package_dir: "/proj/exports/hefei_qgis",
      qgz_path: "/proj/exports/hefei_qgis/hefei.qgz",
      deformation_layer_rel: "./layers/velocity_mm_yr.tif",
      deformation_qml_rel: "./layers/velocity_mm_yr.qml",
      deformation_v_min: -28.5,
      deformation_v_max: 28.5,
      colormap_id: "roma",
      blend_mode: 6,
      included_layers: [
        "./layers/reference_point.geojson",
        "./layers/velocity_mm_yr.tif",
        "./layers/coherence.tif",
        "./layers/mdow_hillshade.tif",
      ],
    };

    const res = await exportInsarQgisProject(
      {
        project_slug: "hefei",
        project_title: "Hefei Subsidence 2026",
        output_dir: "/proj/exports",
        deformation_tif: "/proj/04_MintPy/velocity.tif",
        deformation_kind: "velocity_mm_yr",
        coherence_tif: "/proj/04_MintPy/coherence.tif",
        mdow_hillshade_tif: "/proj/.eostage/mdow_hillshade.tif",
        reference_lat_lon: [31.82, 117.22],
      },
      async <T>(command: string, args?: Record<string, unknown>): Promise<T> => {
        captured.push({ command, args });
        return mockResponse as T;
      },
    );

    assert.equal(captured.length, 1);
    assert.equal(captured[0]?.command, "export_insar_qgis_project");
    assert.equal(res.blend_mode, 6);
    assert.equal(res.deformation_layer_rel, "./layers/velocity_mm_yr.tif");
    assert.equal(res.included_layers.length, 4);
  });

  it("rejects when invoked outside Tauri desktop host without custom invoker", async () => {
    await assert.rejects(
      () =>
        generateMdowHillshade({
          dem_path: "/proj/dem.tif",
          output_dir: "/proj/out",
        }),
      /desktop application host/i,
    );
    await assert.rejects(
      () =>
        exportInsarQgisProject({
          project_slug: "demo",
          output_dir: "/proj/out",
          deformation_tif: "/proj/vel.tif",
        }),
      /desktop application host/i,
    );
  });
});
