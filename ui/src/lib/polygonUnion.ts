/**
 * Pure-TypeScript 2D GeoJSON Polygon / MultiPolygon normalization and boolean union.
 *
 * Ensures merged administrative / user AOIs produce a valid authoritative
 * GeoJSON Polygon or MultiPolygon without overlapping components, shared edges,
 * unclosed rings, or consecutive duplicate vertices.
 */

export type LonLat = [number, number];
export type Ring = LonLat[];
export type PolygonRings = Ring[]; // [exterior, ...holes]

interface BBox2D {
  west: number;
  south: number;
  east: number;
  north: number;
}

interface DirectedSegment {
  x1: number;
  y1: number;
  x2: number;
  y2: number;
  fromSubject: boolean;
}

const COORD_EPS = 1e-11;
const AREA_EPS = 1e-14;

function samePoint(ax: number, ay: number, bx: number, by: number, eps = COORD_EPS): boolean {
  return Math.abs(ax - bx) <= eps && Math.abs(ay - by) <= eps;
}

export function ringSignedArea(ring: ReadonlyArray<LonLat>): number {
  let sum = 0;
  for (let i = 0; i < ring.length - 1; i += 1) {
    const [x1, y1] = ring[i];
    const [x2, y2] = ring[i + 1];
    sum += x1 * y2 - x2 * y1;
  }
  return sum * 0.5;
}

function orientRing(ring: Ring, ccw: boolean): Ring {
  const area = ringSignedArea(ring);
  if ((ccw && area < 0) || (!ccw && area > 0)) {
    return [...ring].reverse();
  }
  return ring;
}

/**
 * Sanitize a single coordinate ring:
 * - keeps finite [lng, lat] within [-180, 180] x [-90, 90]
 * - removes consecutive duplicate vertices
 * - ensures closed ring (first === last) with >= 4 positions and non-zero area
 */
export function sanitizeRing(rawRing: unknown): Ring | null {
  if (!Array.isArray(rawRing) || rawRing.length < 3) return null;
  const cleaned: LonLat[] = [];
  for (const pt of rawRing) {
    if (!Array.isArray(pt) || pt.length < 2) continue;
    const x = pt[0];
    const y = pt[1];
    if (
      typeof x !== "number" ||
      typeof y !== "number" ||
      !Number.isFinite(x) ||
      !Number.isFinite(y) ||
      x < -180 ||
      x > 180 ||
      y < -90 ||
      y > 90
    ) {
      continue;
    }
    const prev = cleaned[cleaned.length - 1];
    if (prev && prev[0] === x && prev[1] === y) {
      continue;
    }
    cleaned.push([x, y]);
  }
  if (cleaned.length < 3) return null;
  const first = cleaned[0];
  const last = cleaned[cleaned.length - 1];
  if (first[0] !== last[0] || first[1] !== last[1]) {
    cleaned.push([first[0], first[1]]);
  }
  if (cleaned.length < 4) return null;
  if (Math.abs(ringSignedArea(cleaned)) <= AREA_EPS) return null;
  return cleaned;
}

export function sanitizePolygonRings(rawPolygon: unknown): PolygonRings | null {
  if (!Array.isArray(rawPolygon) || rawPolygon.length === 0) return null;
  const exterior = sanitizeRing(rawPolygon[0]);
  if (!exterior) return null;
  const result: PolygonRings = [orientRing(exterior, true)];
  for (let i = 1; i < rawPolygon.length; i += 1) {
    const hole = sanitizeRing(rawPolygon[i]);
    if (hole) {
      result.push(orientRing(hole, false));
    }
  }
  return result;
}

function polygonBBox(poly: PolygonRings): BBox2D {
  let west = Infinity;
  let south = Infinity;
  let east = -Infinity;
  let north = -Infinity;
  for (const [x, y] of poly[0]) {
    if (x < west) west = x;
    if (x > east) east = x;
    if (y < south) south = y;
    if (y > north) north = y;
  }
  return { west, south, east, north };
}

