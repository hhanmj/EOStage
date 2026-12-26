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
  workspaceV2Create,
  workspaceV2GetDetail,
  workspaceV2SelectActive,
} from "../../../lib/workspaceComputeBridge.ts";
import { WorkspaceCreateModal } from "./WorkspaceCreateModal.tsx";
import { WorkspaceMountManager } from "./WorkspaceMountManager.tsx";
import { WorkspaceV2Bar } from "./WorkspaceV2Bar.tsx";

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

test("WorkspaceV2Bar displays active workspace and refreshes on agent:workspace-sync", async () => {
  const created = await workspaceV2Create({
    name: "AOI Project",
    root_dir: "/tmp/aoi-project",
    initial_spatial: { aoi_name: "Minjiang Valley" },
  });
  const detail = await workspaceV2GetDetail(created.workspace.workspace_id);
  assert.equal(detail.spatial_context?.aoi_name, "Minjiang Valley");

  const { getByTestId } = render(
    <I18nProvider>
      <WorkspaceV2Bar />
    </I18nProvider>,
  );

  await waitFor(() => {
    assert.ok(getByTestId("workspace-v2-bar").textContent?.includes("Default Workspace"));
  });

  await workspaceV2SelectActive(created.workspace.workspace_id);
  window.dispatchEvent(new Event("agent:workspace-sync"));

  await waitFor(() => {
    assert.ok(getByTestId("workspace-v2-bar").textContent?.includes("AOI Project"));
    assert.ok(getByTestId("workspace-v2-aoi-badge").textContent?.includes("Minjiang Valley"));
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
