import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  AUX_PANE_MAX_TABS,
  closeAuxPaneTab,
  isAuxPanelTab,
  makeAuxPanelTabId,
  openAuxPaneTab,
  resolvePanelOpen,
  resolvePanelTab,
  touchAuxPaneTab,
  type McpAuxPaneDescriptor,
} from "./agentPanelLogic.ts";

describe("agentPanelLogic aux_pane", () => {
  it("opens panel on aux-pane intent and recognizes aux:* tab ids", () => {
    assert.equal(
      resolvePanelOpen({ requested: false, viewportWidth: 1440, openIntent: "aux-pane" }),
      true,
    );
    const auxId = makeAuxPanelTabId("eo-sar", "ui://eo-sar/coherence");
    assert.equal(isAuxPanelTab(auxId), true);
    assert.equal(resolvePanelTab(auxId), auxId);
    assert.equal(isAuxPanelTab("map"), false);
    assert.equal(isAuxPanelTab("aux:"), false);
  });

  it("enforces max 4 aux_pane tabs with LRU eviction", () => {
    let tabs: McpAuxPaneDescriptor[] = [];
    for (let i = 1; i <= AUX_PANE_MAX_TABS; i += 1) {
      tabs = openAuxPaneTab(
        tabs,
        {
          id: makeAuxPanelTabId("conn", `ui://conn/app-${i}`),
          connectorId: "conn",
          resourceUri: `ui://conn/app-${i}`,
          title: `App ${i}`,
        },
        i * 1000,
      );
    }
    assert.equal(tabs.length, 4);

    // Touch app-1 so app-2 becomes the least-recently-used tab
    tabs = touchAuxPaneTab(tabs, makeAuxPanelTabId("conn", "ui://conn/app-1"), 5000);

    // Opening app-5 should evict app-2 (oldest lastAccessedAt = 2000)
    tabs = openAuxPaneTab(
      tabs,
      {
        id: makeAuxPanelTabId("conn", "ui://conn/app-5"),
        connectorId: "conn",
        resourceUri: "ui://conn/app-5",
        title: "App 5",
      },
      6000,
    );
    assert.equal(tabs.length, 4);
    const ids = tabs.map((t) => t.resourceUri);
    assert.equal(ids.includes("ui://conn/app-2"), false);
    assert.equal(ids.includes("ui://conn/app-1"), true);
    assert.equal(ids.includes("ui://conn/app-5"), true);
  });

  it("closes active aux_pane tab and falls back to most recent remaining or map", () => {
    const id1 = makeAuxPanelTabId("c", "ui://c/one");
    const id2 = makeAuxPanelTabId("c", "ui://c/two");
    let tabs = openAuxPaneTab(
      [],
      { id: id1, connectorId: "c", resourceUri: "ui://c/one", title: "One" },
      1000,
    );
    tabs = openAuxPaneTab(
      tabs,
      { id: id2, connectorId: "c", resourceUri: "ui://c/two", title: "Two" },
      2000,
    );

    const afterCloseActive = closeAuxPaneTab(tabs, id2, id2);
    assert.equal(afterCloseActive.tabs.length, 1);
    assert.equal(afterCloseActive.nextTab, id1);

    const afterCloseLast = closeAuxPaneTab(afterCloseActive.tabs, id1, id1);
    assert.equal(afterCloseLast.tabs.length, 0);
    assert.equal(afterCloseLast.nextTab, "map");
  });
});
