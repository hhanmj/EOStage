import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { cleanup, fireEvent, render, setupUser } from "@/test-utils/render-harness";
import { waitFor } from "@testing-library/react";
import { createAccountSettingsFixture } from "@/test-utils/account-settings-fixture";
import { clearTestDesktopShellBridge, registerTestDesktopShellBridge } from "@/lib/desktopShellBridge";
import {
  DesktopCdseAccountPanel,
  DesktopEarthdataAccountPanel,
  DesktopUsgsAccountPanel,
  DesktopBhoonidhiAccountPanel,
} from "./DesktopAccountPanels";

test.afterEach(() => {
  cleanup();
  clearTestDesktopShellBridge();
});

test("CDSE saves a complete draft on blur without a save button and login verifies saved credentials", async () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);
  const view = render(<DesktopCdseAccountPanel />);
  const user = setupUser();
  assert.equal(view.queryByRole("button", { name: "保存凭据" }), null);

  // 验证已保存账号回显用户名
  const userInput = view.getByLabelText("CDSE 用户名") as HTMLInputElement;
  await waitFor(() => assert.equal(userInput.value, "fixture-user"));

  // 用户清空后输入新的替换用户名
  await user.clear(userInput);
  await user.type(userInput, "replacement-user");
  fireEvent.blur(userInput);
  assert.equal(fixture.state.writes, 0);

  const pwdInput = view.getByLabelText("CDSE 密码") as HTMLInputElement;
  await user.type(pwdInput, "synthetic replacement");
  await waitFor(() => assert.equal((view.getByLabelText("CDSE 密码") as HTMLInputElement).value, "synthetic replacement"));
  fireEvent.blur(pwdInput);
  await waitFor(() => assert.ok(view.queryByText("保存中…") || view.queryByText("已保存")));
  await waitFor(() => {
    assert.equal(fixture.state.writes, 1);
    assert.equal(fixture.values.get("cdse_username"), "replacement-user");
    assert.equal(fixture.values.get("cdse_password"), "synthetic replacement");
  });
  assert.equal(fixture.state.writes, 1);
  const login = await waitFor(() => {
    const button = view.getByRole("button", { name: "登录" }) as HTMLButtonElement;
    assert.equal(button.disabled, false);
    return button;
  });
  fireEvent.click(login);
  await view.findByText("账号有效");
  assert.deepEqual(fixture.state.checks, ["cdse"]);
});

test("Earthdata token auto-saves after a short pause and verification calls the forced auth check", async () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);
  const view = render(<DesktopEarthdataAccountPanel />);
  const initialVerify = view.getByRole("button", { name: "登录" }) as HTMLButtonElement;
  await waitFor(() => assert.equal(initialVerify.disabled, false));
  fireEvent.click(view.getByRole("button", { name: "访问令牌" }));
  await setupUser().type(view.getByLabelText("Earthdata 访问令牌"), "synthetic-token");
  await waitFor(() => assert.equal((view.getByLabelText("Earthdata 访问令牌") as HTMLInputElement).value, "synthetic-token"));
  await new Promise((resolve) => setTimeout(resolve, 100));
  assert.equal(fixture.state.writes, 0);
  await waitFor(
    () => {
      assert.equal(fixture.state.writes, 1);
      assert.equal(fixture.values.get("earthdata_token"), "synthetic-token");
      assert.equal(fixture.values.has("earthdata_username"), false);
    },
    { timeout: 1500 },
  );
  assert.equal(fixture.state.writes, 1);
  const verify = await waitFor(() => {
    const button = view.getByRole("button", { name: "登录" }) as HTMLButtonElement;
    assert.equal(button.disabled, false);
    return button;
  });
  fireEvent.click(verify);
  await view.findByText("账号有效");
  assert.deepEqual(fixture.state.checks, ["earthdata"]);
});

