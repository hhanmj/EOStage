import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider, setCurrentLocale } from "../../../i18n/index.ts";
import {
  clearTestDesktopShellBridge,
  registerTestDesktopShellBridge,
  type DesktopShellBridge,
} from "../../../lib/desktopShellBridge.ts";
import {
  resetWorkspaceComputeMockState,
  syncActiveWorkspaceV2ForSession,
  workspaceV2Create,
} from "../../../lib/workspaceComputeBridge.ts";
import { SidebarSessionTree } from "../SidebarSessionTree.tsx";
import { WorkspaceCreateModal } from "./WorkspaceCreateModal.tsx";
import { WorkspaceMountManager } from "./WorkspaceMountManager.tsx";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
  resetWorkspaceComputeMockState();
  setCurrentLocale("zh-CN");
});

test("WorkspaceCreateModal follows minimalist Reference #1 layout, keeps optional mounts collapsed, and creates project", async () => {
  let createdName = "";
  let createdMountsCount = 0;
  let closedCount = 0;

  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      workspaceV2PickDirectory: async () => "/tmp/sichuan-2026",
      workspaceV2Create: async (payload) => {
        const now = "2026-04-01T00:00:00Z";
        return {
          workspace: {
            workspace_id: "ws-sichuan",
            name: payload.name,
            slug: "sichuan-basin-2026",
            root_dir: payload.root_dir,
            scratch_root: `${payload.root_dir}/.eostage/scratch`,
            default_target_id: "local",
            manifest_sha256: "abc",
            is_default: false,
            archived: false,
            created_at: now,
            updated_at: now,
          },
          mounts: (payload.initial_mounts ?? []).map((m, i) => ({
            mount: {
              mount_id: `mnt-${i}`,
              workspace_id: "ws-sichuan",
              alias: m.alias,
              uri: m.uri_or_path,
              access_mode: "read_only_mount",
              media_hint: null,
              note: "",
              created_at: now,
              updated_at: now,
            },
            resolved_local_path: m.uri_or_path,
            exists_on_disk: true,
            zone: "R",
          })),
          spatial_context: null,
          detected_python_envs: [],
          conda_env: null,
          manifest_path: `${payload.root_dir}/.eostage/workspace.toml`,
          manifest_synced: true,
          active: false,
        };
      },
      workspaceV2SelectActive: async (wsId) => ({
        workspace: {
          workspace_id: wsId,
          name: "Sichuan Basin 2026",
          slug: "sichuan-basin-2026",
          root_dir: "/tmp/sichuan-2026",
          scratch_root: "/tmp/sichuan-2026/.eostage/scratch",
          default_target_id: "local",
          manifest_sha256: "abc",
          is_default: false,
          archived: false,
          created_at: "2026-04-01T00:00:00Z",
          updated_at: "2026-04-01T00:00:00Z",
        },
        mounts: [
          {
            mount: {
              mount_id: "mnt-0",
              workspace_id: wsId,
              alias: "sentinel_ro",
              uri: "/tmp/raw-sentinel",
              access_mode: "read_only_mount",
              media_hint: null,
              note: "",
              created_at: "2026-04-01T00:00:00Z",
              updated_at: "2026-04-01T00:00:00Z",
            },
            resolved_local_path: "/tmp/raw-sentinel",
            exists_on_disk: true,
            zone: "R",
          },
        ],
        spatial_context: null,
        detected_python_envs: [],
        conda_env: null,
        manifest_path: "/tmp/sichuan-2026/.eostage/workspace.toml",
        manifest_synced: true,
        active: true,
      }),
    },
  } as unknown as DesktopShellBridge);

  const { getByLabelText, getByTestId, queryByTestId } = render(
    <I18nProvider>
      <WorkspaceCreateModal
        open={true}
        onClose={() => {
          closedCount += 1;
        }}
        onCreated={(detail) => {
          createdName = detail.workspace.name;
          createdMountsCount = detail.mounts.length;
        }}
      />
    </I18nProvider>,
  );

  // Optional read-only mounts disclosure is collapsed by default
  assert.equal(queryByTestId("workspace-v2-optional-mounts-panel"), null);

  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(closedCount, 1);

  const nameInput = getByLabelText(/Project Name|项目名称|プロジェクト名/i);
  fireEvent.change(nameInput, { target: { value: "Sichuan Basin 2026" } });
  assert.match(getByTestId("workspace-v2-slug-preview").textContent ?? "", /sichuan-basin-2026/);

  // Pick local source folder via hairline box button
  fireEvent.click(getByTestId("workspace-v2-pick-source-folder-btn"));
  await waitFor(() => {
    assert.match(getByTestId("workspace-v2-selected-source-folder").textContent ?? "", /sichuan-2026/);
  });

  // Expand optional read-only mounts and stage a mount
  fireEvent.click(getByTestId("workspace-v2-optional-mounts-toggle"));
  assert.ok(getByTestId("workspace-v2-optional-mounts-panel"));
  fireEvent.change(getByLabelText(/Mount Alias|挂载别名|マウント別名/i), {
    target: { value: "sentinel_ro" },
  });
  fireEvent.change(getByLabelText(/Directory Path|目录路径|ディレクトリパス/i), {
    target: { value: "/tmp/raw-sentinel" },
  });
  fireEvent.click(getByTestId("workspace-v2-add-pending-mount-btn"));
  assert.ok(getByTestId("workspace-v2-pending-mounts-list").textContent?.includes("sentinel_ro"));

  fireEvent.click(getByTestId("workspace-v2-create-submit-btn"));

  await waitFor(() => {
    assert.equal(createdName, "Sichuan Basin 2026");
    assert.equal(createdMountsCount, 1);
  });
});

