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
  maxZoom?: number;
}

export interface SwipeSyncOptions {
  enabled: boolean;
  leftLayer: SwipeRasterSpec | null;
  rightLayer: SwipeRasterSpec | null;
  positionPct: number;
  beforeLayerId?: string;
}

type FullGl = WebGLRenderingContext & CompositorGlLike & {
  VERTEX_ARRAY_BINDING?: number;
  bindVertexArray?: (vao: WebGLVertexArrayObject | null) => void;
};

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

interface XyzTileEntry {
  key: string;
  bbox: Bbox;
  image: HTMLImageElement | null;
  texture: WebGLTexture | null;
  loading: boolean;
  failed: boolean;
}

const IDENTITY_MATRIX = new Float32Array([
  1, 0, 0, 0,
  0, 1, 0, 0,
  0, 0, 1, 0,
  0, 0, 0, 1,
]);

const GLOBE_MESH_STEPS = 8;
const MAX_SWIPE_XYZ_TILES_PER_FRAME = 36;
const MAX_SWIPE_XYZ_CACHE_ENTRIES = 128;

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

function isXyzTileUrl(url: string): boolean {
  return url.includes("{z}") && url.includes("{x}") && url.includes("{y}");
}

function lonToMercatorX(lon: number): number {
  return (lon + 180) / 360;
}

function latToMercatorY(lat: number): number {
  const clamped = Math.max(-85.051129, Math.min(85.051129, lat));
  const rad = (clamped * Math.PI) / 180;
  return (1 - Math.log(Math.tan(rad) + 1 / Math.cos(rad)) / Math.PI) / 2;
}

function lonToTileX(lon: number, z: number): number {
  const n = Math.pow(2, z);
  const clamped = Math.max(-179.9999, Math.min(179.9999, lon));
  return Math.max(0, Math.min(n - 1, Math.floor(((clamped + 180) / 360) * n)));
}

function latToTileY(lat: number, z: number): number {
  const n = Math.pow(2, z);
  const clamped = Math.max(-85.05112878, Math.min(85.05112878, lat));
  const rad = (clamped * Math.PI) / 180;
  const val = (1 - Math.log(Math.tan(rad) + 1 / Math.cos(rad)) / Math.PI) / 2;
  return Math.max(0, Math.min(n - 1, Math.floor(val * n)));
}

function tileToBbox(z: number, x: number, y: number): Bbox {
  const n = Math.pow(2, z);
  const west = (x / n) * 360 - 180;
  const east = ((x + 1) / n) * 360 - 180;
  const north = (Math.atan(Math.sinh(Math.PI * (1 - (2 * y) / n))) * 180) / Math.PI;
  const south = (Math.atan(Math.sinh(Math.PI * (1 - (2 * (y + 1)) / n))) * 180) / Math.PI;
  return { west, south, east, north, crs: "EPSG:4326" };
}

function resolveXyzTileUrl(template: string, z: number, x: number, y: number): string {
  let resolved = template
    .replaceAll("{z}", String(z))
    .replaceAll("{x}", String(x))
    .replaceAll("{y}", String(y))
    .replaceAll("{r}", "");
  if (resolved.includes("{s}")) {
    const subs = ["a", "b", "c", "d"];
    resolved = resolved.replaceAll("{s}", subs[(Math.abs(x) + Math.abs(y)) % subs.length]!);
  }
  return resolved;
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

function uploadTexture(gl: FullGl, image: HTMLImageElement): WebGLTexture | null {
  const tex = gl.createTexture();
  if (!tex) return null;
  gl.bindTexture(gl.TEXTURE_2D, tex);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, image);
  return tex;
}

/**
 * Builds a tessellated triangle mesh projected through MapLibre's active
 * projection (`map.project`) into WebGL NDC `[-1, 1]` so rasters conform
 * smoothly to 3D globe curvature without flat Mercator quad distortion.
 */
