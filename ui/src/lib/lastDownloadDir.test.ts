import assert from "node:assert/strict";
import test from "node:test";

import {
  LAST_DOWNLOAD_DIR_STORAGE_KEY,
  beginOptimisticLastDownloadDir,
  hydrateLastDownloadDirFromDesktop,
  normalizeOutputDirForCompare,
  readLastDownloadDir,
  rememberLastDownloadDir,
  resetLastDownloadDirCacheForTests,
  resolvePreferredDownloadDir,
  rollbackLastDownloadDirIfCurrent,
  rollbackLastDownloadDirIfEpoch,
  shouldShowResetToDefaultDir,
  subscribeLastDownloadDirChange,
  writeLastDownloadDir,
} from "./lastDownloadDir.ts";
import { createTauriDesktopShellBridge } from "./desktopShellBridgeTauri.ts";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
} from "./desktopShellBridge.ts";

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

test("desktop host hides unverified localStorage before hydration and fails closed on hydration error", async () => {
  const env = installMemoryLocalStorage();
  const seenNotifications: string[] = [];
  const unsubscribe = subscribeLastDownloadDirChange((dir) => seenNotifications.push(dir));
  registerTestDesktopShellBridge({
    kind: "tauri",
    ready: async () => true,
    application: {
      desktopLastDownloadDirGet: async () => {
        throw new Error("disk check failed");
      },
    } as never,
    window: {} as never,
    dialog: {
      pickOpenFile: async () => ({ ok: true, path: "" }),
      pickOpenFiles: async () => ({ ok: true, path: "", paths: [] }),
      pickDirectory: async () => ({ ok: true, path: "" }),
    },
  });
  try {
    env.store.set(LAST_DOWNLOAD_DIR_STORAGE_KEY, "/mnt/stale-drive/SAR");
    // Unverified localStorage MUST NOT be returned on a desktop host before hydration.
    assert.equal(readLastDownloadDir(), "");
    assert.equal(
      resolvePreferredDownloadDir({ defaultRoot: "/data/default-root" }),
      "/data/default-root",
    );

    const hydrated = await hydrateLastDownloadDirFromDesktop();
    assert.equal(hydrated, "");
    assert.equal(readLastDownloadDir(), "");
    assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);
    assert.deepEqual(seenNotifications, [""]);
  } finally {
    unsubscribe();
    clearTestDesktopShellBridge();
    env.restore();
  }
});

test("rememberLastDownloadDir rolls back localStorage on backend rejection or null and canonicalizes on success", async () => {
  const env = installMemoryLocalStorage();
  const seenNotifications: string[] = [];
  const unsubscribe = subscribeLastDownloadDirChange((dir) => seenNotifications.push(dir));
  try {
    // Establish a known-good previous value
    writeLastDownloadDir("/data/good-prev");
    seenNotifications.length = 0;

    // 1. Backend rejects (throws) -> rolls back to /data/good-prev and never keeps rejected path
    rememberLastDownloadDir("/data/symlink-to-tmp", async () => {
      throw new Error("rejected temp symlink");
    });
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/good-prev");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/good-prev");
    assert.deepEqual(seenNotifications, ["/data/symlink-to-tmp", "/data/good-prev"]);

    // 2. Backend returns null -> rolls back to /data/good-prev
    seenNotifications.length = 0;
    rememberLastDownloadDir("/data/missing-dir", async () => null);
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/good-prev");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/good-prev");
    assert.deepEqual(seenNotifications, ["/data/missing-dir", "/data/good-prev"]);

    // 3. Backend returns canonicalized path -> stores canonical path
    seenNotifications.length = 0;
    rememberLastDownloadDir("/data/sub/../canonical", async () => "/data/canonical");
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/canonical");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/canonical");
    assert.deepEqual(seenNotifications, ["/data/sub/../canonical", "/data/canonical"]);

    // 4. Subsequent hydration returning null clears cached path cleanly
    seenNotifications.length = 0;
    const afterUnmount = await hydrateLastDownloadDirFromDesktop(async () => null);
    assert.equal(afterUnmount, "");
    assert.equal(readLastDownloadDir(), "");
    assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);
    assert.deepEqual(seenNotifications, [""]);
  } finally {
    unsubscribe();
    env.restore();
  }
});