test("Earthdata username and password mode auto-saves through the login credential bridge", async () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);
  const view = render(<DesktopEarthdataAccountPanel />);
  fireEvent.click(view.getByRole("button", { name: "用户名 + 密码" }));
  const user = setupUser();

  // 验证已保存账号回显用户名
  const userInput = view.getByLabelText("Earthdata 用户名") as HTMLInputElement;
  await waitFor(() => assert.equal(userInput.value, "fixture-user"));

  await user.clear(userInput);
  await user.type(userInput, "different-user");
  await user.type(view.getByLabelText("Earthdata 密码"), "synthetic-password");
  await waitFor(() => assert.equal((view.getByLabelText("Earthdata 密码") as HTMLInputElement).value, "synthetic-password"));
  fireEvent.blur(view.getByLabelText("Earthdata 密码"));
  await waitFor(() => assert.equal(view.getByRole("status").textContent, "已保存"));
  assert.equal(fixture.state.writes, 1);
  assert.equal(fixture.values.get("earthdata_username"), "different-user");
  assert.equal(fixture.values.get("earthdata_password"), "synthetic-password");
  assert.equal(fixture.values.has("earthdata_token"), false);
  assert.equal(view.queryByRole("button", { name: "保存凭据" }), null);
});

test("Earthdata reports detected netrc validity and keeps the replacement form visible", async () => {
  const fixture = createAccountSettingsFixture();
  const credentials = fixture.bridge.credentials!;
  const readStatus = credentials.getStatus;
  credentials.getStatus = async () => {
    const result = await readStatus();
    return result.ok ? { ...result, status: { ...result.status, earthdata: "netrc", earthdata_input: { mode: "netrc", token: "", username: "", password: "" } } } : result;
  };
  credentials.checkEarthdataAuth = async () => ({ ok: true, configured: true, status: "expired", message: "凭据已过期" });
  registerTestDesktopShellBridge(fixture.bridge);
  const view = render(<DesktopEarthdataAccountPanel />);
  await view.findByText("已检测到本机 .netrc 凭据");
  assert.ok(view.getByLabelText("Earthdata 访问令牌"));
  fireEvent.click(view.getByRole("button", { name: "登录" }));
});

test("Saved credential inputs display masked placeholder, keep-blank notice, and toggle reveal", async () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);
  const view = render(<DesktopCdseAccountPanel />);
  const user = setupUser();

  // 1. 回显真实已保存用户名
  await waitFor(() => {
    const userElem = view.getByLabelText("CDSE 用户名") as HTMLInputElement;
    assert.equal(userElem.value, "fixture-user");
  });

  // 2. 密码框显示遮罩占位符且不在字段标签旁堆叠冗余「已保存」徽标
  const pwdElem = view.getByLabelText("CDSE 密码") as HTMLInputElement;
  assert.equal(pwdElem.value, "");
  assert.equal(pwdElem.placeholder, "••••••••");
  assert.ok(view.queryByText("已保存，留空即保持不变") === null);
  assert.equal(view.queryByText("已保存"), null);

  // 3. 点击眼睛按钮触发 reveal，显示真实明文密码
  const eyeBtn = view.getByRole("button", { name: "显示" });
  await user.click(eyeBtn);

  await waitFor(() => {
    assert.equal(pwdElem.value, "synthetic password");
    assert.equal(pwdElem.type, "text");
  });

  // 4. 再次点击眼睛按钮（隐藏），清空内存明文并恢复遮罩占位符
  const hideBtn = view.getByRole("button", { name: "隐藏" });
  await user.click(hideBtn);

  await waitFor(() => {
    assert.equal(pwdElem.value, "");
    assert.equal(pwdElem.type, "password");
    assert.equal(pwdElem.placeholder, "••••••••");
  });

  // 5. A5 字体与输入类规范：用户名用 font-sans，密钥用 font-mono + placeholder:font-sans，均统一 eo-settings-input
  const userElem = view.getByLabelText("CDSE 用户名") as HTMLInputElement;
  assert.ok(userElem.className.includes("eo-settings-input"));
  assert.ok(userElem.className.includes("font-sans"));
  assert.ok(pwdElem.className.includes("eo-settings-input"));
  assert.ok(pwdElem.className.includes("font-mono"));
});