test("WorkspaceMountManager defers alias error until blur, allows numeric-start alias, and supports workspace actions", async () => {
  const created = await workspaceV2Create({
    name: "Mount Test",
    root_dir: "/tmp/mount-test",
  });
  let latestDetail = created;
  let removedOrArchived = false;

  const { getByLabelText, getByTestId, queryByTestId, getByRole, rerender } = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={latestDetail}
        onClose={() => {}}
        onUpdated={(d) => {
          latestDetail = d;
        }}
        onRemovedOrArchived={() => {
          removedOrArchived = true;
        }}
      />
    </I18nProvider>,
  );

  const aliasInput = getByLabelText(/Mount Alias|挂载别名|マウント別名/i);
  const pathInput = getByLabelText(/Directory Path|目录路径|ディレクトリパス/i);

  // Typing reserved alias should not flash error until onBlur or submit
  fireEvent.change(aliasInput, { target: { value: "scratch" } });
  assert.ok(queryByTestId("workspace-v2-alias-error") === null);
  fireEvent.blur(aliasInput);
  assert.ok(getByTestId("workspace-v2-alias-error"));

  // Numeric-start alias matches Rust ^[A-Za-z0-9_-]{1,64}$
  fireEvent.change(aliasInput, { target: { value: "2026_dem_ro" } });
  fireEvent.change(pathInput, { target: { value: "/tmp/dem-archive" } });
  fireEvent.click(getByRole("button", { name: /Add Mount|添加挂载|マウント追加/i }));

  await waitFor(() => {
    assert.equal(latestDetail.mounts.length, 1);
    assert.equal(latestDetail.mounts[0].mount.alias, "2026_dem_ro");
    assert.equal(latestDetail.mounts[0].zone, "R");
  });

  rerender(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={latestDetail}
        onClose={() => {}}
        onUpdated={(d) => {
          latestDetail = d;
        }}
        onRemovedOrArchived={() => {
          removedOrArchived = true;
        }}
      />
    </I18nProvider>,
  );

  assert.ok(getByTestId("workspace-v2-ro-mounts-list").textContent?.includes("2026_dem_ro"));
  assert.ok(getByTestId("workspace-v2-ro-mounts-list").textContent?.includes("只读挂载"));
  assert.ok(!(getByTestId("workspace-v2-ro-mounts-list").textContent ?? "").includes("[read_only_mount]"));
  assert.ok(getByTestId("workspace-v2-manifest-badge"));

  // Rename workspace & save AOI name
  fireEvent.change(getByTestId("workspace-v2-edit-name-input"), {
    target: { value: "Mount Test Renamed" },
  });
  fireEvent.click(getByTestId("workspace-v2-save-name-btn"));
  await waitFor(() => {
    assert.equal(latestDetail.workspace.name, "Mount Test Renamed");
  });

  fireEvent.change(getByTestId("workspace-v2-edit-aoi-input"), {
    target: { value: "Minjiang Upper Basin" },
  });
  fireEvent.click(getByTestId("workspace-v2-save-aoi-btn"));
  await waitFor(() => {
    assert.equal(latestDetail.spatial_context?.aoi_name, "Minjiang Upper Basin");
  });

  // Edit conda_env via dropdown and save; verify dedicated env save label (not "保存名称")
  const saveEnvBtn = getByTestId("workspace-v2-save-env-btn");
  assert.match(saveEnvBtn.textContent ?? "", /保存环境|Save env|環境を保存/);
  assert.doesNotMatch(saveEnvBtn.textContent ?? "", /保存名称|Save Name|名称を保存/);

  fireEvent.click(getByTestId("workspace-v2-env-trigger"));
  const envMenu = getByTestId("workspace-v2-env-menu");
  const condaOption = Array.from(envMenu.querySelectorAll("button")).find((b) =>
    b.textContent?.includes("eostage-geo"),
  );
  assert.ok(condaOption, "expected eostage-geo env option in dropdown");
  fireEvent.click(condaOption!);
  fireEvent.click(saveEnvBtn);
  await waitFor(() => {
    assert.equal(latestDetail.conda_env, "eostage-geo");
    assert.ok(getByTestId("workspace-v2-env-trigger").textContent?.includes("eostage-geo"));
  });

  // Close and reopen modal: persisted conda_env must be pre-selected
  rerender(
    <I18nProvider>
      <WorkspaceMountManager
        open={false}
        detail={latestDetail}
        onClose={() => {}}
        onUpdated={(d) => {
          latestDetail = d;
        }}
        onRemovedOrArchived={() => {
          removedOrArchived = true;
        }}
      />
    </I18nProvider>,
  );
  rerender(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={latestDetail}
        onClose={() => {}}
        onUpdated={(d) => {
          latestDetail = d;
        }}
        onRemovedOrArchived={() => {
          removedOrArchived = true;
        }}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.ok(getByTestId("workspace-v2-env-trigger").textContent?.includes("eostage-geo"));
  });

  // Archive workspace
  fireEvent.click(getByTestId("workspace-v2-archive-btn"));
  await waitFor(() => {
    assert.equal(removedOrArchived, true);
  });
});