function bboxesOverlapOrTouch(a: BBox2D, b: BBox2D): boolean {
  return !(
    a.east < b.west - COORD_EPS ||
    b.east < a.west - COORD_EPS ||
    a.north < b.south - COORD_EPS ||
    b.north < a.south - COORD_EPS
  );
}

function pointOnSegment(
  px: number,
  py: number,
  ax: number,
  ay: number,
  bx: number,
  by: number,
): number | null {
  const dx = bx - ax;
  const dy = by - ay;
  const lenSq = dx * dx + dy * dy;
  if (lenSq <= AREA_EPS * AREA_EPS) return null;
  const cross = (px - ax) * dy - (py - ay) * dx;
  const len = Math.sqrt(lenSq);
  if (Math.abs(cross) > COORD_EPS * Math.max(1, len)) return null;
  const t = ((px - ax) * dx + (py - ay) * dy) / lenSq;
  if (t > COORD_EPS && t < 1 - COORD_EPS) {
    return t;
  }
  return null;
}

function segmentIntersectionParams(
  ax1: number,
  ay1: number,
  ax2: number,
  ay2: number,
  bx1: number,
  by1: number,
  bx2: number,
  by2: number,
): { ta: number[]; tb: number[] } {
  // Quick AABB reject
  if (
    Math.max(ax1, ax2) < Math.min(bx1, bx2) - COORD_EPS ||
    Math.max(bx1, bx2) < Math.min(ax1, ax2) - COORD_EPS ||
    Math.max(ay1, ay2) < Math.min(by1, by2) - COORD_EPS ||
    Math.max(by1, by2) < Math.min(ay1, ay2) - COORD_EPS
  ) {
    return { ta: [], tb: [] };
  }

  const dax = ax2 - ax1;
  const day = ay2 - ay1;
  const dbx = bx2 - bx1;
  const dby = by2 - by1;
  const denom = dax * dby - day * dbx;
  const scale = Math.max(
    1,
    Math.hypot(dax, day) * Math.hypot(dbx, dby),
  );

  if (Math.abs(denom) <= COORD_EPS * scale) {
    // Parallel / potentially collinear: split at interior endpoints
    const ta: number[] = [];
    const tb: number[] = [];
    const t1 = pointOnSegment(bx1, by1, ax1, ay1, ax2, ay2);
    if (t1 !== null) ta.push(t1);
    const t2 = pointOnSegment(bx2, by2, ax1, ay1, ax2, ay2);
    if (t2 !== null) ta.push(t2);
    const u1 = pointOnSegment(ax1, ay1, bx1, by1, bx2, by2);
    if (u1 !== null) tb.push(u1);
    const u2 = pointOnSegment(ax2, ay2, bx1, by1, bx2, by2);
    if (u2 !== null) tb.push(u2);
    return { ta, tb };
  }

  const dx = bx1 - ax1;
  const dy = by1 - ay1;
  const t = (dx * dby - dy * dbx) / denom;
  const u = (dx * day - dy * dax) / denom;

  if (t >= -COORD_EPS && t <= 1 + COORD_EPS && u >= -COORD_EPS && u <= 1 + COORD_EPS) {
    const ta = t > COORD_EPS && t < 1 - COORD_EPS ? [t] : [];
    const tb = u > COORD_EPS && u < 1 - COORD_EPS ? [u] : [];
    return { ta, tb };
  }
  return { ta: [], tb: [] };
}

