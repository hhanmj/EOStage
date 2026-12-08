import assert from "node:assert/strict";
import test from "node:test";
import { attributionLinksForText, uniqueAttributionLinks } from "./mapAttribution.ts";

test("active basemap, label, and terrain credits resolve to official HTTPS providers", () => {
  assert.deepEqual(attributionLinksForText("Esri, HERE, Garmin, © OpenStreetMap contributors"), [
    { label: "© OpenStreetMap", url: "https://www.openstreetmap.org/copyright" },
    { label: "© Esri", url: "https://www.esri.com/" },
    { label: "© HERE", url: "https://www.here.com/" },
    { label: "© Garmin", url: "https://www.garmin.com/" },
  ]);
  assert.deepEqual(attributionLinksForText("© 天地图"), [
    { label: "© 天地图", url: "https://lbs.tianditu.gov.cn/" },
  ]);
  assert.deepEqual(attributionLinksForText("AWS Terrain Tiles"), [
    { label: "© AWS Terrain", url: "https://registry.opendata.aws/terrain-tiles/" },
  ]);
});

test("attribution links are deduplicated and unknown custom credits remain unlinked", () => {
  assert.deepEqual(uniqueAttributionLinks(["© Esri", "Esri, HERE, Garmin", "Private preview"]), [
    { label: "© Esri", url: "https://www.esri.com/" },
    { label: "© HERE", url: "https://www.here.com/" },
    { label: "© Garmin", url: "https://www.garmin.com/" },
  ]);
  assert.deepEqual(attributionLinksForText("Private preview"), []);
  for (const link of uniqueAttributionLinks(["© CARTO", "© OpenTopoMap", "© Google", "© 高德地图"])) {
    assert.equal(new URL(link.url).protocol, "https:");
  }
});