test("WorkspaceCreateModal and WorkspaceMountManager portal into document.body outside clipped ancestors", async () => {
  const created = await workspaceV2Create({
    name: "Portal Study",
    root_dir: "/tmp/portal-study",
  });

  const createRender = render(
    <I18nProvider>
      <div data-testid="clipped-sidebar" style={{ transform: "translateZ(0)", overflow: "hidden" }}>
        <WorkspaceCreateModal open={true} onClose={() => {}} onCreated={() => {}} />
      </div>
    </I18nProvider>,
  );
  const clippedCreate = createRender.getByTestId("clipped-sidebar");
  assert.equal(clippedCreate.querySelector("[role='dialog']"), null);
  const portaledCreateDialog = document.body.querySelector("[role='dialog']");
  assert.ok(portaledCreateDialog);
  assert.equal(portaledCreateDialog!.parentElement, document.body);
  createRender.unmount();

  const mountRender = render(
    <I18nProvider>
      <div data-testid="clipped-sidebar-2" style={{ transform: "translateZ(0)", overflow: "hidden" }}>
        <WorkspaceMountManager
          open={true}
          detail={created}
          onClose={() => {}}
          onUpdated={() => {}}
        />
      </div>
    </I18nProvider>,
  );
  const clippedMount = mountRender.getByTestId("clipped-sidebar-2");
  assert.equal(clippedMount.querySelector("[role='dialog']"), null);
  const portaledMountDialog = document.body.querySelector("[role='dialog']");
  assert.ok(portaledMountDialog);
  assert.equal(portaledMountDialog!.parentElement, document.body);
});

