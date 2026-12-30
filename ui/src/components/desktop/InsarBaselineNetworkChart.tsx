import { useId, useMemo, useRef, useState } from "react";
import { Download, FileCode2, FileText, RefreshCw, Upload, X } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";
import { InsarAssistantTrigger } from "./InsarAssistantTrigger";
import {
  BASELINE_PLOT_PALETTE,
  type InsarBaselineNetwork,
  type InsarTrackStack,
  type BaselineNetworkEdge,
  formatGammaBperpFile,
  generateJournalBaselinePythonScript,
  renderDualOrbitPublicationSvg,
  renderPublicationBaselineSvg,
  starPolygonPoints,
  triggerTextFileDownload,
} from "@/lib/insarBaselinePlot";
import { emitTopToast } from "@/components/ui/TopCenterToast";

export interface InsarBaselineNetworkChartProps {
  network: InsarBaselineNetwork;
  secondaryNetwork?: InsarBaselineNetwork | null;
  secondaryStack?: InsarTrackStack | null;
  stacks?: readonly InsarTrackStack[];
  selectedStackKey?: string | null;
  onSelectStack?: (stackKey: string) => void;
  viewMode?: "single" | "dual";
  onViewModeChange?: (mode: "single" | "dual") => void;
  baselinesLoading?: boolean;
  baselinesError?: string | null;
  onRetryBaselines?: () => void;
  onSelectReferenceDate?: (dateKey: string) => void;
  onSelectSecondaryReferenceDate?: (dateKey: string) => void;
  coherenceLoaded?: boolean;
  coherenceThreshold?: number | null;
  coherenceTableText?: string | null;
  coherenceTableText2?: string | null;
  onImportCoherenceText?: (text: string) => void;
  onClearCoherence?: () => void;
  onCoherenceThresholdChange?: (value: string) => void;
  coherenceThresholdText?: string;
  jobName?: string;
  jobType?: string;
  maxTemporalDays?: number | null;
  maxPerpBaselineM?: number | null;
  canToggleEdges?: boolean;
  /** When false, renders directly on the parent surface without an outer card border/radius. */
  framed?: boolean;
  onTogglePairExclude?: (pairId: string, currentlyExcluded: boolean) => void;
  onTogglePairIds?: (pairIds: string[], currentlyExcluded: boolean) => void;
  onExportSvg?: (svgContent: string) => void;
  onExportPythonScript?: (pyContent: string) => void;
  onExportGammaBperp?: (bperpContent: string) => void;
  /** Open the docked InSAR Assistant to diagnose the current baseline network. */
  onDiagnoseNetwork?: () => void;
}