function splitSegments(
  subjectSegs: DirectedSegment[],
  clipSegs: DirectedSegment[],
): { subjectPieces: DirectedSegment[]; clipPieces: DirectedSegment[] } {
  const subjectSplits: number[][] = subjectSegs.map(() => []);
  const clipSplits: number[][] = clipSegs.map(() => []);

  for (let i = 0; i < subjectSegs.length; i += 1) {
    const a = subjectSegs[i];
    for (let j = 0; j < clipSegs.length; j += 1) {
      const b = clipSegs[j];
      const { ta, tb } = segmentIntersectionParams(
        a.x1,
        a.y1,
        a.x2,
        a.y2,
        b.x1,
        b.y1,
        b.x2,
        b.y2,
      );
      for (const t of ta) subjectSplits[i].push(t);
      for (const u of tb) clipSplits[j].push(u);
    }
  }

  const subdivide = (segs: DirectedSegment[], splits: number[][]): DirectedSegment[] => {
    const out: DirectedSegment[] = [];
    for (let i = 0; i < segs.length; i += 1) {
      const s = segs[i];
      const ts = splits[i];
      if (ts.length === 0) {
        if (!samePoint(s.x1, s.y1, s.x2, s.y2)) out.push(s);
        continue;
      }
      ts.sort((a, b) => a - b);
      const uniqueTs: number[] = [0];
      for (const t of ts) {
        if (t - uniqueTs[uniqueTs.length - 1] > COORD_EPS && 1 - t > COORD_EPS) {
          uniqueTs.push(t);
        }
      }
      uniqueTs.push(1);
      const dx = s.x2 - s.x1;
      const dy = s.y2 - s.y1;
      for (let k = 0; k < uniqueTs.length - 1; k += 1) {
        const t0 = uniqueTs[k];
        const t1 = uniqueTs[k + 1];
        const x1 = k === 0 ? s.x1 : s.x1 + dx * t0;
        const y1 = k === 0 ? s.y1 : s.y1 + dy * t0;
        const x2 = k === uniqueTs.length - 2 ? s.x2 : s.x1 + dx * t1;
        const y2 = k === uniqueTs.length - 2 ? s.y2 : s.y1 + dy * t1;
        if (!samePoint(x1, y1, x2, y2)) {
          out.push({ x1, y1, x2, y2, fromSubject: s.fromSubject });
        }
      }
    }
    return out;
  };

  return {
    subjectPieces: subdivide(subjectSegs, subjectSplits),
    clipPieces: subdivide(clipSegs, clipSplits),
  };
}

function pointInRing(px: number, py: number, ring: ReadonlyArray<LonLat>): boolean {
  let inside = false;
  for (let i = 0; i < ring.length - 1; i += 1) {
    const [x1, y1] = ring[i];
    const [x2, y2] = ring[i + 1];
    if ((y1 > py) !== (y2 > py)) {
      const xIntersect = x1 + ((py - y1) * (x2 - x1)) / (y2 - y1);
      if (px < xIntersect) {
        inside = !inside;
      }
    }
  }
  return inside;
}

function pointInPolygons(px: number, py: number, polygons: ReadonlyArray<PolygonRings>): boolean {
  for (const poly of polygons) {
    if (!pointInRing(px, py, poly[0])) continue;
    let inHole = false;
    for (let h = 1; h < poly.length; h += 1) {
      if (pointInRing(px, py, poly[h])) {
        inHole = true;
        break;
      }
    }
    if (!inHole) return true;
  }
  return false;
}

function polygonsToSegments(polygons: ReadonlyArray<PolygonRings>, fromSubject: boolean): DirectedSegment[] {
  const segs: DirectedSegment[] = [];
  for (const poly of polygons) {
    for (const ring of poly) {
      for (let i = 0; i < ring.length - 1; i += 1) {
        const [x1, y1] = ring[i];
        const [x2, y2] = ring[i + 1];
        if (!samePoint(x1, y1, x2, y2)) {
          segs.push({ x1, y1, x2, y2, fromSubject });
        }
      }
    }
  }
  return segs;
}

function coordKey(x: number, y: number): string {
  // Round to 1e-10 grid so near-identical intersection endpoints snap cleanly
  return `${Math.round(x * 1e10)},${Math.round(y * 1e10)}`;
}

