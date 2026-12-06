import type { Bbox, SceneRow } from "../../shell/api/types.ts";
import { thumbnailUrlFor } from "../../shell/api/thumbnailLogic.ts";
import type { StageAnnotation } from "./spatialGlobeBus.ts";

export type LocalizedStageAnnotation = StageAnnotation & {
  titleEn?: string;
  titleJa?: string;
  detailEn?: string;
  detailJa?: string;
};

export type StageScenario = {
  id: string;
  titleZh: string;
  titleEn: string;
  titleJa: string;
  subtitleZh: string;
  subtitleEn: string;
  subtitleJa: string;
  bbox: Bbox;
  center: [number, number];
  zoom: number;
  pitch: number;
  bearing: number;
  annotations: LocalizedStageAnnotation[];
};

export function getLocalizedScenarioAnnotations(
  scenario: StageScenario,
  locale: string,
): StageAnnotation[] {
  return scenario.annotations.map((ann) => ({
    id: ann.id,
    lng: ann.lng,
    lat: ann.lat,
    category: ann.category,
    title:
      locale === "en"
        ? (ann.titleEn ?? ann.title)
        : locale === "ja"
          ? (ann.titleJa ?? ann.titleEn ?? ann.title)
          : ann.title,
    detail:
      locale === "en"
        ? (ann.detailEn ?? ann.detail)
        : locale === "ja"
          ? (ann.detailJa ?? ann.detailEn ?? ann.detail)
          : ann.detail,
  }));
}