test("WorkspaceMountManager supports legacy-only mode, guards open-folder when unbound, and routes legacy actions", async () => {
  const pickedIds: string[] = [];
  const unboundIds: string[] = [];
  const deletedIds: string[] = [];
  let removedCount = 0;

  const legacyDetail = {
    workspace: {
      workspace_id: "legacy-ws-1",
      name: "Legacy Project",
      slug: "legacy-ws-1",
      root_dir: null,
      scratch_root: "",
      default_target_id: "local",
      manifest_sha256: null,
      is_default: false,
      archived: false,
      created_at: "2026-04-01T00:00:00Z",
      updated_at: "2026-04-01T00:00:00Z",
    },
    mounts: [],
    spatial_context: null,
    detected_python_envs: [],
    conda_env: null,
    manifest_path: null,
    manifest_synced: true,
    active: false,
  };

  const { getByTestId, queryByTestId, rerender } = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={legacyDetail}
        isLegacyOnly={true}
        onClose={() => {}}
        onUpdated={() => {}}
        onLegacyPickFolder={async (wsId) => {
          pickedIds.push(wsId);
          return true;
        }}
        onLegacyUnbindFolder={async (wsId) => {
          unboundIds.push(wsId);
          return true;
        }}
        onLegacyDelete={async (wsId) => {
          deletedIds.push(wsId);
          return true;
        }}
        onRemovedOrArchived={() => {
          removedCount += 1;
        }}
      />
    </I18nProvider>,
  );

  // V2-only controls must be hidden in legacy-only mode
  assert.equal(queryByTestId("workspace-v2-manifest-badge"), null);
  assert.equal(queryByTestId("workspace-v2-sync-manifest-btn"), null);
  assert.equal(queryByTestId("workspace-v2-ro-mounts-list"), null);
  assert.equal(queryByTestId("workspace-v2-env-trigger"), null);
  assert.equal(queryByTestId("workspace-v2-edit-aoi-input"), null);
  assert.equal(queryByTestId("workspace-v2-archive-btn"), null);

  // Open folder button must be disabled when no folder is bound
  const openFolderBtn = getByTestId("workspace-v2-open-folder-btn") as HTMLButtonElement;
  assert.equal(openFolderBtn.disabled, true);

  fireEvent.click(getByTestId("workspace-v2-legacy-pick-folder-btn"));
  await waitFor(() => {
    assert.deepEqual(pickedIds, ["legacy-ws-1"]);
  });

  // Once bound, open folder becomes enabled and unbind button appears
  const boundLegacyDetail = {
    ...legacyDetail,
    workspace: {
      ...legacyDetail.workspace,
      root_dir: "/tmp/legacy-folder",
      scratch_root: "/tmp/legacy-folder",
    },
  };
  rerender(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={boundLegacyDetail}
        isLegacyOnly={true}
        onClose={() => {}}
        onUpdated={() => {}}
        onLegacyPickFolder={async (wsId) => {
          pickedIds.push(wsId);
          return true;
        }}
        onLegacyUnbindFolder={async (wsId) => {
          unboundIds.push(wsId);
          return true;
        }}
        onLegacyDelete={async (wsId) => {
          deletedIds.push(wsId);
          return true;
        }}
        onRemovedOrArchived={() => {
          removedCount += 1;
        }}
      />
    </I18nProvider>,
  );
  assert.equal((getByTestId("workspace-v2-open-folder-btn") as HTMLButtonElement).disabled, false);
  fireEvent.click(getByTestId("workspace-v2-legacy-unbind-folder-btn"));
  await waitFor(() => {
    assert.deepEqual(unboundIds, ["legacy-ws-1"]);
  });

  // Delete routes through onLegacyDelete (two-step confirmation on workspace-v2-delete-btn)
  fireEvent.click(getByTestId("workspace-v2-delete-btn"));
  fireEvent.click(getByTestId("workspace-v2-delete-btn"));
  await waitFor(() => {
    assert.deepEqual(deletedIds, ["legacy-ws-1"]);
    assert.equal(removedCount, 1);
  });
});

