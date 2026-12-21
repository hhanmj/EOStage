import type { Map as MapLibreMap } from "maplibre-gl";
import type { Bbox } from "../bridge.ts";
import {
  MaskedRasterCompositor,
  type CompositorGlLike,
  type ScissorRect,
} from "./maskedRasterCompositor.ts";
import { loadMapLibreImage } from "./maplibreRuntime.ts";

export const SWIPE_LEFT_LAYER_ID = "maplibre-swipe-left";
export const SWIPE_RIGHT_LAYER_ID = "maplibre-swipe-right";

export interface SwipeRasterSpec {
  id: string;
  label: string;
  url: string;
  bbox?: Bbox | null;
  opacity?: number;
}

export interface SwipeSyncOptions {
  enabled: boolean;
  leftLayer: SwipeRasterSpec | null;
  rightLayer: SwipeRasterSpec | null;
  positionPct: number;
  beforeLayerId?: string;
}

type FullGl = WebGLRenderingContext & CompositorGlLike;

interface GlQuadResources {
  program: WebGLProgram;
  posBuffer: WebGLBuffer;
  uvBuffer: WebGLBuffer;
  aPos: number;
  aUv: number;
  uMatrix: WebGLUniformLocation | null;
  uTex: WebGLUniformLocation | null;
  uOpacity: WebGLUniformLocation | null;
}

const VERT_SRC = `
attribute vec2 a_pos;
attribute vec2 a_uv;
uniform mat4 u_matrix;
varying vec2 v_uv;
void main() {
  v_uv = a_uv;
  gl_Position = u_matrix * vec4(a_pos, 0.0, 1.0);
}
`;

const FRAG_SRC = `
precision mediump float;
uniform sampler2D u_tex;
uniform float u_opacity;
varying vec2 v_uv;
void main() {
  vec4 c = texture2D(u_tex, v_uv);
  gl_FragColor = vec4(c.rgb, c.a * u_opacity);
}
`;

function lonToMercatorX(lon: number): number {
  return (lon + 180) / 360;
}

function latToMercatorY(lat: number): number {
  const clamped = Math.max(-85.051129, Math.min(85.051129, lat));
  const rad = (clamped * Math.PI) / 180;
  return (1 - Math.log(Math.tan(rad) + 1 / Math.cos(rad)) / Math.PI) / 2;
}

function isFullWebGl(gl: CompositorGlLike): gl is FullGl {
  const candidate = gl as Partial<WebGLRenderingContext>;
  return (
    typeof candidate.createShader === "function"
    && typeof candidate.createProgram === "function"
    && typeof candidate.createBuffer === "function"
    && typeof candidate.createTexture === "function"
    && typeof candidate.drawArrays === "function"
  );
}

function compileProgram(gl: FullGl): GlQuadResources | null {
  const vs = gl.createShader(gl.VERTEX_SHADER);
  const fs = gl.createShader(gl.FRAGMENT_SHADER);
  if (!vs || !fs) return null;
  gl.shaderSource(vs, VERT_SRC);
  gl.compileShader(vs);
  gl.shaderSource(fs, FRAG_SRC);
  gl.compileShader(fs);
  const program = gl.createProgram();
  if (!program) return null;
  gl.attachShader(program, vs);
  gl.attachShader(program, fs);
  gl.linkProgram(program);
  gl.deleteShader(vs);
  gl.deleteShader(fs);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) {
    gl.deleteProgram(program);
    return null;
  }
  const posBuffer = gl.createBuffer();
  const uvBuffer = gl.createBuffer();
  if (!posBuffer || !uvBuffer) {
    gl.deleteProgram(program);
    return null;
  }
  gl.bindBuffer(gl.ARRAY_BUFFER, uvBuffer);
  gl.bufferData(
    gl.ARRAY_BUFFER,
    new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]),
    gl.STATIC_DRAW,
  );
  return {
    program,
    posBuffer,
    uvBuffer,
    aPos: gl.getAttribLocation(program, "a_pos"),
    aUv: gl.getAttribLocation(program, "a_uv"),
    uMatrix: gl.getUniformLocation(program, "u_matrix"),
    uTex: gl.getUniformLocation(program, "u_tex"),
    uOpacity: gl.getUniformLocation(program, "u_opacity"),
  };
}