export const STAGE_SCENARIOS: readonly StageScenario[] = [
  {
    id: "diexi",
    titleZh: "四川茂县叠溪峡谷", // i18n-exempt: trilingual scenario catalog
    titleEn: "Diexi Gorge, Sichuan",
    titleJa: "四川省茂県畳渓峡谷", // i18n-exempt: trilingual scenario catalog
    subtitleZh: "高山峡谷滑坡变形区 · 深切河谷斜坡典型地貌", // i18n-exempt: trilingual scenario catalog
    subtitleEn: "Alpine canyon landslide zone · Steep incised river valley slopes",
    subtitleJa: "高山峡谷地すべり帯・深い河谷急斜面の典型地形", // i18n-exempt: trilingual scenario catalog
    bbox: { west: 103.56, south: 32.0, east: 103.82, north: 32.16, crs: "EPSG:4326" },
    center: [103.68, 32.07],
    zoom: 11.4,
    pitch: 58,
    bearing: -24,
    annotations: [
      {
        id: "scn-diexi-1",
        lng: 103.694,
        lat: 32.044,
        title: "新磨村滑坡体参考区", // i18n-exempt: trilingual scenario catalog
        titleEn: "Xinmo Landslide Site",
        titleJa: "新磨村地すべり参考区", // i18n-exempt: trilingual scenario catalog
        detail: "高山峡谷高位垮塌与斜坡形变热点", // i18n-exempt: trilingual scenario catalog
        detailEn: "High-relief alpine slope collapse & deformation hotspot",
        detailJa: "高山急斜面の崩壊・変形ホットスポット", // i18n-exempt: trilingual scenario catalog
        category: "hazard",
      },
      {
        id: "scn-diexi-2",
        lng: 103.671,
        lat: 32.074,
        title: "叠溪堰塞湖谷地", // i18n-exempt: trilingual scenario catalog
        titleEn: "Diexi Barrier Lake Valley",
        titleJa: "畳渓堰止湖渓谷", // i18n-exempt: trilingual scenario catalog
        detail: "岷江深切河谷侧视 SAR 易受叠掩影响", // i18n-exempt: trilingual scenario catalog
        detailEn: "Deep Minjiang canyon slopes prone to side-looking SAR layover",
        detailJa: "岷江の深い峡谷斜面では SAR レイオーバーに注意が必要", // i18n-exempt: trilingual scenario catalog
        category: "hotspot",
      },
    ],
  },
  {
    id: "luding",
    titleZh: "四川泸定海螺沟震区", // i18n-exempt: trilingual scenario catalog
    titleEn: "Luding Seismic Zone, Sichuan",
    titleJa: "四川省瀘定地震域", // i18n-exempt: trilingual scenario catalog
    subtitleZh: "鲜水河断裂带 · Ms 6.8 同震滑坡与高山冰川峡谷", // i18n-exempt: trilingual scenario catalog
    subtitleEn: "Xianshuihe Fault · Ms 6.8 coseismic landslides & glacier valleys",
    subtitleJa: "鮮水河断層帯・Ms 6.8 地震に伴う斜面崩壊と氷河峡谷", // i18n-exempt: trilingual scenario catalog
    bbox: { west: 102.05, south: 29.55, east: 102.28, north: 29.75, crs: "EPSG:4326" },
    center: [102.16, 29.64],
    zoom: 11.2,
    pitch: 60,
    bearing: 28,
    annotations: [
      {
        id: "scn-luding-1",
        lng: 102.08,
        lat: 29.59,
        title: "海螺沟—磨西断裂参考点", // i18n-exempt: trilingual scenario catalog
        titleEn: "Hailuogou–Moxi Fault Ref",
        titleJa: "海螺溝・磨西断層参照点", // i18n-exempt: trilingual scenario catalog
        detail: "高山大落差区，适合升/降轨联合消畸变", // i18n-exempt: trilingual scenario catalog
        detailEn: "Extreme alpine relief; combines ascending & descending SAR tracks",
        detailJa: "大きな標高差があり昇交・降交軌道の併用が有効", // i18n-exempt: trilingual scenario catalog
        category: "epicenter",
      },
      {
        id: "scn-luding-2",
        lng: 102.21,
        lat: 29.66,
        title: "大渡河东岸坡体", // i18n-exempt: trilingual scenario catalog
        titleEn: "Dadu River East Slope",
        titleJa: "大渡河東岸斜面", // i18n-exempt: trilingual scenario catalog
        detail: "两岸陡坡呈相反朝向，对比升降轨优势明显", // i18n-exempt: trilingual scenario catalog
        detailEn: "Opposing canyon walls highlight ascending vs descending SAR trade-offs",
        detailJa: "対向する急斜面で昇交・降交軌道の差が顕著", // i18n-exempt: trilingual scenario catalog
        category: "hazard",
      },
    ],
  },
  {
    id: "three_gorges",
    titleZh: "三峡库区巴东滑坡群", // i18n-exempt: trilingual scenario catalog
    titleEn: "Badong Landslides, Three Gorges",
    titleJa: "三峡ダム巴東地すべり群", // i18n-exempt: trilingual scenario catalog
    subtitleZh: "库水位周期波动带 · InSAR 岸坡稳定性高频观测场", // i18n-exempt: trilingual scenario catalog
    subtitleEn: "Reservoir water-level fluctuation zone · Frequent InSAR slope monitoring",
    subtitleJa: "貯水位変動帯・InSAR 斜面安定性の高頻度観測フィールド", // i18n-exempt: trilingual scenario catalog
    bbox: { west: 110.24, south: 30.98, east: 110.48, north: 31.12, crs: "EPSG:4326" },
    center: [110.35, 31.045],
    zoom: 12.1,
    pitch: 56,
    bearing: -42,
    annotations: [
      {
        id: "scn-badong-1",
        lng: 110.33,
        lat: 31.042,
        title: "黄土坡滑坡观测带", // i18n-exempt: trilingual scenario catalog
        titleEn: "Huangtupo Landslide Zone",
        titleJa: "黄土坡地すべり観測帯", // i18n-exempt: trilingual scenario catalog
        detail: "长江南北岸典型库岸滑坡监测窗口", // i18n-exempt: trilingual scenario catalog
        detailEn: "Classic Yangtze reservoir-bank slope monitoring window",
        detailJa: "長江両岸の典型的な貯水池斜面モニタリング地点", // i18n-exempt: trilingual scenario catalog
        category: "hazard",
      },
    ],
  },
  {
    id: "maduo",
    titleZh: "青海玛多东昆仑断裂", // i18n-exempt: trilingual scenario catalog
    titleEn: "Maduo Fault, Qinghai",
    titleJa: "青海省瑪多断層", // i18n-exempt: trilingual scenario catalog
    subtitleZh: "青藏高原高寒断裂 · Ms 7.4 地表破裂同震干涉带", // i18n-exempt: trilingual scenario catalog
    subtitleEn: "Tibetan Plateau strike-slip fault · Ms 7.4 surface rupture zone",
    subtitleJa: "チベット高原断層・Ms 7.4 地表地震断層の干渉観測帯", // i18n-exempt: trilingual scenario catalog
    bbox: { west: 98.1, south: 34.45, east: 98.55, north: 34.78, crs: "EPSG:4326" },
    center: [98.32, 34.62],
    zoom: 10.6,
    pitch: 48,
    bearing: 12,
    annotations: [
      {
        id: "scn-maduo-1",
        lng: 98.34,
        lat: 34.61,
        title: "黄河乡地表破裂带", // i18n-exempt: trilingual scenario catalog
        titleEn: "Huanghe Surface Rupture",
        titleJa: "黄河郷地表断層帯", // i18n-exempt: trilingual scenario catalog
        detail: "高原宽谷开阔区，NISAR / Sentinel-1 同震视野优良", // i18n-exempt: trilingual scenario catalog
        detailEn: "Broad plateau valley with clean NISAR / Sentinel-1 coherence",
        detailJa: "高原の広谷で NISAR / Sentinel-1 の干渉条件が良好", // i18n-exempt: trilingual scenario catalog
        category: "epicenter",
      },
    ],
  },
  {
    id: "everest",
    titleZh: "喜马拉雅珠峰冰川", // i18n-exempt: trilingual scenario catalog
    titleEn: "Mt. Everest & Khumbu",
    titleJa: "エベレスト・クンブ氷河", // i18n-exempt: trilingual scenario catalog
    subtitleZh: "极端高差地形 · 雷达阴影/叠掩与光学冰雪检验场", // i18n-exempt: trilingual scenario catalog
    subtitleEn: "Extreme alpine relief · SAR shadow/layover & optical snow benchmark",
    subtitleJa: "極端な標高差・SAR シャドウ/レイオーバーと雪氷光学検証場", // i18n-exempt: trilingual scenario catalog
    bbox: { west: 86.78, south: 27.88, east: 87.08, north: 28.12, crs: "EPSG:4326" },
    center: [86.925, 27.988],
    zoom: 11.6,
    pitch: 64,
    bearing: -15,
    annotations: [
      {
        id: "scn-everest-1",
        lng: 86.925,
        lat: 27.988,
        title: "珠穆朗玛峰峰顶 (8848 m)", // i18n-exempt: trilingual scenario catalog
        titleEn: "Mt. Everest Summit (8848 m)",
        titleJa: "エベレスト山頂 (8848 m)", // i18n-exempt: trilingual scenario catalog
        detail: "极端斜坡地形可直观验证 3D 地形贴合渲染", // i18n-exempt: trilingual scenario catalog
        detailEn: "Extreme vertical relief benchmarks 3D terrain-draped rendering",
        detailJa: "急峻な地形で 3D 地形ドレープ描画を確認可能", // i18n-exempt: trilingual scenario catalog
        category: "info",
      },
    ],
  },
  {
    id: "global_overview",
    titleZh: "全球星历俯瞰", // i18n-exempt: trilingual scenario catalog
    titleEn: "Global Orbit Overview",
    titleJa: "グローバル軌道俯瞰", // i18n-exempt: trilingual scenario catalog
    subtitleZh: "太阳同步遥感星座 · 全球实时轨迹与过境观测态势", // i18n-exempt: trilingual scenario catalog
    subtitleEn: "Sun-synchronous EO constellation · Live orbital tracks & overpasses",
    subtitleJa: "太陽同期観測コンステレーション・リアルタイム軌道と通過予測", // i18n-exempt: trilingual scenario catalog
    bbox: { west: 85.0, south: 15.0, east: 125.0, north: 45.0, crs: "EPSG:4326" },
    center: [104.5, 30.5],
    zoom: 2.35,
    pitch: 12,
    bearing: 0,
    annotations: [],
  },
];

