import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Check,
  Copy,
  Download,
  ExternalLink,
  FolderOpen,
  Loader2,
  Maximize2,
  Minimize2,
  MoreHorizontal,
  RefreshCw,
  RotateCcw,
  Search,
} from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import {
  copyLocalFilePath,
  copyLocalFilesToClipboard,
  generateFileThumbnail,
  openLocalDirInTerminal,
  openLocalFile,
  openLocalFileWith,
  previewFileArtifact,
  revealLocalFile,
  saveLocalFileAs,
  statLocalFiles,
  type FileArtifactMeta,
  type FilePreviewPayloadResult,
} from "@/lib/bridge";
import { codeRunnerGetScript, codeRunnerRegisterScript } from "@/lib/codeRunnerClient";
import type {
  CodeRunnerArtifactUpdatedEvent,
  CodeRunnerFixContext,
  CodeRunnerGetScriptResponse,
  CodeRunnerRegisterScriptRequest,
  ExecutableScriptArtifact,
  ScriptRevisionSnapshot,
} from "@/shell/api/codeRunnerTypes";
import type { AgentExportCard } from "@/lib/generated/v3-contracts";
import { AgentMarkdownRenderer } from "../agent/AgentMarkdownRenderer";
import { CodeRunnerPanel, type CodeRunnerExecutionMode } from "../codeRunner/CodeRunnerPanel";
import { useActiveRunningScriptIds } from "../codeRunner/codeRunnerSessionStore";
import {
  artifactCategoryIcon,
  isVisualArtifactFormat,
} from "./AgentArtifactDeliveryBar";
import {
  ArtifactContextMenu,
  MiddleTruncatedFilename,
  formatArtifactSize,
  type ArtifactActionKind,
  type ArtifactContextMenuItem,
} from "./ArtifactContextMenu";

export type ArtifactFilterCategory = "all" | "script" | "image" | "geo" | "table" | "document";

export interface InlineCodeRunnerScriptOverride {
  artifact: ExecutableScriptArtifact;
  code: string;
  revisions?: ScriptRevisionSnapshot[];
}

export interface ArtifactFilesPanelProps {
  files: readonly AgentExportCard[];
  selectedPath: string | null;
  onSelectPath: (path: string) => void;
  workspaceId?: string | null;
  workspaceRootDir?: string | null;
  sessionId?: string | null;
  scripts?: readonly ExecutableScriptArtifact[];
  selectedScriptId?: string | null;
  onSelectScriptId?: (scriptId: string | null) => void;
  inlineScriptOverride?: InlineCodeRunnerScriptOverride | null;
  onLoadScript?: (
    workspaceId: string,
    scriptId: string,
  ) => Promise<{
    artifact: ExecutableScriptArtifact;
    code: string;
    revisions: ScriptRevisionSnapshot[];
  }>;
  onRegisterScript?: (
    payload: CodeRunnerRegisterScriptRequest,
  ) => Promise<CodeRunnerGetScriptResponse>;
  onScriptRegistered?: (artifact: ExecutableScriptArtifact) => void;
  onSendErrorToAgent?: (context: CodeRunnerFixContext) => void;
  onNavigateToMap?: (bounds?: [number, number, number, number] | null) => void;
  onArtifactUpdated?: (
    artifact: ExecutableScriptArtifact,
    event: CodeRunnerArtifactUpdatedEvent,
  ) => void;
  onScriptVersionChanged?: (scriptId: string, version: number, code: string) => void;
  onPreviewFile?: (path: string) => Promise<FilePreviewPayloadResult>;
  onStatFiles?: (paths: string[]) => Promise<{ ok: true; items: FileArtifactMeta[] } | { ok: false; error: string }>;
  onLoadThumbnail?: (path: string, maxEdgePx?: number) => Promise<{ ok: true; data_url: string | null } | { ok: false; error: string }>;
}

const SCRIPT_EXTENSIONS = new Set(["py", "js"]);

function fileFormatOf(file: Pick<AgentExportCard, "format" | "filename">): string {
  const explicit = (file.format || "").trim().replace(/^\./, "");
  if (explicit) return explicit;
  const idx = (file.filename || "").lastIndexOf(".");
  return idx >= 0 && idx + 1 < file.filename.length ? file.filename.slice(idx + 1) : "";
}

function isScriptExtension(ext: string): boolean {
  return SCRIPT_EXTENSIONS.has(ext.toLowerCase().replace(/^\./, ""));
}

function baseNameOf(path: string): string {
  const normalized = path.replace(/\\/g, "/");
  const idx = normalized.lastIndexOf("/");
  return idx >= 0 ? normalized.slice(idx + 1) : normalized;
}

function isMacHost(): boolean {
  if (typeof navigator === "undefined") return false;
  return /mac/i.test(navigator.platform || navigator.userAgent || "");
}

function matchesCategory(
  format: string,
  filter: ArtifactFilterCategory,
  isRegisteredScript: boolean,
): boolean {
  if (filter === "all") return true;
  const ext = format.toLowerCase().replace(/^\./, "");
  switch (filter) {
    case "script":
      return isRegisteredScript || isScriptExtension(ext);
    case "image":
      return ["png", "jpg", "jpeg", "bmp", "webp", "gif"].includes(ext);
    case "geo":
      return ["tif", "tiff", "img", "vrt", "geojson", "kml", "kmz", "shp", "gpkg", "nc", "h5"].includes(ext);
    case "table":
      return ["csv", "tsv", "xlsx", "xls", "parquet"].includes(ext);
    case "document":
      return ["md", "markdown", "txt", "pdf", "json", "xml", "log", "yaml", "yml"].includes(ext);
  }
}

function isAbsoluteLocalPath(rawPath: string): boolean {
  return (
    rawPath.startsWith("/") ||
    rawPath.startsWith("\\\\") ||
    /^[a-zA-Z]:[\\/]/.test(rawPath)
  );
}

