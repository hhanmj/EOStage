import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { translate } from "../../i18n/index.ts";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const readSrc = (rel: string) => fs.readFileSync(path.resolve(__dirname, rel), "utf8");

test("P1-1: MiddleTruncateText, GisLayerManagerPanel, and DownloadTaskRow guard narrow-container tail overflow", () => {
  const middle = readSrc("../../components/ui/MiddleTruncateText.tsx");
  assert.ok(
    middle.includes("inline-flex min-w-0 max-w-full overflow-hidden items-baseline"),
    "MiddleTruncateText root span must include overflow-hidden",
  );
  assert.ok(
    middle.includes("min-w-0 shrink-0 max-w-full truncate whitespace-nowrap"),
    "MiddleTruncateText tail span must clip inside narrow containers",
  );

  const layerPanel = readSrc("../../components/map/GisLayerManagerPanel.tsx");
  assert.ok(
    layerPanel.includes("flex min-w-0 w-full overflow-hidden items-baseline"),
    "GisLayerManagerPanel title span must include overflow-hidden",
  );
  assert.ok(
    layerPanel.includes("min-w-0 shrink-0 max-w-full truncate whitespace-nowrap"),
    "GisLayerManagerPanel titleTail must include max-w-full truncate",
  );

  const downloadRow = readSrc("../../components/desktop/DownloadTaskRow.tsx");
  assert.ok(
    downloadRow.includes("font-mono text-xs flex-1 min-w-0 max-w-full overflow-hidden text-sp-text"),
    "DownloadTaskRow sub-scene MiddleTruncateText must constrain overflow",
  );
});

test("P1-2: WorkbenchMap handleSetGisLayerAsAoi extracts real Polygon/MultiPolygon before bbox fallback", () => {
  const map = readSrc("../../components/WorkbenchMap.tsx");
  assert.ok(
    map.includes("export function extractPolygonGeometryFromGeoJson("),
    "WorkbenchMap should expose extractPolygonGeometryFromGeoJson",
  );
  const fnAt = map.indexOf("const handleSetGisLayerAsAoi = useCallback(");
  assert.ok(fnAt >= 0);
  const slice = map.slice(fnAt, fnAt + 1400);
  const extractAt = slice.indexOf("extractPolygonGeometryFromGeoJson(layer.source.geojson)");
  const rectAt = slice.indexOf("const rectGeometry:");
  assert.ok(extractAt > 0, "handleSetGisLayerAsAoi must extract polygon geometry from layer.source.geojson");
  assert.ok(rectAt > extractAt, "polygon extraction must happen before rectGeometry fallback");
  assert.ok(
    slice.includes("onVectorAoiImported(extracted.geometry, effectiveBbox, layer.title)"),
    "handleSetGisLayerAsAoi must forward extracted polygon geometry to onVectorAoiImported",
  );
});

test("P1-3: ibo_w state lifted across workbenches, googleHybrid disables toggle, and 6 scientific basemaps mapped", () => {
  const desktop = readSrc("../../components/desktop/DesktopWorkbench.tsx");
  assert.ok(
    desktop.includes("const [mapWorldBoundaryEnabled, setMapWorldBoundaryEnabled] = useState<boolean>(false);"),
    "DesktopWorkbench must lift mapWorldBoundaryEnabled state",
  );
  const passMatches = desktop.match(/mapWorldBoundaryEnabled=\{mapWorldBoundaryEnabled\}/g) ?? [];
  assert.ok(
    passMatches.length >= 2,
    "DesktopWorkbench must pass mapWorldBoundaryEnabled to both Agent and Manual workbenches",
  );

  const manual = readSrc("../../components/desktop/ManualWorkbench.tsx");
  assert.ok(manual.includes("worldBoundaryEnabled={mapWorldBoundaryEnabled}"));
  assert.ok(manual.includes("onWorldBoundaryEnabledChange={onMapWorldBoundaryEnabledChange}"));

  const agent = readSrc("../../components/desktop/DesktopAgentWorkbench.tsx");
  assert.ok(agent.includes("worldBoundaryEnabled={mapWorldBoundaryEnabled}"));
  assert.ok(agent.includes("onWorldBoundaryEnabledChange={onMapWorldBoundaryEnabledChange}"));
  for (const key of [
    "arcgisHillshade",
    "arcgisHillshadeDark",
    "arcgisLightGray",
    "arcgisDarkGray",
    "arcgisOcean",
    "eoxBlackMarble",
  ]) {
    assert.ok(agent.includes(`"${key}"`), `normalizeAgentBasemapKey must map ${key}`);
  }

  const map = readSrc("../../components/WorkbenchMap.tsx");
  assert.ok(map.includes("worldBoundaryEnabled={effectiveAnnotations.boundary}"));
  assert.ok(map.includes('disabled={effectiveLayerKey === "googleHybrid"}'));
  assert.ok(map.includes("aria-checked={effectiveAnnotations.boundary}"));
  assert.ok(map.includes('effectivePlaceLabelMode === "off"'));
  for (const entry of [
    'arcgisHillshade: "arcgis_hillshade"',
    'arcgisHillshadeDark: "arcgis_hillshade_dark"',
    'arcgisLightGray: "arcgis_light_gray"',
    'arcgisDarkGray: "arcgis_dark_gray"',
    'arcgisOcean: "arcgis_ocean"',
    'eoxBlackMarble: "eox_black_marble"',
  ]) {
    assert.ok(map.includes(entry), `PROVIDER_TO_XYZ_DOWNLOAD_SOURCE must include ${entry}`);
  }
});