function chainSegmentsToRings(segments: DirectedSegment[]): Ring[] {
  if (segments.length === 0) return [];

  const remaining = segments.map((seg, idx) => ({ seg, idx, used: false }));
  const outgoingByStart = new Map<string, number[]>();

  for (const item of remaining) {
    const key = coordKey(item.seg.x1, item.seg.y1);
    const list = outgoingByStart.get(key);
    if (list) {
      list.push(item.idx);
    } else {
      outgoingByStart.set(key, [item.idx]);
    }
  }

  const rings: Ring[] = [];

  for (let startIdx = 0; startIdx < remaining.length; startIdx += 1) {
    if (remaining[startIdx].used) continue;
    remaining[startIdx].used = true;
    const firstSeg = remaining[startIdx].seg;
    const ring: LonLat[] = [
      [firstSeg.x1, firstSeg.y1],
      [firstSeg.x2, firstSeg.y2],
    ];
    let currX = firstSeg.x2;
    let currY = firstSeg.y2;
    let prevAngle = Math.atan2(firstSeg.y2 - firstSeg.y1, firstSeg.x2 - firstSeg.x1);
    let closed = samePoint(currX, currY, firstSeg.x1, firstSeg.y1, 1e-9);
    let guard = 0;

    while (!closed && guard <= remaining.length) {
      guard += 1;
      const key = coordKey(currX, currY);
      const candidates = outgoingByStart.get(key);
      if (!candidates) break;

      let bestIdx = -1;
      let bestTurn = Infinity;
      for (const candIdx of candidates) {
        const cand = remaining[candIdx];
        if (cand.used) continue;
        const outAngle = Math.atan2(cand.seg.y2 - cand.seg.y1, cand.seg.x2 - cand.seg.x1);
        // Prefer rightmost turn so interior (on the left) stays simple at pinch vertices
        let turn = prevAngle - outAngle;
        while (turn <= -Math.PI) turn += 2 * Math.PI;
        while (turn > Math.PI) turn -= 2 * Math.PI;
        if (turn < bestTurn) {
          bestTurn = turn;
          bestIdx = candIdx;
        }
      }

      if (bestIdx === -1) break;
      const next = remaining[bestIdx];
      next.used = true;
      ring.push([next.seg.x2, next.seg.y2]);
      prevAngle = Math.atan2(next.seg.y2 - next.seg.y1, next.seg.x2 - next.seg.x1);
      currX = next.seg.x2;
      currY = next.seg.y2;
      if (samePoint(currX, currY, firstSeg.x1, firstSeg.y1, 1e-9)) {
        ring[ring.length - 1] = [firstSeg.x1, firstSeg.y1];
        closed = true;
      }
    }

    if (closed) {
      const sanitized = sanitizeRing(ring);
      if (sanitized) {
        rings.push(sanitized);
      }
    }
  }

  return rings;
}

function assemblePolygonsFromRings(rings: Ring[]): PolygonRings[] {
  const exteriors: { ring: Ring; area: number; holes: Ring[] }[] = [];
  const holes: { ring: Ring; area: number }[] = [];

  for (const ring of rings) {
    const area = ringSignedArea(ring);
    if (area > AREA_EPS) {
      exteriors.push({ ring, area, holes: [] });
    } else if (area < -AREA_EPS) {
      holes.push({ ring, area: Math.abs(area) });
    }
  }

  // Assign each hole to the smallest-area exterior ring containing its first vertex
  exteriors.sort((a, b) => a.area - b.area);
  for (const hole of holes) {
    const [hx, hy] = hole.ring[0];
    for (const ext of exteriors) {
      if (pointInRing(hx, hy, ext.ring)) {
        ext.holes.push(hole.ring);
        break;
      }
    }
  }

  return exteriors.map((ext) => [ext.ring, ...ext.holes]);
}