function buildProjectedGlobeMesh(
  map: MapLibreMap,
  bbox: Bbox,
  steps = GLOBE_MESH_STEPS,
): { positions: Float32Array; uvs: Float32Array; vertexCount: number } | null {
  if (typeof map.project !== "function") return null;
  const container = map.getContainer?.();
  const canvas = map.getCanvas?.();
  const cssWidth = container?.clientWidth || canvas?.clientWidth || 0;
  const cssHeight = container?.clientHeight || canvas?.clientHeight || 0;
  if (cssWidth <= 0 || cssHeight <= 0) return null;

  const cols = steps + 1;
  const ndcX = new Float32Array(cols * cols);
  const ndcY = new Float32Array(cols * cols);
  const valid = new Uint8Array(cols * cols);

  for (let row = 0; row <= steps; row += 1) {
    const v = row / steps;
    const lat = bbox.north + (bbox.south - bbox.north) * v;
    for (let col = 0; col <= steps; col += 1) {
      const u = col / steps;
      const lon = bbox.west + (bbox.east - bbox.west) * u;
      const idx = row * cols + col;
      const projected = map.project([lon, lat]);
      if (projected && Number.isFinite(projected.x) && Number.isFinite(projected.y)) {
        ndcX[idx] = (projected.x / cssWidth) * 2 - 1;
        ndcY[idx] = 1 - (projected.y / cssHeight) * 2;
        valid[idx] = 1;
      }
    }
  }

  const posList: number[] = [];
  const uvList: number[] = [];
  const pushVert = (row: number, col: number) => {
    const idx = row * cols + col;
    posList.push(ndcX[idx]!, ndcY[idx]!);
    uvList.push(col / steps, row / steps);
  };

  for (let row = 0; row < steps; row += 1) {
    for (let col = 0; col < steps; col += 1) {
      const i00 = row * cols + col;
      const i10 = row * cols + col + 1;
      const i01 = (row + 1) * cols + col;
      const i11 = (row + 1) * cols + col + 1;
      if (!valid[i00] || !valid[i10] || !valid[i01] || !valid[i11]) continue;
      // Skip degenerate/back-side wrap-around cells that jump across the viewport.
      const maxSpan = Math.max(
        Math.abs(ndcX[i10]! - ndcX[i00]!),
        Math.abs(ndcX[i11]! - ndcX[i01]!),
        Math.abs(ndcY[i01]! - ndcY[i00]!),
        Math.abs(ndcY[i11]! - ndcY[i10]!),
      );
      if (maxSpan > 1.8) continue;

      pushVert(row, col);
      pushVert(row, col + 1);
      pushVert(row + 1, col);

      pushVert(row, col + 1);
      pushVert(row + 1, col + 1);
      pushVert(row + 1, col);
    }
  }

  if (posList.length === 0) return null;
  return {
    positions: new Float32Array(posList),
    uvs: new Float32Array(uvList),
    vertexCount: posList.length / 2,
  };
}

function drawBboxTexture(
  gl: FullGl,
  res: GlQuadResources,
  texture: WebGLTexture,
  bbox: Bbox,
  opacity: number,
  map: MapLibreMap,
  matrix: Float32Array | number[] | undefined,
  isGlobe: boolean,
): void {
  if (isGlobe) {
    const mesh = buildProjectedGlobeMesh(map, bbox);
    if (!mesh) return;
    gl.bindBuffer(gl.ARRAY_BUFFER, res.posBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, mesh.positions, gl.DYNAMIC_DRAW);
    gl.enableVertexAttribArray(res.aPos);
    gl.vertexAttribPointer(res.aPos, 2, gl.FLOAT, false, 0, 0);

    gl.bindBuffer(gl.ARRAY_BUFFER, res.uvBuffer);
    gl.bufferData(gl.ARRAY_BUFFER, mesh.uvs, gl.DYNAMIC_DRAW);
    gl.enableVertexAttribArray(res.aUv);
    gl.vertexAttribPointer(res.aUv, 2, gl.FLOAT, false, 0, 0);

    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D, texture);
    if (res.uMatrix) gl.uniformMatrix4fv(res.uMatrix, false, IDENTITY_MATRIX);
    if (res.uTex) gl.uniform1i(res.uTex, 0);
    if (res.uOpacity) gl.uniform1f(res.uOpacity, opacity);
    gl.drawArrays(gl.TRIANGLES, 0, mesh.vertexCount);
    return;
  }

  if (!matrix) return;
  const x0 = lonToMercatorX(bbox.west);
  const x1 = lonToMercatorX(bbox.east);
  const y0 = latToMercatorY(bbox.north);
  const y1 = latToMercatorY(bbox.south);

  gl.bindBuffer(gl.ARRAY_BUFFER, res.posBuffer);
  gl.bufferData(
    gl.ARRAY_BUFFER,
    new Float32Array([x0, y0, x1, y0, x0, y1, x1, y1]),
    gl.DYNAMIC_DRAW,
  );
  gl.enableVertexAttribArray(res.aPos);
  gl.vertexAttribPointer(res.aPos, 2, gl.FLOAT, false, 0, 0);

  gl.bindBuffer(gl.ARRAY_BUFFER, res.uvBuffer);
  gl.bufferData(
    gl.ARRAY_BUFFER,
    new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]),
    gl.STATIC_DRAW,
  );
  gl.enableVertexAttribArray(res.aUv);
  gl.vertexAttribPointer(res.aUv, 2, gl.FLOAT, false, 0, 0);

  gl.activeTexture(gl.TEXTURE0);
  gl.bindTexture(gl.TEXTURE_2D, texture);
  if (res.uMatrix) gl.uniformMatrix4fv(res.uMatrix, false, matrix);
  if (res.uTex) gl.uniform1i(res.uTex, 0);
  if (res.uOpacity) gl.uniform1f(res.uOpacity, opacity);
  gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
}

