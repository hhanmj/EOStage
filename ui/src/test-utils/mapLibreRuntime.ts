import type { GlobeRuntime } from "../components/WorkbenchGlobeMap";

export function createMapLibreRuntime(styleLoaded = true, sceneKey = "") {
  const listenerMap = new Map<string, Set<(...args: any[]) => void>>();
  const emit = (event: string, ...args: any[]) => {
    for (const fn of [...(listenerMap.get(event) ?? [])]) fn(...args);
  };
  const handlers = {
    get: (event: string) => (...args: any[]) => emit(event, ...args),
  };
  const sources = new Map<string, any>();
  const layers = new Map<string, any>();
  const canvasListeners = new Map<string, Set<(...args: any[]) => void>>();
  const canvas = {
    style: { cursor: "" },
    addEventListener(type: string, listener: (...args: any[]) => void) {
      const listeners = canvasListeners.get(type) ?? new Set();
      listeners.add(listener);
      canvasListeners.set(type, listeners);
    },
    removeEventListener(type: string, listener: (...args: any[]) => void) { canvasListeners.get(type)?.delete(listener); },
    dispatchEvent(event: any) {
      for (const listener of canvasListeners.get(event.type) ?? []) listener(event);
      return true;
    },
  };
  const state = {
    removed: 0,
    resizes: 0,
    repaints: 0,
    styles: [] as any[],
    projections: [] as any[],
    fits: [] as any[],
    flies: [] as any[],
    stops: 0,
    activeCameraAnimation: false,
    lastAnimationCancelled: false,
    options: [] as any[],
    maps: 0,
    controls: 0,
    center: { lng: 0, lat: 0 },
    zoom: 0,
    dragPan: true,
    dragRotate: false,
    touchPitch: true,
    touchRotationEnabled: true,
    keyboardRotationEnabled: true,
    isRotating: false,
    isPitching: false,
    isMoving: false,
    asyncEase: false,
    pendingEase: null as any,
    doubleClickZoom: true,
    pitch: 0,
    bearing: 0,
    wheelZoomRates: [] as number[],
    trackpadZoomRates: [] as number[],
    touchZoomRates: [] as Array<number | undefined>,
    paints: new Map<string, any>(),
    layerOrder: [] as string[],
    moves: [] as any[],
    terrain: undefined as any,
    sky: undefined as any,
    layouts: {} as Record<string, string>,
    dragPanEnableOptions: [] as any[],
    eases: [] as any[],
    jumps: [] as any[],
    canvasContainer: document.createElement("div"),
    canvas,
    map: null as any,
    container: null as HTMLElement | null,
    unprojectOverride: null as ((point: [number, number]) => { lng: number; lat: number } | null) | null,
    queryRenderedFeaturesOverride: null as ((point?: any, options?: any) => any[]) | null,
  };
  class FakeMap {
    _camera: any = null;
    constructor(options: any) {
      state.map = this;
      state.container = options.container ?? null;
      if (state.container && !state.container.contains(state.canvasContainer)) {
        state.container.appendChild(state.canvasContainer);
      }
      state.maps += 1;
      state.options.push(options);
      sources.clear();
      layers.clear();
      state.layerOrder.length = 0;
      state.styles.push(options.style);
      if (options.style?.projection) state.projections.push(options.style.projection);
      for (const layer of options.style.layers ?? []) {
        layers.set(layer.id, layer);
        state.layerOrder.push(layer.id);
      }
      state.center = { lng: options.center[0], lat: options.center[1] };
      state.zoom = options.zoom;
      state.pitch = options.pitch ?? 0;
      state.bearing = options.bearing ?? 0;
      queueMicrotask(() => emit("style.load"));
    }
    addControl() { state.controls += 1; }
    on(event: string, handler: (...args: any[]) => void) {
      const set = listenerMap.get(event) ?? new Set();
      set.add(handler);
      listenerMap.set(event, set);
      return this;
    }
    off(event: string, handler: (...args: any[]) => void) {
      listenerMap.get(event)?.delete(handler);
      return this;
    }
    setProjection(projection: unknown) { state.projections.push(projection); }
    getProjection() { return state.projections.at(-1) ?? { type: "mercator" }; }
    setStyle(style: unknown) {
      state.styles.push(style);
      sources.clear();
      layers.clear();
      state.layerOrder.length = 0;
      for (const layer of (style as any).layers ?? []) {
        layers.set(layer.id, layer);
        state.layerOrder.push(layer.id);
      }
      queueMicrotask(() => emit("style.load"));
    }
    getSource(id: string) { return sources.get(id); }
    addSource(id: string, source: unknown) {
      if (sources.has(id)) throw new Error(`duplicate source: ${id}`);
      const entry = source as any;
      if (entry.type === "image" && ("image" in entry || "url" in entry)) {
        throw new Error("ImageSource media must be supplied through updateImage");
      }
      sources.set(id, entry.type === "geojson" ? { ...entry, setData(this: any, data: unknown) { this.data = data; } } : { ...entry, updateImage(this: any, update: any) { this.image = update.image; }, remove() { sources.delete(id); } });
    }
    getLayer(id: string) { return layers.get(id); }
    addLayer(layer: { id: string }, beforeId?: string) {
      layers.set(layer.id, layer);
      const index = beforeId ? state.layerOrder.indexOf(beforeId) : -1;
      if (index < 0) state.layerOrder.push(layer.id);
      else state.layerOrder.splice(index, 0, layer.id);
    }
    moveLayer(id: string, beforeId?: string) {
      state.moves.push([id, beforeId]);
      const idx = state.layerOrder.indexOf(id);
      if (idx >= 0) state.layerOrder.splice(idx, 1);
      if (beforeId) {
        const beforeIdx = state.layerOrder.indexOf(beforeId);
        if (beforeIdx >= 0) state.layerOrder.splice(beforeIdx, 0, id);
        else state.layerOrder.push(id);
      } else {
        state.layerOrder.push(id);
      }
    }
    setPaintProperty(id: string, property: string, value: any) { state.paints.set(`${id}:${property}`, value); }
    removeLayer(id: string) {
      layers.delete(id);
      const idx = state.layerOrder.indexOf(id);
      if (idx >= 0) state.layerOrder.splice(idx, 1);
      for (const key of Array.from(state.paints.keys())) {
        if (key.startsWith(`${id}:`)) state.paints.delete(key);
      }
      for (const key of Object.keys(state.layouts)) {
        if (key.startsWith(`${id}:`)) delete state.layouts[key];
      }
    }
    removeSource(id: string) {
      // Real MapLibre refuses removeSource while any layer still references it.
      const stillReferenced = Array.from(layers.values()).some((layer) => (layer as any).source === id);
      if (stillReferenced) throw new Error(`removeSource("${id}") refused: a layer still references it`);
      sources.delete(id);
    }
    isStyleLoaded() { return styleLoaded; }
    fitBounds(bounds: unknown, options: any) {
      state.fits.push({ bounds, options });
      state.pendingEase = null;
      state.isRotating = false;
      state.isPitching = false;
      state.isMoving = false;
      state.activeCameraAnimation = true;
      state.lastAnimationCancelled = false;
      const [[west, south], [east, north]] = bounds as [[number, number], [number, number]];
      state.center = { lng: (west + east) / 2, lat: (south + north) / 2 };
      state.zoom = 5;
      // Match real MapLibre Camera.cameraForBounds: bearing defaults to 0 when omitted.
      state.bearing = options?.bearing ?? 0;
      if (options?.pitch !== undefined) state.pitch = options.pitch;
      emit("move");
    }
    flyTo(options: any) {
      state.flies.push(options);
      state.pendingEase = null;
      state.isRotating = false;
      state.isPitching = false;
      state.isMoving = false;
      state.activeCameraAnimation = true;
      state.lastAnimationCancelled = false;
      if (Array.isArray(options?.center)) state.center = { lng: options.center[0], lat: options.center[1] };
      state.zoom = options?.zoom ?? state.zoom;
      state.pitch = options?.pitch ?? state.pitch;
      state.bearing = options?.bearing ?? state.bearing;
      if (options?.zoom !== undefined) emit("zoom");
      emit("move");
    }
    isRotating() {
      return state.isRotating;
    }
    isPitching() {
      return state.isPitching;
    }
    isMoving() {
      return state.isMoving;
    }
    stop() {
      state.stops += 1;
      state.pendingEase = null;
      state.isRotating = false;
      state.isPitching = false;
      state.isMoving = false;
      if (state.activeCameraAnimation) {
        state.activeCameraAnimation = false;
        state.lastAnimationCancelled = true;
      }
      return this;
    }
    scrollZoom = {
      setWheelZoomRate: (rate: number) => { state.wheelZoomRates.push(rate); },
      setZoomRate: (rate: number) => { state.trackpadZoomRates.push(rate); },
    };
    dragRotate = {
      isEnabled: () => state.dragRotate,
      enable: () => { state.dragRotate = true; },
      disable: () => { state.dragRotate = false; },
    };
    touchPitch = {
      isEnabled: () => state.touchPitch,
      enable: () => { state.touchPitch = true; },
      disable: () => { state.touchPitch = false; },
    };
    touchZoomRotate = {
      setZoomRate: (rate?: number) => { state.touchZoomRates.push(rate); },
      enableRotation: () => { state.touchRotationEnabled = true; },
      disableRotation: () => { state.touchRotationEnabled = false; },
    };
    keyboard = {
      enableRotation: () => { state.keyboardRotationEnabled = true; },
      disableRotation: () => { state.keyboardRotationEnabled = false; },
    };
    dragPan = {
      isEnabled: () => state.dragPan,
      enable: (options?: unknown) => { state.dragPan = true; state.dragPanEnableOptions.push(options); },
      disable: () => { state.dragPan = false; },
    };
    doubleClickZoom = {
      isEnabled: () => state.doubleClickZoom,
      enable: () => { state.doubleClickZoom = true; },
      disable: () => { state.doubleClickZoom = false; },
    };
    project(coordinate: [number, number]) { return { x: coordinate[0] * 10, y: coordinate[1] * 10 }; }
    getCenter() { return state.center; }
    getZoom() { return state.zoom; }
    getPitch() { return state.pitch; }
    getBearing() { return state.bearing; }
    easeTo(options: any) {
      state.eases.push(options);
      if (state.asyncEase && (options?.duration ?? 0) > 0) {
        // Mirror MapLibre Camera.easeTo: keep transient bearing/pitch until settled or stopped.
        state.pendingEase = options;
        state.activeCameraAnimation = true;
        state.lastAnimationCancelled = false;
        state.isMoving = true;
        state.isRotating = options?.bearing !== undefined;
        state.isPitching = options?.pitch !== undefined;
        return;
      }
      state.pendingEase = null;
      state.isMoving = false;
      state.isRotating = false;
      state.isPitching = false;
      if (Array.isArray(options?.center)) state.center = { lng: options.center[0], lat: options.center[1] };
      state.zoom = options.zoom ?? state.zoom;
      state.pitch = options.pitch ?? state.pitch;
      state.bearing = options.bearing ?? state.bearing;
      if (options.zoom !== undefined) emit("zoom");
      emit("move");
      emit("rotate");
      emit("pitch");
    }
    jumpTo(options: any) {
      state.jumps.push(options);
      state.pendingEase = null;
      state.isMoving = false;
      state.isRotating = false;
      state.isPitching = false;
      if (Array.isArray(options?.center)) state.center = { lng: options.center[0], lat: options.center[1] };
      state.pitch = options.pitch ?? state.pitch;
      state.bearing = options.bearing ?? state.bearing;
      emit("move");
      emit("rotate");
      emit("pitch");
    }
    setTerrain(terrain: unknown) { state.terrain = terrain; }
    setSky(sky: unknown) { state.sky = sky; }
    setLayoutProperty(layer: string, key: string, value: string) { state.layouts[`${layer}:${key}`] = value; }
    getCanvasContainer() { return state.canvasContainer; }
    zoomIn() { state.zoom += 1; emit("zoom"); emit("move"); }
    zoomOut() { state.zoom -= 1; emit("zoom"); emit("move"); }
    triggerRepaint() { state.repaints += 1; }
    getStyle() { return { layers: state.layerOrder.map((id) => layers.get(id)).filter(Boolean) }; }
    queryRenderedFeatures(point?: any, options?: any) {
      if (state.queryRenderedFeaturesOverride) return state.queryRenderedFeaturesOverride(point, options);
      return [{ properties: { sceneId: sceneKey } }];
    }
    getCanvas() { return state.canvas; }
    getContainer() { return state.container; }
    resize() { state.resizes += 1; }
    unproject(point: [number, number]) {
      if (state.unprojectOverride) return state.unprojectOverride(point);
      return { lng: point[0], lat: point[1] };
    }
    remove() { state.removed += 1; }
  }
  const runtime = {
    Map: FakeMap,
    NavigationControl: class {},
    AttributionControl: class {},
  } as unknown as GlobeRuntime;
  const settleEase = () => {
    const opts = state.pendingEase;
    if (!opts) return;
    state.pendingEase = null;
    state.activeCameraAnimation = false;
    state.isMoving = false;
    state.isRotating = false;
    state.isPitching = false;
    if (Array.isArray(opts.center)) state.center = { lng: opts.center[0], lat: opts.center[1] };
    state.zoom = opts.zoom ?? state.zoom;
    state.pitch = opts.pitch ?? state.pitch;
    state.bearing = opts.bearing ?? state.bearing;
    if (opts.zoom !== undefined) emit("zoom");
    emit("move");
    emit("rotate");
    emit("pitch");
    emit("moveend");
    if (opts.zoom !== undefined) emit("zoomend");
  };
  return { runtime, state, sources, layers, handlers, emit, settleEase };
}
