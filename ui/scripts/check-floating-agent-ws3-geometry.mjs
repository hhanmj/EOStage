import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { chromium } from "playwright-core";

const uiRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const chromePath = process.env.CHROME_PATH;
if (!chromePath) throw new Error("CHROME_PATH must point to a local Chrome or Chromium executable");

const harnessHtml = `<!doctype html><html><body><div id="root"></div><script type="module" src="/tests/geometry/floating-agent-header-harness.tsx"></script></body></html>`;
const server = await createServer({
  configFile: false,
  root: uiRoot,
  plugins: [
    {
      name: "floating-agent-ws3-geometry-html",
      configureServer(server) {
        server.middlewares.use((req, res, next) => {
          if (req.url?.split("?")[0] !== "/geometry") return next();
          res.setHeader("Content-Type", "text/html");
          void server.transformIndexHtml(req.url, harnessHtml).then((html) => res.end(html)).catch(next);
        });
      },
    },
    react(),
    tailwindcss(),
  ],
  resolve: { alias: { "@": path.join(uiRoot, "src") } },
  server: { host: "127.0.0.1", port: 0 },
  appType: "mpa",
});

let browser;
try {
  await server.listen();
  const address = server.httpServer?.address();
  assert.ok(address && typeof address === "object");
  browser = await chromium.launch({ executablePath: chromePath, headless: true });
  const page = await browser.newPage({ viewport: { width: 900, height: 900 } });
  const longModel = `vendor-model-${"x".repeat(120)}`;
  const results = [];
  for (const scenario of [
    { width: 400, title: "InSAR Insight" },
    { width: 520, title: "InSAR Time Series Inversion and Diagnostic Companion" },
  ]) {
    await page.goto(
      `http://127.0.0.1:${address.port}/geometry?title=${encodeURIComponent(scenario.title)}&model=${encodeURIComponent(longModel)}&history=30`,
    );
    await page.getByTestId("floating-agent-model-pill").waitFor();
    if (scenario.width === 520) {
      await page.getByTestId("floating-agent-expand-btn").click();
      await page.waitForFunction(() => {
        const dialog = document.querySelector('[data-testid="floating-agent-dialog"]');
        return dialog && Math.abs(dialog.getBoundingClientRect().width - 520) < 0.5;
      });
    }

    const footer = await page.evaluate(() => {
      const box = (testId) => {
        const element = document.querySelector(`[data-testid="${testId}"]`);
        if (!element) throw new Error(`Missing ${testId}`);
        const rect = element.getBoundingClientRect();
        return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width };
      };
      return {
        dialog: box("floating-agent-dialog"),
        capsule: box("floating-agent-status-capsule"),
        badge: box("floating-agent-ephemeral-badge"),
        continue: box("floating-agent-continue-btn"),
        save: box("floating-agent-save-btn"),
        continuePriority: document
          .querySelector('[data-testid="floating-agent-continue-btn"]')
          ?.getAttribute("data-priority"),
        pageWidth: document.documentElement.scrollWidth,
        viewportWidth: window.innerWidth,
      };
    });
    assert.equal(footer.continuePriority, "primary", "continue must stay the primary action");
    assert.ok(footer.capsule.right <= footer.badge.left + 0.5, "status capsule must not overlap badge");
    assert.ok(footer.badge.right <= footer.continue.left + 0.5, "badge must not overlap continue");
    assert.ok(footer.continue.right <= footer.save.left + 0.5, "continue must not overlap save");
    assert.ok(footer.save.right <= footer.dialog.right + 0.5, "save must stay inside the dialog");
    assert.ok(footer.capsule.width > 20, "status capsule keeps a readable width");
    assert.ok(footer.pageWidth <= footer.viewportWidth, "page must not overflow horizontally");

    await page.getByTestId("floating-agent-history-btn").click();
    await page.getByTestId("floating-agent-history-item-29").waitFor();
    const history = await page.evaluate(() => {
      const box = (testId) => {
        const element = document.querySelector(`[data-testid="${testId}"]`);
        if (!element) throw new Error(`Missing ${testId}`);
        const rect = element.getBoundingClientRect();
        return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom };
      };
      const menu = document.querySelector('[data-testid="floating-agent-history-menu"]');
      const list = document.querySelector('[data-testid="floating-agent-history-list"]');
      list.scrollTop = list.scrollHeight;
      const last = box("floating-agent-history-item-29");
      const menuBox = box("floating-agent-history-menu");
      const listBox = box("floating-agent-history-list");
      const pill = document.querySelector('[data-testid="floating-agent-model-pill"]');
      const headerActions = box("floating-agent-header-actions");
      return {
        menu: menuBox,
        list: listBox,
        last,
        listScrollHeight: list.scrollHeight,
        listClientHeight: list.clientHeight,
        menuMaxHeight: getComputedStyle(menu).maxHeight,
        menuTopOffset: menuBox.top,
        headerBottom: headerActions.bottom,
        pillBottom: pill ? pill.getBoundingClientRect().bottom : null,
        dialogBottom: box("floating-agent-dialog").bottom,
      };
    });
    assert.ok(history.listScrollHeight > history.listClientHeight, "30 saved sessions must scroll");
    assert.ok(history.menu.bottom <= history.dialogBottom + 0.5, "history menu must stay inside the dialog");
    assert.ok(history.last.bottom <= history.menu.bottom + 0.5, "last saved session must be reachable");
    assert.ok(history.last.top >= history.list.top - 0.5, "last saved session must scroll into the list");
    const overlapFloor = history.pillBottom ?? history.headerBottom;
    assert.ok(history.menu.top >= overlapFloor - 0.5, "history menu must clear the header/model pill");
    assert.ok(history.menuMaxHeight !== "none", "history menu must stay bounded");
    assert.ok(
      history.menu.bottom - history.menu.top < footer.dialog.bottom - footer.dialog.top,
      "history menu must be shorter than the dialog",
    );
    results.push({ requestedWidth: scenario.width, footer, history });
  }
  console.log(JSON.stringify({ ok: true, results }, null, 2));
} finally {
  await browser?.close();
  await server.close();
}