interface ActiveSwipeSlot {
  layerId: string;
  side: "left" | "right";
  signature: string;
  spec: SwipeRasterSpec;
  compositor: MaskedRasterCompositor;
  image: HTMLImageElement | null;
  texture: WebGLTexture | null;
  glResources: GlQuadResources | null;
  lastGl: FullGl | null;
  disposed: boolean;
}

/**
 * Single-context WebGL scissor swipe controller for MapLibre 2D/3D maps.
 * Backed by PR1's `MaskedRasterCompositor`, avoiding second WebGL contexts
 * and CSS pane clip-path hacks.
 */
export class MapLibreSwipeController {
  private readonly map: MapLibreMap;
  private readonly loadImage: (url: string) => Promise<HTMLImageElement>;
  private readonly slots = new Map<"left" | "right", ActiveSwipeSlot>();
  private loadSeq = 0;

  constructor(
    map: MapLibreMap,
    options?: { loadImage?: (url: string) => Promise<HTMLImageElement> },
  ) {
    this.map = map;
    this.loadImage = options?.loadImage ?? loadMapLibreImage;
  }

  private removeSlot(side: "left" | "right"): void {
    const slot = this.slots.get(side);
    if (!slot) return;
    slot.disposed = true;
    try {
      if (this.map.getLayer(slot.layerId)) {
        this.map.removeLayer(slot.layerId);
      }
    } catch {
      // Map may already be tearing down or switching styles.
    }
    if (slot.lastGl) {
      try {
        if (slot.texture) slot.lastGl.deleteTexture(slot.texture);
        if (slot.glResources) {
          slot.lastGl.deleteBuffer(slot.glResources.posBuffer);
          slot.lastGl.deleteBuffer(slot.glResources.uvBuffer);
          slot.lastGl.deleteProgram(slot.glResources.program);
        }
      } catch {
        // Ignore lost WebGL context cleanup errors.
      }
    }
    slot.compositor.dispose();
    this.slots.delete(side);
  }

