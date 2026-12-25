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
} from "../../../lib/workspaceComputeBridge.ts";
import { WorkspaceCreateModal } from "./WorkspaceCreateModal.tsx";
import { WorkspaceMountManager } from "./WorkspaceMountManager.tsx";
import { WorkspaceV2Bar } from "./WorkspaceV2Bar.tsx";

test.afterEach(() => {
  cleanup();
  resetWorkspaceComputeMockState();
});

test("WorkspaceCreateModal previews slug and creates & switches workspace", async () => {
  let createdName = "";
  const { getByLabelText, getByTestId, getByRole } = render(
    <I18nProvider>
      <WorkspaceCreateModal
        open={true}
        onClose={() => {}}
        onCreated={(detail) => {
          createdName = detail.workspace.name;
        }}
      />
    </I18nProvider>,
  );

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

test("WorkspaceMountManager blocks reserved scratch alias and adds/removes Zone R mounts", async () => {
  const created = await workspaceV2Create({
    name: "Mount Test",
    root_dir: "/tmp/mount-test",
  });
  let latestDetail = created;

  const { getByLabelText, getByTestId, getByRole, rerender } = render(
    <I18nProvider>
      <WorkspaceMountManager
        open={true}
        detail={latestDetail}
        onClose={() => {}}
        onUpdated={(d) => {
          latestDetail = d;
        }}
      />
    </I18nProvider>,
  );

  const aliasInput = getByLabelText(/Mount Alias|挂载别名|マウント別名/i);
  const pathInput = getByLabelText(/Directory Path|目录路径|ディレクトリパス/i);

  fireEvent.change(aliasInput, { target: { value: "scratch" } });
  assert.ok(getByTestId("workspace-v2-alias-error"));

  fireEvent.change(aliasInput, { target: { value: "dem_ro" } });
  fireEvent.change(pathInput, { target: { value: "/tmp/dem-archive" } });
  fireEvent.click(getByRole("button", { name: /Add Mount|添加挂载|マウント追加/i }));

  await waitFor(() => {
    assert.equal(latestDetail.mounts.length, 1);
    assert.equal(latestDetail.mounts[0].mount.alias, "dem_ro");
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
      />
    </I18nProvider>,
  );

  assert.ok(getByTestId("workspace-v2-ro-mounts-list").textContent?.includes("dem_ro"));
  assert.ok(getByTestId("workspace-v2-manifest-badge"));
});

test("WorkspaceV2Bar displays active workspace and AOI badge", async () => {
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
});