test("WorkspaceMountManager detaches active and archived sessions on V2 archive and delete", async () => {
  const movedCalls: Array<{ sessionId: string; workspaceId: string | null }> = [];
  const archivedWsIds: string[] = [];
  const deletedWsIds: string[] = [];

  const makeDetail = (id: string) => ({
    workspace: {
      workspace_id: id,
      name: `Project ${id}`,
      slug: id,
      root_dir: `/tmp/${id}`,
      scratch_root: `/tmp/${id}/.eostage/scratch`,
      default_target_id: "local",
      manifest_sha256: "abc",
      is_default: false,
      archived: false,
      created_at: "2026-04-01T00:00:00Z",
      updated_at: "2026-04-01T00:00:00Z",
    },
    mounts: [],
    spatial_context: null,
    detected_python_envs: [],
    conda_env: null,
    manifest_path: `/tmp/${id}/.eostage/workspace.toml`,
    manifest_synced: true,
    active: false,
  });

  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      workspaceV2ListPythonEnvs: async () => [],
      sessionsList: async () => [
        { session_id: "s-active", title: "Active", workspace_id: "ws-a", archived_at: null, created_at: "2026-04-01T00:00:00Z", updated_at: "2026-04-01T00:00:00Z" },
        { session_id: "s-archived", title: "Archived", workspace_id: "ws-a", archived_at: "2026-04-02T00:00:00Z", created_at: "2026-04-01T00:00:00Z", updated_at: "2026-04-01T00:00:00Z" },
        { session_id: "s-other", title: "Other", workspace_id: "ws-b", archived_at: null, created_at: "2026-04-01T00:00:00Z", updated_at: "2026-04-01T00:00:00Z" },
      ],
      sessionsMove: async (sessionId, workspaceId) => {
        movedCalls.push({ sessionId, workspaceId });
        return {
          session_id: sessionId,
          title: sessionId,
          workspace_id: workspaceId,
          created_at: "2026-04-01T00:00:00Z",
          updated_at: "2026-04-01T00:00:00Z",
        };
      },
      workspaceV2Archive: async (wsId) => {
        archivedWsIds.push(wsId);
        return makeDetail(wsId);
      },
      workspaceV2Delete: async (wsId) => {
        deletedWsIds.push(wsId);
        return { workspace_id: wsId, deleted: true };
      },
    },
  } as unknown as DesktopShellBridge);

  const first = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={makeDetail("ws-a")}
        onClose={() => {}}
        onUpdated={() => {}}
        onRemovedOrArchived={() => {}}
      />
    </I18nProvider>,
  );
  fireEvent.click(first.getByTestId("workspace-v2-archive-btn"));
  await waitFor(() => {
    assert.deepEqual(archivedWsIds, ["ws-a"]);
    assert.deepEqual(
      movedCalls.map((c) => `${c.sessionId}:${String(c.workspaceId)}`).sort(),
      ["s-active:null", "s-archived:null"],
    );
  });
  first.unmount();

  movedCalls.length = 0;
  const second = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={makeDetail("ws-a")}
        onClose={() => {}}
        onUpdated={() => {}}
        onRemovedOrArchived={() => {}}
      />
    </I18nProvider>,
  );
  fireEvent.click(second.getByTestId("workspace-v2-delete-btn"));
  fireEvent.click(second.getByTestId("workspace-v2-delete-btn"));
  await waitFor(() => {
    assert.deepEqual(deletedWsIds, ["ws-a"]);
    assert.deepEqual(
      movedCalls.map((c) => `${c.sessionId}:${String(c.workspaceId)}`).sort(),
      ["s-active:null", "s-archived:null"],
    );
  });
});

test("WorkspaceMountManager and WorkspaceCreateModal respect IME/Escape stacking, outside-click env menu, and busy guards", async () => {
  const created = await workspaceV2Create({
    name: "Escape Guard Study",
    root_dir: "/tmp/escape-guard",
  });
  let closeCount = 0;
  const { getByTestId, queryByTestId, unmount } = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={created}
        onClose={() => {
          closeCount += 1;
        }}
        onUpdated={() => {}}
      />
    </I18nProvider>,
  );

  // IME composing or keyCode 229 Escape must be ignored
  fireEvent.keyDown(document, { key: "Escape", isComposing: true });
  fireEvent.keyDown(document, { key: "Escape", keyCode: 229 });
  assert.equal(closeCount, 0);

  // Open env menu -> mousedown outside closes menu without closing modal
  fireEvent.click(getByTestId("workspace-v2-env-trigger"));
  assert.ok(getByTestId("workspace-v2-env-menu"));
  fireEvent.mouseDown(document.body);
  assert.equal(queryByTestId("workspace-v2-env-menu"), null);
  assert.equal(closeCount, 0);

  // Open env menu -> Escape closes env menu first without closing modal
  fireEvent.click(getByTestId("workspace-v2-env-trigger"));
  assert.ok(getByTestId("workspace-v2-env-menu"));
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(queryByTestId("workspace-v2-env-menu"), null);
  assert.equal(closeCount, 0);

  // Open confirmDelete -> Escape resets confirmDelete first without closing modal
  const deleteBtn = getByTestId("workspace-v2-delete-btn");
  const initialDeleteLabel = deleteBtn.textContent?.trim() ?? "";
  fireEvent.click(deleteBtn);
  assert.notEqual(deleteBtn.textContent?.trim(), initialDeleteLabel);
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(deleteBtn.textContent?.trim(), initialDeleteLabel);
  assert.equal(closeCount, 0);

  // Now idle Escape closes the modal
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(closeCount, 1);
  unmount();

  // WorkspaceCreateModal blocks Escape while submitting
  let resolveCreate: ((value: unknown) => void) | null = null;
  let createCloseCount = 0;
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      workspaceV2PickDirectory: async () => "/tmp/slow-create",
      workspaceV2Create: () =>
        new Promise((resolve) => {
          resolveCreate = resolve;
        }),
    },
  } as unknown as DesktopShellBridge);
  const createModal = render(
    <I18nProvider>
      <WorkspaceCreateModal
        open={true}
        onClose={() => {
          createCloseCount += 1;
        }}
        onCreated={() => {}}
      />
    </I18nProvider>,
  );
  fireEvent.change(createModal.getByLabelText(/Project Name|项目名称|プロジェクト名/i), {
    target: { value: "Slow Project" },
  });
  fireEvent.click(createModal.getByTestId("workspace-v2-pick-source-folder-btn"));
  await waitFor(() => {
    assert.match(createModal.getByTestId("workspace-v2-selected-source-folder").textContent ?? "", /slow-create/);
  });
  fireEvent.click(createModal.getByTestId("workspace-v2-create-submit-btn"));
  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(createCloseCount, 0);
  resolveCreate?.(created);
});

