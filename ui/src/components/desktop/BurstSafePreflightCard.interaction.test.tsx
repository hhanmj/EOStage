import "../../test-utils/setup-dom";
import assert from "node:assert/strict";
import test from "node:test";
import React from "react";
import { act, waitFor } from "@testing-library/react";
import { cleanup, fireEvent, render } from "../../test-utils/render-harness";
import type {
  BurstSafeProbeResponse,
  ProcessorStatus,
  SafePreflightMode,
  SafePreflightReport,
  SafeSwathPreflightReport,
} from "@/shell/api/burstSafe";
import {
  BurstSafePreflightCard,
  type BurstSafeApi,
} from "./BurstSafePreflightCard";

test.afterEach(() => {
  cleanup();
});

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeProbe(overrides: Partial<BurstSafeProbeResponse> = {}): BurstSafeProbeResponse {
  return {
    conda_env_path: "/opt/conda/envs/insar",
    python_executable: "/opt/conda/envs/insar/bin/python",
    burst2safe_available: true,
    burst2safe_version: "0.8.2",
    gdal_available: true,
    tifffile_available: true,
    valid_burst_pairs: 2,
    incomplete_burst_dirs: 0,
    install_hint: "conda install -c conda-forge burst2safe",
    ...overrides,
  };
}

function makeSwath(overrides: Partial<SafeSwathPreflightReport> = {}): SafeSwathPreflightReport {
  return {
    swath_stem: "s1a-iw1-vv",
    tiff_rel_path: "measurement/s1a-iw1-vv.tiff",
    xml_rel_path: "annotation/s1a-iw1-vv.xml",
    tiff_image_width: 21351,
    xml_number_of_samples: 21351,
    xml_samples_per_burst: 21351,
    width_aligned: true,
    number_of_samples_patched: false,
    slice_list_self_closing_detected: false,
    slice_list_patched: false,
    issues: [],
    ...overrides,
  };
}

function makeReport(
  mode: SafePreflightMode,
  processors: Record<"isce2" | "gamma" | "gmtsar" | "snap", ProcessorStatus>,
  swathOverrides: Partial<SafeSwathPreflightReport> = {},
): SafePreflightReport {
  return {
    safe_dir: "/data/safe/out.SAFE",
    mode,
    overall_ok: true,
    patched_file_count: swathOverrides.number_of_samples_patched ? 1 : 0,
    swaths: [makeSwath(swathOverrides)],
    processors,
    issues: [],
  };
}

function makeExportResponse(): Awaited<ReturnType<BurstSafeApi["export"]>> {
  return {
    safe_dir: "/data/safe/out.SAFE",
    source_files_preserved: true,
    preflight: makeReport("inspect_and_patch", {
      isce2: "ready",
      gamma: "ready",
      gmtsar: "ready",
      snap: "advisory_untested",
    }),
    elapsed_ms: 10,
  };
}

function makeApi(overrides: Partial<BurstSafeApi> = {}): BurstSafeApi {
  return {
    probe: async () => makeProbe(),
    export: async (request) => ({
      safe_dir: request.output_dir,
      source_files_preserved: true,
      preflight: makeReport("inspect_and_patch", {
        isce2: "ready",
        gamma: "ready",
        gmtsar: "ready",
        snap: "advisory_untested",
      }),
      elapsed_ms: 10,
    }),
    validate: async (request) =>
      makeReport(request.mode, {
        isce2: "ready",
        gamma: "ready",
        gmtsar: "ready",
        snap: "advisory_untested",
      }),
    cancel: async () => ({ cancelled: true }),
    ...overrides,
  };
}