test("rememberLastDownloadDir overlapping failed saves restore lastValidatedDir and rejected same-path retry clears localStorage", async () => {
  const env = installMemoryLocalStorage();
  const seenNotifications: string[] = [];
  const unsubscribe = subscribeLastDownloadDirChange((dir) => seenNotifications.push(dir));
  try {
    // Case (a): overlapping failed saves A and B must restore lastValidatedDir, never rejected A
    const validated = await hydrateLastDownloadDirFromDesktop(async () => "/data/validated-root");
    assert.equal(validated, "/data/validated-root");
    seenNotifications.length = 0;

    let rejectA!: (err: Error) => void;
    let rejectB!: (err: Error) => void;
    rememberLastDownloadDir(
      "/data/bad-A",
      () => new Promise((_res, rej) => { rejectA = rej; }),
    );
    rememberLastDownloadDir(
      "/data/bad-B",
      () => new Promise((_res, rej) => { rejectB = rej; }),
    );
    rejectA(new Error("A failed"));
    rejectB(new Error("B failed"));
    await new Promise((resolve) => setTimeout(resolve, 15));

    assert.equal(readLastDownloadDir(), "/data/validated-root");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/validated-root");

    // Case (b): rejected retry of a stale localStorage path clears localStorage instead of keeping it
    resetLastDownloadDirCacheForTests();
    env.store.set(LAST_DOWNLOAD_DIR_STORAGE_KEY, "/data/stale-retry");
    rememberLastDownloadDir("/data/stale-retry", async () => {
      throw new Error("still invalid");
    });
    await new Promise((resolve) => setTimeout(resolve, 15));

    assert.equal(readLastDownloadDir(), "");
    assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);

    // Case (c): hydrate /removed, start save(/removed) then overlapping save(/bad),
    // reject both in order -> must invalidate /removed (never leave it in memory/localStorage)
    resetLastDownloadDirCacheForTests();
    await hydrateLastDownloadDirFromDesktop(async () => "/removed");
    assert.equal(readLastDownloadDir(), "/removed");

    let rejectRemoved!: (err: Error) => void;
    let rejectBad!: (err: Error) => void;
    rememberLastDownloadDir(
      "/removed",
      () => new Promise((_res, rej) => { rejectRemoved = rej; }),
    );
    rememberLastDownloadDir(
      "/bad",
      () => new Promise((_res, rej) => { rejectBad = rej; }),
    );
    rejectRemoved(new Error("removed no longer exists"));
    await new Promise((resolve) => setTimeout(resolve, 10));
    rejectBad(new Error("bad rejected"));
    await new Promise((resolve) => setTimeout(resolve, 15));

    assert.equal(readLastDownloadDir(), "");
    assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);

    // Case (d): a stale rejection of /removed must NOT displace a newer successful save of /removed
    resetLastDownloadDirCacheForTests();
    let rejectOldRemoved!: (err: Error) => void;
    let resolveNewRemoved!: (val: string) => void;
    rememberLastDownloadDir(
      "/removed",
      () => new Promise((_res, rej) => { rejectOldRemoved = rej; }),
    );
    rememberLastDownloadDir(
      "/removed",
      () => new Promise((res) => { resolveNewRemoved = res; }),
    );
    resolveNewRemoved("/removed");
    await new Promise((resolve) => setTimeout(resolve, 10));
    rejectOldRemoved(new Error("old attempt failed"));
    await new Promise((resolve) => setTimeout(resolve, 10));

    assert.equal(readLastDownloadDir(), "/removed");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/removed");

    // Case (e): reverse rejection order (/bad rejects first, /removed rejects second)
    // must clear memory, localStorage, and notify listeners with "".
    resetLastDownloadDirCacheForTests();
    const revNotifications: string[] = [];
    const unsubscribeRev = subscribeLastDownloadDirChange((dir) => revNotifications.push(dir));
    try {
      await hydrateLastDownloadDirFromDesktop(async () => "/removed");
      revNotifications.length = 0;

      let rejectRemovedRev!: (err: Error) => void;
      let rejectBadRev!: (err: Error) => void;
      rememberLastDownloadDir(
        "/removed",
        () => new Promise((_res, rej) => { rejectRemovedRev = rej; }),
      );
      rememberLastDownloadDir(
        "/bad",
        () => new Promise((_res, rej) => { rejectBadRev = rej; }),
      );
      rejectBadRev(new Error("bad rejected first"));
      await new Promise((resolve) => setTimeout(resolve, 10));
      rejectRemovedRev(new Error("removed rejected second"));
      await new Promise((resolve) => setTimeout(resolve, 15));

      assert.equal(readLastDownloadDir(), "");
      assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);
      assert.equal(revNotifications[revNotifications.length - 1], "");
    } finally {
      unsubscribeRev();
    }

    // Case (f): overlapping save A succeeds while save B is pending, then B fails
    // -> B MUST roll back memory, localStorage, and listeners to A (not pre-A state)
    resetLastDownloadDirCacheForTests();
    const overlapNotifications: string[] = [];
    const unsubscribeOverlap = subscribeLastDownloadDirChange((dir) => overlapNotifications.push(dir));
    try {
      await hydrateLastDownloadDirFromDesktop(async () => "/data/pre-A");
      overlapNotifications.length = 0;

      let resolveA!: (val: string) => void;
      let rejectB!: (err: Error) => void;
      rememberLastDownloadDir(
        "/data/save-A",
        () => new Promise((res) => { resolveA = res; }),
      );
      rememberLastDownloadDir(
        "/data/save-B",
        () => new Promise((_res, rej) => { rejectB = rej; }),
      );
      // While B is still pending, A succeeds with canonicalized path.
      resolveA("/data/save-A-canon");
      await new Promise((resolve) => setTimeout(resolve, 10));
      assert.equal(readLastDownloadDir(), "/data/save-B");

      // B then fails -> must roll back to A's validated canonical path, NOT /data/pre-A.
      rejectB(new Error("B rejected"));
      await new Promise((resolve) => setTimeout(resolve, 15));

      assert.equal(readLastDownloadDir(), "/data/save-A-canon");
      assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/save-A-canon");
      assert.equal(overlapNotifications[overlapNotifications.length - 1], "/data/save-A-canon");
    } finally {
      unsubscribeOverlap();
    }
  } finally {
    unsubscribe();
    env.restore();
  }
});

