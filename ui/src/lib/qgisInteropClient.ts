import { isTauriDesktopHost } from "./desktopShellBridge.ts";

export type QgisDeformationKind = "velocity_mm_yr" | "los_displacement_mm";

export interface MdowHillshadeRequest {
  dem_path: string;
  output_dir: string;
  target_wgs84_bbox?: [number, number, number, number];
  max_dim_px?: number;
  target_width?: number;
  target_height?: number;
  z_factor?: number;
  write_geotiff?: boolean;
}

export interface MdowHillshadeResponse {
  png_path: string;
  png_data_url: string;
  geotiff_path: string | null;
  wgs84_bbox: [number, number, number, number];
  width: number;
  height: number;
  azimuths_deg: [number, number, number, number];
  altitude_deg: number;
  z_factor: number;
}

export interface QgisExportRequest {
  project_slug: string;
  project_title?: string;
  output_dir: string;
  deformation_tif: string;
  deformation_kind?: QgisDeformationKind;
  deformation_v_min?: number;
  deformation_v_max?: number;
  colormap_id?: string;
  coherence_tif?: string;
  wrapped_phase_tif?: string | null;
  wrapped_phase_colormap_id?: string | null;
  mdow_hillshade_tif?: string;
  reference_lat_lon?: [number, number];
  reference_point_geojson?: string;
  overwrite?: boolean;
}

export interface QgisExportResponse {
  package_dir: string;
  qgz_path: string;
  deformation_layer_rel: string;
  deformation_qml_rel: string;
  deformation_v_min: number;
  deformation_v_max: number;
  colormap_id: string;
  blend_mode: number;
  included_layers: string[];
}

export type QgisInteropInvoker = <T>(
  command: string,
  args?: Record<string, unknown>,
) => Promise<T>;

async function defaultDesktopInvoke<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

export async function generateMdowHillshade(
  request: MdowHillshadeRequest,
  invoker?: QgisInteropInvoker,
): Promise<MdowHillshadeResponse> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("MDOW hillshade generation requires the desktop application host.");
  }
  const run = invoker ?? defaultDesktopInvoke;
  return run<MdowHillshadeResponse>("generate_mdow_hillshade", { request });
}

export async function exportInsarQgisProject(
  request: QgisExportRequest,
  invoker?: QgisInteropInvoker,
): Promise<QgisExportResponse> {
  if (!invoker && !isTauriDesktopHost()) {
    throw new Error("QGIS project export requires the desktop application host.");
  }
  const run = invoker ?? defaultDesktopInvoke;
  return run<QgisExportResponse>("export_insar_qgis_project", { request });
}