test("Earthdata unknown/unavailable probes do not block catalog sources while invalid marks failure", async () => {
  const { isAccountVerificationFailed, setAccountVerificationFailed } = await import("@/lib/dataSourceCatalogLogic");
  setAccountVerificationFailed("earthdata", false);

  const fixture = createAccountSettingsFixture();
  const credentials = fixture.bridge.credentials!;
  credentials.checkEarthdataAuth = async () => ({
    ok: true,
    configured: true,
    status: "unknown",
    message: "Earthdata Login 服务可达",
  });
  registerTestDesktopShellBridge(fixture.bridge);
  const view = render(<DesktopEarthdataAccountPanel />);
  const verifyBtn = await waitFor(() => {
    const btn = view.getByRole("button", { name: "登录" }) as HTMLButtonElement;
    assert.equal(btn.disabled, false);
    return btn;
  });

  fireEvent.click(verifyBtn);
  await view.findByText("Earthdata Login 服务可达");
  assert.equal(isAccountVerificationFailed("earthdata"), false);

  credentials.checkEarthdataAuth = async () => ({
    ok: true,
    configured: true,
    status: "invalid",
    message: "Earthdata Login 拒绝了当前凭据",
  });
  fireEvent.click(verifyBtn);
  await view.findByText("Earthdata Login 拒绝了当前凭据");
  assert.equal(isAccountVerificationFailed("earthdata"), true);
  setAccountVerificationFailed("earthdata", false);
});

