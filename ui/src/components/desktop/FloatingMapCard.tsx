import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import { GripVertical, Maximize2, Minimize2 } from "lucide-react";
import { useI18n } from "@/i18n";
import { cn } from "@/lib/utils";

export type FloatingMapCardAnchor =
  | "top-left"
  | "top-right"
  | "bottom-left"
  | "bottom-right";

export interface FloatingMapCardInsets {
  top?: number;
  right?: number;
  bottom?: number;
  left?: number;
}

export interface FloatingMapCardOffset {
  x: number;
  y: number;
}

export interface FloatingMapCardProps {
  /** Optional localStorage key to persist the user's dragged offset across sessions. */
  storageKey?: string;
  /** Default corner anchor inside the map container (never top-center). */
  defaultAnchor: FloatingMapCardAnchor;
  /** Safe inset padding (px) from the map container edges for anchoring. */
  insets?: FloatingMapCardInsets;
  /** Safe viewport clamp margin (px) when dragging or resizing (default 8). */
  viewportPadding?: number;
  /** Controlled collapsed state; omit for uncontrolled state. */
  collapsed?: boolean;
  /** Initial collapsed state when uncontrolled (default false). */
  defaultCollapsed?: boolean;
  /** Invoked when collapsed state changes. */
  onCollapsedChange?: (collapsed: boolean) => void;
  /** data-testid on the outer positioned dock wrapper. */
  testId?: string;
  /** data-testid on the card surface itself. */
  cardTestId?: string;
  /** data-testid on the built-in collapse/expand button. */
  collapseButtonTestId?: string;
  /** Accessible region label. */
  ariaLabel?: string;
  /** Z-index for the floating wrapper (default 625). */
  zIndex?: number;
  /** Additional classes on the outer positioned wrapper. */
  className?: string;
  /** Additional classes on the expanded card surface. */
  expandedClassName?: string;
  /** Additional classes on the collapsed capsule surface. */
  collapsedClassName?: string;
  /** Leading header content inside the expanded drag-handle bar. */
  headerLeading: ReactNode;
  /** Optional trailing header action buttons (clicks here never start a drag). */
  headerActions?: ReactNode;
  /**
   * Optional custom renderer for the collapsed capsule (~40-48px tall).
   * Receives `toggleCollapse`, `resetPosition`, and drag handle props.
   */
  renderCollapsed?: (helpers: {
    toggleCollapse: () => void;
    resetPosition: () => void;
  }) => ReactNode;
  /** Body content rendered when expanded. */
  children: ReactNode;
  /** Optional secondary surface rendered directly beneath the card within the same dock. */
  belowCard?: ReactNode;
  /** Optional explicit container ref used as the drag/clamp boundary. */
  boundsContainerRef?: RefObject<HTMLElement | null>;
  /** Optional directional safe insets inside the bounds container (e.g. clearing left toolbar or bottom bar). */
  safeInsets?: Partial<FloatingMapCardInsets>;
  /** Optional className applied to the inner card surface (keeps entrance animations off outer transform wrapper). */
  surfaceClassName?: string;
  /** Optional className applied to the outer wrapper only when expanded (e.g. container-relative width). */
  expandedWrapperClassName?: string;
  /** Hide the built-in collapse button when the caller renders its own button inside headerActions. */
  hideDefaultCollapseButton?: boolean;
  /** Override accessible label/tooltip for collapsing. */
  collapseLabel?: string;
  /** Override accessible label/tooltip for expanding. */
  expandLabel?: string;
  /** Override drag handle tooltip. */
  dragHintLabel?: string;
  /** Optional external ref forwarded to the card surface element. */
  surfaceRef?: RefObject<HTMLDivElement | null>;
  /** Optional inline style merged onto the outer positioned wrapper (e.g. maxHeight). */
  style?: CSSProperties;
}

const DEFAULT_INSETS: Required<FloatingMapCardInsets> = {
  top: 12,
  right: 12,
  bottom: 12,
  left: 12,
};

const INTERACTIVE_SELECTOR =
  "button, a, input, select, textarea, [role='button'], [data-no-drag='true']";

function isInteractiveTarget(target: EventTarget | null): boolean {
  if (!target || typeof (target as Element).closest !== "function") {
    return false;
  }
  return Boolean((target as Element).closest(INTERACTIVE_SELECTOR));
}