interface ActiveSwipeSlot {
  layerId: string;
  side: "left" | "right";
  signature: string;
  spec: SwipeRasterSpec;
  isXyz: boolean;
  loadSeq: number;
  compositor: MaskedRasterCompositor;
  image: HTMLImageElement | null;
  texture: WebGLTexture | null;
  tileCache: Map<string, XyzTileEntry>;
  glResources: GlQuadResources | null;
  lastGl: FullGl | null;
  disposed: boolean;
}

/**
 * Single-context WebGL scissor swipe controller for MapLibre 2D/3D maps.
 * Backed by PR1's `MaskedRasterCompositor`, supporting both static image and
 * XYZ tile-backed rasters in both 2D (`mercator`) and 3D (`globe`) projections
 * with strict WebGL2 VAO and pipeline state isolation.
 */
export class MapLibreSwipeController {
  private readonly map: MapLibreMap;
  private readonly loadImage: (url: string) => Promise<HTMLImageElement>;
  private readonly slots = new Map<"left" | "right", ActiveSwipeSlot>();
  private readonly slotLoadSeq: Record<"left" | "right", number> = { left: 0, right: 0 };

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
        for (const entry of slot.tileCache.values()) {
          if (entry.texture) slot.lastGl.deleteTexture(entry.texture);
        }
        if (slot.glResources) {
          slot.lastGl.deleteBuffer(slot.glResources.posBuffer);
          slot.lastGl.deleteBuffer(slot.glResources.uvBuffer);
          slot.lastGl.deleteProgram(slot.glResources.program);
        }
      } catch {
        // Ignore lost WebGL context cleanup errors.
      }
    }
    slot.tileCache.clear();
    slot.compositor.dispose();
    this.slots.delete(side);
  }

  private resolveVisibleXyzTiles(slot: ActiveSwipeSlot): XyzTileEntry[] {
    const rawZoom = typeof this.map.getZoom === "function" ? this.map.getZoom() : 4;
    const maxZoom = slot.spec.maxZoom ?? 18;
    let z = Math.max(0, Math.min(maxZoom, Math.round(Number.isFinite(rawZoom) ? rawZoom : 4)));

    let west = slot.spec.bbox?.west ?? -180;
    let south = slot.spec.bbox?.south ?? -85;
    let east = slot.spec.bbox?.east ?? 180;
    let north = slot.spec.bbox?.north ?? 85;

    const bounds = typeof this.map.getBounds === "function" ? this.map.getBounds() : null;
    if (bounds && typeof bounds.getWest === "function") {
      const vw = bounds.getWest();
      const vs = bounds.getSouth();
      const ve = bounds.getEast();
      const vn = bounds.getNorth();
      if ([vw, vs, ve, vn].every(Number.isFinite) && ve > vw && vn > vs) {
        west = Math.max(west, vw);
        south = Math.max(south, vs);
        east = Math.min(east, ve);
        north = Math.min(north, vn);
      }
    }
    if (!(west < east && south < north)) return [];

    let xMin = lonToTileX(west, z);
    let xMax = lonToTileX(east, z);
    let yMin = latToTileY(north, z);
    let yMax = latToTileY(south, z);
    while (z > 0 && (xMax - xMin + 1) * (yMax - yMin + 1) > MAX_SWIPE_XYZ_TILES_PER_FRAME) {
      z -= 1;
      xMin = lonToTileX(west, z);
      xMax = lonToTileX(east, z);
      yMin = latToTileY(north, z);
      yMax = latToTileY(south, z);
    }

    const active: XyzTileEntry[] = [];
    for (let x = xMin; x <= xMax; x += 1) {
      for (let y = yMin; y <= yMax; y += 1) {
        const key = `${z}/${x}/${y}`;
        let entry = slot.tileCache.get(key);
        if (!entry) {
          if (slot.tileCache.size >= MAX_SWIPE_XYZ_CACHE_ENTRIES) {
            const oldestKey = slot.tileCache.keys().next().value;
            if (oldestKey) {
              const evicted = slot.tileCache.get(oldestKey);
              if (evicted?.texture && slot.lastGl) {
                try {
                  slot.lastGl.deleteTexture(evicted.texture);
                } catch {
                  // Ignore cleanup errors.
                }
              }
              slot.tileCache.delete(oldestKey);
            }
          }
          entry = {
            key,
            bbox: tileToBbox(z, x, y),
            image: null,
            texture: null,
            loading: true,
            failed: false,
          };
          slot.tileCache.set(key, entry);
          const expectedSeq = slot.loadSeq;
          const tileUrl = resolveXyzTileUrl(slot.spec.url, z, x, y);
          void this.loadImage(tileUrl)
            .then((img) => {
              if (slot.disposed || expectedSeq !== slot.loadSeq) return;
              entry!.image = img;
              entry!.loading = false;
              this.map.triggerRepaint?.();
            })
            .catch(() => {
              if (slot.disposed || expectedSeq !== slot.loadSeq) return;
              entry!.loading = false;
              entry!.failed = true;
            });
        }
        active.push(entry);
      }
    }
    return active;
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

    const seq = ++this.slotLoadSeq[side];
    const xyz = isXyzTileUrl(spec.url);
    const slot: ActiveSwipeSlot = {
      layerId,
      side,
      signature,
      spec,
      isXyz: xyz,
      loadSeq: seq,
      compositor: null as unknown as MaskedRasterCompositor,
      image: null,
      texture: null,
      tileCache: new Map(),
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
        if (slot.disposed || !isFullWebGl(gl)) return;
        const meta = compositor as unknown as {
          lastMatrix?: Float32Array | number[];
          lastProjectionTransition?: number;
        };
        const mapProjType = typeof this.map.getProjection === "function"
          ? this.map.getProjection()?.type
          : undefined;
        const isGlobe = Boolean(
          (typeof meta.lastProjectionTransition === "number" && meta.lastProjectionTransition > 0)
          || mapProjType === "globe",
        );

        const tilesToDraw = slot.isXyz ? this.resolveVisibleXyzTiles(slot) : null;
        if (!slot.isXyz && !slot.image) return;
        if (slot.isXyz && (!tilesToDraw || tilesToDraw.every((t) => !t.image))) return;
        if (!isGlobe && !meta.lastMatrix) return;

        // Save WebGL2 VAO and pipeline state before touching any buffers or attribs.
        const hasVao = typeof gl.bindVertexArray === "function" && typeof gl.VERTEX_ARRAY_BINDING === "number";
        const prevVao = hasVao ? gl.getParameter(gl.VERTEX_ARRAY_BINDING!) : null;
        const prevProgram = gl.getParameter(gl.CURRENT_PROGRAM);
        const prevArrayBuffer = gl.getParameter(gl.ARRAY_BUFFER_BINDING);
        const prevActiveTexture = gl.getParameter(gl.ACTIVE_TEXTURE);
        const prevTexture2D = gl.getParameter(gl.TEXTURE_BINDING_2D);
        const prevBlend = gl.isEnabled(gl.BLEND);
        const prevBlendSrcRgb = gl.getParameter(gl.BLEND_SRC_RGB);
        const prevBlendDstRgb = gl.getParameter(gl.BLEND_DST_RGB);
        const prevBlendSrcAlpha = gl.getParameter(gl.BLEND_SRC_ALPHA);
        const prevBlendDstAlpha = gl.getParameter(gl.BLEND_DST_ALPHA);

        try {
          if (hasVao) gl.bindVertexArray!(null);

          slot.lastGl = gl;
          if (!slot.glResources) {
            slot.glResources = compileProgram(gl);
          }
          const res = slot.glResources;
          if (!res) return;

          gl.useProgram(res.program);
          gl.enable(gl.BLEND);
          gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);

          if (slot.isXyz && tilesToDraw) {
            for (const tile of tilesToDraw) {
              if (!tile.image) continue;
              if (!tile.texture) {
                tile.texture = uploadTexture(gl, tile.image);
              }
              if (!tile.texture) continue;
              drawBboxTexture(gl, res, tile.texture, tile.bbox, opacity, this.map, meta.lastMatrix, isGlobe);
            }
          } else if (slot.image) {
            if (!slot.texture) {
              slot.texture = uploadTexture(gl, slot.image);
            }
            if (!slot.texture) return;
            const bbox = slot.spec.bbox ?? { west: -180, south: -85, east: 180, north: 85, crs: "EPSG:4326" };
            drawBboxTexture(gl, res, slot.texture, bbox, opacity, this.map, meta.lastMatrix, isGlobe);
          }
        } finally {
          if (typeof prevActiveTexture === "number") {
            gl.activeTexture(prevActiveTexture);
          }
          gl.bindTexture(gl.TEXTURE_2D, prevTexture2D as WebGLTexture | null);
          gl.bindBuffer(gl.ARRAY_BUFFER, prevArrayBuffer as WebGLBuffer | null);
          gl.useProgram(prevProgram as WebGLProgram | null);
          if (prevBlend) gl.enable(gl.BLEND);
          else gl.disable(gl.BLEND);
          if (
            typeof gl.blendFuncSeparate === "function"
            && typeof prevBlendSrcRgb === "number"
            && typeof prevBlendDstRgb === "number"
            && typeof prevBlendSrcAlpha === "number"
            && typeof prevBlendDstAlpha === "number"
          ) {
            gl.blendFuncSeparate(prevBlendSrcRgb, prevBlendDstRgb, prevBlendSrcAlpha, prevBlendDstAlpha);
          }
          if (hasVao) gl.bindVertexArray!(prevVao as WebGLVertexArrayObject | null);
        }
      },
    });

    // Capture MapLibre's projection matrix and globe transition alongside MaskedRasterCompositor.render.
    const baseRender = compositor.render.bind(compositor);
    (compositor as unknown as { render: (gl: CompositorGlLike, args?: unknown) => void }).render = (
      gl: CompositorGlLike,
      args?: unknown,
    ) => {
      const projData =
        args && typeof args === "object" && "defaultProjectionData" in args
          ? (args as {
              defaultProjectionData?: {
                mainMatrix?: Float32Array | number[];
                fallbackMatrix?: Float32Array | number[];
                projectionTransition?: number;
              };
            }).defaultProjectionData
          : undefined;
      const mat = projData?.mainMatrix
        ?? (Array.isArray(args) || args instanceof Float32Array
          ? (args as Float32Array | number[])
          : undefined);
      const meta = compositor as unknown as {
        lastMatrix?: Float32Array | number[];
        lastProjectionTransition?: number;
      };
      meta.lastMatrix = mat;
      meta.lastProjectionTransition = projData?.projectionTransition;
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

    if (!xyz) {
      void this.loadImage(spec.url)
        .then((img) => {
          if (slot.disposed || seq !== slot.loadSeq) return;
          slot.image = img;
          this.map.triggerRepaint?.();
        })
        .catch(() => {
          // Leave layer registered without crashing on image fetch failure.
        });
    } else {
      // Pre-warm visible tiles immediately so initial swipe frame populates promptly.
      this.resolveVisibleXyzTiles(slot);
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
