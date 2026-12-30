import { getCurrentLocale } from "../i18n/index.ts";
import type { Bbox, Json, SceneRow } from "./bridge.ts";
import { localizedSourceDisplayName } from "./dataSourceCatalogLogic.ts";
import { getDataSourceFilterSpec } from "./dataSourceFilterContract.ts";

function formatLicsarProductTypeLabel(rawType: string): string {
  const locale = getCurrentLocale();
  const up = rawType.trim().toUpperCase();
  if (up === "GEOCODED_COHERENCE_GEOTIFF") {
    return locale === "en" ? "Coherence" : locale === "ja" ? "コヒーレンス" : "相干图";
  }
  if (up === "GEOCODED_UNW_GEOTIFF") {
    return locale === "en" ? "Unwrapped" : locale === "ja" ? "アンラップ位相" : "解缠相位";
  }
  if (up === "GEOCODED_WRAPPED_PHA_GEOTIFF") {
    return locale === "en" ? "Wrapped Phase" : locale === "ja" ? "ラップ位相" : "缠绕相位";
  }
  if (up === "GEOCODED_HGT_GEOTIFF") {
    return "DEM";
  }
  return rawType;
}

export function bboxToGeoJsonPolygon(b: Bbox): Json {
  return {
    type: "Polygon",
    coordinates: [
      [
        [b.west, b.south],
        [b.east, b.south],
        [b.east, b.north],
        [b.west, b.north],
        [b.west, b.south],
      ],
    ],
  };
}