test("rollbackLastDownloadDirIfEpoch clears desktop disk pref when previousDir is empty and prevents resurrection on hydration", async () => {
  const env = installMemoryLocalStorage();
  let diskPref: string | null = null;
  const setCalls: string[] = [];
  registerTestDesktopShellBridge({
    kind: "tauri",
    ready: async () => true,
    application: {
      desktopLastDownloadDirGet: async () => diskPref,
      desktopLastDownloadDirSet: async (dir: string) => {
        setCalls.push(dir);
        diskPref = dir.trim() ? dir.trim() : null;
        return diskPref;
      },
    } as never,
    window: {} as never,
    dialog: {
      pickOpenFile: async () => ({ ok: true, path: "" }),
      pickOpenFiles: async () => ({ ok: true, path: "", paths: [] }),
      pickDirectory: async () => ({ ok: true, path: "" }),
    },
  });
  try {
    // Hydrate initially empty on desktop host.
    assert.equal(await hydrateLastDownloadDirFromDesktop(), "");
    assert.equal(diskPref, null);

    // Optimistic save before task submission writes to memory, localStorage, and disk.
    const token = beginOptimisticLastDownloadDir("/data/first-attempt");
    assert.ok(token);
    assert.equal(token.previousDir, "");
    assert.equal(readLastDownloadDir(), "/data/first-attempt");
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(diskPref, "/data/first-attempt");

    // Task fails -> epoch rollback to "" MUST invoke desktopLastDownloadDirSet("").
    const rolledBack = rollbackLastDownloadDirIfEpoch(token.epoch, token.previousDir);
    assert.equal(rolledBack, true);
    assert.equal(readLastDownloadDir(), "");
    assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.deepEqual(setCalls, ["/data/first-attempt", ""]);
    assert.equal(diskPref, null);

    // Subsequent hydration MUST NOT resurrect the rolled-back directory.
    assert.equal(await hydrateLastDownloadDirFromDesktop(), "");
    assert.equal(readLastDownloadDir(), "");

    // Backwards-compatible rollbackLastDownloadDirIfCurrent also clears disk on "".
    setCalls.length = 0;
    rememberLastDownloadDir("/data/second-attempt");
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(diskPref, "/data/second-attempt");
    rollbackLastDownloadDirIfCurrent("/data/second-attempt", "");
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.deepEqual(setCalls, ["/data/second-attempt", ""]);
    assert.equal(diskPref, null);
    assert.equal(await hydrateLastDownloadDirFromDesktop(), "");
  } finally {
    clearTestDesktopShellBridge();
    env.restore();
  }
});