function unionTwoPolygonSets(
  subject: PolygonRings[],
  clipping: PolygonRings[],
): PolygonRings[] {
  const subjectSegs = polygonsToSegments(subject, true);
  const clipSegs = polygonsToSegments(clipping, false);
  const { subjectPieces, clipPieces } = splitSegments(subjectSegs, clipSegs);

  const clipMatched = new Array<boolean>(clipPieces.length).fill(false);
  const kept: DirectedSegment[] = [];

  for (const s of subjectPieces) {
    let matchedOpposite = false;
    let matchedSame = false;
    for (let j = 0; j < clipPieces.length; j += 1) {
      if (clipMatched[j]) continue;
      const c = clipPieces[j];
      if (samePoint(s.x1, s.y1, c.x1, c.y1, 1e-9) && samePoint(s.x2, s.y2, c.x2, c.y2, 1e-9)) {
        clipMatched[j] = true;
        matchedSame = true;
        break;
      }
      if (samePoint(s.x1, s.y1, c.x2, c.y2, 1e-9) && samePoint(s.x2, s.y2, c.x1, c.y1, 1e-9)) {
        clipMatched[j] = true;
        matchedOpposite = true;
        break;
      }
    }
    if (matchedOpposite) {
      // Shared border between adjacent polygons: interior is on both sides -> drop both
      continue;
    }
    if (matchedSame) {
      // Coincident border with interior on same side -> keep one copy
      kept.push(s);
      continue;
    }
    const mx = (s.x1 + s.x2) * 0.5;
    const my = (s.y1 + s.y2) * 0.5;
    if (!pointInPolygons(mx, my, clipping)) {
      kept.push(s);
    }
  }

  for (let j = 0; j < clipPieces.length; j += 1) {
    if (clipMatched[j]) continue;
    const c = clipPieces[j];
    const mx = (c.x1 + c.x2) * 0.5;
    const my = (c.y1 + c.y2) * 0.5;
    if (!pointInPolygons(mx, my, subject)) {
      kept.push(c);
    }
  }

  const rings = chainSegmentsToRings(kept);
  const assembled = assemblePolygonsFromRings(rings);
  return assembled.length > 0 ? assembled : [...subject, ...clipping];
}

/**
 * Union an array of sanitized polygons into disjoint, non-overlapping polygons.
 */
export function unionPolygons(rawPolygons: ReadonlyArray<unknown>): PolygonRings[] {
  const clean: PolygonRings[] = [];
  for (const raw of rawPolygons) {
    const poly = sanitizePolygonRings(raw);
    if (poly) clean.push(poly);
  }
  if (clean.length <= 1) return clean;

  // Group polygons whose bounding boxes overlap or touch via Union-Find
  const n = clean.length;
  const bboxes = clean.map(polygonBBox);
  const parent = Array.from({ length: n }, (_, i) => i);
  const find = (x: number): number => {
    while (parent[x] !== x) {
      parent[x] = parent[parent[x]];
      x = parent[x];
    }
    return x;
  };
  const unite = (a: number, b: number): void => {
    const ra = find(a);
    const rb = find(b);
    if (ra !== rb) parent[rb] = ra;
  };

  for (let i = 0; i < n; i += 1) {
    for (let j = i + 1; j < n; j += 1) {
      if (bboxesOverlapOrTouch(bboxes[i], bboxes[j])) {
        unite(i, j);
      }
    }
  }

  const groups = new Map<number, PolygonRings[]>();
  for (let i = 0; i < n; i += 1) {
    const root = find(i);
    const list = groups.get(root);
    if (list) list.push(clean[i]);
    else groups.set(root, [clean[i]]);
  }

  const result: PolygonRings[] = [];
  for (const group of groups.values()) {
    if (group.length === 1) {
      result.push(group[0]);
      continue;
    }
    let acc: PolygonRings[] = [group[0]];
    for (let i = 1; i < group.length; i += 1) {
      acc = unionTwoPolygonSets(acc, [group[i]]);
    }
    result.push(...acc);
  }

  return result;
}