function readPersistedOffset(storageKey?: string): FloatingMapCardOffset {
  if (!storageKey || typeof window === "undefined") {
    return { x: 0, y: 0 };
  }
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (!raw) return { x: 0, y: 0 };
    const parsed = JSON.parse(raw) as Partial<FloatingMapCardOffset> | null;
    if (
      parsed &&
      typeof parsed.x === "number" &&
      Number.isFinite(parsed.x) &&
      typeof parsed.y === "number" &&
      Number.isFinite(parsed.y)
    ) {
      return { x: parsed.x, y: parsed.y };
    }
  } catch {
    // Ignore storage read errors in restricted environments.
  }
  return { x: 0, y: 0 };
}

function writePersistedOffset(storageKey: string | undefined, offset: FloatingMapCardOffset): void {
  if (!storageKey || typeof window === "undefined") return;
  try {
    if (offset.x === 0 && offset.y === 0) {
      window.localStorage.removeItem(storageKey);
    } else {
      window.localStorage.setItem(
        storageKey,
        JSON.stringify({ x: Math.round(offset.x), y: Math.round(offset.y) }),
      );
    }
  } catch {
    // Ignore storage write errors.
  }
}

export function clampFloatingOffset(params: {
  proposed: FloatingMapCardOffset;
  current: FloatingMapCardOffset;
  cardRect: { left: number; top: number; width: number; height: number };
  boundsRect: { left: number; top: number; width: number; height: number };
  padding?: number;
  safeInsets?: Partial<FloatingMapCardInsets>;
}): FloatingMapCardOffset {
  const { proposed, current, cardRect, boundsRect, padding = 8, safeInsets } = params;
  if (
    boundsRect.width <= 0 ||
    boundsRect.height <= 0 ||
    cardRect.width <= 0 ||
    cardRect.height <= 0
  ) {
    return proposed;
  }
  const safeLeft = safeInsets?.left ?? padding;
  const safeRight = safeInsets?.right ?? padding;
  const safeTop = safeInsets?.top ?? padding;
  const safeBottom = safeInsets?.bottom ?? padding;
  const baseLeft = cardRect.left - boundsRect.left - current.x;
  const baseTop = cardRect.top - boundsRect.top - current.y;
  const minLeft = safeLeft;
  const maxLeft = Math.max(safeLeft, boundsRect.width - cardRect.width - safeRight);
  const minTop = safeTop;
  const maxTop = Math.max(safeTop, boundsRect.height - cardRect.height - safeBottom);

  const clampedX = Math.min(maxLeft - baseLeft, Math.max(minLeft - baseLeft, proposed.x));
  const clampedY = Math.min(maxTop - baseTop, Math.max(minTop - baseTop, proposed.y));

  return {
    x: Number.isFinite(clampedX) ? Math.round(clampedX) : 0,
    y: Number.isFinite(clampedY) ? Math.round(clampedY) : 0,
  };
}

/**
 * Shared floating map card base component:
 * - Corner-anchored (never obscures map center)
 * - Smooth Pointer Events dragging via header handle with real-time viewport clamping
 * - ResizeObserver auto-reclamp so the card can never be lost off-screen
 * - Double-click handle to snap back to default corner
 * - Two-state one-click collapse to a compact horizontal capsule (~40-48px)
 * - Light/Dark frosted-glass surface with crisp hairline ring and zero neon glow
 */
