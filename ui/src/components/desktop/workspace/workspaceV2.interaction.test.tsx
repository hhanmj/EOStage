import "../../../test-utils/setup-dom.ts";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { I18nProvider } from "../../../i18n/index.ts";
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
  resetWorkspaceComputeMockState();
});

test("WorkspaceCreateModal previews slug, closes on Escape, and creates & switches workspace", async () => {
  let createdName = "";
  let closedCount = 0;
  const { getByLabelText, getByTestId, getByRole } = render(
    <I18nProvider>
      <WorkspaceCreateModal
        open={true}
        onClose={() => {
          closedCount += 1;
        }}
        onCreated={(detail) => {
          createdName = detail.workspace.name;
        }}
      />
    </I18nProvider>,
  );

  fireEvent.keyDown(document, { key: "Escape" });
  assert.equal(closedCount, 1);

  const nameInput = getByLabelText(/Workspace Name|工作区名称|ワークスペース名/i);
  const rootInput = getByLabelText(/Local Root|本地根目录|ローカルルート/i);
  fireEvent.change(nameInput, { target: { value: "Sichuan Basin 2026" } });
  fireEvent.change(rootInput, { target: { value: "/tmp/sichuan-2026" } });

  assert.match(getByTestId("workspace-v2-slug-preview").textContent ?? "", /sichuan-basin-2026/);

  const submitBtn = getByRole("button", { name: /Create & Switch|创建并切换|作成して切替/i });
  fireEvent.click(submitBtn);

  await waitFor(() => {
    assert.equal(createdName, "Sichuan Basin 2026");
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

  // Edit conda_env via dropdown and save
  fireEvent.click(getByTestId("workspace-v2-env-trigger"));
  const envMenu = getByTestId("workspace-v2-env-menu");
  const condaOption = Array.from(envMenu.querySelectorAll("button")).find((b) =>
    b.textContent?.includes("eostage-geo"),
  );
  assert.ok(condaOption, "expected eostage-geo env option in dropdown");
  fireEvent.click(condaOption!);
  fireEvent.click(getByTestId("workspace-v2-save-env-btn"));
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
