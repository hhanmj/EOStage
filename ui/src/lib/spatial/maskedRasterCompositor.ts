/**
 * Single-context masked raster compositor foundation for MapLibre GL swipe
 * comparison (PR2). Operates strictly via WebGL scissor rectangles inside the
 * host map's existing WebGL2 context so total application WebGL2 contexts stay
 * `<= 2` without spawning a second synchronized map canvas.
 */

export type SwipeOrientation = "vertical" | "horizontal";
export type SwipeSide = "left" | "right" | "top" | "bottom";

export type ScissorRect = [x: number, y: number, width: number, height: number];

export interface CompositorGlLike {
  SCISSOR_TEST: number;
  SCISSOR_BOX: number;
  canvas: { width: number; height: number };
  isEnabled(cap: number): boolean;
  getParameter(pname: number): ArrayLike<number> | null;
  enable(cap: number): void;
  disable(cap: number): void;
  scissor(x: number, y: number, width: number, height: number): void;
}

let activeCompositorCount = 0;

/** Diagnostic counter verifying compositors never allocate extra WebGL contexts. */
export function getActiveCompositorCount(): number {
  return activeCompositorCount;
}

/**
 * Computes an integer WebGL scissor box `[x, y, width, height]` (origin at
 * bottom-left per WebGL convention) for one side of a split swipe divider.
 */
export function computeScissorRect(opts: {
  width: number;
  height: number;
  splitRatio: number;
  side: SwipeSide;
  orientation?: SwipeOrientation;
}): ScissorRect {
  const width = Number.isFinite(opts.width) && opts.width > 0 ? Math.floor(opts.width) : 0;
  const height = Number.isFinite(opts.height) && opts.height > 0 ? Math.floor(opts.height) : 0;
  const ratio = Number.isFinite(opts.splitRatio)
    ? Math.max(0, Math.min(1, opts.splitRatio))
    : 0.5;
  const orientation = opts.orientation ?? (opts.side === "top" || opts.side === "bottom" ? "horizontal" : "vertical");

  if (width === 0 || height === 0) return [0, 0, 0, 0];

  if (orientation === "vertical") {
    const splitX = Math.round(width * ratio);
    if (opts.side === "right" || opts.side === "bottom") {
      return [splitX, 0, Math.max(0, width - splitX), height];
    }
    return [0, 0, splitX, height];
  }

  // Horizontal split: WebGL y=0 is the bottom edge of the canvas.
  const topPx = Math.round(height * ratio);
  const bottomHeight = Math.max(0, height - topPx);
  if (opts.side === "top" || opts.side === "left") {
    return [0, bottomHeight, width, topPx];
  }
  return [0, 0, width, bottomHeight];
}

export type MaskedRasterRenderCallback = (
  gl: CompositorGlLike,
  scissor: ScissorRect,
  opacity: number,
) => void;

export interface MaskedRasterCompositorOptions {
  id: string;
  side: SwipeSide;
  orientation?: SwipeOrientation;
  splitRatio?: number;
  opacity?: number;
  onRenderMasked?: MaskedRasterRenderCallback;
}

/**
 * MapLibre `CustomLayerInterface`-compatible scissor mask compositor operating
 * inside the existing MapLibre WebGL context.
 */
export class MaskedRasterCompositor {
  readonly id: string;
  readonly type = "custom" as const;
  readonly renderingMode = "2d" as const;

  private side: SwipeSide;
  private orientation: SwipeOrientation;
  private splitRatio: number;
  private opacity: number;
  private readonly onRenderMasked?: MaskedRasterRenderCallback;
  private disposed = false;

  constructor(options: MaskedRasterCompositorOptions) {
    this.id = options.id;
    this.side = options.side;
    this.orientation = options.orientation ?? (options.side === "top" || options.side === "bottom" ? "horizontal" : "vertical");
    this.splitRatio = clampUnit(options.splitRatio ?? 0.5);
    this.opacity = clampUnit(options.opacity ?? 1);
    this.onRenderMasked = options.onRenderMasked;
    activeCompositorCount += 1;
  }

  getSplitRatio(): number {
    return this.splitRatio;
  }

  setSplitRatio(ratio: number): void {
    this.splitRatio = clampUnit(ratio);
  }

  getOpacity(): number {
    return this.opacity;
  }

  setOpacity(opacity: number): void {
    this.opacity = clampUnit(opacity);
  }

  getOrientation(): SwipeOrientation {
    return this.orientation;
  }

  setOrientation(orientation: SwipeOrientation): void {
    this.orientation = orientation;
  }

  getSide(): SwipeSide {
    return this.side;
  }

  setSide(side: SwipeSide): void {
    this.side = side;
  }

  render(gl: CompositorGlLike): void {
    if (this.disposed || this.opacity <= 0) return;
    const rect = computeScissorRect({
      width: gl.canvas.width,
      height: gl.canvas.height,
      splitRatio: this.splitRatio,
      side: this.side,
      orientation: this.orientation,
    });
    if (rect[2] <= 0 || rect[3] <= 0) return;

    const wasEnabled = gl.isEnabled(gl.SCISSOR_TEST);
    const prevBox = gl.getParameter(gl.SCISSOR_BOX);
    try {
      gl.enable(gl.SCISSOR_TEST);
      gl.scissor(rect[0], rect[1], rect[2], rect[3]);
      this.onRenderMasked?.(gl, rect, this.opacity);
    } finally {
      if (prevBox && prevBox.length >= 4) {
        gl.scissor(prevBox[0]!, prevBox[1]!, prevBox[2]!, prevBox[3]!);
      }
      if (!wasEnabled) {
        gl.disable(gl.SCISSOR_TEST);
      }
    }
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    activeCompositorCount = Math.max(0, activeCompositorCount - 1);
  }

  onRemove(): void {
    this.dispose();
  }
}

function clampUnit(value: number): number {
  if (!Number.isFinite(value)) return 0;
  return Math.max(0, Math.min(1, value));
}
