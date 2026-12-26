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