export function bboxFromGeometryOrScene(scene: Partial<SceneRow>): [number, number, number, number] | null {
  const b = scene.footprint_bbox;
  if (
    b &&
    Number.isFinite(b.west) &&
    Number.isFinite(b.south) &&
    Number.isFinite(b.east) &&
    Number.isFinite(b.north) &&
    b.west < b.east &&
    b.south < b.north
  ) {
    return [b.west, b.south, b.east, b.north];
  }
  const geom = scene.render_geometry ?? scene.footprint_geojson;
  if (!geom || typeof geom !== "object") return null;
  const coords = (geom as { coordinates?: unknown }).coordinates;
  if (!Array.isArray(coords)) return null;
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  const walk = (node: unknown): void => {
    if (!Array.isArray(node)) return;
    if (
      node.length >= 2 &&
      typeof node[0] === "number" &&
      typeof node[1] === "number" &&
      Number.isFinite(node[0]) &&
      Number.isFinite(node[1])
    ) {
      if (node[0] < west) west = node[0];
      if (node[0] > east) east = node[0];
      if (node[1] < south) south = node[1];
      if (node[1] > north) north = node[1];
      return;
    }
    for (const child of node) walk(child);
  };
  walk(coords);
  if (Number.isFinite(west) && west < east && south < north) {
    return [west, south, east, north];
  }
  return null;
}