test("SidebarSessionTree syncs active V2 workspace on chat switch/create without collapse hijack", async () => {
  const selectedHistory: string[] = [];
  let activeWsId = "ws-a";

  const makeSummary = (id: string, name: string, isDefault: boolean) => ({
    workspace: {
      workspace_id: id,
      name,
      slug: id,
      root_dir: `/tmp/${id}`,
      scratch_root: `/tmp/${id}/.eostage/scratch`,
      default_target_id: "local",
      manifest_sha256: "abc",
      is_default: isDefault,
      archived: false,
      created_at: "2026-04-01T00:00:00Z",
      updated_at: "2026-04-01T00:00:00Z",
    },
    mount_count: 0,
    aoi_name: null,
    manifest_synced: true,
    active: activeWsId === id,
  });

  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      sessionsList: async () => [
        { session_id: "s-a", title: "Chat A", workspace_id: "ws-a", created_at: "2026-04-01T00:00:00Z", updated_at: "2026-04-03T00:00:00Z" },
        { session_id: "s-b", title: "Chat B", workspace_id: "ws-b", created_at: "2026-04-01T00:00:00Z", updated_at: "2026-04-02T00:00:00Z" },
        { session_id: "s-recent", title: "Standalone Chat", workspace_id: null, created_at: "2026-04-01T00:00:00Z", updated_at: "2026-04-01T00:00:00Z" },
      ],
      sessionsCreate: async (_title, wsId) => ({
        session_id: "s-new-b",
        title: "New B Chat",
        workspace_id: wsId ?? null,
        created_at: "2026-04-04T00:00:00Z",
        updated_at: "2026-04-04T00:00:00Z",
      }),
      workspacesList: async () => [],
      workspaceV2List: async () => [
        makeSummary("ws-default", "Default Workspace", true),
        makeSummary("ws-a", "Project Alpha", false),
        makeSummary("ws-b", "Project Beta", false),
      ],
      workspaceV2SelectActive: async (wsId) => {
        selectedHistory.push(wsId);
        activeWsId = wsId;
        return {
          workspace: makeSummary(wsId, wsId, wsId === "ws-default").workspace,
          mounts: [],
          spatial_context: null,
          detected_python_envs: [],
          conda_env: null,
          manifest_path: null,
          manifest_synced: true,
          active: true,
        };
      },
    },
  } as unknown as DesktopShellBridge);

  const opened: string[] = [];
  const { getByText, getByLabelText } = render(
    <I18nProvider>
      <SidebarSessionTree
        activeRoute="agent"
        activeSessionId="s-a"
        onOpenSession={(sid) => opened.push(sid)}
        onNavigate={() => {}}
      />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(getByText("Project Beta"));
    assert.ok(getByText("Chat B"));
  });

  // Collapsing Project Beta must NOT hijack workspaceV2SelectActive
  fireEvent.click(getByText("Project Beta"));
  assert.deepEqual(selectedHistory, []);
  // Re-expand Project Beta
  fireEvent.click(getByText("Project Beta"));
  assert.deepEqual(selectedHistory, []);

  // Opening Chat B inside Project Beta syncs active V2 workspace to ws-b
  fireEvent.click(getByText("Chat B"));
  await waitFor(() => {
    assert.deepEqual(selectedHistory, ["ws-b"]);
    assert.equal(opened[opened.length - 1], "s-b");
  });

  // Opening standalone Recent chat reverts active V2 workspace to default
  fireEvent.click(getByText("Standalone Chat"));
  await waitFor(() => {
    assert.deepEqual(selectedHistory, ["ws-b", "ws-default"]);
  });

  // Helper itself is a no-op when already on default for null workspace
  await syncActiveWorkspaceV2ForSession(null);
  assert.deepEqual(selectedHistory, ["ws-b", "ws-default"]);

  // Creating a chat inside Project Beta syncs active V2 workspace to ws-b
  const newInBetaBtn = getByLabelText(/Project Beta/);
  fireEvent.click(newInBetaBtn);
  await waitFor(() => {
    assert.deepEqual(selectedHistory, ["ws-b", "ws-default", "ws-b"]);
  });
});