test("rollbackLastDownloadDirIfEpoch succeeds after backend canonicalization mutates lastValidatedDir", async () => {
  const env = installMemoryLocalStorage();
  let diskPref: string | null = "/data/prev-valid";
  const setCalls: string[] = [];
  registerTestDesktopShellBridge({
    kind: "tauri",
    ready: async () => true,
    application: {
      desktopLastDownloadDirGet: async () => diskPref,
      desktopLastDownloadDirSet: async (dir: string) => {
        setCalls.push(dir);
        if (!dir.trim()) {
          diskPref = null;
          return null;
        }
        // Simulate std::fs::canonicalize resolving `..` / symlink target.
        const canonical = dir.includes("/sub/../")
          ? dir.replace("/sub/../", "/")
          : dir;
        diskPref = canonical;
        return canonical;
      },
    } as never,
    window: {} as never,
    dialog: {
      pickOpenFile: async () => ({ ok: true, path: "" }),
      pickOpenFiles: async () => ({ ok: true, path: "", paths: [] }),
      pickDirectory: async () => ({ ok: true, path: "" }),
    },
  });
  try {
    assert.equal(await hydrateLastDownloadDirFromDesktop(), "/data/prev-valid");
    const token = beginOptimisticLastDownloadDir("/data/sub/../canonical-out");
    assert.ok(token);
    assert.equal(token.previousDir, "/data/prev-valid");

    // Backend canonicalizes path before task submission fails.
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/canonical-out");
    assert.equal(diskPref, "/data/canonical-out");

    // Epoch-based rollback STILL matches and restores /data/prev-valid cleanly.
    const rolledBack = rollbackLastDownloadDirIfEpoch(token.epoch, token.previousDir);
    assert.equal(rolledBack, true);
    assert.equal(readLastDownloadDir(), "/data/prev-valid");
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(diskPref, "/data/prev-valid");
    assert.deepEqual(setCalls, ["/data/sub/../canonical-out", "/data/prev-valid"]);
  } finally {
    clearTestDesktopShellBridge();
    env.restore();
  }
});

test("rollbackLastDownloadDirIfEpoch never clobbers a newer concurrent confirmation for the exact same directory", async () => {
  const env = installMemoryLocalStorage();
  const persisted: string[] = [];
  const writer = async (dir: string) => {
    persisted.push(dir);
    return dir.trim() ? dir : null;
  };
  try {
    writeLastDownloadDir("/data/initial");

    // Submission A starts with /data/shared-out (epoch N)
    const tokenA = beginOptimisticLastDownloadDir("/data/shared-out", writer);
    assert.ok(tokenA);
    assert.equal(tokenA.previousDir, "/data/initial");

    // While A is in flight, Submission B confirms the EXACT same directory /data/shared-out (epoch N+1) and succeeds.
    const tokenB = beginOptimisticLastDownloadDir("/data/shared-out", writer);
    assert.ok(tokenB);
    assert.ok(tokenB.epoch > tokenA.epoch);
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/shared-out");

    // Submission A subsequently fails and tries to roll back -> MUST be ignored!
    const rolledBack = rollbackLastDownloadDirIfEpoch(tokenA.epoch, tokenA.previousDir, writer);
    assert.equal(rolledBack, false);
    assert.equal(readLastDownloadDir(), "/data/shared-out");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/shared-out");
  } finally {
    env.restore();
  }
});

