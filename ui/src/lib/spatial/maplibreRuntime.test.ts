import assert from "node:assert/strict";
import test from "node:test";
import { loadMapLibreImage } from "./maplibreRuntime.ts";

type MockImageInstance = {
  crossOrigin: string;
  _src: string;
  onload: (() => void) | null;
  onerror: (() => void) | null;
  src: string;
};

function createMockImage(behavior: "load" | "error"): MockImageInstance {
  const img: MockImageInstance = {
    crossOrigin: "",
    _src: "",
    onload: null,
    onerror: null,
    set src(value: string) {
      this._src = value;
      queueMicrotask(() => {
        if (behavior === "load") this.onload?.();
        else this.onerror?.();
      });
    },
    get src() {
      return this._src;
    },
  };
  return img;
}

test("loadMapLibreImage retries HTTPS image error via CORS reload fetch and revokes object URL", async () => {
  const originalFetch = globalThis.fetch;
  const originalImage = globalThis.Image;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalRevokeObjectURL = URL.revokeObjectURL;

  const fetchCalls: Array<{ input: unknown; init?: RequestInit }> = [];
  const createdBlobs: Blob[] = [];
  const revokedUrls: string[] = [];
  const fallbackInstances: MockImageInstance[] = [];
  const sampleBlob = new Blob(["png-bytes"], { type: "image/png" });

  globalThis.fetch = (async (input: unknown, init?: RequestInit) => {
    fetchCalls.push({ input, init });
    return {
      ok: true,
      status: 200,
      blob: async () => sampleBlob,
    } as Response;
  }) as typeof fetch;

  URL.createObjectURL = ((blob: Blob) => {
    createdBlobs.push(blob);
    return "blob:mock-cors-retry-1";
  }) as typeof URL.createObjectURL;

  URL.revokeObjectURL = ((url: string) => {
    revokedUrls.push(url);
  }) as typeof URL.revokeObjectURL;

  globalThis.Image = function MockImageConstructor() {
    const inst = createMockImage("load");
    fallbackInstances.push(inst);
    return inst;
  } as unknown as typeof Image;

  try {
    const poisonedInitial = createMockImage("error");
    const targetUrl = "https://worldcover.example.test/N21E099.png";
    const result = await loadMapLibreImage(targetUrl, poisonedInitial as unknown as HTMLImageElement);

    assert.equal(poisonedInitial.crossOrigin, "anonymous");
    assert.equal(poisonedInitial.src, targetUrl);
    assert.equal(fetchCalls.length, 1);
    assert.equal(fetchCalls[0]!.input, targetUrl);
    assert.deepEqual(fetchCalls[0]!.init, { mode: "cors", cache: "reload" });
    assert.deepEqual(createdBlobs, [sampleBlob]);
    assert.equal(fallbackInstances.length, 1);
    assert.equal(fallbackInstances[0]!.src, "blob:mock-cors-retry-1");
    assert.equal(result, fallbackInstances[0] as unknown as HTMLImageElement);
    assert.deepEqual(revokedUrls, ["blob:mock-cors-retry-1"]);
  } finally {
    globalThis.fetch = originalFetch;
    globalThis.Image = originalImage;
    URL.createObjectURL = originalCreateObjectURL;
    URL.revokeObjectURL = originalRevokeObjectURL;
  }
});

test("loadMapLibreImage revokes object URL when fallback Image decode fails", async () => {
  const originalFetch = globalThis.fetch;
  const originalImage = globalThis.Image;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalRevokeObjectURL = URL.revokeObjectURL;

  const revokedUrls: string[] = [];

  globalThis.fetch = (async () => ({
    ok: true,
    status: 200,
    blob: async () => new Blob(["corrupt"]),
  } as Response)) as typeof fetch;

  URL.createObjectURL = (() => "blob:mock-decode-fail") as typeof URL.createObjectURL;
  URL.revokeObjectURL = ((url: string) => {
    revokedUrls.push(url);
  }) as typeof URL.revokeObjectURL;
  globalThis.Image = function MockImageConstructor() {
    return createMockImage("error");
  } as unknown as typeof Image;

  try {
    const poisonedInitial = createMockImage("error");
    await assert.rejects(
      () => loadMapLibreImage("https://worldcover.example.test/bad.png", poisonedInitial as unknown as HTMLImageElement),
      /failed to decode/,
    );
    assert.deepEqual(revokedUrls, ["blob:mock-decode-fail"]);
  } finally {
    globalThis.fetch = originalFetch;
    globalThis.Image = originalImage;
    URL.createObjectURL = originalCreateObjectURL;
    URL.revokeObjectURL = originalRevokeObjectURL;
  }
});

test("loadMapLibreImage rejects non-HTTP error without calling fetch and rejects HTTP error when fetch fails", async () => {
  const originalFetch = globalThis.fetch;
  const originalCreateObjectURL = URL.createObjectURL;
  const originalImage = globalThis.Image;

  let fetchCount = 0;
  globalThis.fetch = (async () => {
    fetchCount += 1;
    return { ok: false, status: 403 } as Response;
  }) as typeof fetch;
  URL.createObjectURL = (() => "blob:unused") as typeof URL.createObjectURL;
  globalThis.Image = function MockImageConstructor() {
    return createMockImage("load");
  } as unknown as typeof Image;

  try {
    const dataImg = createMockImage("error");
    await assert.rejects(
      () => loadMapLibreImage("data:image/png;base64,BROKEN", dataImg as unknown as HTMLImageElement),
      /failed to load/,
    );
    assert.equal(fetchCount, 0);

    const httpImg = createMockImage("error");
    await assert.rejects(
      () => loadMapLibreImage("https://nocors.example.test/quicklook.png", httpImg as unknown as HTMLImageElement),
      /fetch failed \(403\)/,
    );
    assert.equal(fetchCount, 1);
  } finally {
    globalThis.fetch = originalFetch;
    URL.createObjectURL = originalCreateObjectURL;
    globalThis.Image = originalImage;
  }
});
