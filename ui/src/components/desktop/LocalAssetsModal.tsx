import React, { useCallback, useEffect, useMemo, useState } from "react";
import { X } from "lucide-react";
import { ModalOverlay } from "@/components/ui/ModalOverlay";
import { SpSelect } from "@/components/ui/SpSelect";
import { Button } from "@/components/ui/button";
import { useI18n } from "@/i18n";
import {
  addTaskToExperimentProject,
  exportExperimentProjectSelected,
  getExperimentProject,
  queryExperimentProject,
  type ExperimentProjectItemView,
  type ExperimentProjectSnapshot,
} from "@/lib/bridge";
import type { ApplicationTask } from "@/shell/api/types";

export interface LocalAssetsModalProps {
  open: boolean;
  onClose: () => void;
  aoiGeojson?: Record<string, unknown> | null;
  tasks?: ApplicationTask[];
}

function artifactName(item: ExperimentProjectItemView): string {
  const parts = item.primary_artifact_path.split(/[\\/]/);
  return parts[parts.length - 1] || item.primary_artifact_path;
}

function toRfc3339OrNull(value: string): string | null {
  if (!value) return null;
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : date.toISOString();
}

export function LocalAssetsModal({
  open,
  onClose,
  aoiGeojson,
  tasks,
}: LocalAssetsModalProps) {
  const { t } = useI18n();
  const [snapshot, setSnapshot] = useState<ExperimentProjectSnapshot | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [loading, setLoading] = useState(false);
  const [querying, setQuerying] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [adding, setAdding] = useState(false);
  const [useAoi, setUseAoi] = useState(true);
  const [timeStart, setTimeStart] = useState("");
  const [timeEnd, setTimeEnd] = useState("");
  const [taskId, setTaskId] = useState("");
  const [message, setMessage] = useState<{ kind: "ok" | "error"; text: string } | null>(null);

  const completedTasks = useMemo(
    () => (tasks ?? []).filter((task) => task.status === "completed"),
    [tasks],
  );
  const completedTaskOptions = useMemo(
    () => [
      { value: "", label: "—" },
      ...completedTasks.map((task) => ({
        value: task.task_id,
        label: `${task.name} · ${task.task_id}`,
      })),
    ],
    [completedTasks],
  );

  const load = useCallback(async () => {
    setLoading(true);
    setMessage(null);
    try {
      const next = await getExperimentProject();
      setSnapshot(next);
      setSelected(new Set());
    } catch (error) {
      setMessage({
        kind: "error",
        text: `${t("downloads.localAssets.loadFailed")}: ${error instanceof Error ? error.message : String(error)}`,
      });
    } finally {
      setLoading(false);
    }
  }, [t]);

  useEffect(() => {
    if (!open) return;
    setUseAoi(Boolean(aoiGeojson));
    setTimeStart("");
    setTimeEnd("");
    setTaskId("");
    void load();
  }, [open, aoiGeojson, load]);

  const runQuery = useCallback(async () => {
    setQuerying(true);
    setMessage(null);
    try {
      const next = await queryExperimentProject({
        aoi_geojson: useAoi ? aoiGeojson ?? null : null,
        time_start: toRfc3339OrNull(timeStart),
        time_end: toRfc3339OrNull(timeEnd),
      });
      setSnapshot(next);
      setSelected(new Set());
    } catch (error) {
      setMessage({
        kind: "error",
        text: `${t("downloads.localAssets.queryFailed")}: ${error instanceof Error ? error.message : String(error)}`,
      });
    } finally {
      setQuerying(false);
    }
  }, [aoiGeojson, t, timeEnd, timeStart, useAoi]);

  const addCompletedTask = useCallback(async () => {
    if (!taskId) return;
    setAdding(true);
    setMessage(null);
    try {
      const next = await addTaskToExperimentProject(taskId);
      setSnapshot(next);
      setTaskId("");
    } catch (error) {
      setMessage({
        kind: "error",
        text: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setAdding(false);
    }
  }, [taskId]);

  const exportSelected = useCallback(async () => {
    if (selected.size === 0) return;
    setExporting(true);
    setMessage(null);
    try {
      const result = await exportExperimentProjectSelected(Array.from(selected));
      if (!result) throw new Error("desktop_only");
      setMessage({
        kind: "ok",
        text:
          result.stac_skipped_count > 0
            ? `${t("downloads.localAssets.exportSuccess", { path: result.export_dir })} · ${t("downloads.localAssets.exportPartial", { count: result.stac_skipped_count })}`
            : t("downloads.localAssets.exportSuccess", { path: result.export_dir }),
      });
    } catch (error) {
      setMessage({
        kind: "error",
        text: `${t("downloads.localAssets.exportFailed")}: ${error instanceof Error ? error.message : String(error)}`,
      });
    } finally {
      setExporting(false);
    }
  }, [selected, t]);

  const toggleSelected = (itemId: string) => {
    setSelected((current) => {
      const next = new Set(current);
      if (next.has(itemId)) next.delete(itemId);
      else next.add(itemId);
      return next;
    });
  };

  const coverageLabel = (item: ExperimentProjectItemView) => {
    if (item.coverage_status === "artifact_bbox" && item.bbox) {
      return item.bbox.join(", ");
    }
    if (item.coverage_status === "legacy_aoi_bbox") {
      return t("downloads.localAssets.legacyCoverage");
    }
    return t("downloads.localAssets.unknownCoverage");
  };

  if (!open) return null;

  return (
    <ModalOverlay
      role="dialog"
      aria-modal={true}
      aria-label={t("downloads.localAssets.title")}
      data-testid="local-assets-modal"
      onClose={onClose}
      className="p-6"
    >
      <div className="flex h-[min(760px,90vh)] w-[min(980px,94vw)] flex-col overflow-hidden rounded-sp-lg border border-sp-line bg-sp-surface text-sp-text shadow-2xl">
        <div className="flex items-start justify-between gap-4 border-b border-sp-line px-5 py-4">
          <div>
            <h2 className="text-base font-semibold">{t("downloads.localAssets.title")}</h2>
            <p className="mt-1 text-xs text-sp-text-secondary">
              {t("downloads.localAssets.description")}
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded-sp-sm p-1 text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text"
            aria-label={t("downloads.localAssets.close")}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="space-y-3 border-b border-sp-line px-5 py-3">
          <div className="flex flex-wrap items-end gap-3">
            <label className="flex min-w-[240px] flex-1 flex-col gap-1 text-xs text-sp-text-secondary">
              {t("downloads.localAssets.addCompletedTask")}
              <span className="flex gap-2">
                <SpSelect
                  value={taskId}
                  onChange={setTaskId}
                  options={completedTaskOptions}
                  className="min-w-0 flex-1"
                  aria-label={t("downloads.localAssets.addCompletedTask")}
                />
                <Button
                  type="button"
                  size="sm"
                  disabled={!taskId || adding}
                  onClick={() => void addCompletedTask()}
                >
                  {t("downloads.localAssets.add")}
                </Button>
              </span>
            </label>
            <label className="flex flex-col gap-1 text-xs text-sp-text-secondary">
              {t("downloads.localAssets.timeStart")}
              <input
                type="datetime-local"
                value={timeStart}
                onChange={(event) => setTimeStart(event.target.value)}
                className="h-8 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-text"
              />
            </label>
            <label className="flex flex-col gap-1 text-xs text-sp-text-secondary">
              {t("downloads.localAssets.timeEnd")}
              <input
                type="datetime-local"
                value={timeEnd}
                onChange={(event) => setTimeEnd(event.target.value)}
                className="h-8 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-text"
              />
            </label>
            <label className="flex h-8 items-center gap-2 text-xs text-sp-text-secondary">
              <input
                type="checkbox"
                checked={useAoi}
                disabled={!aoiGeojson}
                onChange={(event) => setUseAoi(event.target.checked)}
              />
              {t("downloads.localAssets.useAoi")}
            </label>
            <Button
              type="button"
              size="sm"
              disabled={querying}
              onClick={() => void runQuery()}
            >
              {querying ? t("downloads.localAssets.querying") : t("downloads.localAssets.query")}
            </Button>
          </div>
          {message ? (
            <div
              className={
                message.kind === "error"
                  ? "rounded-sp-sm bg-sp-warning-bg px-3 py-2 text-xs text-sp-warning-text"
                  : "rounded-sp-sm bg-sp-success-bg px-3 py-2 text-xs text-sp-success-text"
              }
            >
              {message.text}
            </div>
          ) : null}
        </div>

        <div className="min-h-0 flex-1 overflow-auto">
          {loading ? (
            <div className="p-6 text-sm text-sp-text-secondary">…</div>
          ) : snapshot && snapshot.items.length > 0 ? (
            <table className="w-full border-collapse text-left text-xs">
              <thead className="sticky top-0 bg-sp-surface text-sp-text-secondary">
                <tr className="border-b border-sp-line">
                  <th className="w-10 px-3 py-2" />
                  <th className="px-3 py-2">{t("downloads.detail.taskName")}</th>
                  <th className="px-3 py-2">{t("downloads.detail.provider")}</th>
                  <th className="px-3 py-2">{t("downloads.sourceBatch.sortAcquisitionTime")}</th>
                  <th className="px-3 py-2">{t("downloads.localAssets.unknownCoverage")}</th>
                  <th className="px-3 py-2">{t("downloads.artifacts.statusVerified")}</th>
                </tr>
              </thead>
              <tbody>
                {snapshot.items.map((item) => (
                  <tr key={item.item_id} className="border-b border-sp-line/60 hover:bg-sp-hover/50">
                    <td className="px-3 py-2">
                      <input
                        type="checkbox"
                        checked={selected.has(item.item_id)}
                        onChange={() => toggleSelected(item.item_id)}
                        aria-label={artifactName(item)}
                      />
                    </td>
                    <td className="max-w-[280px] truncate px-3 py-2" title={item.primary_artifact_path}>
                      {artifactName(item)}
                    </td>
                    <td className="px-3 py-2">
                      {item.provider_id} · {item.dataset_id}
                    </td>
                    <td className="px-3 py-2">{item.acquisition_datetime ?? "—"}</td>
                    <td className="max-w-[240px] truncate px-3 py-2" title={coverageLabel(item)}>
                      {coverageLabel(item)}
                    </td>
                    <td className="px-3 py-2">
                      {item.integrity_status === "verified"
                        ? t("downloads.localAssets.verified")
                        : t("downloads.localAssets.missingModified")}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <div className="p-6 text-sm text-sp-text-secondary">
              {t("downloads.localAssets.empty")}
            </div>
          )}
        </div>

        <div className="flex items-center justify-between gap-3 border-t border-sp-line px-5 py-3">
          <span className="text-xs text-sp-text-secondary">
            {t("downloads.localAssets.selectedCount", { count: selected.size })}
          </span>
          <Button
            type="button"
            size="sm"
            disabled={selected.size === 0 || exporting}
            onClick={() => void exportSelected()}
          >
            {exporting
              ? t("downloads.localAssets.exporting")
              : t("downloads.localAssets.exportSelected")}
          </Button>
        </div>
      </div>
    </ModalOverlay>
  );
}