export function sceneRowToGeoJsonFeature(
  scene: SceneRow,
  selected: boolean,
): GeoJSON.Feature | null {
  const geom = scene.render_geometry ?? scene.footprint_geojson;
  if (geom && typeof geom === "object" && typeof (geom as { type?: unknown }).type === "string") {
    const gType = String((geom as { type: string }).type);
    if (gType === "Polygon" || gType === "MultiPolygon") {
      return {
        type: "Feature",
        properties: {
          scene_id: scene.scene_id,
          platform: scene.platform,
          orbit_direction: scene.orbit_direction,
          acquisition_datetime: scene.acquisition_datetime,
          selected: selected ? 1 : 0,
        },
        geometry: geom as unknown as GeoJSON.Polygon | GeoJSON.MultiPolygon,
      };
    }
  }
  const b = bboxFromGeometryOrScene(scene);
  if (!b) return null;
  const [w, s, e, n] = b;
  return {
    type: "Feature",
    properties: {
      scene_id: scene.scene_id,
      platform: scene.platform,
      orbit_direction: scene.orbit_direction,
      acquisition_datetime: scene.acquisition_datetime,
      selected: selected ? 1 : 0,
    },
    geometry: {
      type: "Polygon",
      coordinates: [[[w, s], [e, s], [e, n], [w, n], [w, s]]],
    },
  };
}

export function extractSceneQuicklookOverlay(
  scene: SceneRow | null | undefined,
): { url: string; coordinates: [[number, number], [number, number], [number, number], [number, number]] } | null {
  if (!scene) return null;
  const url = thumbnailUrlFor(scene);
  if (!url) return null;
  const b = bboxFromGeometryOrScene(scene);
  if (!b) return null;
  const [w, s, e, n] = b;
  return {
    url,
    coordinates: [
      [w, n],
      [e, n],
      [e, s],
      [w, s],
    ],
  };
}