export function extractWorkspaceScriptRelPath(
  rawPath: string,
  workspaceRootDir?: string | null,
): string | null {
  const trimmed = rawPath.trim();
  const norm = trimmed.replace(/\\/g, "/").replace(/^\.\//, "");
  if (!norm || !norm.toLowerCase().endsWith(".py")) return null;
  let candidate: string | null = null;
  if (isAbsoluteLocalPath(trimmed)) {
    const rootTrimmed = typeof workspaceRootDir === "string" ? workspaceRootDir.trim() : "";
    if (rootTrimmed) {
      const normRoot = rootTrimmed.replace(/\\/g, "/").replace(/\/+$/, "");
      const isWinDrive = /^[a-zA-Z]:\//.test(normRoot);
      const normCmp = isWinDrive ? norm.toLowerCase() : norm;
      const rootCmp = isWinDrive ? normRoot.toLowerCase() : normRoot;
      if (!normCmp.startsWith(`${rootCmp}/`)) {
        return null;
      }
      const rel = norm.slice(normRoot.length + 1);
      if (rel.startsWith("scripts/") || rel.startsWith("scratch/")) {
        candidate = rel;
      }
    } else {
      const scriptsIdx = norm.lastIndexOf("/scripts/");
      const scratchIdx = norm.lastIndexOf("/scratch/");
      const bestIdx = Math.max(scriptsIdx, scratchIdx);
      if (bestIdx >= 0) {
        candidate = norm.slice(bestIdx + 1);
      }
    }
  } else if (norm.startsWith("scripts/") || norm.startsWith("scratch/")) {
    candidate = norm;
  }
  if (!candidate) return null;
  const parts = candidate.split("/");
  if (parts.length < 2) return null;
  if (parts.some((seg) => !seg || seg === "." || seg === ".." || seg.startsWith("."))) {
    return null;
  }
  return candidate;
}

function synthesizeScriptArtifactForFile(
  file: AgentExportCard,
  workspaceId: string,
): ExecutableScriptArtifact {
  const ext = fileFormatOf(file).toLowerCase();
  const isJs = ext === "js";
  const safeId = `file_${file.path.replace(/[^a-zA-Z0-9_-]+/g, "_").slice(-48)}`;
  return {
    schema_version: 1,
    script_id: safeId,
    title: file.filename,
    session_id: "",
    target: isJs
      ? { kind: "cloud_gee", language: "javascript", bbox: [-180, -85, 180, 85] }
      : { kind: "local_python_geo_compute", env_name: "auto", network_policy: "deny" },
    script_rel_path: file.path,
    current_version: 1,
    parameters: [],
    zone_r_inputs: [],
    zone_w_output: {
      workspace_id: workspaceId,
      output_rel_dir: "outputs/code_runs",
      expected_layers: [],
    },
    timeout_sec: 120,
    created_at_utc: "",
    updated_at_utc: "",
  };
}

export function ArtifactFilesPanel({
  files,
  selectedPath,
  onSelectPath,
  workspaceId = null,
  workspaceRootDir = null,
  sessionId = null,
  scripts = [],
  selectedScriptId = null,
  onSelectScriptId,
  inlineScriptOverride = null,
  onLoadScript = codeRunnerGetScript,
  onRegisterScript = codeRunnerRegisterScript,
  onScriptRegistered,
  onSendErrorToAgent,
  onNavigateToMap,
  onArtifactUpdated,
  onScriptVersionChanged,
  onPreviewFile = previewFileArtifact,
  onStatFiles,
  onLoadThumbnail = generateFileThumbnail,
}: ArtifactFilesPanelProps) {
  const { t } = useI18n();
  const effectiveWorkspaceId = workspaceId || "__inline__";
  const runningScriptIds = useActiveRunningScriptIds(effectiveWorkspaceId);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState<ArtifactFilterCategory>("all");
  const [metaMap, setMetaMap] = useState<Record<string, FileArtifactMeta>>({});
  const [thumbs, setThumbs] = useState<Record<string, string | null>>({});
  const [preview, setPreview] = useState<
    | { status: "idle" }
    | { status: "loading" }
    | { status: "ready"; payload: Extract<FilePreviewPayloadResult, { ok: true }> }
    | { status: "error"; message: string }
  >({ status: "idle" });
  const [loadedScript, setLoadedScript] = useState<{
    status: "idle" | "loading" | "ready" | "error";
    scriptId: string | null;
    artifact: ExecutableScriptArtifact | null;
    code: string;
    revisions: ScriptRevisionSnapshot[];
    error?: string;
  }>({ status: "idle", scriptId: null, artifact: null, code: "", revisions: [] });
  const [isCodeExpanded, setIsCodeExpanded] = useState(false);
  const [zoomFull, setZoomFull] = useState(false);
  const [reloadNonce, setReloadNonce] = useState(0);
  const [localRegisteredScripts, setLocalRegisteredScripts] = useState<
    Record<string, ExecutableScriptArtifact>
  >({});
  const [isRegisteringScript, setIsRegisteringScript] = useState(false);
  const [registerScriptError, setRegisterScriptError] = useState<string | null>(null);
  const [statusNotice, setStatusNotice] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [menuState, setMenuState] = useState<{
    open: boolean;
    x: number;
    y: number;
    item: ArtifactContextMenuItem | null;
  }>({ open: false, x: 0, y: 0, item: null });

  useEffect(() => {
    setLocalRegisteredScripts({});
    setRegisterScriptError(null);
  }, [workspaceId]);

  const allScripts = useMemo(() => {
    const map = new Map<string, ExecutableScriptArtifact>();
    for (const s of scripts) map.set(s.script_id, s);
    for (const s of Object.values(localRegisteredScripts)) {
      if (!map.has(s.script_id)) map.set(s.script_id, s);
    }
    if (inlineScriptOverride && !map.has(inlineScriptOverride.artifact.script_id)) {
      map.set(inlineScriptOverride.artifact.script_id, inlineScriptOverride.artifact);
    }
    return Array.from(map.values());
  }, [scripts, localRegisteredScripts, inlineScriptOverride]);

  const normalizeRelPath = (p: string): string =>
    p.replace(/\\/g, "/").replace(/^\.\//, "");

  const scriptByPath = useMemo(() => {
    const map = new Map<string, ExecutableScriptArtifact>();
    for (const s of allScripts) {
      map.set(normalizeRelPath(s.script_rel_path), s);
    }
    return map;
  }, [allScripts]);

  const uniqueFiles = useMemo(() => {
    const seen = new Set<string>();
    const list: AgentExportCard[] = [];
    for (const f of files) {
      if (!f.path || seen.has(f.path)) continue;
      seen.add(f.path);
      list.push(f);
    }
    for (const s of allScripts) {
      if (seen.has(s.script_rel_path)) continue;
      const alreadyByName = list.some(
        (f) => f.path.endsWith(`/${s.script_rel_path}`) || f.path.endsWith(`\\${s.script_rel_path}`),
      );
      if (alreadyByName) continue;
      seen.add(s.script_rel_path);
      const ext = s.script_rel_path.endsWith(".js") ? "js" : "py";
      list.push({
        filename: baseNameOf(s.script_rel_path) || s.title,
        format: ext,
        path: s.script_rel_path,
        size_bytes: undefined,
      });
    }
    return list;
  }, [files, allScripts]);

  const resolveMatchedScript = useCallback(
    (file: AgentExportCard | null): ExecutableScriptArtifact | null => {
      if (!file) return null;
      const normFile = normalizeRelPath(file.path);
      const direct = scriptByPath.get(normFile);
      if (direct) return direct;
      for (const s of allScripts) {
        const normRel = normalizeRelPath(s.script_rel_path);
        if (normFile === normRel) {
          return s;
        }
        // Only allow suffix matching for directory-qualified relative paths (e.g. scripts/foo.py)
        // so an unrelated exported file sharing a bare basename never hijacks a registered script.
        if (normRel.includes("/") && normFile.endsWith(`/${normRel}`)) {
          return s;
        }
      }
      return null;
    },
    [allScripts, scriptByPath],
  );

  const filteredFiles = useMemo(() => {
    const q = query.trim().toLowerCase();
    return uniqueFiles.filter((f) => {
      const ext = fileFormatOf(f);
      const isReg = Boolean(resolveMatchedScript(f));
      if (!matchesCategory(ext, category, isReg)) return false;
      if (!q) return true;
      return (
        f.filename.toLowerCase().includes(q) ||
        ext.toLowerCase().includes(q) ||
        f.path.toLowerCase().includes(q)
      );
    });
  }, [uniqueFiles, query, category, resolveMatchedScript]);

  const activeFile = useMemo(() => {
    if (selectedScriptId) {
      const targetScript = allScripts.find((s) => s.script_id === selectedScriptId);
      if (targetScript) {
        const match = uniqueFiles.find(
          (f) =>
            f.path === targetScript.script_rel_path ||
            f.path.endsWith(`/${targetScript.script_rel_path}`) ||
            f.path.endsWith(`\\${targetScript.script_rel_path}`),
        );
        if (match) return match;
      }
    }
    if (selectedPath) {
      const match = uniqueFiles.find((f) => f.path === selectedPath);
      if (match) return match;
    }
    return filteredFiles[0] ?? uniqueFiles[0] ?? null;
  }, [selectedScriptId, allScripts, selectedPath, uniqueFiles, filteredFiles]);

  const activeRegisteredScript = useMemo(() => {
    if (selectedScriptId) {
      const exact = allScripts.find((s) => s.script_id === selectedScriptId);
      if (exact) return exact;
    }
    return resolveMatchedScript(activeFile);
  }, [selectedScriptId, allScripts, resolveMatchedScript, activeFile]);

  const isActiveFileScript = Boolean(
    activeRegisteredScript || (activeFile && isScriptExtension(fileFormatOf(activeFile))),
  );

  const isInlineOverrideActive = Boolean(
    inlineScriptOverride &&
      activeRegisteredScript &&
      inlineScriptOverride.artifact.script_id === activeRegisteredScript.script_id,
  );

  const activeExecutionMode: CodeRunnerExecutionMode = isInlineOverrideActive
    ? "inline_gee"
    : activeRegisteredScript && Boolean(workspaceId)
      ? "backend_registered"
      : "readonly_unregistered";

  // Load registered script content via codeRunnerGetScript (or inline override)
  useEffect(() => {
    if (!activeRegisteredScript) {
      setLoadedScript({ status: "idle", scriptId: null, artifact: null, code: "", revisions: [] });
      return;
    }
    if (
      inlineScriptOverride &&
      inlineScriptOverride.artifact.script_id === activeRegisteredScript.script_id
    ) {
      setLoadedScript({
        status: "ready",
        scriptId: inlineScriptOverride.artifact.script_id,
        artifact: inlineScriptOverride.artifact,
        code: inlineScriptOverride.code,
        revisions: inlineScriptOverride.revisions ?? [],
      });
      return;
    }
    if (!workspaceId) {
      setLoadedScript({
        status: "idle",
        scriptId: activeRegisteredScript.script_id,
        artifact: activeRegisteredScript,
        code: "",
        revisions: [],
      });
      return;
    }

    let cancelled = false;
    setLoadedScript((prev) => ({
      ...prev,
      status: "loading",
      scriptId: activeRegisteredScript.script_id,
    }));
    void onLoadScript(workspaceId, activeRegisteredScript.script_id)
      .then((res) => {
        if (cancelled) return;
        setLoadedScript({
          status: "ready",
          scriptId: res.artifact.script_id,
          artifact: res.artifact,
          code: res.code,
          revisions: res.revisions ?? [],
        });
      })
      .catch((err: unknown) => {
        if (cancelled) return;
        setLoadedScript({
          status: "error",
          scriptId: activeRegisteredScript.script_id,
          artifact: activeRegisteredScript,
          code: "",
          revisions: [],
          error: err instanceof Error ? err.message : String(err),
        });
      });

    return () => {
      cancelled = true;
    };
  }, [activeRegisteredScript, inlineScriptOverride, onLoadScript, workspaceId, reloadNonce]);

  const refreshMetadata = useCallback(async () => {
    const paths = uniqueFiles.map((f) => f.path).filter(Boolean);
    if (paths.length === 0) return;
    const res = onStatFiles ? await onStatFiles(paths) : await statLocalFiles(paths);
    if (res.ok) {
      const next: Record<string, FileArtifactMeta> = {};
      for (const item of res.items) next[item.path] = item;
      setMetaMap(next);
    }
    setThumbs({});
    setReloadNonce((n) => n + 1);
  }, [onStatFiles, uniqueFiles]);

  useEffect(() => {
    let cancelled = false;
    for (const file of uniqueFiles) {
      if (!isVisualArtifactFormat(fileFormatOf(file))) continue;
      void onLoadThumbnail(file.path, 96)
        .then((res) => {
          if (cancelled || !res.ok) return;
          setThumbs((prev) => ({ ...prev, [file.path]: res.data_url }));
        })
        .catch(() => {});
    }
    return () => {
      cancelled = true;
    };
  }, [onLoadThumbnail, uniqueFiles, reloadNonce]);

  // Fetch file preview for non-registered files (including ad-hoc .py/.js files)
  useEffect(() => {
    if (!activeFile || activeRegisteredScript) {
      setPreview({ status: "idle" });
      return;
    }
    let cancelled = false;
    setPreview({ status: "loading" });
    setZoomFull(false);
    void onPreviewFile(activeFile.path)
      .then((res) => {
        if (cancelled) return;
        if (!res.ok) {
          setPreview({ status: "error", message: res.error });
          return;
        }
        setPreview({ status: "ready", payload: res });
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        setPreview({
          status: "error",
          message: error instanceof Error ? error.message : String(error),
        });
      });
    return () => {
      cancelled = true;
    };
  }, [activeFile?.path, activeRegisteredScript, onPreviewFile, reloadNonce]);

  // Collapse expanded mode if user switches to a non-script file
  useEffect(() => {
    if (!isActiveFileScript && isCodeExpanded) {
      setIsCodeExpanded(false);
    }
  }, [isActiveFileScript, isCodeExpanded]);

  const flashNotice = (msg: string) => {
    setStatusNotice(msg);
    if (typeof window !== "undefined") {
      window.setTimeout(() => setStatusNotice(null), 2000);
    }
  };

  const handleSelectListItem = (file: AgentExportCard) => {
    const matched = resolveMatchedScript(file);
    onSelectScriptId?.(matched ? matched.script_id : null);
    onSelectPath(file.path);
  };

  const runAction = async (action: ArtifactActionKind, item: ArtifactContextMenuItem) => {
    setActionError(null);
    try {
      switch (action) {
        case "preview":
          onSelectScriptId?.(null);
          onSelectPath(item.path);
          break;
        case "open_default": {
          const res = await openLocalFile(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
        case "open_with": {
          const res = await openLocalFileWith(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
        case "copy_file": {
          const res = await copyLocalFilesToClipboard([item.path]);
          if (!res.ok) setActionError(res.error);
          else flashNotice(t("agent.fileActions.copiedFiles", { count: 1 }));
          break;
        }
        case "copy_path": {
          const res = await copyLocalFilePath(item.path);
          if (!res.ok) setActionError(res.error);
          else flashNotice(t("agent.fileActions.copiedPath"));
          break;
        }
        case "save_as": {
          const res = await saveLocalFileAs(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
        case "reveal": {
          const res = await revealLocalFile(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
        case "open_terminal": {
          const res = await openLocalDirInTerminal(item.path);
          if (!res.ok) setActionError(res.error);
          break;
        }
      }
    } catch (error) {
      setActionError(error instanceof Error ? error.message : String(error));
    }
  };

  const categories: Array<{ id: ArtifactFilterCategory; label: string }> = [
    { id: "all", label: t("agent.filesPanel.filterAll") },
    { id: "script", label: t("agent.filesPanel.filterScript") },
    { id: "image", label: t("agent.filesPanel.filterImage") },
    { id: "geo", label: t("agent.filesPanel.filterGeo") },
    { id: "table", label: t("agent.filesPanel.filterTable") },
    { id: "document", label: t("agent.filesPanel.filterDocument") },
  ];

  const handleCopyAllVisible = async () => {
    const paths = filteredFiles
      .map((f) => f.path)
      .filter((p) => metaMap[p]?.exists !== false);
    if (paths.length === 0) return;
    const res = await copyLocalFilesToClipboard(paths);
    if (!res.ok) setActionError(res.error);
    else flashNotice(t("agent.fileActions.copiedFiles", { count: res.count }));
  };

  const handleCodeRunnerVersionChanged = useCallback(
    (scriptId: string, ver: number, nextCode: string) => {
      setLoadedScript((prev) => {
        if (prev.scriptId !== scriptId || !prev.artifact) return prev;
        const hasRev = prev.revisions.some((r) => r.version === ver);
        const nextRevisions = hasRev
          ? prev.revisions
          : [
              ...prev.revisions,
              {
                version: ver,
                created_at_utc: new Date().toISOString(),
                source: "user_edited" as const,
                script_sha256: "",
                byte_len: nextCode.length,
                line_count: nextCode.split("\n").length,
                parameters_snapshot: prev.artifact.parameters,
              },
            ];
        return {
          ...prev,
          artifact: { ...prev.artifact, current_version: ver },
          code: nextCode,
          revisions: nextRevisions,
        };
      });
      if (activeExecutionMode === "backend_registered" && workspaceId) {
        void onLoadScript(workspaceId, scriptId)
          .then((res) => {
            setLoadedScript((prev) =>
              prev.scriptId === scriptId
                ? {
                    status: "ready",
                    scriptId: res.artifact.script_id,
                    artifact: res.artifact,
                    code: res.code,
                    revisions: res.revisions ?? [],
                  }
                : prev,
            );
          })
          .catch(() => {
            // Keep optimistic revision list on transient refresh failure
          });
      }
      onScriptVersionChanged?.(scriptId, ver, nextCode);
    },
    [activeExecutionMode, workspaceId, onLoadScript, onScriptVersionChanged],
  );

  // Resolve CodeRunnerPanel payload for either registered script or ad-hoc .py/.js file
  const activeCodeRunnerPayload = useMemo(() => {
    if (activeRegisteredScript && (isInlineOverrideActive || Boolean(workspaceId))) {
      if (
        loadedScript.status === "ready" &&
        loadedScript.artifact &&
        loadedScript.scriptId === activeRegisteredScript.script_id
      ) {
        return {
          artifact: loadedScript.artifact,
          code: loadedScript.code,
          revisions: loadedScript.revisions,
        };
      }
      return null;
    }
    if (
      activeFile &&
      isScriptExtension(fileFormatOf(activeFile)) &&
      preview.status === "ready" &&
      preview.payload.kind === "text"
    ) {
      return {
        artifact: synthesizeScriptArtifactForFile(activeFile, effectiveWorkspaceId),
        code: preview.payload.content,
        revisions: [] as ScriptRevisionSnapshot[],
      };
    }
    return null;
  }, [activeRegisteredScript, isInlineOverrideActive, workspaceId, loadedScript, activeFile, preview, effectiveWorkspaceId]);

  const registrableScriptRelPath = useMemo(() => {
    if (activeExecutionMode !== "readonly_unregistered" || !workspaceId || !activeFile) {
      return null;
    }
    return extractWorkspaceScriptRelPath(activeFile.path, workspaceRootDir);
  }, [activeExecutionMode, workspaceId, workspaceRootDir, activeFile]);

  const isTruncatedScriptPreview =
    activeExecutionMode === "readonly_unregistered" &&
    preview.status === "ready" &&
    preview.payload.kind === "text" &&
    Boolean(preview.payload.truncated);

  const latestScopeRef = useRef<{
    workspaceId: string | null;
    sessionId: string | null;
    activeFilePath: string | null;
  }>({
    workspaceId,
    sessionId,
    activeFilePath: activeFile?.path ?? null,
  });
  latestScopeRef.current = {
    workspaceId,
    sessionId,
    activeFilePath: activeFile?.path ?? null,
  };

  useEffect(() => {
    setRegisterScriptError(null);
    setIsRegisteringScript(false);
  }, [workspaceId, sessionId, activeFile?.path, activeRegisteredScript?.script_id]);

  const handleRegisterUnregisteredScript = useCallback(async () => {
    if (
      isTruncatedScriptPreview ||
      !workspaceId ||
      !activeFile ||
      !registrableScriptRelPath ||
      !activeCodeRunnerPayload
    ) {
      return;
    }
    const reqWorkspaceId = workspaceId;
    const reqSessionId = sessionId;
    const reqFilePath = activeFile.path;
    const isStale = () =>
      latestScopeRef.current.workspaceId !== reqWorkspaceId ||
      latestScopeRef.current.sessionId !== reqSessionId ||
      latestScopeRef.current.activeFilePath !== reqFilePath;

    setIsRegisteringScript(true);
    setRegisterScriptError(null);
    try {
      const normalizedSessionId = sessionId ? sessionId.replace(/^acp-ui-/, "") : null;
      const res = await onRegisterScript({
        workspace_id: reqWorkspaceId,
        title: activeFile.filename || baseNameOf(registrableScriptRelPath),
        session_id: normalizedSessionId,
        target: {
          kind: "local_python_geo_compute",
          env_name: "auto",
          network_policy: "deny",
        },
        script_rel_path: registrableScriptRelPath,
        code: activeCodeRunnerPayload.code,
        parameters: [],
        timeout_sec: 120,
        truncated: false,
      });
      if (isStale()) return;
      setLocalRegisteredScripts((prev) => ({
        ...prev,
        [res.artifact.script_id]: res.artifact,
      }));
      setLoadedScript({
        status: "ready",
        scriptId: res.artifact.script_id,
        artifact: res.artifact,
        code: res.code,
        revisions: res.revisions ?? [],
      });
      onScriptRegistered?.(res.artifact);
      onSelectScriptId?.(res.artifact.script_id);
      onSelectPath(res.artifact.script_rel_path);
    } catch (error) {
      if (isStale()) return;
      setRegisterScriptError(error instanceof Error ? error.message : String(error));
    } finally {
      if (!isStale()) {
        setIsRegisteringScript(false);
      }
    }
  }, [
    isTruncatedScriptPreview,
    workspaceId,
    activeFile,
    registrableScriptRelPath,
    activeCodeRunnerPayload,
    sessionId,
    onRegisterScript,
    onScriptRegistered,
    onSelectScriptId,
    onSelectPath,
  ]);

  return (
    <div
      data-testid="agent-files-panel"
      className="flex flex-1 min-h-0 flex-col overflow-hidden rounded-lg border border-sp-line bg-sp-card"
    >
      {!isCodeExpanded && (
        <>
          {/* Top Search & Filter Toolbar */}
          <div className="shrink-0 space-y-2 border-b border-sp-line bg-sp-surface p-2.5">
            <div className="flex items-center gap-1.5">
              <div className="relative flex-1">
                <Search
                  className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-sp-text-muted"
                  aria-hidden="true"
                />
                <input
                  type="text"
                  data-testid="files-panel-search"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder={t("agent.filesPanel.searchPlaceholder")}
                  className="h-7 w-full rounded-sp-sm border border-sp-line bg-sp-canvas pl-7 pr-2 text-xs text-sp-text placeholder:text-sp-text-muted outline-none focus-visible:ring-1 focus-visible:ring-sp-accent"
                />
              </div>
              <button
                type="button"
                onClick={() => void handleCopyAllVisible()}
                disabled={filteredFiles.length === 0}
                title={t("agent.fileActions.copyAll")}
                className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line bg-sp-surface px-2 text-xs text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text disabled:opacity-40 cursor-pointer"
              >
                <Copy className="h-3 w-3" aria-hidden="true" />
                <span>{t("agent.fileActions.copyAll")}</span>
              </button>
              <button
                type="button"
                onClick={() => void refreshMetadata()}
                title={t("agent.fileActions.refresh")}
                aria-label={t("agent.fileActions.refresh")}
                className="inline-flex h-7 w-7 items-center justify-center rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
              >
                <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
            <div className="flex flex-wrap items-center gap-1">
              {categories.map((cat) => (
                <button
                  key={cat.id}
                  type="button"
                  onClick={() => setCategory(cat.id)}
                  className={cn(
                    "rounded-full px-2 py-0.5 text-xs transition-colors cursor-pointer",
                    category === cat.id
                      ? "bg-sp-accent/15 font-medium text-sp-accent-strong"
                      : "bg-sp-hover text-sp-text-secondary hover:text-sp-text",
                  )}
                >
                  {cat.label}
                </button>
              ))}
              {statusNotice && (
                <span className="ml-auto inline-flex items-center gap-1 text-xs text-sp-success-text">
                  <Check className="h-3 w-3" aria-hidden="true" />
                  {statusNotice}
                </span>
              )}
            </div>
          </div>

          {/* Artifact List */}
          <div className="max-h-[40%] shrink-0 overflow-y-auto border-b border-sp-line p-1.5">
            {filteredFiles.length === 0 ? (
              <div className="px-3 py-6 text-center text-xs text-sp-text-muted">
                {uniqueFiles.length === 0
                  ? t("agent.filesPanel.emptySession")
                  : t("agent.filesPanel.emptySearch")}
              </div>
            ) : (
              <ul className="flex flex-col gap-0.5">
                {filteredFiles.map((file) => {
                  const meta = metaMap[file.path];
                  const missing = meta?.exists === false;
                  const matchedScript = resolveMatchedScript(file);
                  const isRunning = Boolean(
                    matchedScript && runningScriptIds.has(matchedScript.script_id),
                  );
                  const isSelected = activeFile?.path === file.path;
                  const Icon = artifactCategoryIcon(fileFormatOf(file));
                  const thumb = thumbs[file.path] ?? null;
                  const displayFormat = fileFormatOf(file) || meta?.extension || "";

                  return (
                    <li key={file.path}>
                      <button
                        type="button"
                        data-testid="files-panel-list-item"
                        aria-pressed={isSelected}
                        onClick={() => handleSelectListItem(file)}
                        onContextMenu={(event) => {
                          event.preventDefault();
                          setMenuState({
                            open: true,
                            x: event.clientX,
                            y: event.clientY,
                            item: {
                              path: file.path,
                              filename: file.filename,
                              format: file.format || meta?.extension || "",
                              sizeBytes: meta?.size_bytes ?? file.size_bytes ?? null,
                            },
                          });
                        }}
                        className={cn(
                          "flex w-full items-center gap-2 rounded-sp-sm px-2 py-1.5 text-left text-xs transition-colors cursor-pointer",
                          isSelected
                            ? "bg-sp-selected text-sp-text font-medium"
                            : "hover:bg-sp-hover text-sp-text-secondary",
                          missing && "opacity-55",
                        )}
                      >
                        {thumb ? (
                          <img
                            src={thumb}
                            alt=""
                            aria-hidden="true"
                            className="h-7 w-7 shrink-0 rounded-sp-sm border border-sp-line object-cover"
                          />
                        ) : (
                          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-sp-sm bg-sp-surface-muted text-sp-text-secondary">
                            <Icon className="h-3.5 w-3.5" aria-hidden="true" />
                          </span>
                        )}
                        <span className="min-w-0 flex-1">
                          <MiddleTruncatedFilename
                            filename={file.filename}
                            className="text-sp-text"
                          />
                          <span className="flex items-center gap-1 truncate text-xs text-sp-text-muted tabular-nums">
                            <span>
                              {displayFormat.toUpperCase()} ·{" "}
                              {formatArtifactSize(meta?.size_bytes ?? file.size_bytes)}
                              {missing ? ` · ${t("agent.fileActions.missing")}` : ""}
                            </span>
                            {isRunning && (
                              <span
                                data-testid={`files-panel-running-badge-${matchedScript?.script_id}`}
                                className="inline-flex items-center gap-1 rounded-full bg-sp-accent/15 px-1.5 py-0 text-xs font-medium text-sp-accent-strong"
                              >
                                <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                                {t("agent.filesPanel.scriptRunningBadge")}
                              </span>
                            )}
                          </span>
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            )}
          </div>
        </>
      )}

      {/* Bottom Split: CodeRunnerPanel for scripts, or In-App Artifact Previewer */}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {isActiveFileScript ? (
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
            {activeCodeRunnerPayload ? (
              <CodeRunnerPanel
                workspaceId={effectiveWorkspaceId}
                artifact={activeCodeRunnerPayload.artifact}
                initialCode={activeCodeRunnerPayload.code}
                revisions={activeCodeRunnerPayload.revisions}
                executionMode={activeExecutionMode}
                sessionId={sessionId}
                isExpanded={isCodeExpanded}
                onToggleExpand={() => setIsCodeExpanded((v) => !v)}
                onSendErrorToAgent={onSendErrorToAgent}
                onNavigateToMap={onNavigateToMap}
                onArtifactUpdated={(ev) =>
                  onArtifactUpdated?.(activeCodeRunnerPayload.artifact, ev)
                }
                onVersionChanged={(ver, nextCode) =>
                  handleCodeRunnerVersionChanged(
                    activeCodeRunnerPayload.artifact.script_id,
                    ver,
                    nextCode,
                  )
                }
                onRegisterScript={
                  registrableScriptRelPath ? handleRegisterUnregisteredScript : undefined
                }
                isRegisteringScript={isRegisteringScript}
                registerScriptError={registerScriptError}
                registerDisabled={isTruncatedScriptPreview}
                registerDisabledReason={
                  isTruncatedScriptPreview
                    ? t("agent.codeRunner.registerDisabledTruncated")
                    : null
                }
              />
            ) : loadedScript.status === "error" ? (
              <div className="m-3 flex flex-col items-start gap-2 rounded-sp-card border border-sp-line bg-sp-surface p-3 text-xs">
                <div className="flex items-center gap-1.5 font-medium text-sp-danger-text">
                  <AlertCircle className="h-4 w-4" aria-hidden="true" />
                  {t("agent.exportedFile.previewLoadFailed")}
                </div>
                <p className="m-0 break-words text-sp-text-secondary">{loadedScript.error}</p>
                <button
                  type="button"
                  onClick={() => setReloadNonce((n) => n + 1)}
                  className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line px-2 text-sp-text hover:bg-sp-hover cursor-pointer"
                >
                  <RotateCcw className="h-3 w-3" aria-hidden="true" />
                  {t("agent.exportedFile.retry")}
                </button>
              </div>
            ) : (
              <div className="flex h-full items-center justify-center gap-2 text-xs text-sp-text-muted">
                <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
                <span>{t("agent.filesPanel.loadingScript")}</span>
              </div>
            )}
          </div>
        ) : (
          <>
            {activeFile && (
              <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-sp-line bg-sp-surface px-2.5">
                <MiddleTruncatedFilename
                  filename={activeFile.filename}
                  title={activeFile.path}
                  className="flex-1 text-xs font-medium text-sp-text"
                />
                <div className="flex shrink-0 items-center gap-0.5">
                  <button
                    type="button"
                    title={t("agent.fileActions.openDefault")}
                    onClick={() =>
                      void runAction("open_default", {
                        path: activeFile.path,
                        filename: activeFile.filename,
                        format: activeFile.format,
                        sizeBytes: activeFile.size_bytes,
                      })
                    }
                    className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                  >
                    <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    title={t("agent.fileActions.copyFile")}
                    onClick={() =>
                      void runAction("copy_file", {
                        path: activeFile.path,
                        filename: activeFile.filename,
                        format: activeFile.format,
                        sizeBytes: activeFile.size_bytes,
                      })
                    }
                    className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                  >
                    <Copy className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    title={t("agent.fileActions.saveAs")}
                    onClick={() =>
                      void runAction("save_as", {
                        path: activeFile.path,
                        filename: activeFile.filename,
                        format: activeFile.format,
                        sizeBytes: activeFile.size_bytes,
                      })
                    }
                    className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                  >
                    <Download className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    title={isMacHost() ? t("agent.fileActions.revealMac") : t("agent.fileActions.revealWin")}
                    onClick={() =>
                      void runAction("reveal", {
                        path: activeFile.path,
                        filename: activeFile.filename,
                        format: fileFormatOf(activeFile),
                        sizeBytes: activeFile.size_bytes,
                      })
                    }
                    className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                  >
                    <FolderOpen className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    title={t("agent.exportedFile.moreActions")}
                    onClick={(event) => {
                      const rect = event.currentTarget.getBoundingClientRect();
                      setMenuState({
                        open: true,
                        x: rect.right,
                        y: rect.bottom + 4,
                        item: {
                          path: activeFile.path,
                          filename: activeFile.filename,
                          format: activeFile.format,
                          sizeBytes: metaMap[activeFile.path]?.size_bytes ?? activeFile.size_bytes,
                        },
                      });
                    }}
                    className="flex h-6 w-6 items-center justify-center rounded-sp-sm text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                  >
                    <MoreHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                </div>
              </div>
            )}

            {actionError && (
              <div className="shrink-0 bg-sp-danger-bg px-3 py-1.5 text-xs text-sp-danger-text">
                {actionError}
              </div>
            )}

            <div className="min-h-0 flex-1 overflow-auto p-3">
              {!activeFile && (
                <div className="flex h-full items-center justify-center text-xs text-sp-text-muted">
                  {t("agent.filesPanel.selectToPreview")}
                </div>
              )}

              {activeFile && preview.status === "loading" && (
                <div className="flex h-full items-center justify-center text-xs text-sp-text-muted">
                  {t("agent.exportedFile.loadingPreview")}
                </div>
              )}

              {activeFile && preview.status === "error" && (
                <div className="flex flex-col items-start gap-2 rounded-sp-card border border-sp-line bg-sp-surface p-3 text-xs">
                  <div className="flex items-center gap-1.5 font-medium text-sp-danger-text">
                    <AlertCircle className="h-4 w-4" aria-hidden="true" />
                    {t("agent.exportedFile.previewLoadFailed")}
                  </div>
                  <p className="m-0 break-words text-sp-text-secondary">{preview.message}</p>
                  <button
                    type="button"
                    onClick={() => setReloadNonce((n) => n + 1)}
                    className="inline-flex h-7 items-center gap-1 rounded-sp-sm border border-sp-line px-2 text-sp-text hover:bg-sp-hover cursor-pointer"
                  >
                    <RotateCcw className="h-3 w-3" aria-hidden="true" />
                    {t("agent.exportedFile.retry")}
                  </button>
                </div>
              )}

              {activeFile && preview.status === "ready" && preview.payload.kind === "image" && (
                <div className="flex flex-col gap-2">
                  <div className="flex items-center justify-between text-xs text-sp-text-muted tabular-nums">
                    <span>
                      {preview.payload.natural_width > 0
                        ? `${preview.payload.natural_width} × ${preview.payload.natural_height}`
                        : "—"}
                      {" · "}
                      {formatArtifactSize(preview.payload.size_bytes)}
                    </span>
                    <button
                      type="button"
                      onClick={() => setZoomFull((z) => !z)}
                      className="inline-flex items-center gap-1 rounded-sp-sm px-1.5 py-0.5 text-sp-text-secondary hover:bg-sp-hover hover:text-sp-text cursor-pointer"
                    >
                      {zoomFull ? (
                        <Minimize2 className="h-3 w-3" aria-hidden="true" />
                      ) : (
                        <Maximize2 className="h-3 w-3" aria-hidden="true" />
                      )}
                      <span>{zoomFull ? t("agent.filesPanel.zoomFit") : t("agent.filesPanel.zoomActual")}</span>
                    </button>
                  </div>
                  <div
                    className="overflow-auto rounded-sp-sm border border-sp-line p-2"
                    style={{
                      backgroundImage:
                        "repeating-conic-gradient(rgba(128,128,128,0.12) 0% 25%, transparent 0% 50%)",
                      backgroundSize: "16px 16px",
                    }}
                  >
                    <img
                      src={preview.payload.data_url}
                      alt={activeFile.filename}
                      className={cn(
                        "mx-auto block rounded-sp-sm",
                        zoomFull ? "max-w-none" : "max-h-[420px] max-w-full object-contain",
                      )}
                    />
                  </div>
                </div>
              )}

              {activeFile && preview.status === "ready" && preview.payload.kind === "table" && (
                <div className="flex flex-col gap-2">
                  <div className="flex items-center justify-between text-xs text-sp-text-muted tabular-nums">
                    <span>
                      {t("agent.filesPanel.tableStats", {
                        cols: preview.payload.headers.length,
                        rows: preview.payload.rows.length,
                      })}
                    </span>
                    {preview.payload.truncated && (
                      <span className="rounded-sp-sm bg-sp-surface-muted px-1.5 py-0.5">
                        {t("agent.filesPanel.tableTruncated")}
                      </span>
                    )}
                  </div>
                  <div className="max-h-[460px] overflow-auto rounded-sp-sm border border-sp-line">
                    <table className="w-full border-collapse text-left text-xs">
                      <thead className="sticky top-0 bg-sp-surface text-sp-text">
                        <tr>
                          {preview.payload.headers.map((h, i) => (
                            <th
                              key={i}
                              className="border-b border-sp-line px-2 py-1 font-medium whitespace-nowrap"
                            >
                              {h}
                            </th>
                          ))}
                        </tr>
                      </thead>
                      <tbody className="divide-y divide-sp-line font-mono text-sp-text-secondary">
                        {preview.payload.rows.map((row, ri) => (
                          <tr key={ri} className="hover:bg-sp-hover/60">
                            {row.map((cell, ci) => (
                              <td key={ci} className="max-w-[200px] truncate px-2 py-1" title={cell}>
                                {cell}
                              </td>
                            ))}
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                </div>
              )}

              {activeFile && preview.status === "ready" && preview.payload.kind === "text" && (
                <div className="flex flex-col gap-2">
                  {preview.payload.truncated && (
                    <p className="m-0 rounded-sp-sm bg-sp-surface-muted px-2.5 py-1 text-xs text-sp-text-secondary">
                      {t("agent.exportedFile.previewTruncated")}
                    </p>
                  )}
                  {preview.payload.language_hint === "markdown" ? (
                    <AgentMarkdownRenderer content={preview.payload.content} />
                  ) : (
                    <pre className="m-0 overflow-x-auto whitespace-pre-wrap break-words rounded-sp-sm border border-sp-line bg-sp-canvas p-2.5 font-mono text-xs leading-relaxed text-sp-text">
                      {preview.payload.content}
                    </pre>
                  )}
                </div>
              )}

              {activeFile && preview.status === "ready" && preview.payload.kind === "geo_quicklook" && (
                <div className="flex flex-col gap-2.5">
                  <div className="flex flex-wrap items-center gap-1.5 text-xs">
                    <span className="rounded-sp-sm border border-sp-line bg-sp-surface px-2 py-0.5 font-medium text-sp-text">
                      {preview.payload.summary}
                    </span>
                    {preview.payload.crs && (
                      <span className="rounded-sp-sm bg-sp-surface-muted px-2 py-0.5 font-mono text-sp-text-secondary">
                        {preview.payload.crs}
                      </span>
                    )}
                  </div>
                  {preview.payload.bounds && (
                    <div className="font-mono text-xs text-sp-text-muted tabular-nums">
                      BBox: [{preview.payload.bounds.map((v) => v.toFixed(4)).join(", ")}]
                    </div>
                  )}
                  {preview.payload.data_url ? (
                    <img
                      src={preview.payload.data_url}
                      alt={activeFile.filename}
                      className="max-h-[380px] w-full rounded-sp-sm border border-sp-line bg-sp-canvas object-contain"
                    />
                  ) : (
                    <div className="rounded-sp-sm border border-sp-line bg-sp-surface p-3 text-xs text-sp-text-secondary">
                      {t("agent.filesPanel.geoNoQuicklook")}
                    </div>
                  )}
                </div>
              )}

              {activeFile &&
                preview.status === "ready" &&
                preview.payload.kind === "unsupported" &&
                (() => {
                  const unsupported = preview.payload;
                  return (
                    <div className="flex flex-col items-start gap-2 rounded-sp-card border border-sp-line bg-sp-surface p-4 text-xs text-sp-text-secondary">
                      <p className="m-0">
                        {t("agent.exportedFile.previewUnsupported", {
                          format: fileFormatOf(activeFile).toUpperCase(),
                        })}
                      </p>
                      <button
                        type="button"
                        onClick={() =>
                          void runAction("open_default", {
                            path: activeFile.path,
                            filename: activeFile.filename,
                            format: activeFile.format,
                            sizeBytes: unsupported.size_bytes,
                          })
                        }
                        className="inline-flex h-7 items-center gap-1.5 rounded-sp-sm border border-sp-line px-2.5 text-sp-text hover:bg-sp-hover cursor-pointer"
                      >
                        <ExternalLink className="h-3.5 w-3.5" aria-hidden="true" />
                        {t("agent.fileActions.openDefault")}
                      </button>
                    </div>
                  );
                })()}
            </div>
          </>
        )}
      </div>

      <ArtifactContextMenu
        open={menuState.open}
        anchorX={menuState.x}
        anchorY={menuState.y}
        item={menuState.item}
        onClose={() => setMenuState((prev) => ({ ...prev, open: false }))}
        onAction={(action, item) => void runAction(action, item)}
      />
    </div>
  );
}