  private ensureSlot(
    side: "left" | "right",
    spec: SwipeRasterSpec | null,
    splitRatio: number,
    beforeLayerId?: string,
  ): void {
    if (!spec || !spec.url) {
      this.removeSlot(side);
      return;
    }
    const layerId = side === "left" ? SWIPE_LEFT_LAYER_ID : SWIPE_RIGHT_LAYER_ID;
    const signature = `${spec.id}\u0000${spec.url}\u0000${spec.bbox ? `${spec.bbox.west},${spec.bbox.south},${spec.bbox.east},${spec.bbox.north}` : "world"}`;
    const existing = this.slots.get(side);

    if (existing && existing.signature === signature && this.map.getLayer(layerId)) {
      existing.spec = spec;
      existing.compositor.setSplitRatio(splitRatio);
      existing.compositor.setOpacity(spec.opacity ?? 1);
      if (beforeLayerId && this.map.getLayer(beforeLayerId)) {
        try {
          this.map.moveLayer(layerId, beforeLayerId);
        } catch {
          // Ignore ordering race during style reload.
        }
      }
      this.map.triggerRepaint?.();
      return;
    }

    this.removeSlot(side);

    const slot: ActiveSwipeSlot = {
      layerId,
      side,
      signature,
      spec,
      compositor: null as unknown as MaskedRasterCompositor,
      image: null,
      texture: null,
      glResources: null,
      lastGl: null,
      disposed: false,
    };

    const compositor = new MaskedRasterCompositor({
      id: layerId,
      side,
      orientation: "vertical",
      splitRatio,
      opacity: spec.opacity ?? 1,
      onRenderMasked: (gl: CompositorGlLike, _scissor: ScissorRect, opacity: number) => {
        if (slot.disposed || !slot.image || !isFullWebGl(gl)) return;
        const matrix = (compositor as unknown as { lastMatrix?: Float32Array | number[] }).lastMatrix;
        if (!matrix) return;
        slot.lastGl = gl;
        if (!slot.glResources) {
          slot.glResources = compileProgram(gl);
        }
        const res = slot.glResources;
        if (!res) return;
        if (!slot.texture) {
          const tex = gl.createTexture();
          if (!tex) return;
          gl.bindTexture(gl.TEXTURE_2D, tex);
          gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
          gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
          gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
          gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, slot.image);
          slot.texture = tex;
        }
        const bbox = slot.spec.bbox ?? { west: -180, south: -85, east: 180, north: 85 };
        const x0 = lonToMercatorX(bbox.west);
        const x1 = lonToMercatorX(bbox.east);
        const y0 = latToMercatorY(bbox.north);
        const y1 = latToMercatorY(bbox.south);

        gl.useProgram(res.program);
        gl.enable(gl.BLEND);
        gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);

        gl.bindBuffer(gl.ARRAY_BUFFER, res.posBuffer);
        gl.bufferData(
          gl.ARRAY_BUFFER,
          new Float32Array([x0, y0, x1, y0, x0, y1, x1, y1]),
          gl.DYNAMIC_DRAW,
        );
        gl.enableVertexAttribArray(res.aPos);
        gl.vertexAttribPointer(res.aPos, 2, gl.FLOAT, false, 0, 0);

        gl.bindBuffer(gl.ARRAY_BUFFER, res.uvBuffer);
        gl.enableVertexAttribArray(res.aUv);
        gl.vertexAttribPointer(res.aUv, 2, gl.FLOAT, false, 0, 0);

        gl.activeTexture(gl.TEXTURE0);
        gl.bindTexture(gl.TEXTURE_2D, slot.texture);
        if (res.uMatrix) gl.uniformMatrix4fv(res.uMatrix, false, matrix);
        if (res.uTex) gl.uniform1i(res.uTex, 0);
        if (res.uOpacity) gl.uniform1f(res.uOpacity, opacity);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      },
    });

    // Capture MapLibre's projection matrix argument alongside MaskedRasterCompositor.render.
    const baseRender = compositor.render.bind(compositor);
    (compositor as unknown as { render: (gl: CompositorGlLike, args?: unknown) => void }).render = (
      gl: CompositorGlLike,
      args?: unknown,
    ) => {
      const mat =
        args && typeof args === "object" && "defaultProjectionData" in args
          ? (args as { defaultProjectionData?: { mainMatrix?: Float32Array | number[] } })
              .defaultProjectionData?.mainMatrix
          : Array.isArray(args) || args instanceof Float32Array
            ? (args as Float32Array | number[])
            : undefined;
      (compositor as unknown as { lastMatrix?: Float32Array | number[] }).lastMatrix = mat;
      baseRender(gl);
    };

    slot.compositor = compositor;
    this.slots.set(side, slot);

    try {
      const anchor = beforeLayerId && this.map.getLayer(beforeLayerId) ? beforeLayerId : undefined;
      this.map.addLayer(compositor as never, anchor);
    } catch {
      this.removeSlot(side);
      return;
    }

    // Load raster image asynchronously if URL is not an XYZ tile template.
    if (!spec.url.includes("{z}") && !spec.url.includes("{x}")) {
      const seq = ++this.loadSeq;
      void this.loadImage(spec.url)
        .then((img) => {
          if (slot.disposed || seq > this.loadSeq) return;
          slot.image = img;
          this.map.triggerRepaint?.();
        })
        .catch(() => {
          // Leave layer registered without crashing on image fetch failure.
        });
    }
  }

  sync(options: SwipeSyncOptions): void {
    if (!options.enabled || (!options.leftLayer && !options.rightLayer)) {
      this.removeSlot("left");
      this.removeSlot("right");
      return;
    }
    const ratio = Math.max(0, Math.min(1, options.positionPct / 100));
    this.ensureSlot("left", options.leftLayer, ratio, options.beforeLayerId);
    this.ensureSlot("right", options.rightLayer, ratio, options.beforeLayerId);
  }

  setSplitPosition(positionPct: number): void {
    const ratio = Math.max(0, Math.min(1, positionPct / 100));
    for (const slot of this.slots.values()) {
      slot.compositor.setSplitRatio(ratio);
    }
    if (this.slots.size > 0) {
      this.map.triggerRepaint?.();
    }
  }

  getActiveLayerIds(): string[] {
    return Array.from(this.slots.values()).map((s) => s.layerId);
  }

  dispose(): void {
    this.removeSlot("left");
    this.removeSlot("right");
  }
}
