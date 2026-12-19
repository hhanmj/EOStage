import assert from "node:assert/strict";
import test from "node:test";

import {
  LAST_DOWNLOAD_DIR_STORAGE_KEY,
  hydrateLastDownloadDirFromDesktop,
  normalizeOutputDirForCompare,
  readLastDownloadDir,
  rememberLastDownloadDir,
  resetLastDownloadDirCacheForTests,
  resolvePreferredDownloadDir,
  shouldShowResetToDefaultDir,
  writeLastDownloadDir,
} from "./lastDownloadDir.ts";
import { createTauriDesktopShellBridge } from "./desktopShellBridgeTauri.ts";

function installMemoryLocalStorage() {
  const store = new Map<string, string>();
  const prevWindow = (globalThis as { window?: unknown }).window;
  (globalThis as { window?: unknown }).window = {
    localStorage: {
      getItem: (k: string) => (store.has(k) ? store.get(k)! : null),
      setItem: (k: string, v: string) => {
        store.set(k, String(v));
      },
      removeItem: (k: string) => {
        store.delete(k);
      },
    },
  };
  resetLastDownloadDirCacheForTests();
  return {
    store,
    restore: () => {
      resetLastDownloadDirCacheForTests();
      if (prevWindow === undefined) {
        delete (globalThis as { window?: unknown }).window;
      } else {
        (globalThis as { window?: unknown }).window = prevWindow;
      }
    },
  };
}

test("writeLastDownloadDir persists valid non-temp paths and ignores empty/temp paths", () => {
  const env = installMemoryLocalStorage();
  try {
    assert.equal(readLastDownloadDir(), "");
    assert.equal(writeLastDownloadDir(""), "");
    assert.equal(writeLastDownloadDir("   "), "");
    assert.equal(writeLastDownloadDir("/tmp/scratch"), "");
    assert.equal(writeLastDownloadDir("/private/var/folders/ab/cd"), "");
    assert.equal(writeLastDownloadDir("C:\\Windows\\Temp\\out"), "");
    assert.equal(writeLastDownloadDir(["C:", "Users", "example", "AppData", "Local", "Temp", "out"].join("\\")), "");
    assert.equal(readLastDownloadDir(), "");

    const saved = writeLastDownloadDir("  /data/CampaignA  ");
    assert.equal(saved, "/data/CampaignA");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/CampaignA");
    assert.equal(readLastDownloadDir(), "/data/CampaignA");

    // Temp or empty writes must NOT wipe the previously remembered valid path.
    assert.equal(writeLastDownloadDir("/tmp/bad"), "");
    assert.equal(writeLastDownloadDir(""), "");
    assert.equal(readLastDownloadDir(), "/data/CampaignA");
  } finally {
    env.restore();
  }
});

test("rememberLastDownloadDir writes locally and calls desktop persistence hook only for valid dirs", async () => {
  const env = installMemoryLocalStorage();
  try {
    const persisted: string[] = [];
    const hook = async (dir: string) => {
      persisted.push(dir);
    };
    assert.equal(rememberLastDownloadDir("/tmp/nope", hook), "");
    assert.equal(rememberLastDownloadDir("", hook), "");
    assert.deepEqual(persisted, []);

    assert.equal(rememberLastDownloadDir("/data/insar/run1", hook), "/data/insar/run1");
    assert.deepEqual(persisted, ["/data/insar/run1"]);
    assert.equal(readLastDownloadDir(), "/data/insar/run1");
  } finally {
    env.restore();
  }
});

test("hydrateLastDownloadDirFromDesktop clears stale localStorage when disk dir is missing", async () => {
  const env = installMemoryLocalStorage();
  try {
    env.store.set(LAST_DOWNLOAD_DIR_STORAGE_KEY, "/mnt/unplugged/SAR");
    assert.equal(readLastDownloadDir(), "/mnt/unplugged/SAR");

    // Simulate backend returning null (folder deleted or external drive unmounted).
    const hydrated = await hydrateLastDownloadDirFromDesktop(async () => null);
    assert.equal(hydrated, "");
    assert.equal(readLastDownloadDir(), "");
    assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);

    // Fallback now resolves to Settings default_output_root.
    assert.equal(
      resolvePreferredDownloadDir({ defaultRoot: "/data/EOStageDefault" }),
      "/data/EOStageDefault",
    );

    // Simulate backend returning a valid mounted directory.
    const mounted = await hydrateLastDownloadDirFromDesktop(async () => "/mnt/mounted/SAR");
    assert.equal(mounted, "/mnt/mounted/SAR");
    assert.equal(readLastDownloadDir(), "/mnt/mounted/SAR");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/mnt/mounted/SAR");
  } finally {
    env.restore();
  }
});