export function InsarBaselineNetworkChart({
  network,
  secondaryNetwork = null,
  secondaryStack = null,
  stacks,
  selectedStackKey,
  onSelectStack,
  viewMode = "single",
  onViewModeChange,
  baselinesLoading = false,
  baselinesError = null,
  onRetryBaselines,
  onSelectReferenceDate,
  onSelectSecondaryReferenceDate,
  coherenceLoaded = false,
  coherenceThreshold = null,
  coherenceTableText = null,
  coherenceTableText2 = null,
  onImportCoherenceText,
  onClearCoherence,
  onCoherenceThresholdChange,
  coherenceThresholdText = "0.40",
  jobName,
  jobType,
  maxTemporalDays,
  maxPerpBaselineM,
  canToggleEdges = true,
  framed = true,
  onTogglePairExclude,
  onTogglePairIds,
  onExportSvg,
  onExportPythonScript,
  onExportGammaBperp,
  onDiagnoseNetwork,
}: InsarBaselineNetworkChartProps) {
  const { t } = useI18n();
  const gradId = useId().replace(/:/g, "");
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [showFiltered, setShowFiltered] = useState(true);
  const [showIndices, setShowIndices] = useState(false);
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);

  const isDualActive = viewMode === "dual" && secondaryNetwork !== null && secondaryNetwork.nodes.length > 0;

  const visibleEdges = useMemo(
    () => network.edges.filter((e) => showFiltered || e.status === "selected"),
    [network.edges, showFiltered]
  );

  const visibleSecondaryEdges = useMemo(
    () =>
      (secondaryNetwork?.edges ?? []).filter(
        (e) => showFiltered || e.status === "selected"
      ),
    [secondaryNetwork?.edges, showFiltered]
  );

  const hoveredEdge: BaselineNetworkEdge | null = useMemo(
    () =>
      visibleEdges.find((e) => e.id === hoveredEdgeId) ??
      visibleSecondaryEdges.find((e) => e.id === hoveredEdgeId) ??
      null,
    [hoveredEdgeId, visibleEdges, visibleSecondaryEdges]
  );

  const hoveredNode = useMemo(
    () =>
      network.nodes.find((n) => n.id === hoveredNodeId) ??
      secondaryNetwork?.nodes.find((n) => n.id === hoveredNodeId) ??
      null,
    [hoveredNodeId, network.nodes, secondaryNetwork?.nodes]
  );

  const activeStack = useMemo(
    () => stacks?.find((s) => s.stackKey === selectedStackKey) ?? stacks?.[0] ?? null,
    [stacks, selectedStackKey]
  );

  const handleExportSvg = () => {
    const stackLabel = activeStack?.label;
    const svg = isDualActive && secondaryNetwork
      ? renderDualOrbitPublicationSvg(network, secondaryNetwork, {
          title:
            network.colorMode === "coherence"
              ? "Dual-orbit baseline networks (colored by coherence)"
              : "Dual-orbit spatiotemporal baseline networks",
          label1: stackLabel || "Track a",
          label2: secondaryStack?.label || "Track b",
          includeFiltered: showFiltered,
          showIndices,
        })
      : renderPublicationBaselineSvg(network, {
          title: [jobName?.trim(), stackLabel].filter(Boolean).join(" · ") || undefined,
          includeFiltered: showFiltered,
          showIndices,
        });
    if (onExportSvg) {
      onExportSvg(svg);
    } else {
      const stem = (jobName || "insar-baseline-network").replace(/[^a-zA-Z0-9._-]+/g, "_");
      triggerTextFileDownload(`${stem}.svg`, svg, "image/svg+xml;charset=utf-8");
    }
    emitTopToast({
      tone: "success",
      text: t("panels.hyp3.baselineExportSvgSuccess"),
    });
  };

  const handleExportPy = () => {
    const py = generateJournalBaselinePythonScript(network, {
      jobName,
      jobType,
      trackLabel: activeStack?.label,
      maxTemporalDays,
      maxPerpBaselineM,
      secondNetwork: isDualActive ? secondaryNetwork : null,
      trackLabel2: secondaryStack?.label,
      coherenceTableText,
      coherenceTableText2,
      coherenceThreshold,
      showIndices,
    });
    if (onExportPythonScript) {
      onExportPythonScript(py);
    } else {
      triggerTextFileDownload(
        "plot_baseline_network.py",
        py,
        "text/x-python;charset=utf-8"
      );
    }
    emitTopToast({
      tone: "success",
      text: t("panels.hyp3.baselineExportPySuccess"),
    });
  };

  const handleExportBperp = () => {
    const txt = formatGammaBperpFile(network);
    if (onExportGammaBperp) {
      onExportGammaBperp(txt);
    } else {
      const stem = (jobName || "bperp_file").replace(/[^a-zA-Z0-9._-]+/g, "_");
      triggerTextFileDownload(`${stem}_bperp.txt`, txt, "text/plain;charset=utf-8");
    }
    emitTopToast({
      tone: "success",
      text: t("panels.hyp3.baselineExportBperpSuccess"),
    });
  };

  const handleCoherenceFileChange = (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = "";
    if (!file || !onImportCoherenceText) return;
    if (file.size > 2 * 1024 * 1024) {
      emitTopToast({
        tone: "danger",
        text: t("panels.hyp3.baselineCoherenceTooLarge"),
      });
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      if (typeof reader.result === "string") {
        onImportCoherenceText(reader.result);
      }
    };
    reader.readAsText(file);
  };

  if (network.nodes.length === 0) {
    return null;
  }

  const { plotBox, svgWidth, svgHeight, xTicks, yTicks, minorYTicks, colorStops, zeroLineY } =
    network;
  const cbarX = plotBox.right + 22;
  const cbarY = plotBox.top + 8;
  const cbarW = 13;
  const cbarH = plotBox.height - 16;
  const hasFilteredEdges =
    network.filteredTemporalCount > 0 ||
    network.filteredBperpCount > 0 ||
    network.filteredCoherenceCount > 0 ||
    network.excludedManualCount > 0;
  const refNode = network.nodes.find((n) => n.isReference) ?? network.nodes[0];

  const renderSingleTrackCanvas = (
    net: InsarBaselineNetwork,
    edgesList: BaselineNetworkEdge[],
    panelLabelPrefix: string,
    canClickNode: boolean,
    onNodeClick?: (dateKey: string) => void,
    customBox?: { left: number; right: number; top: number; bottom: number; width: number; height: number },
    hideYLabels = false,
    lineOverride?: string
  ) => {
    const srcBox = net.plotBox;
    const dstBox = customBox ?? srcBox;
    const sx = dstBox.width / srcBox.width;
    const sy = dstBox.height / srcBox.height;
    const rx = (v: number) => dstBox.left + (v - srcBox.left) * sx;
    const ry = (v: number) => dstBox.top + (v - srcBox.top) * sy;

    return (
      <g>
        {/* Subtle dotted grid & dashed Bperp = 0 reference line */}
        <g stroke={BASELINE_PLOT_PALETTE.line} strokeDasharray="1.5 2.5" strokeWidth={0.75}>
          {net.xTicks.map((tk) => (
            <line
              key={`${panelLabelPrefix}-gx-${tk.label}-${tk.pos}`}
              x1={rx(tk.pos)}
              y1={dstBox.top}
              x2={rx(tk.pos)}
              y2={dstBox.bottom}
            />
          ))}
          {net.yTicks.map((tk) => (
            <line
              key={`${panelLabelPrefix}-gy-${tk.label}-${tk.pos}`}
              x1={dstBox.left}
              y1={ry(tk.pos)}
              x2={dstBox.right}
              y2={ry(tk.pos)}
            />
          ))}
        </g>
        {net.zeroLineY !== null && (
          <line
            x1={dstBox.left}
            y1={ry(net.zeroLineY)}
            x2={dstBox.right}
            y2={ry(net.zeroLineY)}
            stroke={BASELINE_PLOT_PALETTE.line}
            strokeDasharray="5 3.5"
            strokeWidth={1.05}
          />
        )}

        {/* Straight scientific interferogram baseline edges (monochrome or coherence-mapped) */}
        <g clipPath={`url(#${gradId}-${panelLabelPrefix}-clip)`}>
          {edgesList.map((edge) => {
            const isHovered = hoveredEdgeId === edge.id;
            const isThresholdFiltered =
              edge.status === "filtered_temporal" ||
              edge.status === "filtered_bperp" ||
              edge.status === "filtered_coherence";
            const clickable =
              canToggleEdges &&
              Boolean(onTogglePairIds || onTogglePairExclude) &&
              !isThresholdFiltered;
            const pathD = customBox
              ? `M ${rx(edge.x1).toFixed(2)} ${ry(edge.y1).toFixed(2)} L ${rx(edge.x2).toFixed(2)} ${ry(edge.y2).toFixed(2)}`
              : edge.pathD;
            const strokeColor =
              edge.status === "selected" && lineOverride && net.colorMode === "monochrome"
                ? lineOverride
                : edge.color;
            return (
              <g key={`${panelLabelPrefix}-${edge.id}`}>
                <path
                  d={pathD}
                  fill="none"
                  stroke={strokeColor}
                  strokeWidth={isHovered ? edge.strokeWidth + 1.3 : edge.strokeWidth}
                  strokeDasharray={edge.dashed ? "5 4" : undefined}
                  strokeOpacity={edge.dashed ? 0.72 : 0.88}
                  strokeLinecap="round"
                />
                <path
                  data-testid={`baseline-edge-${edge.id}`}
                  d={pathD}
                  fill="none"
                  stroke="transparent"
                  strokeWidth={11}
                  style={{ cursor: clickable ? "pointer" : "default" }}
                  onMouseEnter={() => setHoveredEdgeId(edge.id)}
                  onMouseLeave={() => setHoveredEdgeId(null)}
                  onClick={() => {
                    if (!clickable) return;
                    const isExcluded = edge.status === "excluded_manual";
                    if (onTogglePairIds) {
                      onTogglePairIds(edge.underlyingPairIds, isExcluded);
                    } else {
                      onTogglePairExclude?.(edge.id, isExcluded);
                    }
                  }}
                />
              </g>
            );
          })}
        </g>

        {/* Open L-spines (bottom & left only, matching journal typography) */}
        <line
          x1={dstBox.left}
          y1={dstBox.top}
          x2={dstBox.left}
          y2={dstBox.bottom}
          stroke={BASELINE_PLOT_PALETTE.muted}
          strokeWidth={1.0}
        />
        <line
          x1={dstBox.left}
          y1={dstBox.bottom}
          x2={dstBox.right}
          y2={dstBox.bottom}
          stroke={BASELINE_PLOT_PALETTE.muted}
          strokeWidth={1.0}
        />

        {/* Outward major & minor ticks */}
        <g fill={BASELINE_PLOT_PALETTE.muted} fontSize={10.5}>
          {net.xTicks.map((tk) => {
            const xp = rx(tk.pos);
            return (
              <g key={`${panelLabelPrefix}-xt-${tk.label}-${tk.pos}`}>
                <line
                  x1={xp}
                  y1={dstBox.bottom}
                  x2={xp}
                  y2={dstBox.bottom + 4.5}
                  stroke={BASELINE_PLOT_PALETTE.muted}
                  strokeWidth={0.9}
                />
                <text
                  x={xp}
                  y={dstBox.bottom + 15}
                  transform={`rotate(-25 ${xp} ${dstBox.bottom + 15})`}
                  textAnchor="end"
                >
                  {tk.label}
                </text>
              </g>
            );
          })}
          {net.minorYTicks.map((mPos, idx) => (
            <line
              key={`${panelLabelPrefix}-my-${idx}`}
              x1={dstBox.left - 2.6}
              y1={ry(mPos)}
              x2={dstBox.left}
              y2={ry(mPos)}
              stroke={BASELINE_PLOT_PALETTE.muted}
              strokeWidth={0.7}
            />
          ))}
          {net.yTicks.map((tk) => {
            const yp = ry(tk.pos);
            return (
              <g key={`${panelLabelPrefix}-yt-${tk.label}-${tk.pos}`}>
                <line
                  x1={dstBox.left - 4.5}
                  y1={yp}
                  x2={dstBox.left}
                  y2={yp}
                  stroke={BASELINE_PLOT_PALETTE.muted}
                  strokeWidth={0.9}
                />
                {!hideYLabels && (
                  <text x={dstBox.left - 8} y={yp + 3.5} textAnchor="end">
                    {tk.label}
                  </text>
                )}
              </g>
            );
          })}
        </g>

        {/* SAR acquisition nodes */}
        <g>
          {net.nodes.map((node, idx) => {
            const isHovered = hoveredNodeId === node.id;
            const nx = rx(node.x);
            const ny = ry(node.y);
            return (
              <g key={node.id}>
                {showIndices && net.nodes.length <= 36 && (
                  <text
                    x={nx}
                    y={ny - 8}
                    textAnchor="middle"
                    fontSize={9.5}
                    fill={BASELINE_PLOT_PALETTE.muted}
                  >
                    {idx + 1}
                  </text>
                )}
                {node.isReference ? (
                  <polygon
                    data-testid={`baseline-node-${node.dateKey}`}
                    points={starPolygonPoints(
                      nx,
                      ny,
                      isHovered ? 8.6 : 7.6,
                      isHovered ? 3.8 : 3.3
                    )}
                    fill={BASELINE_PLOT_PALETTE.rust}
                    stroke="var(--sp-surface)"
                    strokeWidth={1.1}
                    style={{ cursor: canClickNode ? "pointer" : "default" }}
                    onMouseEnter={() => setHoveredNodeId(node.id)}
                    onMouseLeave={() => setHoveredNodeId(null)}
                    onClick={() => onNodeClick?.(node.dateKey)}
                  />
                ) : (
                  <circle
                    data-testid={`baseline-node-${node.dateKey}`}
                    cx={nx}
                    cy={ny}
                    r={isHovered ? 5.2 : 4.2}
                    fill={node.isolated ? "var(--sp-surface)" : BASELINE_PLOT_PALETTE.ink}
                    stroke={node.isolated ? BASELINE_PLOT_PALETTE.rust : "var(--sp-surface)"}
                    strokeWidth={1.25}
                    style={{ cursor: canClickNode ? "pointer" : "default" }}
                    onMouseEnter={() => setHoveredNodeId(node.id)}
                    onMouseLeave={() => setHoveredNodeId(null)}
                    onClick={() => onNodeClick?.(node.dateKey)}
                  />
                )}
              </g>
            );
          })}
        </g>
      </g>
    );
  };

  const dualWidth = 960;
  const dualHeight = 430;
  const dualUseCoh =
    network.colorMode === "coherence" || secondaryNetwork?.colorMode === "coherence";
  const dualBoxA = {
    left: 72,
    right: dualUseCoh ? 432 : 482,
    top: 86,
    bottom: 340,
    width: dualUseCoh ? 360 : 410,
    height: 254,
  };
  const dualBoxB = {
    left: dualUseCoh ? 484 : 532,
    right: dualUseCoh ? 844 : 942,
    top: 86,
    bottom: 340,
    width: dualUseCoh ? 360 : 410,
    height: 254,
  };

  return (
    <div data-testid="insar-baseline-network-panel" className="space-y-3">
      {/* Header row: connectivity badge, summary counts, source status & publication actions */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-[13px] font-bold text-sp-text">
            {t("panels.hyp3.baselineChartTitle")}
          </span>
          <span
            data-testid="insar-baseline-connectivity-badge"
            className={cn(
              "inline-flex items-center rounded-sp-sm px-2 py-1 text-xs font-semibold tabular-nums",
              network.isConnected
                ? "bg-sp-success-bg text-sp-success-text"
                : "bg-sp-warning-bg text-sp-warning-text"
            )}
          >
            {network.isConnected
              ? t("panels.hyp3.baselineConnected")
              : t("panels.hyp3.baselineDisconnected", {
                  components: String(network.componentCount),
                })}
          </span>
          <span
            data-testid="insar-baseline-source-badge"
            className={cn(
              "inline-flex items-center rounded-sp-sm border border-sp-line px-2 py-1 text-xs tabular-nums",
              network.yMode === "bperp_m"
                ? "bg-sp-card text-sp-text-secondary"
                : "bg-sp-surface text-sp-text-muted"
            )}
          >
            {baselinesLoading
              ? t("panels.hyp3.baselineBperpLoadingBadge")
              : network.yMode === "bperp_m"
              ? t("panels.hyp3.baselineBperpReadyBadge")
              : t("panels.hyp3.baselineBperpFallbackBadge")}
          </span>
          <span className="text-xs text-sp-text-muted tabular-nums">
            {t("panels.hyp3.baselineStatsSummary", {
              scenes: String(network.nodes.length),
              pairs: String(network.includedCount),
              span: network.spanDays !== null ? `${network.spanDays}d` : "-",
            })}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {onDiagnoseNetwork && (
            <InsarAssistantTrigger
              scenario="network"
              onTrigger={onDiagnoseNetwork}
            />
          )}
          {baselinesError && onRetryBaselines && (
            <button
              type="button"
              data-testid="baseline-retry-bperp-btn"
              onClick={onRetryBaselines}
              className="eo-settings-btn-secondary"
            >
              <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.75} />
              <span>{t("panels.hyp3.baselineBperpRetryBtn")}</span>
            </button>
          )}
          <button
            type="button"
            data-testid="insar-export-baseline-bperp-btn"
            onClick={handleExportBperp}
            className="eo-settings-btn-secondary"
          >
            <FileText className="h-3.5 w-3.5" strokeWidth={1.75} />
            <span>{t("panels.hyp3.baselineExportBperpBtn")}</span>
          </button>
          <button
            type="button"
            data-testid="insar-export-baseline-svg-btn"
            onClick={handleExportSvg}
            className="eo-settings-btn-secondary"
          >
            <Download className="h-3.5 w-3.5" strokeWidth={1.75} />
            <span>{t("panels.hyp3.baselineExportSvgBtn")}</span>
          </button>
          <button
            type="button"
            data-testid="insar-export-baseline-py-btn"
            onClick={handleExportPy}
            className="eo-settings-btn-secondary"
          >
            <FileCode2 className="h-3.5 w-3.5" strokeWidth={1.75} />
            <span>{t("panels.hyp3.baselineExportPyBtn")}</span>
          </button>
        </div>
      </div>

      {/* Track stack tabs + Dual-orbit toggle + Journal display / coherence controls */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        {stacks && stacks.length > 1 && onSelectStack ? (
          <div
            data-testid="insar-baseline-stack-switcher"
            className="flex flex-wrap items-center gap-2"
          >
            <div className="eo-segmented-track">
              {stacks.map((s) => {
                const isSelected = s.stackKey === (activeStack?.stackKey ?? "");
                return (
                  <button
                    key={s.stackKey}
                    type="button"
                    data-testid={`baseline-stack-tab-${s.stackKey}`}
                    data-active={isSelected && !isDualActive}
                    onClick={() => {
                      onViewModeChange?.("single");
                      onSelectStack(s.stackKey);
                    }}
                    className="eo-segmented-pill whitespace-nowrap"
                  >
                    <span>{s.label}</span>
                    <span className="ml-1 text-xs text-sp-text-muted tabular-nums">
                      {t("panels.hyp3.baselineStackOptionSummary", {
                        dates: String(s.dateCount),
                        bursts: String(s.burstCount),
                      })}
                    </span>
                  </button>
                );
              })}
            </div>

            {onViewModeChange && (
              <div className="eo-segmented-track">
                <button
                  type="button"
                  data-testid="baseline-view-single"
                  data-active={!isDualActive}
                  onClick={() => onViewModeChange("single")}
                  className="eo-segmented-pill whitespace-nowrap"
                >
                  {t("panels.hyp3.baselineSingleTrackMode")}
                </button>
                <button
                  type="button"
                  data-testid="baseline-view-dual"
                  data-active={isDualActive}
                  onClick={() => onViewModeChange("dual")}
                  className="eo-segmented-pill whitespace-nowrap"
                >
                  {t("panels.hyp3.baselineDualOrbitMode")}
                </button>
              </div>
            )}
          </div>
        ) : (
          <div />
        )}

        <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 min-w-0">
          {network.nodes.length <= 36 && (
            <label className="inline-flex items-center gap-1.5 text-xs text-sp-text-secondary whitespace-nowrap shrink-0 cursor-pointer select-none">
              <input
                type="checkbox"
                data-testid="baseline-show-indices-toggle"
                checked={showIndices}
                onChange={(e) => setShowIndices(e.target.checked)}
              />
              <span>{t("panels.hyp3.baselineShowIndicesLabel")}</span>
            </label>
          )}
          {hasFilteredEdges && (
            <label className="inline-flex items-center gap-1.5 text-xs text-sp-text-secondary whitespace-nowrap shrink-0 cursor-pointer select-none">
              <input
                type="checkbox"
                data-testid="baseline-show-filtered-toggle"
                checked={showFiltered}
                onChange={(e) => setShowFiltered(e.target.checked)}
              />
              <span>{t("panels.hyp3.baselineShowFiltered")}</span>
            </label>
          )}
          {onImportCoherenceText && (
            <>
              <input
                ref={fileInputRef}
                type="file"
                accept=".txt,.csv,.tsv"
                className="hidden"
                data-testid="baseline-coherence-file-input"
                onChange={handleCoherenceFileChange}
              />
              <button
                type="button"
                data-testid="baseline-import-coherence-btn"
                onClick={() => fileInputRef.current?.click()}
                className="eo-settings-btn-secondary"
              >
                <Upload className="h-3.5 w-3.5" strokeWidth={1.75} />
                <span>{t("panels.hyp3.baselineImportCoherenceBtn")}</span>
              </button>
            </>
          )}
          {coherenceLoaded && onCoherenceThresholdChange && (
            <div className="inline-flex items-center gap-2">
              <label
                htmlFor="baseline-coherence-threshold-input"
                className="text-[13px] text-sp-text-secondary"
              >
                {t("panels.hyp3.baselineCoherenceThresholdLabel")}
              </label>
              <input
                id="baseline-coherence-threshold-input"
                data-testid="baseline-coherence-threshold"
                type="number"
                min={0}
                max={1}
                step={0.05}
                value={coherenceThresholdText}
                onChange={(e) => onCoherenceThresholdChange(e.target.value)}
                className="eo-settings-input h-8 w-20 text-[13px] tabular-nums"
              />
              {onClearCoherence && (
                <button
                  type="button"
                  data-testid="baseline-clear-coherence-btn"
                  aria-label={t("panels.hyp3.baselineClearCoherenceBtn")}
                  onClick={onClearCoherence}
                  className="eo-settings-btn-secondary px-2"
                >
                  <X className="h-3.5 w-3.5" strokeWidth={1.75} />
                </button>
              )}
            </div>
          )}
        </div>
      </div>

      {/* Publication Open-Spine Chart Canvas */}
      <div
        className={cn(
          "relative min-w-0 overflow-hidden",
          framed
            ? "bg-sp-surface rounded-sp-card border border-sp-line p-3"
            : "bg-transparent",
        )}
      >
        {isDualActive && secondaryNetwork ? (
          <svg
            data-testid="insar-baseline-network-svg"
            viewBox={`0 0 ${dualWidth} ${dualHeight}`}
            preserveAspectRatio="xMidYMid meet"
            className="w-full h-auto max-h-[380px] xl:max-h-[410px] mx-auto block select-none"
            role="img"
            aria-label={t("panels.hyp3.baselineChartTitle")}
          >
            <defs>
              <clipPath id={`${gradId}-a-clip`}>
                <rect
                  x={dualBoxA.left}
                  y={dualBoxA.top}
                  width={dualBoxA.width}
                  height={dualBoxA.height}
                />
              </clipPath>
              <clipPath id={`${gradId}-b-clip`}>
                <rect
                  x={dualBoxB.left}
                  y={dualBoxB.top}
                  width={dualBoxB.width}
                  height={dualBoxB.height}
                />
              </clipPath>
              {dualUseCoh && (
                <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
                  {[...colorStops].reverse().map((st) => (
                    <stop
                      key={st.offset}
                      offset={`${Math.round((1 - st.offset) * 100)}%`}
                      stopColor={st.color}
                    />
                  ))}
                </linearGradient>
              )}
            </defs>

            {/* Shared top title & frameless legend */}
            <text
              x={24}
              y={22}
              fontSize={13.5}
              fontWeight={700}
              fill="var(--sp-text)"
            >
              {t("panels.hyp3.baselineDualOrbitTitle")}
            </text>
            <circle cx={32} cy={44} r={4} fill={BASELINE_PLOT_PALETTE.ink} />
            <text x={42} y={47.5} fontSize={10.5} fill="var(--sp-text-secondary)">
              {t("panels.hyp3.baselineSecondaryLegend")}
            </text>
            <polygon
              points={starPolygonPoints(148, 44, 6.2, 2.7)}
              fill={BASELINE_PLOT_PALETTE.rust}
            />
            <text x={159} y={47.5} fontSize={10.5} fill="var(--sp-text-secondary)">
              {t("panels.hyp3.baselineReferenceLegend")}
            </text>
            <line
              x1={296}
              y1={44}
              x2={316}
              y2={44}
              stroke={BASELINE_PLOT_PALETTE.teal}
              strokeWidth={1.8}
            />
            <text x={322} y={47.5} fontSize={10.5} fill="var(--sp-text-secondary)">
              {t("panels.hyp3.baselineTrackALegend")}
            </text>
            <line
              x1={408}
              y1={44}
              x2={428}
              y2={44}
              stroke={BASELINE_PLOT_PALETTE.blue}
              strokeWidth={1.8}
            />
            <text x={434} y={47.5} fontSize={10.5} fill="var(--sp-text-secondary)">
              {t("panels.hyp3.baselineTrackBLegend")}
            </text>

            {/* Panel a & Panel b headings */}
            <text x={34} y={73} fontSize={12} fontWeight={700} fill="var(--sp-text)">
              a
            </text>
            <text
              x={dualBoxA.left}
              y={73}
              fontSize={11.5}
              fontWeight={700}
              fill="var(--sp-text)"
            >
              {`${activeStack?.label ?? "Track a"} (${network.nodes.length} · ${network.includedCount})`}
            </text>
            <text
              x={dualBoxB.left - 24}
              y={73}
              fontSize={12}
              fontWeight={700}
              fill="var(--sp-text)"
            >
              b
            </text>
            <text
              x={dualBoxB.left}
              y={73}
              fontSize={11.5}
              fontWeight={700}
              fill="var(--sp-text)"
            >
              {`${secondaryStack?.label ?? "Track b"} (${secondaryNetwork.nodes.length} · ${secondaryNetwork.includedCount})`}
            </text>

            {renderSingleTrackCanvas(
              network,
              visibleEdges,
              "a",
              Boolean(onSelectReferenceDate),
              onSelectReferenceDate,
              dualBoxA,
              false,
              BASELINE_PLOT_PALETTE.teal
            )}
            {renderSingleTrackCanvas(
              secondaryNetwork,
              visibleSecondaryEdges,
              "b",
              Boolean(onSelectSecondaryReferenceDate),
              onSelectSecondaryReferenceDate,
              dualBoxB,
              true,
              BASELINE_PLOT_PALETTE.blue
            )}

            <text
              x={dualBoxA.left + dualBoxA.width / 2}
              y={395}
              textAnchor="middle"
              fontSize={11}
              fontWeight={600}
              fill="var(--sp-text)"
            >
              {t("panels.hyp3.baselineXAxisTitle")}
            </text>
            <text
              x={dualBoxB.left + dualBoxB.width / 2}
              y={395}
              textAnchor="middle"
              fontSize={11}
              fontWeight={600}
              fill="var(--sp-text)"
            >
              {t("panels.hyp3.baselineXAxisTitle")}
            </text>
            <text
              transform={`translate(22, ${dualBoxA.top + dualBoxA.height / 2}) rotate(-90)`}
              textAnchor="middle"
              fontSize={11}
              fontWeight={600}
              fill="var(--sp-text)"
            >
              {t("panels.hyp3.baselineYAxisBperp")}
            </text>

            {dualUseCoh && colorStops.length > 0 && (
              <g>
                <rect
                  x={dualBoxB.right + 20}
                  y={dualBoxB.top + 8}
                  width={12}
                  height={dualBoxB.height - 16}
                  fill={`url(#${gradId})`}
                  stroke={BASELINE_PLOT_PALETTE.muted}
                  strokeWidth={0.8}
                />
                <text
                  x={dualBoxB.right + 37}
                  y={dualBoxB.top + 13}
                  fontSize={10}
                  fill="var(--sp-text-secondary)"
                >
                  {colorStops[colorStops.length - 1]?.label ?? "0.95"}
                </text>
                <text
                  x={dualBoxB.right + 37}
                  y={dualBoxB.top + dualBoxB.height / 2 + 3}
                  fontSize={10}
                  fill="var(--sp-text-secondary)"
                >
                  {colorStops[2]?.label ?? "0.6"}
                </text>
                <text
                  x={dualBoxB.right + 37}
                  y={dualBoxB.bottom - 8}
                  fontSize={10}
                  fill="var(--sp-text-secondary)"
                >
                  {colorStops[0]?.label ?? "0.2"}
                </text>
              </g>
            )}
          </svg>
        ) : (
          <svg
            data-testid="insar-baseline-network-svg"
            viewBox={`0 0 ${svgWidth} ${svgHeight}`}
            preserveAspectRatio="xMidYMid meet"
            className="w-full h-auto max-h-[380px] xl:max-h-[410px] mx-auto block select-none"
            role="img"
            aria-label={t("panels.hyp3.baselineChartTitle")}
          >
            <defs>
              <clipPath id={`${gradId}-single-clip`}>
                <rect
                  x={plotBox.left}
                  y={plotBox.top}
                  width={plotBox.width}
                  height={plotBox.height}
                />
              </clipPath>
              {network.colorMode === "coherence" && (
                <linearGradient id={gradId} x1="0" y1="0" x2="0" y2="1">
                  {[...colorStops].reverse().map((st) => (
                    <stop
                      key={st.offset}
                      offset={`${Math.round((1 - st.offset) * 100)}%`}
                      stopColor={st.color}
                    />
                  ))}
                </linearGradient>
              )}
            </defs>

            {/* Publication Title & Frameless Top Legend */}
            <text x={24} y={22} fontSize={13.5} fontWeight={700} fill="var(--sp-text)">
              {[jobName?.trim(), activeStack?.label].filter(Boolean).join(" · ") ||
                t("panels.hyp3.baselineChartTitle")}
            </text>
            <circle cx={plotBox.left + 6} cy={46} r={4} fill={BASELINE_PLOT_PALETTE.ink} />
            <text x={plotBox.left + 16} y={49.5} fontSize={10.5} fill="var(--sp-text-secondary)">
              {`SLCs (n = ${network.nodes.length})`}
            </text>
            <polygon
              points={starPolygonPoints(plotBox.left + 124, 46, 6.2, 2.7)}
              fill={BASELINE_PLOT_PALETTE.rust}
            />
            <text x={plotBox.left + 135} y={49.5} fontSize={10.5} fill="var(--sp-text-secondary)">
              {`Ref. (${refNode?.dateKey ?? "-"})`}
            </text>
            {network.colorMode === "monochrome" ? (
              <>
                <line
                  x1={plotBox.left + 278}
                  y1={46}
                  x2={plotBox.left + 298}
                  y2={46}
                  stroke={BASELINE_PLOT_PALETTE.teal}
                  strokeWidth={1.8}
                />
                <text x={plotBox.left + 304} y={49.5} fontSize={10.5} fill="var(--sp-text-secondary)">
                  {`Pairs (n = ${network.includedCount})`}
                </text>
              </>
            ) : coherenceThreshold !== null ? (
              <>
                <line
                  x1={plotBox.left + 278}
                  y1={46}
                  x2={plotBox.left + 298}
                  y2={46}
                  stroke={BASELINE_PLOT_PALETTE.dropped}
                  strokeWidth={1.3}
                  strokeDasharray="4 3"
                />
                <text x={plotBox.left + 304} y={49.5} fontSize={10.5} fill="var(--sp-text-secondary)">
                  {`coh < ${coherenceThreshold.toFixed(2)} (dropped)`}
                </text>
              </>
            ) : null}

            {renderSingleTrackCanvas(
              network,
              visibleEdges,
              "single",
              Boolean(onSelectReferenceDate),
              onSelectReferenceDate
            )}

            {/* Axis titles */}
            <text
              x={plotBox.left + plotBox.width / 2}
              y={svgHeight - 24}
              textAnchor="middle"
              fontSize={11.5}
              fontWeight={600}
              fill="var(--sp-text)"
            >
              {t("panels.hyp3.baselineXAxisTitle")}
            </text>
            <text
              transform={`translate(22, ${plotBox.top + plotBox.height / 2}) rotate(-90)`}
              textAnchor="middle"
              fontSize={11.5}
              fontWeight={600}
              fill="var(--sp-text)"
            >
              {t("panels.hyp3.baselineYAxisBperp")}
            </text>

            {/* Right Coherence Colorbar (ONLY when spatial coherence is loaded!) */}
            {network.colorMode === "coherence" && colorStops.length > 0 && (
              <g>
                <rect
                  x={cbarX}
                  y={cbarY}
                  width={cbarW}
                  height={cbarH}
                  fill={`url(#${gradId})`}
                  stroke={BASELINE_PLOT_PALETTE.muted}
                  strokeWidth={0.8}
                />
                <text x={cbarX + cbarW + 7} y={cbarY + 5} fontSize={10} fill="var(--sp-text-secondary)">
                  {colorStops[colorStops.length - 1]?.label ?? "0.95"}
                </text>
                <text
                  x={cbarX + cbarW + 7}
                  y={cbarY + cbarH / 2 + 4}
                  fontSize={10}
                  fill="var(--sp-text-secondary)"
                >
                  {colorStops[2]?.label ?? "0.6"}
                </text>
                <text x={cbarX + cbarW + 7} y={cbarY + cbarH} fontSize={10} fill="var(--sp-text-secondary)">
                  {colorStops[0]?.label ?? "0.2"}
                </text>
                <text
                  transform={`translate(${cbarX + cbarW + 40}, ${cbarY + cbarH / 2}) rotate(90)`}
                  textAnchor="middle"
                  fontSize={10.5}
                  fill="var(--sp-text)"
                >
                  {t("panels.hyp3.baselineCbarCoherence")}
                </text>
              </g>
            )}
          </svg>
        )}

        {/* Live Readout & Range Caption Footer */}
        <div className="mt-2 flex flex-wrap items-center justify-between gap-2 border-t border-sp-line pt-2 text-xs text-sp-text-muted">
          <span className="truncate tabular-nums">
            {hoveredEdge
              ? `${hoveredEdge.sourceId.split("::").pop()} → ${hoveredEdge.targetId.split("::").pop()} · Δt=${
                  hoveredEdge.temporalDays !== null ? `${hoveredEdge.temporalDays}d` : "-"
                }${
                  hoveredEdge.perpBaselineDiffM !== null
                    ? ` · |ΔB⊥|=${hoveredEdge.perpBaselineDiffM} m`
                    : ""
                }${
                  hoveredEdge.coherence !== null
                    ? ` · γ̄=${hoveredEdge.coherence.toFixed(2)}`
                    : ""
                }${
                  canToggleEdges &&
                  hoveredEdge.status !== "filtered_temporal" &&
                  hoveredEdge.status !== "filtered_bperp" &&
                  hoveredEdge.status !== "filtered_coherence"
                    ? ` (${t("panels.hyp3.baselineClickEdgeToggle")})`
                    : ""
                }`
              : hoveredNode
              ? `${hoveredNode.dateKey} · ${hoveredNode.groupLabel}${
                  hoveredNode.bperpM !== null
                    ? ` · B⊥=${hoveredNode.bperpM > 0 ? `+${hoveredNode.bperpM}` : hoveredNode.bperpM} m`
                    : ""
                }${onSelectReferenceDate ? ` (${t("panels.hyp3.baselineClickNodeMasterHint")})` : ""}`
              : network.yMode === "bperp_m"
              ? t("panels.hyp3.baselineAxisNoteBperp")
              : t("panels.hyp3.baselineAxisNoteLane")}
          </span>

          <div className="flex flex-wrap items-center gap-3 shrink-0 tabular-nums">
            {network.minAbsPairBperpM !== null && network.maxAbsPairBperpM !== null && (
              <span>
                {network.hasSignedPairBperp
                  ? `B⊥ ${network.minAbsPairBperpM >= 0 ? "+" : ""}${network.minAbsPairBperpM.toFixed(1)} ~ ${network.maxAbsPairBperpM >= 0 ? "+" : ""}${network.maxAbsPairBperpM.toFixed(1)} m`
                  : `|B⊥| ${network.minAbsPairBperpM.toFixed(1)}–${network.maxAbsPairBperpM.toFixed(1)} m`}
              </span>
            )}
            {canToggleEdges && network.edges.length > 0 && (
              <span>{t("panels.hyp3.baselineEdgeHint")}</span>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