test("P1-4: zero hardcoded Chinese leaks in audited i18n locations across zh-CN, en, and ja", () => {
  const diag = readSrc("../../shell/components/settings/DiagnosticsSettingsSection.tsx");
  assert.ok(diag.includes('t("settings.diagnostics.uploadCompleteStatus"'));

  const palette = readSrc("../../components/desktop/GlobalCommandPalette.tsx");
  assert.ok(!palette.includes('groupLabel: "功能与工作台"'));

  const confirm = readSrc("../../components/desktop/AgentConfirmCard.tsx");
  assert.ok(!confirm.includes("收起已选清单（"));
  assert.ok(!confirm.includes("展开查看已选清单（"));
  assert.ok(!confirm.includes(">已选清单<"));

  const plan = readSrc("../../components/desktop/AgentPlanCard.tsx");
  assert.ok(!plan.includes('aria-label="计划卡"'));
  assert.ok(!plan.includes("已自动执行"));

  const conclusion = readSrc("../../components/desktop/AgentConclusionCard.tsx");
  assert.ok(!conclusion.includes("数据检索记录 #"));
  assert.ok(!conclusion.includes("下载任务记录 #"));

  const composer = readSrc("../../components/desktop/AgentComposer.tsx");
  assert.ok(!composer.includes("aria-label={`预览 ${att.name}`}"));

  const drawer = readSrc("../../components/desktop/InsarAssistantDrawer.tsx");
  assert.ok(drawer.includes('getCurrentLocale() === "zh-CN"'));

  const inversion = readSrc("../../components/desktop/InsarInversionTab.tsx");
  assert.ok(!inversion.includes("缺少 WGS84 坐标以查询过境天气"));

  const desktop = readSrc("../../components/desktop/DesktopWorkbench.tsx");
  assert.ok(!desktop.includes('return "数据下载任务"'));
  assert.ok(!desktop.includes("已切换至 GACOS 大气延迟改正"));
  assert.ok(!desktop.includes("选择数据下载保存目录"));
  assert.ok(!desktop.includes("高程转换已成功完成并写入磁盘"));

  assert.equal(translate("en", "agent.planCard.ariaLabel"), "Plan card");
  assert.equal(translate("ja", "agent.planCard.ariaLabel"), "プランカード");
  assert.equal(translate("en", "panels.hyp3.transitWeatherMissingCoords"), "Missing WGS84 coordinates to query transit weather");
  assert.equal(translate("ja", "panels.hyp3.transitWeatherMissingCoords"), "通過時の天候照会に必要な WGS84 座標がありません");
});

test("P1-5: SAR-only Track/same-frame wording and zero Chinese 足迹 in audited UI files", () => {
  const map = readSrc("../../components/WorkbenchMap.tsx");
  assert.ok(map.includes("export function isSarTrackScene("));
  assert.ok(map.includes('"panels.map.overlappingScenesStack"'));
  assert.ok(map.includes('"panels.map.overlappingScenesList"'));
  assert.ok(map.includes('"panels.map.relativeOrbit"'));

  const confirm = readSrc("../../components/desktop/AgentConfirmCard.tsx");
  assert.ok(confirm.includes("isSarManifestContext(rec, snapshot)"));
  assert.ok(confirm.includes('"agent.confirm.manifestRelativeOrbit"'));

  assert.equal(translate("zh-CN", "panels.insarWorkbench.viewportFootprintMap"), "范围地图");
  assert.ok(!translate("zh-CN", "shell.welcome.cards.mapWorkbench.body").includes("足迹"));
  assert.ok(!translate("zh-CN", "shell.welcome.cards.mapWorkbench.chip2").includes("足迹"));

  for (const rel of [
    "../../components/NisarSubsetWorkspace.tsx",
    "../../components/desktop/NisarMultiLevelSubsetModal.tsx",
    "../../lib/manualWorkbenchLocale.ts",
  ]) {
    assert.ok(!readSrc(rel).includes("足迹"), `${rel} must not contain disallowed term 足迹`);
  }
});

test("P2-1 & P2-2: ACP vector load failure sets error without empty ghost layer; decision_axes & DEM_DATASET_SPECS hardened", () => {
  const agent = readSrc("../../components/desktop/DesktopAgentWorkbench.tsx");
  assert.ok(
    !agent.includes('data: { type: "FeatureCollection", features: [] }'),
    "DesktopAgentWorkbench must not register empty FeatureCollection ghost layer on vector load failure",
  );
  assert.ok(
    agent.includes('const label = locale === "zh-CN" ? (opt.label_zh || val) : val;'),
    "decision_axes onSelectOption must prefer label_zh only in zh-CN",
  );

  const conditions = readSrc("../../components/desktop/ManualConditionsPanel.tsx");
  assert.ok(
    conditions.includes('geoid: "EGM2008" | "EGM96" | null'),
    "DEM_DATASET_SPECS geoid must use nullable geoid union",
  );
  assert.ok(
    !conditions.includes('geoid: "WGS84"'),
    "DEM_DATASET_SPECS must not store WGS84 as a geoid model",
  );
});