test("WorkspaceMountManager uses dedicated env save button i18n and formats system Python envs cleanly", async () => {
  setCurrentLocale("zh-CN");
  const created = await workspaceV2Create({
    name: "Env Format Study",
    root_dir: "/tmp/env-format-study",
  });
  const detailWithSystemEnv = {
    ...created,
    conda_env: "system",
    detected_python_envs: [
      { kind: "system", name: "system", python_version: "", package_count: 12 },
      { kind: "conda", name: "eostage-geo", python_version: "3.11.9", package_count: 84 },
    ],
  };

  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      workspaceV2ListPythonEnvs: async () => detailWithSystemEnv.detected_python_envs,
    },
  } as unknown as DesktopShellBridge);

  const { getByTestId, rerender } = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={detailWithSystemEnv}
        onClose={() => {}}
        onUpdated={() => {}}
      />
    </I18nProvider>,
  );

  // Dedicated zh-CN save env button label (never "保存名称")
  assert.equal(getByTestId("workspace-v2-save-env-btn").textContent?.trim(), "保存环境");
  assert.equal(getByTestId("workspace-v2-save-name-btn").textContent?.trim(), "保存名称");

  // Trigger deduplicates "system · system" and omits empty "(Python )"
  const triggerText = getByTestId("workspace-v2-env-trigger").textContent?.trim() ?? "";
  assert.equal(triggerText, "system");
  assert.ok(!triggerText.includes("system · system"));
  assert.ok(!triggerText.includes("(Python"));

  // Open dropdown: system option has no "system · system" and no empty "Python "
  fireEvent.click(getByTestId("workspace-v2-env-trigger"));
  const menuText = getByTestId("workspace-v2-env-menu").textContent ?? "";
  assert.ok(!menuText.includes("system · system"));
  assert.ok(!menuText.includes("Python )"));
  assert.ok(menuText.includes("conda · eostage-geo"));
  assert.ok(menuText.includes("Python 3.11.9"));

  // Verify system env WITH version formats as "system (Python 3.11.9)"
  const detailWithVersionedSystem = {
    ...detailWithSystemEnv,
    detected_python_envs: [
      { kind: "system", name: "system", python_version: "3.11.9", package_count: 12 },
    ],
  };
  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      workspaceV2ListPythonEnvs: async () => detailWithVersionedSystem.detected_python_envs,
    },
  } as unknown as DesktopShellBridge);

  rerender(
    <I18nProvider>
      <WorkspaceMountManager
        open={false}
        detail={detailWithVersionedSystem}
        onClose={() => {}}
        onUpdated={() => {}}
      />
    </I18nProvider>,
  );
  rerender(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={detailWithVersionedSystem}
        onClose={() => {}}
        onUpdated={() => {}}
      />
    </I18nProvider>,
  );
  await waitFor(() => {
    assert.equal(
      getByTestId("workspace-v2-env-trigger").textContent?.trim(),
      "system (Python 3.11.9)",
    );
  });
});