test("hydrateLastDownloadDirFromDesktop ignores stale responses after a mid-flight confirm", async () => {
  const env = installMemoryLocalStorage();
  try {
    let resolveLoad!: (val: string | null) => void;
    const pending = hydrateLastDownloadDirFromDesktop(
      () => new Promise((resolve) => { resolveLoad = resolve; }),
    );
    writeLastDownloadDir("/data/newer-confirmed");
    resolveLoad("/data/older-from-disk");
    const result = await pending;
    assert.equal(result, "/data/newer-confirmed");
    assert.equal(readLastDownloadDir(), "/data/newer-confirmed");
  } finally {
    env.restore();
  }
});

test("resolvePreferredDownloadDir enforces explicit > last > default > empty", () => {
  const env = installMemoryLocalStorage();
  try {
    assert.equal(resolvePreferredDownloadDir({}), "");
    assert.equal(
      resolvePreferredDownloadDir({ defaultRoot: "/default/root" }),
      "/default/root",
    );

    writeLastDownloadDir("/last/used");
    assert.equal(
      resolvePreferredDownloadDir({ defaultRoot: "/default/root" }),
      "/last/used",
    );
    assert.equal(
      resolvePreferredDownloadDir({
        explicitDir: "/task/explicit",
        defaultRoot: "/default/root",
      }),
      "/task/explicit",
    );
    // Temp explicit dir is skipped cleanly.
    assert.equal(
      resolvePreferredDownloadDir({
        explicitDir: "/tmp/temp-dir",
        defaultRoot: "/default/root",
      }),
      "/last/used",
    );
  } finally {
    env.restore();
  }
});

test("shouldShowResetToDefaultDir normalizes slashes and hides when empty or equal", () => {
  assert.equal(shouldShowResetToDefaultDir("/a/b", ""), false);
  assert.equal(shouldShowResetToDefaultDir("/a/b", "/tmp/bad"), false);
  assert.equal(shouldShowResetToDefaultDir("/a/b/", "/a/b"), false);
  assert.equal(shouldShowResetToDefaultDir("D:\\EOStage\\data\\", "D:/EOStage/data"), false);
  assert.equal(shouldShowResetToDefaultDir("/a/other", "/a/default"), true);
  assert.equal(shouldShowResetToDefaultDir("", "/a/default"), true);
  assert.equal(normalizeOutputDirForCompare("C:\\"), "C:/");
  assert.equal(normalizeOutputDirForCompare("/"), "/");
});

test("tauri bridge pickDirectory forwards defaultPath only when non-empty", async () => {
  const captured: Array<Record<string, unknown>> = [];
  const bridge = createTauriDesktopShellBridge(
    {
      invoke: async () => null,
      getCurrentWindow: () => ({
        minimize: async () => {},
        toggleMaximize: async () => {},
        isMaximized: async () => false,
        close: async () => {},
        innerSize: async () => ({ width: 1200, height: 800 }),
        startResizeDragging: async () => {},
      }),
      open: async (opts) => {
        captured.push(opts);
        return "/picked/dir";
      },
    },
    "http://tauri.localhost",
  );

  await bridge.dialog.pickDirectory("Choose folder", "  /current/dir  ");
  await bridge.dialog.pickDirectory("Choose folder", "   ");
  await bridge.dialog.pickDirectory("Choose folder");

  assert.deepEqual(captured[0], {
    title: "Choose folder",
    multiple: false,
    directory: true,
    defaultPath: "/current/dir",
  });
  assert.deepEqual(captured[1], {
    title: "Choose folder",
    multiple: false,
    directory: true,
  });
  assert.deepEqual(captured[2], {
    title: "Choose folder",
    multiple: false,
    directory: true,
  });
});
