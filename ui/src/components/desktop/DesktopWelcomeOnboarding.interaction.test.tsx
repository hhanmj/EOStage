import "../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render } from "@testing-library/react";

const { I18nProvider, LOCALE_STORAGE_KEY } = await import("../../i18n/index.ts");
const { DesktopWelcomeOnboarding, SmoothEoPhoto } = await import("./DesktopWelcomeOnboarding.tsx");
const {
  prewarmStage1Deck0,
  resetStage1BitmapCacheForTesting,
  Stage1MosaicCanvas,
} = await import("./onboarding/Stage1MosaicCanvas.tsx");
const { STAGE1_DECK_LAYERS } = await import("./onboarding/onboardingAtlasData.ts");

test.afterEach(() => {
  cleanup();
  resetStage1BitmapCacheForTesting();
});

test("STAGE1_DECK_LAYERS uses only bundled sprite sheets when atlas CDN is unconfigured", () => {
  assert.equal(STAGE1_DECK_LAYERS.length, 1);
  assert.ok(
    STAGE1_DECK_LAYERS[0].every((url) =>
      new URL(url, "https://example.test/isolated/").pathname.startsWith("/isolated/onboarding-stage1/")
    )
  );
});

test("DesktopWelcomeOnboarding renders recognizable unconfigured pack fallback without emitting /atlas-cdn 404 URLs", () => {
  window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
  const view = render(
    <I18nProvider>
      <DesktopWelcomeOnboarding open={true} onClose={() => {}} />
    </I18nProvider>
  );

  fireEvent.click(view.getByTestId("welcome-onboarding-continue-btn"));
  fireEvent.click(view.getByTestId("welcome-continent-toggle"));
  fireEvent.click(view.getByTestId("welcome-country-pick-CHN"));

  const heroCard = view.getByTestId("welcome-atlas-hero-card");
  const fallback = view.getByTestId("welcome-atlas-photo-fallback");
  assert.equal(fallback.getAttribute("data-fallback-reason"), "pack_unconfigured");
  assert.ok((fallback.textContent || "").includes("VITE_EO_ATLAS_CDN_BASE_URL"));
  const imgs = Array.from(heroCard.querySelectorAll("img"));
  assert.ok(imgs.every((img) => !(img.getAttribute("src") || "").includes("/atlas-cdn/")));
});

test("SmoothEoPhoto exposes load_error fallback and working retry action on image failure", () => {
  const view = render(<SmoothEoPhoto src="https://cdn.example.com/eo/tile.webp" alt="Tile" locale="en" />);
  const img = view.getByAltText("Tile");
  fireEvent.error(img);

  const fallback = view.getByTestId("welcome-atlas-photo-fallback");
  assert.equal(fallback.getAttribute("data-fallback-reason"), "load_error");
  const retryBtn = view.getByTestId("welcome-atlas-photo-retry");
  fireEvent.click(retryBtn);

  assert.ok(view.queryByTestId("welcome-atlas-photo-fallback") === null);
  assert.ok(view.getByAltText("Tile"));
});

test("Stage1MosaicCanvas prewarmStage1Deck0 resolves safely in headless DOM and exposes 36 bundled slots", async () => {
  const OrigImage = window.Image;
  const loadedUrls: string[] = [];
  class MockImage {
    decoding = "async";
    complete = false;
    naturalWidth = 0;
    naturalHeight = 0;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    set src(value: string) {
      loadedUrls.push(value);
      queueMicrotask(() => {
        this.complete = true;
        this.naturalWidth = value.includes("hero-tile") ? 800 : 1800;
        this.naturalHeight = 800;
        this.onload?.();
      });
    }
  }
  window.Image = MockImage as unknown as typeof window.Image;
  const origGlobalImage = globalThis.Image;
  globalThis.Image = MockImage as unknown as typeof globalThis.Image;
  try {
    await prewarmStage1Deck0();
    assert.equal(loadedUrls.length, 5);
    assert.ok(
      loadedUrls.every((url) =>
        new URL(url, "https://example.test/isolated/").pathname.startsWith("/isolated/onboarding-stage1/")
      )
    );
    const view = render(<Stage1MosaicCanvas active={true} />);
    const canvas = view.getByTestId("welcome-eo-tile-mosaic");
    assert.equal(canvas.tagName, "CANVAS");
    assert.equal(canvas.getAttribute("data-eo-slots"), "36");
    assert.equal(canvas.getAttribute("data-eo-distinct-pairs"), "36");
  } finally {
    window.Image = OrigImage;
    globalThis.Image = origGlobalImage;
  }
});