test("rollbackLastDownloadDirIfEpoch skips failed overlapping optimistic predecessors and restores non-failed ancestor", async () => {
  const env = installMemoryLocalStorage();
  const persisted: string[] = [];
  let diskPref: string | null = "/data/original";
  const writer = async (dir: string) => {
    persisted.push(dir);
    diskPref = dir.trim() ? dir.trim() : null;
    return diskPref;
  };
  try {
    // Case 1: Starting from /data/original, A (/data/A) and B (/data/B) overlap;
    // A fails first, then B fails -> MUST restore /data/original (NEVER /data/A).
    writeLastDownloadDir("/data/original");
    const tokenA = beginOptimisticLastDownloadDir("/data/A", writer);
    const tokenB = beginOptimisticLastDownloadDir("/data/B", writer);
    assert.ok(tokenA && tokenB);
    assert.equal(tokenA.previousDir, "/data/original");
    assert.equal(tokenB.previousDir, "/data/A");
    assert.equal(readLastDownloadDir(), "/data/B");

    // A fails while B is active -> leaves B active, marks A failed.
    assert.equal(
      rollbackLastDownloadDirIfEpoch(tokenA.epoch, tokenA.previousDir, writer),
      false,
    );
    assert.equal(readLastDownloadDir(), "/data/B");

    // B then fails -> skips failed A and restores /data/original!
    assert.equal(
      rollbackLastDownloadDirIfEpoch(tokenB.epoch, tokenB.previousDir, writer),
      true,
    );
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/original");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/original");
    assert.equal(diskPref, "/data/original");

    // Case 2: If A succeeds (not rolled back) and B fails -> restores /data/A.
    resetLastDownloadDirCacheForTests();
    persisted.length = 0;
    diskPref = "/data/original";
    writeLastDownloadDir("/data/original");
    const tokenA2 = beginOptimisticLastDownloadDir("/data/A", writer);
    const tokenB2 = beginOptimisticLastDownloadDir("/data/B", writer);
    assert.ok(tokenA2 && tokenB2);

    assert.equal(
      rollbackLastDownloadDirIfEpoch(tokenB2.epoch, tokenB2.previousDir, writer),
      true,
    );
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/A");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/A");
    assert.equal(diskPref, "/data/A");

    // Case 3: Reverse failure order (B fails restoring A, then A also fails) -> restores /data/original.
    assert.equal(
      rollbackLastDownloadDirIfEpoch(tokenA2.epoch, tokenA2.previousDir, writer),
      true,
    );
    await new Promise((resolve) => setTimeout(resolve, 10));
    assert.equal(readLastDownloadDir(), "/data/original");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/original");
    assert.equal(diskPref, "/data/original");
  } finally {
    env.restore();
  }
});

test("rollbackLastDownloadDirIfEpoch synchronous disk clear never overtakes a subsequent synchronous write", async () => {
  const env = installMemoryLocalStorage();
  const recordedWrites: string[] = [];
  let diskPref: string | null = null;
  const writer = async (dir: string) => {
    recordedWrites.push(dir);
    diskPref = dir.trim() ? dir.trim() : null;
    return diskPref;
  };
  try {
    // Exact Codex P2 #2 scenario: begin A -> rollback A to "" -> begin B synchronously.
    // Must NEVER produce [A, B, ""] leaving disk empty while memory holds B.
    const tokenA = beginOptimisticLastDownloadDir("/data/A", writer);
    assert.ok(tokenA);
    assert.equal(tokenA.previousDir, "");

    const rolledBack = rollbackLastDownloadDirIfEpoch(
      tokenA.epoch,
      tokenA.previousDir,
      writer,
    );
    assert.equal(rolledBack, true);

    const tokenB = beginOptimisticLastDownloadDir("/data/B", writer);
    assert.ok(tokenB);

    // Flush microtasks and timers to ensure no deferred "" write overtakes B.
    await new Promise((resolve) => setTimeout(resolve, 15));

    assert.deepEqual(recordedWrites, ["/data/A", "", "/data/B"]);
    assert.equal(recordedWrites[recordedWrites.length - 1], "/data/B");
    assert.equal(readLastDownloadDir(), "/data/B");
    assert.equal(env.store.get(LAST_DOWNLOAD_DIR_STORAGE_KEY), "/data/B");
    assert.equal(diskPref, "/data/B");
  } finally {
    env.restore();
  }
});

test("rollbackLastDownloadDirIfEpoch fences late save resolution so rejected restore never resurrects rolled-back dir", async () => {
  const env = installMemoryLocalStorage();
  try {
    await hydrateLastDownloadDirFromDesktop(async () => "/data/original");
    assert.equal(readLastDownloadDir(), "/data/original");

    let resolveA!: (val: string) => void;
    const tokenA = beginOptimisticLastDownloadDir(
      "/data/A",
      () => new Promise((res) => { resolveA = res; }),
    );
    assert.ok(tokenA);
    assert.equal(tokenA.previousDir, "/data/original");

    let rejectRestore!: (err: Error) => void;
    const rolledBack = rollbackLastDownloadDirIfEpoch(
      tokenA.epoch,
      tokenA.previousDir,
      () => new Promise((_res, rej) => { rejectRestore = rej; }),
    );
    assert.equal(rolledBack, true);

    // Late resolution of the rolled-back optimistic save for /data/A arrives
    // before the restoration write rejects. It must be fenced out.
    resolveA("/data/A");
    await new Promise((resolve) => setTimeout(resolve, 10));

    rejectRestore(new Error("restoration write failed"));
    await new Promise((resolve) => setTimeout(resolve, 15));

    assert.equal(readLastDownloadDir(), "");
    assert.equal(env.store.has(LAST_DOWNLOAD_DIR_STORAGE_KEY), false);
  } finally {
    env.restore();
  }
});
