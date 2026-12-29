import type { ExtraS1EsdBurstInput } from "../shell/api/types.ts";

/**
 * Projects an ASF ESD neighbor item onto the exact Rust `ExtraS1EsdBurstInput`
 * schema (`#[serde(deny_unknown_fields)]`), stripping UI/lookup-only fields
 * such as `direction` and `acquisition_date`.
 */
export function projectExtraS1EsdBurstInput(
  item: ExtraS1EsdBurstInput,
): ExtraS1EsdBurstInput {
  return {
    product_id: item.product_id,
    anchor_source_item_id: item.anchor_source_item_id,
    ...(item.parent_scene_id !== undefined ? { parent_scene_id: item.parent_scene_id } : {}),
    ...(item.platform !== undefined ? { platform: item.platform } : {}),
    ...(item.acquisition_datetime !== undefined ? { acquisition_datetime: item.acquisition_datetime } : {}),
    ...(item.relative_orbit !== undefined ? { relative_orbit: item.relative_orbit } : {}),
    ...(item.pass_direction !== undefined ? { pass_direction: item.pass_direction } : {}),
    ...(item.subswath !== undefined ? { subswath: item.subswath } : {}),
    ...(item.polarization !== undefined ? { polarization: item.polarization } : {}),
    ...(item.relative_burst_id !== undefined ? { relative_burst_id: item.relative_burst_id } : {}),
    ...(item.absolute_burst_id !== undefined ? { absolute_burst_id: item.absolute_burst_id } : {}),
    ...(item.full_burst_id !== undefined ? { full_burst_id: item.full_burst_id } : {}),
    ...(item.burst_index !== undefined ? { burst_index: item.burst_index } : {}),
    tiff_url: item.tiff_url,
    tiff_file_name: item.tiff_file_name,
    tiff_size_bytes: item.tiff_size_bytes,
    xml_url: item.xml_url,
    xml_file_name: item.xml_file_name,
    ...(item.xml_size_bytes !== undefined ? { xml_size_bytes: item.xml_size_bytes } : {}),
    ...(item.footprint_geojson !== undefined ? { footprint_geojson: item.footprint_geojson } : {}),
    ...(item.bbox !== undefined ? { bbox: item.bbox } : {}),
  };
}

export function projectExtraS1EsdBurstInputs(
  items: readonly ExtraS1EsdBurstInput[],
): ExtraS1EsdBurstInput[] {
  return items.map(projectExtraS1EsdBurstInput);
}