test("missing burst2safe keeps pure-Rust SAFE verification available and exposes recovery routes", async () => {
  let openedRuntimeSettings = false;
  let openedHyp3 = false;
  const api = makeApi({
    probe: async () =>
      makeProbe({
        burst2safe_available: false,
        burst2safe_version: null,
        gdal_available: false,
        tifffile_available: false,
        valid_burst_pairs: 0,
        incomplete_burst_dirs: 1,
      }),
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/existing.SAFE"
      onOpenRuntimeSettings={() => {
        openedRuntimeSettings = true;
      }}
      onOpenInsarHyp3={() => {
        openedHyp3 = true;
      }}
    />,
  );

  await view.findByTestId("burst-safe-missing-burst2safe");
  assert.match(view.getByTestId("burst-safe-missing-burst2safe").textContent ?? "", /conda install -c conda-forge burst2safe/);
  assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, true);
  assert.equal((view.getByTestId("burst-safe-validate") as HTMLButtonElement).disabled, false);

  fireEvent.click(view.getByTestId("burst-safe-open-runtime-settings"));
  fireEvent.click(view.getByTestId("burst-safe-open-hyp3"));
  assert.equal(openedRuntimeSettings, true);
  assert.equal(openedHyp3, true);
});

test("plain Tauri ShellError probe rejection renders its readable context", async () => {
  const api = makeApi({
    probe: async () => {
      throw {
        code: "BURST_ASSET_PAIR_INCOMPLETE",
        message_key: "insar.burst_safe.error",
        context: "缺少匹配的 .xml 侧车文件",
      };
    },
  });

  const view = render(<BurstSafePreflightCard apiOverride={api} burstInputDir="/data/bursts" />);

  const alert = await view.findByRole("alert");
  assert.equal(alert.textContent, "本地 Burst 组件检查失败。 缺少匹配的 .xml 侧车文件");
  assert.doesNotMatch(alert.textContent ?? "", /Unknown error/);
});

test("plain Tauri ShellError validate rejection renders its readable context", async () => {
  const api = makeApi({
    validate: async () => {
      throw {
        code: "BURST_ASSET_PAIR_INCOMPLETE",
        message_key: "insar.burst_safe.error",
        context: "缺少匹配的 .xml 侧车文件",
      };
    },
  });
  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false));

  fireEvent.click(view.getByTestId("burst-safe-validate"));
  const alert = await view.findByTestId("burst-safe-action-error");
  assert.equal(alert.textContent, "SAFE 预检失败。 缺少匹配的 .xml 侧车文件");
  assert.doesNotMatch(alert.textContent ?? "", /Unknown error/);
});

test("plain Tauri ShellError export rejection renders its readable context", async () => {
  const api = makeApi({
    export: async () => {
      throw {
        code: "BURST_ASSET_PAIR_INCOMPLETE",
        message_key: "insar.burst_safe.error",
        context: "缺少匹配的 .xml 侧车文件",
      };
    },
  });
  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false));

  fireEvent.click(view.getByTestId("burst-safe-export"));
  const alert = await view.findByTestId("burst-safe-action-error");
  assert.equal(alert.textContent, "本地 SAFE 导出失败。 缺少匹配的 .xml 侧车文件");
  assert.doesNotMatch(alert.textContent ?? "", /Unknown error/);
});

test("nullable XML sample counts render an em dash", async () => {
  const api = makeApi({
    validate: async (request) =>
      makeReport(
        request.mode,
        { isce2: "blocked", gamma: "blocked", gmtsar: "blocked", snap: "advisory_untested" },
        { xml_number_of_samples: null, xml_samples_per_burst: null },
      ),
  });
  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false));
  fireEvent.click(view.getByTestId("burst-safe-validate"));
  const row = await view.findByTestId("burst-safe-swath-s1a-iw1-vv");
  assert.equal((row.textContent?.match(/—/g) ?? []).length, 2);
});

test("multi-orbit export summarizes every returned SAFE product", async () => {
  const response = makeExportResponse();
  const api = makeApi({
    export: async () => ({
      ...response,
      safe_dirs: [response.safe_dir, "/data/safe/second.SAFE"],
      preflights: [response.preflight, { ...response.preflight, safe_dir: "/data/safe/second.SAFE" }],
    }),
  });
  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false));
  fireEvent.click(view.getByTestId("burst-safe-export"));
  const status = await view.findByTestId("burst-safe-status-message");
  assert.equal(status.textContent, "SAFE 导出完成。 已导出 2 个 SAFE 产品。 原始 Burst 文件已保留");
});