test("WorkspaceMountManager preserves existing spatial context fields when renaming AOI", async () => {
  const existingGeometry = JSON.stringify({
    type: "Polygon",
    coordinates: [[[102.5, 30.1], [104.2, 30.1], [104.2, 31.8], [102.5, 31.8], [102.5, 30.1]]],
  });
  const existingViewport = JSON.stringify({ center: [103.35, 30.95], zoom: 9.5 });
  const existingBboxJson = JSON.stringify({
    west: 102.5,
    south: 30.1,
    east: 104.2,
    north: 31.8,
    crs: "EPSG:4326",
  });
  const existingTimeRangeJson = JSON.stringify({ start: "2025-01-01", end: "2026-01-01" });
  const existingExtraJson = JSON.stringify({ preferred_crs: "EPSG:32648", custom_track: 128 });

  const created = await workspaceV2Create({
    name: "Spatial Rename Preserve",
    root_dir: "/tmp/spatial-rename-preserve",
  });
  const seededDetail = {
    ...created,
    spatial_context: {
      workspace_id: created.workspace.workspace_id,
      aoi_name: "Original Valley AOI",
      aoi_bbox_json: existingBboxJson,
      aoi_geometry_json: existingGeometry,
      time_range_json: existingTimeRangeJson,
      active_basemap: "esri_world_imagery",
      viewport_json: existingViewport,
      extra_context_json: existingExtraJson,
      updated_at: "2026-04-01T00:00:00Z",
    },
  };

  let capturedPayload: Record<string, unknown> | null = null;
  let updatedDetail = seededDetail;

  registerTestDesktopShellBridge({
    kind: "tauri",
    agent: {
      workspaceV2ListPythonEnvs: async () => seededDetail.detected_python_envs,
      workspaceV2SpatialSave: async (wsId, spatial) => {
        capturedPayload = spatial as unknown as Record<string, unknown>;
        updatedDetail = {
          ...updatedDetail,
          spatial_context: {
            workspace_id: wsId,
            aoi_name: spatial.aoi_name,
            aoi_bbox_json: spatial.bbox_wgs84
              ? JSON.stringify({
                  west: spatial.bbox_wgs84[0],
                  south: spatial.bbox_wgs84[1],
                  east: spatial.bbox_wgs84[2],
                  north: spatial.bbox_wgs84[3],
                  crs: "EPSG:4326",
                })
              : null,
            aoi_geometry_json: spatial.aoi_geometry_json ?? null,
            time_range_json: spatial.time_range
              ? JSON.stringify({ start: spatial.time_range[0], end: spatial.time_range[1] })
              : null,
            active_basemap: spatial.active_basemap ?? "osm",
            viewport_json: spatial.viewport_json ?? null,
            extra_context_json: existingExtraJson,
            updated_at: "2026-04-02T00:00:00Z",
          },
        };
        return updatedDetail.spatial_context!;
      },
      workspaceV2GetDetail: async () => updatedDetail,
    },
  } as unknown as DesktopShellBridge);

  let latestFromCallback = seededDetail;
  const { getByTestId } = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={seededDetail}
        onClose={() => {}}
        onUpdated={(d) => {
          latestFromCallback = d;
        }}
      />
    </I18nProvider>,
  );

  fireEvent.change(getByTestId("workspace-v2-edit-aoi-input"), {
    target: { value: "Renamed Valley AOI" },
  });
  fireEvent.click(getByTestId("workspace-v2-save-aoi-btn"));

  await waitFor(() => {
    assert.equal(latestFromCallback.spatial_context?.aoi_name, "Renamed Valley AOI");
  });

  assert.ok(capturedPayload, "expected workspaceV2SpatialSave to be called");
  assert.equal(capturedPayload!.aoi_name, "Renamed Valley AOI");
  assert.deepEqual(capturedPayload!.bbox_wgs84, [102.5, 30.1, 104.2, 31.8]);
  assert.equal(capturedPayload!.aoi_geometry_json, existingGeometry);
  assert.deepEqual(capturedPayload!.time_range, ["2025-01-01", "2026-01-01"]);
  assert.equal(capturedPayload!.active_basemap, "esri_world_imagery");
  assert.equal(capturedPayload!.viewport_json, existingViewport);
  assert.equal(capturedPayload!.preferred_crs, "EPSG:32648");

  assert.equal(latestFromCallback.spatial_context?.aoi_geometry_json, existingGeometry);
  assert.equal(latestFromCallback.spatial_context?.aoi_bbox_json, existingBboxJson);
  assert.equal(latestFromCallback.spatial_context?.time_range_json, existingTimeRangeJson);
  assert.equal(latestFromCallback.spatial_context?.active_basemap, "esri_world_imagery");
  assert.equal(latestFromCallback.spatial_context?.viewport_json, existingViewport);
});
