import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import React from "react";
import { waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import { I18nProvider, LOCALE_STORAGE_KEY, useI18n } from "../../i18n";
import {
  WEATHER_CREDENTIALS_CHANGED_EVENT,
  setWeatherInvokerForTest,
} from "../../shell/api/weather";
import { CdsApiKeyCredentialCard } from "./CdsApiKeyCredentialCard";
import { AccountsSettingsTab } from "../../shell/components/settings/AccountsSettingsTab";

const SYNTHETIC_CDS_KEY = "SYNTHETIC_CDS_API_KEY_NEVER_ECHO";

function makeStatus(cds: string) {
  return {
    ok: true,
    cdse: "none",
    usgs: "none",
    earthdata: "none",
    earthdata_input: {},
    bhoonidhi: "none",
    opentopography: "none",
    gacos: "none",
    cds,
  };
}

afterEach(() => {
  cleanup();
  setWeatherInvokerForTest(null);
  window.localStorage.removeItem(LOCALE_STORAGE_KEY);
});

describe("CdsApiKeyCredentialCard", () => {
  it("loads presence-only status, clears draft immediately on dispatch, locks Clear during Save, and emits credentials-changed", async () => {
    let cdsSource = "none";
    const receivedKeys: string[] = [];
    const changedEvents: unknown[] = [];
    const onChanged = (e: Event) => {
      changedEvents.push((e as CustomEvent).detail);
    };
    window.addEventListener(WEATHER_CREDENTIALS_CHANGED_EVENT, onChanged);

    let resolveSave: (() => void) | null = null;
    setWeatherInvokerForTest(async <T,>(command: string, args?: Record<string, unknown>) => {
      if (command === "credential_status") {
        return makeStatus(cdsSource) as T;
      }
      if (command === "credential_save_cds_key") {
        receivedKeys.push(String(args?.apiKey ?? ""));
        await new Promise<void>((resolve) => {
          resolveSave = resolve;
        });
        cdsSource = "keychain";
        return { ok: true, removed: false, status: makeStatus(cdsSource) } as T;
      }
      if (command === "credential_clear_cds_key") {
        cdsSource = "none";
        return { ok: true, removed: true, status: makeStatus(cdsSource) } as T;
      }
      throw new Error(`unexpected command ${command}`);
    });

    try {
      window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
      const view = render(
        <I18nProvider>
          <CdsApiKeyCredentialCard />
        </I18nProvider>,
      );

      await waitFor(() => {
        assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
      });

      const input = view.getByTestId("cds-api-key-input") as HTMLInputElement;
      assert.equal(input.type, "password");
      fireEvent.change(input, { target: { value: SYNTHETIC_CDS_KEY } });
      fireEvent.click(view.getByTestId("cds-api-save-btn"));

      await waitFor(() => {
        assert.equal(input.value, "");
        assert.equal(receivedKeys.length, 1);
      });
      assert.equal(receivedKeys[0], SYNTHETIC_CDS_KEY);
      assert.equal((view.getByTestId("cds-api-clear-btn") as HTMLButtonElement).disabled, true);
      assert.ok(!view.container.innerHTML.includes(SYNTHETIC_CDS_KEY));

      resolveSave?.();
      await waitFor(() => {
        assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Keychain");
      });

      fireEvent.click(view.getByTestId("cds-api-clear-btn"));
      const confirmDialog = await waitFor(() => view.getByTestId("cds-api-clear-confirm"));
      fireEvent.click(confirmDialog.querySelectorAll("button")[1] as HTMLButtonElement);

      await waitFor(() => {
        assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
      });
      assert.deepEqual(changedEvents, [{ accountId: "cds" }, { accountId: "cds" }]);
    } finally {
      window.removeEventListener(WEATHER_CREDENTIALS_CHANGED_EVENT, onChanged);
    }
  });

  it("rejects control characters before trim and never shows success when post-save status is unavailable", async () => {
    let saveCalls = 0;
    setWeatherInvokerForTest(async <T,>(command: string) => {
      if (command === "credential_status") return makeStatus("none") as T;
      if (command === "credential_save_cds_key") {
        saveCalls += 1;
        return { ok: true, removed: false, status: makeStatus("unavailable") } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <CdsApiKeyCredentialCard />
      </I18nProvider>,
    );

    await waitFor(() => {
      assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
    });

    const input = view.getByTestId("cds-api-key-input") as HTMLInputElement;
    // White-space control char caught before trim
    fireEvent.change(input, { target: { value: "bad key with spaces" } });
    fireEvent.click(view.getByTestId("cds-api-save-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("cds-api-feedback").getAttribute("role"), "alert");
    });
    assert.equal(saveCalls, 0);
    assert.equal(input.value, "");

    // Save returning unavailable MUST NOT render success
    fireEvent.change(input, { target: { value: SYNTHETIC_CDS_KEY } });
    fireEvent.click(view.getByTestId("cds-api-save-btn"));
    await waitFor(() => {
      assert.equal(saveCalls, 1);
      assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Unavailable");
      assert.equal(view.getByTestId("cds-api-feedback").getAttribute("role"), "alert");
    });
    assert.ok(!view.container.innerHTML.includes(SYNTHETIC_CDS_KEY));
  });

  it("mounts cleanly in AccountsSettingsTab without unsolicited alert or breaking [id^='account-card-']", async () => {
    setWeatherInvokerForTest(null);
    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider>
        <AccountsSettingsTab />
      </I18nProvider>,
    );

    const card = await waitFor(() =>
      view.container.querySelector("#cds-api-settings-card") as HTMLElement,
    );
    assert.ok(card);
    assert.equal(card.querySelector('[role="alert"]'), null);
    assert.equal(card.getAttribute("data-cds-credential-status"), "none");
    const accountIds = Array.from(view.container.querySelectorAll("[id^='account-card-']")).map(
      (el) => el.id,
    );
    assert.ok(!accountIds.includes("cds-api-settings-card"));
  });

  it("refuses keychain success when save returns env/rc_file, reacts to external credentials-changed, and serializes unmount+remount Clear behind Save", async () => {
    const order: string[] = [];
    let currentSource = "none";
    let releaseSave: (() => void) | null = null;
    setWeatherInvokerForTest(async <T,>(command: string) => {
      if (command === "credential_status") {
        return makeStatus(currentSource) as T;
      }
      if (command === "credential_save_cds_key") {
        order.push("start:save");
        if (releaseSave === null && order.length === 1) {
          return { ok: true, removed: false, status: makeStatus("env") } as T;
        }
        await new Promise<void>((resolve) => {
          releaseSave = resolve;
        });
        currentSource = "keychain";
        order.push("end:save");
        return { ok: true, removed: false, status: makeStatus(currentSource) } as T;
      }
      if (command === "credential_clear_cds_key") {
        order.push("start:clear");
        currentSource = "none";
        order.push("end:clear");
        return { ok: true, removed: true, status: makeStatus(currentSource) } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view1 = render(
      <I18nProvider>
        <CdsApiKeyCredentialCard />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.equal(view1.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
    });

    // Save masked by env must show alert, NOT keychain success
    const input1 = view1.getByTestId("cds-api-key-input") as HTMLInputElement;
    fireEvent.change(input1, { target: { value: SYNTHETIC_CDS_KEY } });
    fireEvent.click(view1.getByTestId("cds-api-save-btn"));
    await waitFor(() => {
      assert.equal(view1.getByTestId("cds-api-status-badge").textContent?.trim(), "Environment");
      assert.equal(view1.getByTestId("cds-api-feedback").getAttribute("role"), "alert");
    });

    // Portal link uses high-contrast semantic token (no low-contrast text-primary)
    const portalLink = view1.getByTestId("cds-api-portal-link");
    assert.ok(!portalLink.className.includes("text-primary"));
    assert.ok(portalLink.className.includes("text-sp-text"));

    // Header keeps status badge strictly top-right on the title line without wrapping
    const statusBadge = view1.getByTestId("cds-api-status-badge");
    const headerRow = statusBadge.parentElement;
    assert.ok(headerRow !== null);
    assert.equal(headerRow!.className.includes("flex-wrap"), false);
    assert.ok(headerRow!.className.includes("justify-between"));
    assert.ok(headerRow!.className.includes("items-start"));
    assert.ok(statusBadge.className.includes("shrink-0"));
    assert.ok(headerRow!.firstElementChild?.className.includes("flex-1"));

    // Start in-flight Save on mount 1, unmount immediately, remount as mount 2 with keychain status,
    // and trigger Clear -> FIFO queue must finish Save BEFORE starting Clear!
    fireEvent.change(input1, { target: { value: SYNTHETIC_CDS_KEY } });
    fireEvent.click(view1.getByTestId("cds-api-save-btn"));
    await waitFor(() => {
      assert.equal(order.filter((x) => x === "start:save").length, 2);
    });
    view1.unmount();

    currentSource = "keychain";
    const view2 = render(
      <I18nProvider>
        <CdsApiKeyCredentialCard />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.equal(view2.getByTestId("cds-api-status-badge").textContent?.trim(), "Keychain");
    });
    fireEvent.click(view2.getByTestId("cds-api-clear-btn"));
    const confirmDialog = await waitFor(() => view2.getByTestId("cds-api-clear-confirm"));
    fireEvent.click(confirmDialog.querySelectorAll("button")[1] as HTMLButtonElement);
    await new Promise((r) => setTimeout(r, 15));
    assert.ok(!order.includes("start:clear"), "Clear must wait for unmounted Save to finish");
    releaseSave?.();
    await waitFor(() => {
      assert.ok(order.includes("end:clear"));
    });
    assert.ok(order.indexOf("end:save") < order.indexOf("start:clear"));
    assert.equal(view2.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");

    // External eostage:credentials-changed event refreshes status cleanly
    currentSource = "rc_file";
    window.dispatchEvent(
      new window.CustomEvent(WEATHER_CREDENTIALS_CHANGED_EVENT, { detail: { accountId: "cds" } }),
    );
    await waitFor(() => {
      assert.equal(view2.getByTestId("cds-api-status-badge").textContent?.trim(), "RC File");
    });
  });

  it("does not stick saving=true when real useI18n().setLocale switches to zh-CN mid-Save", async () => {
    let releaseSave: (() => void) | null = null;
    setWeatherInvokerForTest(async <T,>(command: string) => {
      if (command === "credential_status") return makeStatus("none") as T;
      if (command === "credential_save_cds_key") {
        await new Promise<void>((resolve) => {
          releaseSave = resolve;
        });
        return { ok: true, removed: false, status: makeStatus("keychain") } as T;
      }
      throw new Error(`unexpected ${command}`);
    });

    function LocaleHarness() {
      const { setLocale } = useI18n();
      return (
        <>
          <button
            type="button"
            data-testid="switch-zh-btn"
            onClick={() => setLocale("zh-CN")}
          >
            zh
          </button>
          <CdsApiKeyCredentialCard />
        </>
      );
    }

    window.localStorage.setItem(LOCALE_STORAGE_KEY, "en");
    const view = render(
      <I18nProvider initialLocale="en">
        <LocaleHarness />
      </I18nProvider>,
    );
    await waitFor(() => {
      assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "Not Configured");
    });

    const input = view.getByTestId("cds-api-key-input") as HTMLInputElement;
    fireEvent.change(input, { target: { value: SYNTHETIC_CDS_KEY } });
    fireEvent.click(view.getByTestId("cds-api-save-btn"));
    await waitFor(() => {
      assert.equal((view.getByTestId("cds-api-save-btn") as HTMLButtonElement).disabled, true);
    });

    // Real runtime locale switch via useI18n().setLocale("zh-CN") while Save is in flight
    fireEvent.click(view.getByTestId("switch-zh-btn"));
    await waitFor(() => {
      assert.equal(view.getByTestId("cds-api-save-btn").getAttribute("aria-busy"), "true");
      assert.ok(view.getByTestId("cds-api-save-btn").textContent?.includes("正在保存…"));
    });

    releaseSave?.();
    await waitFor(() => {
      assert.equal(
        view.getByTestId("cds-api-credential-card").getAttribute("data-cds-credential-status"),
        "keychain",
      );
      assert.equal(view.getByTestId("cds-api-status-badge").textContent?.trim(), "系统钥匙串");
      assert.equal(view.getByTestId("cds-api-save-btn").getAttribute("aria-busy"), null);
      assert.equal((view.getByTestId("cds-api-clear-btn") as HTMLButtonElement).disabled, false);
    });
  });
});