test("one-pixel numberOfSamples mismatch is patchable until auto-patch makes GAMMA and GMTSAR ready", async () => {
  const api = makeApi({
    validate: async (request) => {
      if (request.mode === "inspect_only") {
        return makeReport(
          "inspect_only",
          {
            isce2: "ready",
            gamma: "patchable",
            gmtsar: "patchable",
            snap: "advisory_untested",
          },
          {
            xml_number_of_samples: 21350,
            width_aligned: false,
            number_of_samples_patched: false,
            slice_list_self_closing_detected: true,
            issues: [
              {
                code: "WIDTH_MISMATCH",
                severity: "warning",
                swath_stem: "s1a-iw1-vv",
                message: "numberOfSamples differs from TIFF width by 1 pixel.",
              },
            ],
          },
        );
      }
      return makeReport(
        "inspect_and_patch",
        {
          isce2: "ready",
          gamma: "ready",
          gmtsar: "ready",
          snap: "advisory_untested",
        },
        {
          xml_number_of_samples: 21351,
          width_aligned: true,
          number_of_samples_patched: true,
          slice_list_self_closing_detected: true,
          slice_list_patched: true,
        },
      );
    },
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
  });

  fireEvent.click(view.getByTestId("burst-safe-validate"));
  await view.findByTestId("burst-safe-processor-matrix");
  assert.equal(view.getByTestId("burst-safe-processor-isce2").getAttribute("data-status"), "ready");
  assert.equal(view.getByTestId("burst-safe-processor-gamma").getAttribute("data-status"), "patchable");
  assert.equal(view.getByTestId("burst-safe-processor-gmtsar").getAttribute("data-status"), "patchable");
  assert.equal(view.getByTestId("burst-safe-processor-snap").getAttribute("data-status"), "advisory_untested");
  assert.match(view.getByTestId("burst-safe-swath-s1a-iw1-vv").textContent ?? "", /检测到自闭合/);

  fireEvent.click(view.getByTestId("burst-safe-mode-inspect-and-patch"));
  fireEvent.click(view.getByTestId("burst-safe-validate"));
  await waitFor(() => {
    assert.equal(view.getByTestId("burst-safe-processor-gamma").getAttribute("data-status"), "ready");
  });
  assert.equal(view.getByTestId("burst-safe-processor-gmtsar").getAttribute("data-status"), "ready");
  assert.equal(view.getByTestId("burst-safe-processor-snap").getAttribute("data-status"), "advisory_untested");
  assert.match(view.getByTestId("burst-safe-swath-s1a-iw1-vv").textContent ?? "", /已修补/);
  assert.match(view.getByTestId("burst-safe-swath-s1a-iw1-vv").textContent ?? "", /已规范化/);
});