export function mapOpenGeodataResponseToScenes(
  resourceId: string,
  res: any,
  fallbackBbox: Bbox,
  fallbackDate: string,
): SceneRow[] {
  const displayTitle = localizedSourceDisplayName(resourceId, getCurrentLocale());
  const isNonTemporal =
    resourceId === "geodesy.gem.active-faults.v1" ||
    getDataSourceFilterSpec(resourceId).timeMode === "none";
  const effectiveFallbackDate = isNonTemporal ? "" : fallbackDate;
  const rawItems: any[] = Array.isArray(res?.items) ? res.items : [];
  if (rawItems.length > 0) {
    return rawItems.map((item: any, idx: number) => {
      const rawItemId = String(
        item.id || item.code || item.frame_id || item.title || `${resourceId}_${idx + 1}`,
      );
      const itemCol = typeof item.collection === "string" ? item.collection.trim() : "";
      const itemLayer = typeof item.layer === "string" ? item.layer.trim() : "";
      const idStr =
        (resourceId === "science.opera.rtc-s1.v1" ||
          resourceId === "science.mpc.sentinel-1-rtc.v1") &&
        (itemLayer || itemCol)
          ? `${itemLayer || itemCol}::${rawItemId}`
          : resourceId.startsWith("science.isro.") && itemCol
            ? `${itemCol}::${rawItemId}`
            : rawItemId;
      let itemBbox: Bbox = fallbackBbox;
      if (Array.isArray(item.bbox) && item.bbox.length >= 4) {
        const w = Number(item.bbox[0]);
        const s = Number(item.bbox[1]);
        const e = Number(item.bbox[2]);
        const n = Number(item.bbox[3]);
        if (Number.isFinite(w) && Number.isFinite(s) && Number.isFinite(e) && Number.isFinite(n)) {
          itemBbox = { west: w, south: s, east: e, north: n };
        }
      } else if (typeof item.lon === "number" && typeof item.lat === "number") {
        const d = 0.15;
        itemBbox = {
          west: item.lon - d,
          south: item.lat - d,
          east: item.lon + d,
          north: item.lat + d,
        };
      }
      const geom: Json =
        item.geometry && typeof item.geometry === "object"
          ? (item.geometry as Json)
          : bboxToGeoJsonPolygon(itemBbox);
      const dtStr = String(item.datetime || item.end_date || effectiveFallbackDate || "");
      const rawThumb = String(
        item.preview_data_url ||
          (idx === 0 && typeof res?.preview_data_url === "string" ? res.preview_data_url : "") ||
          item.thumbnail_url ||
          item.preview_url ||
          item.browse_url ||
          "",
      ).trim();
      const assets: SceneRow["assets"] = rawThumb
        ? [
            {
              role: "thumbnail",
              url: rawThumb,
              file_name: `${idStr}.png`,
              media_type: rawThumb.startsWith("data:image/jpeg") ? "image/jpeg" : "image/png",
              size_bytes: null,
            },
          ]
        : [];
      return {
        product_key: idStr,
        product_id: idStr,
        provider: String(res?.provider || res?.collection || displayTitle),
        dataset: resourceId,
        file_name: String(item.title || idStr),
        scene_id: idStr,
        platform: String(item.platform || displayTitle),
        product_type: (() => {
          const rawProductType = String(
            item.product_type ||
              item.science_level ||
              item.asset_key ||
              (typeof item.magnitude === "number" ? `Mw ${item.magnitude.toFixed(1)}` : ""),
          );
          return resourceId === "science.comet.licsar.v1" && rawProductType
            ? formatLicsarProductTypeLabel(rawProductType)
            : rawProductType;
        })(),
        beam_mode: String(item.beam_mode || item.science_level || ""),
        polarization: String(item.polarization || ""),
        acquisition_datetime: dtStr,
        absolute_orbit: null,
        relative_orbit:
          typeof item.relative_orbit === "number"
            ? item.relative_orbit
            : typeof item.track === "number"
              ? item.track
              : null,
        path: typeof item.path === "number" ? item.path : null,
        frame: typeof item.frame === "number" ? item.frame : null,
        file_size_remote: (() => {
          const candidates = [
            item.file_size_bytes,
            item.size_bytes,
            item.file_size_remote,
            item.file_size,
          ];
          for (const candidate of candidates) {
            if (typeof candidate === "number" && Number.isFinite(candidate) && candidate >= 0) {
              return candidate;
            }
          }
          return null;
        })(),
        orbit_direction: (() => {
          const explicit = String(item.flight_direction || item.orbit_direction || "")
            .trim()
            .toUpperCase();
          if (explicit === "ASCENDING" || explicit === "ASC") return "ASCENDING";
          if (explicit === "DESCENDING" || explicit === "DESC") return "DESCENDING";
          const upperId = idStr.toUpperCase();
          if (upperId.startsWith("NISAR_")) {
            const parts = upperId.split("_");
            if (parts[6] === "D") return "DESCENDING";
            if (parts[6] === "A") return "ASCENDING";
          }
          if (upperId.startsWith("S1-GUNW-D-")) return "DESCENDING";
          if (upperId.startsWith("S1-GUNW-A-")) return "ASCENDING";
          if (upperId.startsWith("LICSAR_")) {
            const frame = upperId.slice("LICSAR_".length);
            if (/^\d{1,3}D_/.test(frame)) return "DESCENDING";
            if (/^\d{1,3}A_/.test(frame)) return "ASCENDING";
          }
          return "";
        })(),
        footprint_bbox: itemBbox,
        footprint_geojson: geom,
        has_url: item?.downloadable !== false,
        download_url: String(
          item.download_url ||
            item.signed_href ||
            item.href ||
            item.tenv3_url ||
            item.network_png_url ||
            item.preview_url ||
            res?.downloaded_file ||
            res?.downloaded_path ||
            res?.output_path ||
            "",
        ),
        assets,
        native_metadata: {
          ...(item && typeof item === "object" ? item : {}),
          already_downloaded: Boolean(item?.already_downloaded),
          local_file_path: typeof item?.local_file_path === "string" ? item?.local_file_path : null,
          preview_url: rawThumb || null,
        },
      };
    });
  }
  if (
    resourceId === "science.aria.s1-gunw.v1" ||
    resourceId === "science.opera.disp-s1.v1" ||
    resourceId === "science.opera.rtc-s1.v1" ||
    resourceId === "science.mpc.sentinel-1-rtc.v1" ||
    resourceId === "science.comet.licsar.v1" ||
    resourceId === "event.usgs.earthquake.v1" ||
    resourceId === "geodesy.gem.active-faults.v1" ||
    resourceId === "science.nasa.black-marble.v1" ||
    resourceId === "science.nasa.emit.l2a.v1" ||
    resourceId === "science.nasa.ecostress.l2t.v1" ||
    resourceId === "science.dlr.enmap.l2a.v1" ||
    resourceId === "science.swot.l2-hr.hydrology.v1" ||
    resourceId.startsWith("science.isro.") ||
    resourceId.startsWith("science.gee.") ||
    Array.isArray(res?.items)
  ) {
    return [];
  }
  const safeBaseId = resourceId.replace(/[^a-zA-Z0-9_-]/g, "_");
  const singleId = String(
    res?.file_name ||
      res?.collection ||
      (effectiveFallbackDate ? `${safeBaseId}_${effectiveFallbackDate}` : safeBaseId),
  );
  const singleThumb = typeof res?.preview_data_url === "string" ? res.preview_data_url.trim() : "";
  return [
    {
      product_key: singleId,
      product_id: singleId,
      provider: String(res?.provider || displayTitle),
      dataset: resourceId,
      file_name: singleId,
      scene_id: singleId,
      platform: displayTitle,
      product_type: String(res?.analysis_center || res?.export_format || ""),
      beam_mode: "",
      polarization: "",
      acquisition_datetime: String(res?.date || effectiveFallbackDate || ""),
      absolute_orbit: null,
      relative_orbit: null,
      path: null,
      frame: null,
      orbit_direction: "",
      footprint_bbox: fallbackBbox,
      footprint_geojson: bboxToGeoJsonPolygon(fallbackBbox),
      has_url: true,
      download_url: String(
        res?.downloaded_file ||
          res?.downloaded_path ||
          res?.output_path ||
          res?.pmtiles_path ||
          res?.mbtiles_path ||
          res?.exported_mosaic_path ||
          res?.mosaic_geotiff_path ||
          res?.mosaic_vrt_path ||
          "",
      ),
      assets: singleThumb
        ? [
            {
              role: "thumbnail",
              url: singleThumb,
              file_name: `${singleId}.png`,
              media_type: "image/png",
              size_bytes: null,
            },
          ]
        : [],
      native_metadata: {
        preview_url: singleThumb || null,
      },
    },
  ];
}