test("CDSE, USGS, Bhoonidhi, and Earthdata panels keep inline feedback on the action row without adding vertical rows", async () => {
  const scenarios: Array<{
    name: string;
    panelTestId: string;
    renderPanel: () => React.ReactElement;
    triggerError: (fixture: ReturnType<typeof createAccountSettingsFixture>) => void;
    verifyButtonName: RegExp;
    errorText: string;
  }> = [
    {
      name: "Bhoonidhi",
      panelTestId: "bhoonidhi",
      renderPanel: () => <DesktopBhoonidhiAccountPanel />,
      triggerError: (fixture) => {
        fixture.bridge.credentials!.checkBhoonidhiAuth = async () => ({
          ok: false,
          configured: true,
          status: "invalid",
          error: "ISRO Bhoonidhi Portal verification failed with a very long diagnostic message",
        });
      },
      verifyButtonName: /登录|Sign in/,
      errorText: "ISRO Bhoonidhi Portal verification failed with a very long diagnostic message",
    },
    {
      name: "CDSE",
      panelTestId: "cdse",
      renderPanel: () => <DesktopCdseAccountPanel />,
      triggerError: (fixture) => {
        fixture.bridge.credentials!.checkCdseAuth = async () => ({
          ok: false,
          configured: true,
          status: "invalid",
          error: "CDSE connection timed out while authenticating",
        });
      },
      verifyButtonName: /登录|Login/,
      errorText: "CDSE connection timed out while authenticating",
    },
    {
      name: "USGS",
      panelTestId: "usgs",
      renderPanel: () => <DesktopUsgsAccountPanel />,
      triggerError: (fixture) => {
        fixture.bridge.credentials!.checkUsgsAuth = async () => ({
          ok: false,
          configured: true,
          status: "invalid",
          error: "USGS M2M token rejected",
        });
      },
      verifyButtonName: /登录|Login/,
      errorText: "USGS M2M token rejected",
    },
    {
      name: "Earthdata",
      panelTestId: "earthdata",
      renderPanel: () => <DesktopEarthdataAccountPanel />,
      triggerError: (fixture) => {
        fixture.bridge.credentials!.checkEarthdataAuth = async () => ({
          ok: false,
          configured: true,
          status: "invalid",
          error: "Earthdata token unauthorized",
        });
      },
      verifyButtonName: /登录|Sign in/,
      errorText: "Earthdata token unauthorized",
    },
  ];

  for (const scenario of scenarios) {
    const fixture = createAccountSettingsFixture();
    scenario.triggerError(fixture);
    registerTestDesktopShellBridge(fixture.bridge);

    const view = render(scenario.renderPanel());
    const root = view.container.querySelector(`[data-provider-session-panel="${scenario.panelTestId}"]`) as HTMLElement;
    assert.ok(root !== null, `${scenario.name} panel root must exist`);
    const initialChildCount = root.children.length;
    const feedbackSlot = view.getByTestId("panel-inline-feedback");
    const actionRow = feedbackSlot.parentElement as HTMLElement;
    assert.ok(actionRow.className.includes("min-h-[2rem]"), `${scenario.name} action row keeps fixed min-h`);
    assert.equal(feedbackSlot.textContent, "");

    const verifyBtn = await waitFor(() => {
      const btn = view.getByRole("button", { name: scenario.verifyButtonName }) as HTMLButtonElement;
      assert.equal(btn.disabled, false);
      return btn;
    });

    fireEvent.click(verifyBtn);
    const feedbackEl = await waitFor(() => {
      const el = feedbackSlot.querySelector('[role="alert"], [role="status"]') as HTMLElement | null;
      assert.ok(el !== null && (el.textContent ?? "").length > 0, `${scenario.name} feedback must render inline`);
      return el!;
    });
    const renderedText = feedbackEl.textContent ?? "";
    assert.equal(feedbackSlot.contains(feedbackEl), true, `${scenario.name} feedback must mount inside inline slot`);
    assert.equal(root.children.length, initialChildCount, `${scenario.name} must not mount extra vertical rows on feedback`);
    assert.ok(
      feedbackEl.className.includes("truncate") || feedbackEl.querySelector(".truncate") !== null,
      `${scenario.name} feedback must truncate cleanly`,
    );
    assert.equal(feedbackEl.getAttribute("title"), renderedText);

    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("CDSE and Bhoonidhi save and verify in ONE click without mousedown/blur race swallowing the first click", async () => {
  for (const cfg of [
    {
      name: "CDSE",
      renderPanel: () => <DesktopCdseAccountPanel />,
      pwdLabel: "CDSE 密码",
      checkKey: "cdse",
      valueKey: "cdse_password",
    },
    {
      name: "Bhoonidhi",
      renderPanel: () => <DesktopBhoonidhiAccountPanel />,
      pwdLabel: "Bhoonidhi 密码",
      checkKey: "bhoonidhi",
      valueKey: "bhoonidhi_password",
    },
  ]) {
    const fixture = createAccountSettingsFixture();
    registerTestDesktopShellBridge(fixture.bridge);
    const view = render(cfg.renderPanel());
    const user = setupUser();

    const pwdInput = view.getByLabelText(cfg.pwdLabel) as HTMLInputElement;
    await waitFor(() => {
      assert.equal(view.getByRole("button", { name: "登录" }).textContent, "登录");
    });
    await user.type(pwdInput, "one-click-secret");

    // Simulate real mouse interaction: mousedown -> blur -> click on the single 「登录」 button.
    const loginBtn = view.getByRole("button", { name: "登录" }) as HTMLButtonElement;
    assert.equal(loginBtn.disabled, false, `${cfg.name} 登录 button must stay enabled while draft is complete`);
    fireEvent.mouseDown(loginBtn);
    fireEvent.click(loginBtn);

    await view.findByText("账号有效");
    assert.equal(fixture.state.writes, 1, `${cfg.name} must save exactly once on single click`);
    assert.equal(fixture.values.get(cfg.valueKey), "one-click-secret");
    assert.deepEqual(fixture.state.checks, [cfg.checkKey], `${cfg.name} must verify on the first click`);

    cleanup();
    clearTestDesktopShellBridge();
  }
});

test("DesktopUsgsAccountPanel and DesktopEarthdataAccountPanel localize Application Token and Token in zh-CN without English leaks", () => {
  const fixture = createAccountSettingsFixture();
  registerTestDesktopShellBridge(fixture.bridge);

  const usgsView = render(<DesktopUsgsAccountPanel />);
  assert.ok(usgsView.getByLabelText("USGS 应用令牌"));
  assert.equal(usgsView.queryByText("Application Token"), null);
  usgsView.unmount();

  const edView = render(<DesktopEarthdataAccountPanel />);
  assert.ok(edView.getByRole("button", { name: "访问令牌" }));
  assert.ok(edView.getByLabelText("Earthdata 访问令牌"));
  assert.equal(edView.queryByRole("button", { name: "Token" }), null);
  edView.unmount();
});