test("samplesPerBurst mismatch renders blocked for ISCE2, GAMMA, and GMTSAR", async () => {
  const api = makeApi({
    validate: async () =>
      makeReport(
        "inspect_only",
        {
          isce2: "blocked",
          gamma: "blocked",
          gmtsar: "blocked",
          snap: "advisory_untested",
        },
        {
          xml_samples_per_burst: 21350,
          width_aligned: false,
          issues: [
            {
              code: "SAMPLES_PER_BURST_MISMATCH",
              severity: "error",
              swath_stem: "s1a-iw1-vv",
              message: "samplesPerBurst does not match the TIFF width.",
            },
          ],
        },
      ),
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(view.getByTestId("burst-safe-validate"));
  await view.findByTestId("burst-safe-processor-matrix");

  assert.equal(view.getByTestId("burst-safe-processor-isce2").getAttribute("data-status"), "blocked");
  assert.equal(view.getByTestId("burst-safe-processor-gamma").getAttribute("data-status"), "blocked");
  assert.equal(view.getByTestId("burst-safe-processor-gmtsar").getAttribute("data-status"), "blocked");
  assert.equal(view.getByTestId("burst-safe-processor-snap").getAttribute("data-status"), "advisory_untested");
});

test("switching burstInputDir discards a stale deferred probe response", async () => {
  const oldProbe = deferred<BurstSafeProbeResponse>();
  const probedDirs: Array<string | null | undefined> = [];
  const api = makeApi({
    probe: async (request) => {
      probedDirs.push(request.burst_input_dir);
      if (request.burst_input_dir === "/data/old-bursts") return oldProbe.promise;
      return makeProbe({ burst2safe_version: "new-version" });
    },
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/old-bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => assert.equal(probedDirs.length, 1));

  view.rerender(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/new-bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await view.findByText(/new-version/);

  await act(async () => {
    oldProbe.resolve(
      makeProbe({
        burst2safe_available: false,
        burst2safe_version: null,
        valid_burst_pairs: 0,
      }),
    );
    await oldProbe.promise;
  });

  assert.ok(view.queryByTestId("burst-safe-missing-burst2safe") === null);
  assert.match(view.getByTestId("burst-safe-probe-status").textContent ?? "", /new-version/);
});

test("switching source directories discards a stale deferred validation response", async () => {
  const oldValidation = deferred<SafePreflightReport>();
  const validatedDirs: string[] = [];
  const api = makeApi({
    validate: async (request) => {
      validatedDirs.push(request.safe_dir);
      if (request.safe_dir === "/data/safe/old.SAFE") return oldValidation.promise;
      return {
        ...makeReport("inspect_only", {
          isce2: "ready",
          gamma: "ready",
          gmtsar: "ready",
          snap: "advisory_untested",
        }),
        safe_dir: "/data/safe/new.SAFE",
        swaths: [makeSwath({ swath_stem: "new-swath" })],
      };
    },
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/old-bursts"
      initialSafeDir="/data/safe/old.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(view.getByTestId("burst-safe-validate"));
  await waitFor(() => assert.equal(validatedDirs.length, 1));

  view.rerender(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/new-bursts"
      initialSafeDir="/data/safe/new.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-safe-dir-input") as HTMLInputElement).value, "/data/safe/new.SAFE");
  });

  await act(async () => {
    oldValidation.resolve(
      makeReport("inspect_only", {
        isce2: "blocked",
        gamma: "blocked",
        gmtsar: "blocked",
        snap: "advisory_untested",
      }),
    );
    await oldValidation.promise;
  });
  assert.ok(view.queryByTestId("burst-safe-report") === null);

  fireEvent.click(view.getByTestId("burst-safe-validate"));
  await view.findByTestId("burst-safe-swath-new-swath");
  assert.ok(view.queryByTestId("burst-safe-swath-s1a-iw1-vv") === null);
});

test("export cancellation uses the exact active run key and discards the late export response", async () => {
  const exportDeferred = deferred<Awaited<ReturnType<BurstSafeApi["export"]>>>();
  let exportedRunKey: string | null | undefined;
  let cancelledRunKey: string | undefined;
  const api = makeApi({
    export: async (request) => {
      exportedRunKey = request.run_key;
      return exportDeferred.promise;
    },
    cancel: async (runKey) => {
      cancelledRunKey = runKey;
      return { cancelled: true };
    },
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(view.getByTestId("burst-safe-export"));
  await view.findByTestId("burst-safe-cancel-export");
  assert.equal(typeof exportedRunKey, "string");

  fireEvent.click(view.getByTestId("burst-safe-cancel-export"));
  await waitFor(() => assert.equal(cancelledRunKey, exportedRunKey));
  await waitFor(() => assert.ok(view.queryByTestId("burst-safe-cancel-export") === null));

  await act(async () => {
    exportDeferred.resolve({
      safe_dir: "/data/safe/late.SAFE",
      source_files_preserved: true,
      preflight: makeReport("inspect_and_patch", {
        isce2: "ready",
        gamma: "ready",
        gmtsar: "ready",
        snap: "advisory_untested",
      }),
      elapsed_ms: 10,
    });
    await exportDeferred.promise;
  });
  assert.ok(view.queryByTestId("burst-safe-report") === null);
});

test("export settling during a deferred cancel clears busy state and reports cancelled=false as an error", async () => {
  const exportDeferred = deferred<Awaited<ReturnType<BurstSafeApi["export"]>>>();
  const cancelDeferred = deferred<{ cancelled: boolean }>();
  let cancelCalls = 0;
  const api = makeApi({
    export: async () => exportDeferred.promise,
    cancel: async () => {
      cancelCalls += 1;
      return cancelDeferred.promise;
    },
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(view.getByTestId("burst-safe-export"));
  await view.findByTestId("burst-safe-cancel-export");
  assert.equal((view.getByTestId("burst-safe-safe-dir-input") as HTMLInputElement).disabled, true);

  fireEvent.click(view.getByTestId("burst-safe-cancel-export"));
  await waitFor(() => assert.equal(cancelCalls, 1));
  await act(async () => {
    exportDeferred.resolve(makeExportResponse());
    await exportDeferred.promise;
  });
  await act(async () => {
    cancelDeferred.resolve({ cancelled: false });
    await cancelDeferred.promise;
  });

  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
    assert.equal((view.getByTestId("burst-safe-validate") as HTMLButtonElement).disabled, false);
  });
  assert.ok(view.queryByTestId("burst-safe-cancel-export") === null);
  assert.match(view.getByTestId("burst-safe-action-error").textContent ?? "", /取消未生效/);
  assert.ok(view.queryByTestId("burst-safe-status-message") === null);
});

test("export settling during a rejected cancel clears busy state and reports the cancel error", async () => {
  const exportDeferred = deferred<Awaited<ReturnType<BurstSafeApi["export"]>>>();
  const cancelDeferred = deferred<{ cancelled: boolean }>();
  let cancelCalls = 0;
  const api = makeApi({
    export: async () => exportDeferred.promise,
    cancel: async () => {
      cancelCalls += 1;
      return cancelDeferred.promise;
    },
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(view.getByTestId("burst-safe-export"));
  await view.findByTestId("burst-safe-cancel-export");
  fireEvent.click(view.getByTestId("burst-safe-cancel-export"));
  await waitFor(() => assert.equal(cancelCalls, 1));

  await act(async () => {
    exportDeferred.resolve(makeExportResponse());
    await exportDeferred.promise;
  });
  await act(async () => {
    cancelDeferred.reject(new Error("cancel IPC failed"));
    await cancelDeferred.promise.catch(() => {});
  });

  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
    assert.equal((view.getByTestId("burst-safe-validate") as HTMLButtonElement).disabled, false);
  });
  assert.ok(view.queryByTestId("burst-safe-cancel-export") === null);
  assert.match(view.getByTestId("burst-safe-action-error").textContent ?? "", /cancel IPC failed/);
  assert.ok(view.queryByTestId("burst-safe-status-message") === null);
});

test("switching source directories best-effort cancels the active export run", async () => {
  const exportDeferred = deferred<Awaited<ReturnType<BurstSafeApi["export"]>>>();
  let exportedRunKey: string | null | undefined;
  let cancelledRunKey: string | undefined;
  const api = makeApi({
    export: async (request) => {
      exportedRunKey = request.run_key;
      return exportDeferred.promise;
    },
    cancel: async (runKey) => {
      cancelledRunKey = runKey;
      return { cancelled: true };
    },
  });

  const view = render(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/old-bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => {
    assert.equal((view.getByTestId("burst-safe-export") as HTMLButtonElement).disabled, false);
  });
  fireEvent.click(view.getByTestId("burst-safe-export"));
  await view.findByTestId("burst-safe-cancel-export");

  view.rerender(
    <BurstSafePreflightCard
      apiOverride={api}
      burstInputDir="/data/new-bursts"
      initialSafeDir="/data/safe/out.SAFE"
    />,
  );
  await waitFor(() => assert.equal(cancelledRunKey, exportedRunKey));

  await act(async () => {
    exportDeferred.resolve(makeExportResponse());
    await exportDeferred.promise;
  });
  assert.ok(view.queryByTestId("burst-safe-report") === null);
});