test("Stage1MosaicCanvas waits for img.decode() after onload before baking bitmaps (WKWebView decode race guard)", async () => {
  const OrigImage = window.Image;
  const origGlobalImage = globalThis.Image;
  const OrigCreateImageBitmap = globalThis.createImageBitmap;
  const OrigOffscreenCanvas = globalThis.OffscreenCanvas;
  const origCreateElement = document.createElement.bind(document);
  const events: string[] = [];
  const decodeDeferredResolve: Array<() => void> = [];

  class MockDecodingImage {
    decoding = "async";
    complete = false;
    naturalWidth = 0;
    naturalHeight = 0;
    decoded = false;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    private url = "";

    set src(value: string) {
      this.url = value;
      queueMicrotask(() => {
        this.complete = true;
        this.naturalWidth = value.includes("hero-tile") ? 800 : 1800;
        this.naturalHeight = 800;
        events.push(`onload:${value}`);
        this.onload?.();
      });
    }

    decode(): Promise<void> {
      events.push(`decode-start:${this.url}`);
      return new Promise<void>((resolve) => {
        decodeDeferredResolve.push(() => {
          this.decoded = true;
          events.push(`decode-done:${this.url}`);
          resolve();
        });
      });
    }
  }

  let drawBeforeDecode = false;
  (document as unknown as { createElement: (tag: string) => unknown }).createElement = (tag: string) => {
    if (tag !== "canvas") return origCreateElement(tag);
    return {
      width: 0,
      height: 0,
      getContext: () => ({
        clearRect: () => {},
        save: () => {},
        restore: () => {},
        beginPath: () => {},
        rect: () => {},
        roundRect: () => {},
        clip: () => {},
        fillRect: () => {},
        stroke: () => {},
        drawImage: (src: unknown) => {
          if (src instanceof MockDecodingImage) {
            if (!src.decoded) {
              drawBeforeDecode = true;
            }
          }
        },
        getImageData: () => ({ data: new Uint8ClampedArray([200, 180, 120, 255]) }),
      }),
    };
  };

  (globalThis as unknown as { OffscreenCanvas: unknown }).OffscreenCanvas = undefined;
  globalThis.createImageBitmap = (async () => ({
    width: 1800,
    height: 800,
    close: () => {},
  })) as unknown as typeof createImageBitmap;
  window.Image = MockDecodingImage as unknown as typeof window.Image;
  globalThis.Image = MockDecodingImage as unknown as typeof globalThis.Image;

  try {
    const prewarmTask = prewarmStage1Deck0();
    // Wait a couple macrotasks so onload fires and decode() starts without resolving yet.
    await new Promise((r) => setTimeout(r, 20));
    assert.equal(decodeDeferredResolve.length, 5, "decode() should only run after onload");
    assert.equal(drawBeforeDecode, false, "drawImage must not bake before decode() resolves");

    // Resolve all pending decode() promises and verify prewarm completes cleanly.
    for (const resolve of decodeDeferredResolve) resolve();
    await prewarmTask;
    assert.equal(drawBeforeDecode, false, "drawImage only ran after decode() resolved");
    assert.ok(events.some((e) => e.startsWith("decode-done:")));
  } finally {
    (document as unknown as { createElement: typeof document.createElement }).createElement = origCreateElement;
    (globalThis as unknown as { OffscreenCanvas: unknown }).OffscreenCanvas = OrigOffscreenCanvas;
    globalThis.createImageBitmap = OrigCreateImageBitmap;
    window.Image = OrigImage;
    globalThis.Image = origGlobalImage;
  }
});

test("Stage1MosaicCanvas recovers from rejected decode, blank baked bitmap, and transient prewarm failure", async () => {
  const OrigImage = window.Image;
  const origGlobalImage = globalThis.Image;
  const OrigCreateImageBitmap = globalThis.createImageBitmap;
  const OrigOffscreenCanvas = globalThis.OffscreenCanvas;
  const origCreateElement = document.createElement.bind(document);
  let heroAttempts = 0;
  let closedBlankBitmaps = 0;

  class MockRecoveringImage {
    decoding = "async";
    complete = false;
    naturalWidth = 0;
    naturalHeight = 0;
    onload: (() => void) | null = null;
    onerror: (() => void) | null = null;
    set src(value: string) {
      queueMicrotask(() => {
        // Fail first 2 attempts on hero-tile to force prewarm failure + retry on next prewarm.
        if (value.includes("hero-tile")) {
          heroAttempts += 1;
          if (heroAttempts <= 2) {
            this.onerror?.();
            return;
          }
        }
        this.complete = true;
        this.naturalWidth = value.includes("hero-tile") ? 800 : 1800;
        this.naturalHeight = 800;
        this.onload?.();
      });
    }
    decode(): Promise<void> {
      return Promise.reject(new Error("decode rejected"));
    }
  }

  (document as unknown as { createElement: (tag: string) => unknown }).createElement = (tag: string) => {
    if (tag !== "canvas") return origCreateElement(tag);
    return {
      width: 0,
      height: 0,
      getContext: () => ({
        clearRect: () => {},
        save: () => {},
        restore: () => {},
        beginPath: () => {},
        rect: () => {},
        roundRect: () => {},
        clip: () => {},
        fillRect: () => {},
        stroke: () => {},
        drawImage: () => {},
        // Simulate an all-#060b14 (6,11,20,255) blank baked bitmap so validation rejects it.
        getImageData: () => ({ data: new Uint8ClampedArray([6, 11, 20, 255]) }),
      }),
    };
  };

  (globalThis as unknown as { OffscreenCanvas: unknown }).OffscreenCanvas = undefined;
  globalThis.createImageBitmap = (async () => ({
    width: 1800,
    height: 800,
    close: () => {
      closedBlankBitmaps += 1;
    },
  })) as unknown as typeof createImageBitmap;
  window.Image = MockRecoveringImage as unknown as typeof window.Image;
  globalThis.Image = MockRecoveringImage as unknown as typeof globalThis.Image;

  try {
    // First prewarm fails because hero-tile fails both bounded attempts; prewarmPromise must clear.
    await prewarmStage1Deck0();
    assert.equal(heroAttempts, 2, "initial prewarm should make exactly two bounded attempts for hero-tile");

    // Second prewarm recovers cleanly even with decode() rejection and blank baked bitmaps.
    await prewarmStage1Deck0();
    assert.equal(heroAttempts, 3, "second prewarm must retry hero-tile once after failed prewarm");
    assert.ok(closedBlankBitmaps > 0, "blank #060b14 bitmaps must be closed and rejected");
  } finally {
    (document as unknown as { createElement: typeof document.createElement }).createElement = origCreateElement;
    (globalThis as unknown as { OffscreenCanvas: unknown }).OffscreenCanvas = OrigOffscreenCanvas;
    globalThis.createImageBitmap = OrigCreateImageBitmap;
    window.Image = OrigImage;
    globalThis.Image = origGlobalImage;
  }
});
