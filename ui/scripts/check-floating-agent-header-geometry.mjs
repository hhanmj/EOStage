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
      name: "floating-agent-geometry-html",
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
    { width: 400, title: "InSAR Companion" },
    { width: 520, title: "InSAR Time Series Inversion and Diagnostic Companion" },
  ]) {
    await page.goto(`http://127.0.0.1:${address.port}/geometry?title=${encodeURIComponent(scenario.title)}&model=${encodeURIComponent(longModel)}`);
    await page.getByTestId("floating-agent-model-pill").waitFor();
    if (scenario.width === 520) {
      await page.getByTestId("floating-agent-expand-btn").click();
      await page.waitForFunction(() => {
        const dialog = document.querySelector('[data-testid="floating-agent-dialog"]');
        return dialog && Math.abs(dialog.getBoundingClientRect().width - 520) < 0.5;
      });
    }
    const geometry = await page.evaluate(() => {
      const rect = (testId) => {
        const element = document.querySelector(`[data-testid="${testId}"]`);
        if (!element) throw new Error(`Missing ${testId}`);
        const box = element.getBoundingClientRect();
        return { left: box.left, right: box.right, top: box.top, bottom: box.bottom, width: box.width, clientWidth: element.clientWidth, scrollWidth: element.scrollWidth };
      };
      const title = document.querySelector('[data-testid="floating-agent-title"]');
      if (!title) throw new Error("Missing header title");
      const titleBox = title.getBoundingClientRect();
      const pill = document.querySelector('[data-testid="floating-agent-model-pill"]');
      const pillLabel = pill?.querySelector("span");
      return {
        dialog: rect("floating-agent-dialog"),
        title: { left: titleBox.left, right: titleBox.right, top: titleBox.top, bottom: titleBox.bottom, width: titleBox.width, clientWidth: title.clientWidth, scrollWidth: title.scrollWidth },
        pill: rect("floating-agent-model-pill"),
        pillLabel: pillLabel ? { clientWidth: pillLabel.clientWidth, scrollWidth: pillLabel.scrollWidth, textOverflow: getComputedStyle(pillLabel).textOverflow } : null,
        actions: rect("floating-agent-header-actions"),
        headerButtonCount: document.querySelectorAll('[data-testid="floating-agent-header-actions"] button').length,
        pageWidth: document.documentElement.scrollWidth,
        viewportWidth: window.innerWidth,
      };
    });
    assert.equal(Math.round(geometry.dialog.width), scenario.width);
    assert.ok(geometry.title.scrollWidth <= geometry.title.clientWidth + 1, "title must remain complete");
    assert.equal(geometry.headerButtonCount, 4, "geometry must cover the four-button header");
    assert.ok(geometry.title.bottom <= geometry.pill.top + 0.5 || geometry.title.right <= geometry.pill.left + 0.5, "title must not overlap model pill");
    assert.ok(geometry.pill.right <= geometry.actions.left + 0.5, "model pill must reserve header action space");
    assert.ok((geometry.pillLabel?.clientWidth ?? 0) > 0, "model label must retain positive width");
    assert.ok(geometry.pillLabel?.textOverflow === "ellipsis", "long model id must ellipsize inside the pill");
    assert.ok((geometry.pillLabel?.scrollWidth ?? 0) > (geometry.pillLabel?.clientWidth ?? 0), "long model id exercises ellipsis");
    assert.ok(geometry.pageWidth <= geometry.viewportWidth, "page must not overflow horizontally");
    results.push({ requestedWidth: scenario.width, ...geometry });
  }
  console.log(JSON.stringify({ ok: true, results }, null, 2));
} finally {
  await browser?.close();
  await server.close();
}