export function FloatingMapCard({
  storageKey,
  defaultAnchor,
  insets,
  viewportPadding = 8,
  collapsed: controlledCollapsed,
  defaultCollapsed = false,
  onCollapsedChange,
  testId,
  cardTestId,
  collapseButtonTestId,
  ariaLabel,
  zIndex = 625,
  className,
  expandedClassName,
  collapsedClassName,
  headerLeading,
  headerActions,
  renderCollapsed,
  children,
  belowCard,
  boundsContainerRef,
  safeInsets,
  surfaceClassName,
  expandedWrapperClassName,
  hideDefaultCollapseButton = false,
  collapseLabel,
  expandLabel,
  dragHintLabel,
  surfaceRef,
  style,
}: FloatingMapCardProps) {
  const { t } = useI18n();
  const isControlled = controlledCollapsed !== undefined;
  const [internalCollapsed, setInternalCollapsed] = useState(defaultCollapsed);
  const isCollapsed = isControlled ? controlledCollapsed : internalCollapsed;

  const [offset, setOffset] = useState<FloatingMapCardOffset>(() =>
    readPersistedOffset(storageKey),
  );
  const [dragging, setDragging] = useState(false);

  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const offsetRef = useRef<FloatingMapCardOffset>(offset);
  offsetRef.current = offset;

  const dragSessionRef = useRef<{
    pointerId: number;
    startClientX: number;
    startClientY: number;
    startOffsetX: number;
    startOffsetY: number;
  } | null>(null);

  // Sync persisted offset when storageKey changes (e.g. switching workspace).
  useEffect(() => {
    setOffset(readPersistedOffset(storageKey));
  }, [storageKey]);

  const setCollapsed = useCallback(
    (next: boolean) => {
      if (!isControlled) {
        setInternalCollapsed(next);
      }
      onCollapsedChange?.(next);
    },
    [isControlled, onCollapsedChange],
  );

  const toggleCollapse = useCallback(() => {
    setCollapsed(!isCollapsed);
  }, [isCollapsed, setCollapsed]);

  const resetPosition = useCallback(() => {
    const zero = { x: 0, y: 0 };
    offsetRef.current = zero;
    setOffset(zero);
    writePersistedOffset(storageKey, zero);
  }, [storageKey]);

  const resolveBoundsElement = useCallback((): HTMLElement | null => {
    if (boundsContainerRef?.current) return boundsContainerRef.current;
    const node = wrapperRef.current;
    if (!node) return null;
    if (node.offsetParent instanceof HTMLElement) {
      return node.offsetParent;
    }
    return node.parentElement;
  }, [boundsContainerRef]);

  const safeTop = safeInsets?.top;
  const safeRight = safeInsets?.right;
  const safeBottom = safeInsets?.bottom;
  const safeLeft = safeInsets?.left;

  const clampCurrentOffset = useCallback(
    (proposed: FloatingMapCardOffset): FloatingMapCardOffset => {
      const wrapper = wrapperRef.current;
      const bounds = resolveBoundsElement();
      if (!wrapper || !bounds) return proposed;
      const cardRect = wrapper.getBoundingClientRect();
      const boundsRect = bounds.getBoundingClientRect();
      return clampFloatingOffset({
        proposed,
        current: offsetRef.current,
        cardRect,
        boundsRect,
        padding: viewportPadding,
        safeInsets:
          safeTop !== undefined ||
          safeRight !== undefined ||
          safeBottom !== undefined ||
          safeLeft !== undefined
            ? { top: safeTop, right: safeRight, bottom: safeBottom, left: safeLeft }
            : undefined,
      });
    },
    [resolveBoundsElement, viewportPadding, safeTop, safeRight, safeBottom, safeLeft],
  );

  const reclampIntoViewport = useCallback(() => {
    const cur = offsetRef.current;
    const clamped = clampCurrentOffset(cur);
    if (clamped.x !== cur.x || clamped.y !== cur.y) {
      offsetRef.current = clamped;
      setOffset(clamped);
      writePersistedOffset(storageKey, clamped);
    }
  }, [clampCurrentOffset, storageKey]);

  // Re-clamp on mount, collapse toggle, and whenever the container or card resizes.
  useLayoutEffect(() => {
    reclampIntoViewport();
  }, [isCollapsed, defaultAnchor, reclampIntoViewport]);

  useEffect(() => {
    const wrapper = wrapperRef.current;
    const bounds = resolveBoundsElement();
    if (typeof ResizeObserver !== "undefined" && (wrapper || bounds)) {
      const ro = new ResizeObserver(() => {
        reclampIntoViewport();
      });
      if (bounds) ro.observe(bounds);
      if (wrapper) ro.observe(wrapper);
      return () => ro.disconnect();
    }
    if (typeof window !== "undefined") {
      window.addEventListener("resize", reclampIntoViewport);
      return () => window.removeEventListener("resize", reclampIntoViewport);
    }
    return undefined;
  }, [resolveBoundsElement, reclampIntoViewport]);

  const handleDragPointerDown = useCallback(
    (event: ReactPointerEvent<HTMLDivElement>) => {
      event.stopPropagation();
      if (event.button !== 0 || isInteractiveTarget(event.target)) {
        return;
      }
      event.preventDefault();
      dragSessionRef.current = {
        pointerId: event.pointerId,
        startClientX: event.clientX,
        startClientY: event.clientY,
        startOffsetX: offsetRef.current.x,
        startOffsetY: offsetRef.current.y,
      };
      setDragging(true);
      try {
        event.currentTarget.setPointerCapture?.(event.pointerId);
      } catch {
        // Synthetic pointer events in test environments may not support capture.
      }
    },
    [],
  );

  const handleDragPointerMove = useCallback(
    (event: ReactPointerEvent<HTMLDivElement>) => {
      const session = dragSessionRef.current;
      if (!session || session.pointerId !== event.pointerId) return;
      event.stopPropagation();
      const proposed: FloatingMapCardOffset = {
        x: session.startOffsetX + (event.clientX - session.startClientX),
        y: session.startOffsetY + (event.clientY - session.startClientY),
      };
      const clamped = clampCurrentOffset(proposed);
      if (clamped.x !== offsetRef.current.x || clamped.y !== offsetRef.current.y) {
        offsetRef.current = clamped;
        setOffset(clamped);
      }
    },
    [clampCurrentOffset],
  );

  const finishDrag = useCallback(
    (event: ReactPointerEvent<HTMLDivElement>) => {
      const session = dragSessionRef.current;
      if (!session || session.pointerId !== event.pointerId) return;
      event.stopPropagation();
      dragSessionRef.current = null;
      setDragging(false);
      try {
        if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
          event.currentTarget.releasePointerCapture?.(event.pointerId);
        }
      } catch {
        // Ignore capture release errors.
      }
      writePersistedOffset(storageKey, offsetRef.current);
    },
    [storageKey],
  );

  const handleDragDoubleClick = useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      event.stopPropagation();
      if (isInteractiveTarget(event.target)) return;
      resetPosition();
    },
    [resetPosition],
  );

  const resolvedInsets = {
    top: insets?.top ?? DEFAULT_INSETS.top,
    right: insets?.right ?? DEFAULT_INSETS.right,
    bottom: insets?.bottom ?? DEFAULT_INSETS.bottom,
    left: insets?.left ?? DEFAULT_INSETS.left,
  };

  const anchorStyle: CSSProperties = {
    zIndex,
    ...(defaultAnchor === "top-left"
      ? { top: `${resolvedInsets.top}px`, left: `${resolvedInsets.left}px` }
      : defaultAnchor === "top-right"
        ? { top: `${resolvedInsets.top}px`, right: `${resolvedInsets.right}px` }
        : defaultAnchor === "bottom-left"
          ? { bottom: `${resolvedInsets.bottom}px`, left: `${resolvedInsets.left}px` }
          : { bottom: `${resolvedInsets.bottom}px`, right: `${resolvedInsets.right}px` }),
    transform:
      offset.x !== 0 || offset.y !== 0
        ? `translate3d(${offset.x}px, ${offset.y}px, 0)`
        : undefined,
    ...style,
  };

  const surfaceChromeClass =
    "bg-white/92 backdrop-blur-md ring-1 ring-black/[0.08] shadow-[0_8px_24px_-4px_rgba(0,0,0,0.10),0_2px_6px_-1px_rgba(0,0,0,0.05)] text-[#18181b] dark:bg-[#232323]/92 dark:ring-white/[0.08] dark:shadow-[0_10px_28px_-4px_rgba(0,0,0,0.45)] dark:text-white";

  const resolvedCollapseLabel = collapseLabel ?? t("mapWorkbench.floatingCard.collapseCard");
  const resolvedExpandLabel = expandLabel ?? t("mapWorkbench.floatingCard.expandCard");
  const resolvedDragHint = dragHintLabel ?? t("mapWorkbench.floatingCard.doubleClickReset");

  const stopMapEvent = (event: React.SyntheticEvent) => {
    event.stopPropagation();
  };

  return (
    <div
      ref={wrapperRef}
      data-testid={testId}
      data-floating-card="true"
      data-floating-anchor={defaultAnchor}
      data-floating-collapsed={String(isCollapsed)}
      data-floating-dragging={String(dragging)}
      data-floating-offset-x={String(Math.round(offset.x))}
      data-floating-offset-y={String(Math.round(offset.y))}
      role="region"
      aria-label={ariaLabel}
      style={anchorStyle}
      className={cn(
        "pointer-events-none absolute flex flex-col gap-2 max-w-[calc(100%-1.5rem)] sp-floating-card-dock",
        defaultAnchor.endsWith("right") ? "items-end" : "items-start",
        !isCollapsed && expandedWrapperClassName,
        className,
      )}
    >
      <div
        ref={surfaceRef}
        data-testid={cardTestId}
        onPointerDown={stopMapEvent}
        onPointerUp={stopMapEvent}
        onMouseDown={stopMapEvent}
        onMouseUp={stopMapEvent}
        onMouseMove={stopMapEvent}
        onWheel={stopMapEvent}
        onClick={stopMapEvent}
        onDoubleClick={stopMapEvent}
        onContextMenu={stopMapEvent}
        className={cn(
          "pointer-events-auto",
          dragging && "select-none",
          surfaceChromeClass,
          surfaceClassName,
          isCollapsed
            ? cn("rounded-full min-h-[40px] max-h-[48px]", collapsedClassName)
            : cn("rounded-xl overflow-hidden flex flex-col min-h-0", expandedClassName),
        )}
      >
        {isCollapsed ? (
          <div
            data-floating-drag-handle="true"
            title={resolvedDragHint}
            onPointerDown={handleDragPointerDown}
            onPointerMove={handleDragPointerMove}
            onPointerUp={finishDrag}
            onPointerCancel={finishDrag}
            onDoubleClick={handleDragDoubleClick}
            className={cn(
              "flex min-h-[40px] max-h-[48px] items-center gap-2 px-2.5 py-1.5 select-none",
              dragging ? "cursor-grabbing" : "cursor-grab",
            )}
          >
            <GripVertical
              className="h-3.5 w-3.5 shrink-0 text-[#71717a] dark:text-[#a1a1aa]"
              aria-hidden="true"
            />
            {renderCollapsed ? (
              renderCollapsed({ toggleCollapse, resetPosition })
            ) : (
              <>
                <div className="min-w-0 flex-1 flex items-center gap-1.5">{headerLeading}</div>
                {!hideDefaultCollapseButton && (
                  <button
                    type="button"
                    data-testid={collapseButtonTestId}
                    onClick={toggleCollapse}
                    aria-expanded={false}
                    aria-label={resolvedExpandLabel}
                    title={resolvedExpandLabel}
                    className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-full text-[#52525b] hover:bg-black/[0.06] hover:text-[#18181b] dark:text-[#a1a1aa] dark:hover:bg-white/[0.08] dark:hover:text-white cursor-pointer transition-colors motion-reduce:transition-none"
                  >
                    <Maximize2 className="h-3.5 w-3.5" />
                  </button>
                )}
              </>
            )}
          </div>
        ) : (
          <>
            <div
              data-floating-drag-handle="true"
              title={resolvedDragHint}
              onPointerDown={handleDragPointerDown}
              onPointerMove={handleDragPointerMove}
              onPointerUp={finishDrag}
              onPointerCancel={finishDrag}
              onDoubleClick={handleDragDoubleClick}
              className={cn(
                "flex shrink-0 items-center justify-between gap-2 border-b border-black/[0.06] px-2.5 py-2 select-none dark:border-white/[0.08]",
                dragging ? "cursor-grabbing" : "cursor-grab",
              )}
            >
              <div className="flex min-w-0 flex-1 items-center gap-1.5">
                <GripVertical
                  className="h-3.5 w-3.5 shrink-0 text-[#71717a] dark:text-[#a1a1aa]"
                  aria-hidden="true"
                />
                <div className="min-w-0 flex-1">{headerLeading}</div>
              </div>
              <div
                data-no-drag="true"
                className="flex shrink-0 items-center gap-0.5"
              >
                {headerActions}
                {!hideDefaultCollapseButton && (
                  <button
                    type="button"
                    data-testid={collapseButtonTestId}
                    onClick={toggleCollapse}
                    aria-expanded={true}
                    aria-label={resolvedCollapseLabel}
                    title={resolvedCollapseLabel}
                    className="inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[#52525b] hover:bg-black/[0.06] hover:text-[#18181b] dark:text-[#a1a1aa] dark:hover:bg-white/[0.08] dark:hover:text-white cursor-pointer transition-colors motion-reduce:transition-none"
                  >
                    <Minimize2 className="h-3.5 w-3.5" />
                  </button>
                )}
              </div>
            </div>
            {children}
          </>
        )}
      </div>
      {belowCard}
    </div>
  );
}
