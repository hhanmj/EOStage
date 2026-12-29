#!/usr/bin/env python3
"""Credential-free Landsat Collection 2 Level-2 annual archive availability audit.

Queries Microsoft Planetary Computer STAC (`landsat-c2-l2`) with L4-L9
operational-year pruning (>60% fewer requests over 1982-present), inclusive UTC
year windows, optional local GeoJSON polygon intersection, and explicit honesty
metadata separating `archive_scene_count` from `clear_observation_count`.
"""

from __future__ import annotations

import argparse
import csv
import datetime
import json
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any, Callable, Sequence

MPC_STAC_SEARCH_URL = "https://planetarycomputer.microsoft.com/api/stac/v1/search"
LANDSAT_COLLECTION = "landsat-c2-l2"
TRANSIENT_HTTP_CODES = frozenset({408, 429, 500, 502, 503, 504})
GEE_FAIL_CLOSED_CODE = "GEE_ACCOUNT_REQUIRED_NO_APPROXIMATION"

# Operational year spans (inclusive) for Landsat Collection 2 missions.
# None end year indicates an active mission extending through the requested end_year.
MISSION_OPERATIONAL_YEARS: dict[str, tuple[int, int | None]] = {
    "landsat-4": (1982, 1993),
    "landsat-5": (1984, 2012),
    "landsat-7": (1999, 2024),
    "landsat-8": (2013, None),
    "landsat-9": (2021, None),
}

CANONICAL_MISSIONS: tuple[str, ...] = (
    "landsat-4",
    "landsat-5",
    "landsat-7",
    "landsat-8",
    "landsat-9",
)


def check_gee_clear_count_gate(gee_configured: bool) -> dict[str, Any]:
    """Fail-closed gate for per-pixel QA_PIXEL clear_observation_count."""
    if gee_configured:
        return {
            "ok": True,
            "metric": "clear_observation_count",
            "engine": "CloudGEE",
            "is_derived_statistics": True,
            "is_clear_observation_count": True,
        }
    return {
        "ok": False,
        "error_code": GEE_FAIL_CLOSED_CODE,
        "message": (
            "Per-pixel clear_observation_count requires an authorized CloudGEE account "
            "and QA_PIXEL bitmasking; never approximate from scene-level cloud cover."
        ),
        "fallback_metric": "archive_scene_count",
        "is_clear_observation_count": False,
    }


def plan_mission_year_windows(
    start_year: int,
    end_year: int,
    missions: Sequence[str] = CANONICAL_MISSIONS,
) -> dict[str, Any]:
    """Plan operational (mission, year) query windows, pruning inactive spans."""
    if start_year > end_year:
        raise ValueError(f"start_year ({start_year}) must be <= end_year ({end_year})")
    normalized_missions: list[str] = []
    for mission in missions:
        key = mission.strip().lower()
        if key not in MISSION_OPERATIONAL_YEARS:
            raise ValueError(
                f"Unsupported Landsat mission {mission!r}; expected one of {CANONICAL_MISSIONS}"
            )
        if key not in normalized_missions:
            normalized_missions.append(key)

    total_cartesian = len(normalized_missions) * (end_year - start_year + 1)
    windows: list[dict[str, Any]] = []
    for year in range(start_year, end_year + 1):
        for mission in normalized_missions:
            op_start, op_end = MISSION_OPERATIONAL_YEARS[mission]
            if year < op_start:
                continue
            if op_end is not None and year > op_end:
                continue
            windows.append(
                {
                    "mission": mission,
                    "year": year,
                    "datetime": f"{year:04d}-01-01T00:00:00Z/{year:04d}-12-31T23:59:59Z",
                }
            )
    pruned = total_cartesian - len(windows)
    pruned_ratio = (pruned / total_cartesian) if total_cartesian > 0 else 0.0
    return {
        "missions": normalized_missions,
        "start_year": start_year,
        "end_year": end_year,
        "windows": windows,
        "total_cartesian_pairs": total_cartesian,
        "queried_pairs": len(windows),
        "pruned_pairs": pruned,
        "pruned_fraction": round(pruned_ratio, 4),
    }


def _ring_bbox(ring: Sequence[Sequence[float]]) -> tuple[float, float, float, float]:
    xs = [float(pt[0]) for pt in ring]
    ys = [float(pt[1]) for pt in ring]
    return (min(xs), min(ys), max(xs), max(ys))


def _bboxes_intersect(
    a: tuple[float, float, float, float],
    b: tuple[float, float, float, float],
) -> bool:
    return not (a[2] < b[0] or b[2] < a[0] or a[3] < b[1] or b[3] < a[1])


def _point_in_ring(x: float, y: float, ring: Sequence[Sequence[float]]) -> bool:
    inside = False
    n = len(ring)
    if n < 3:
        return False
    j = n - 1
    for i in range(n):
        xi, yi = float(ring[i][0]), float(ring[i][1])
        xj, yj = float(ring[j][0]), float(ring[j][1])
        intersects = ((yi > y) != (yj > y)) and (
            x < (xj - xi) * (y - yi) / ((yj - yi) if (yj - yi) != 0.0 else 1e-15) + xi
        )
        if intersects:
            inside = not inside
        j = i
    return inside


def _orient(ax: float, ay: float, bx: float, by: float, cx: float, cy: float) -> float:
    return (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)


def _segments_intersect(
    a1: Sequence[float],
    a2: Sequence[float],
    b1: Sequence[float],
    b2: Sequence[float],
) -> bool:
    ax1, ay1 = float(a1[0]), float(a1[1])
    ax2, ay2 = float(a2[0]), float(a2[1])
    bx1, by1 = float(b1[0]), float(b1[1])
    bx2, by2 = float(b2[0]), float(b2[1])
    if (
        max(ax1, ax2) < min(bx1, bx2)
        or max(bx1, bx2) < min(ax1, ax2)
        or max(ay1, ay2) < min(by1, by2)
        or max(by1, by2) < min(ay1, ay2)
    ):
        return False
    o1 = _orient(ax1, ay1, ax2, ay2, bx1, by1)
    o2 = _orient(ax1, ay1, ax2, ay2, bx2, by2)
    o3 = _orient(bx1, by1, bx2, by2, ax1, ay1)
    o4 = _orient(bx1, by1, bx2, by2, ax2, ay2)
    return (o1 * o2 <= 0.0) and (o3 * o4 <= 0.0)


def _ring_edges(ring: Sequence[Sequence[float]]) -> list[tuple[Sequence[float], Sequence[float]]]:
    n = len(ring)
    if n < 2:
        return []
    edges: list[tuple[Sequence[float], Sequence[float]]] = []
    for i in range(n):
        a = ring[i]
        b = ring[(i + 1) % n]
        if float(a[0]) == float(b[0]) and float(a[1]) == float(b[1]):
            continue
        edges.append((a, b))
    return edges


def _point_on_segment(
    x: float,
    y: float,
    a: Sequence[float],
    b: Sequence[float],
    eps: float = 1e-12,
) -> bool:
    ax, ay = float(a[0]), float(a[1])
    bx, by = float(b[0]), float(b[1])
    if (
        x < min(ax, bx) - eps
        or x > max(ax, bx) + eps
        or y < min(ay, by) - eps
        or y > max(ay, by) + eps
    ):
        return False
    cross = (bx - ax) * (y - ay) - (by - ay) * (x - ax)
    scale = max(1.0, abs(bx - ax) + abs(by - ay))
    return abs(cross) <= eps * scale


def _point_on_ring(
    x: float,
    y: float,
    ring: Sequence[Sequence[float]],
    eps: float = 1e-12,
) -> bool:
    return any(_point_on_segment(x, y, a, b, eps=eps) for a, b in _ring_edges(ring))


def _point_strictly_in_ring(x: float, y: float, ring: Sequence[Sequence[float]]) -> bool:
    return _point_in_ring(x, y, ring) and not _point_on_ring(x, y, ring)


def _point_in_polygon(
    x: float,
    y: float,
    outer: Sequence[Sequence[float]],
    holes: Sequence[Sequence[Sequence[float]]],
) -> bool:
    if not (_point_in_ring(x, y, outer) or _point_on_ring(x, y, outer)):
        return False
    for hole in holes:
        if _point_strictly_in_ring(x, y, hole):
            return False
    return True


def _extract_polygons(
    geojson_obj: dict[str, Any],
) -> list[tuple[list[list[float]], list[list[list[float]]]]]:
    """Extract (outer_ring, hole_rings) tuples from GeoJSON Polygon/MultiPolygon/Feature*."""
    gtype = geojson_obj.get("type")
    if gtype == "Feature":
        geom = geojson_obj.get("geometry")
        return _extract_polygons(geom) if isinstance(geom, dict) else []
    if gtype == "FeatureCollection":
        polys: list[tuple[list[list[float]], list[list[list[float]]]]] = []
        for feat in geojson_obj.get("features", []):
            if isinstance(feat, dict):
                polys.extend(_extract_polygons(feat))
        return polys
    if gtype == "Polygon":
        coords = geojson_obj.get("coordinates") or []
        if not coords:
            return []
        return [(coords[0], list(coords[1:]))]
    if gtype == "MultiPolygon":
        polys = []
        for poly in geojson_obj.get("coordinates") or []:
            if poly:
                polys.append((poly[0], list(poly[1:])))
        return polys
    return []


def _extract_outer_rings(geojson_obj: dict[str, Any]) -> list[list[list[float]]]:
    return [outer for outer, _ in _extract_polygons(geojson_obj)]


def polygons_intersect(aoi_geom: dict[str, Any], item_geom: dict[str, Any] | None) -> bool:
    """Return True when two GeoJSON Polygon/MultiPolygon geometries (with holes) intersect."""
    if not item_geom:
        return True
    aoi_polys = _extract_polygons(aoi_geom)
    item_polys = _extract_polygons(item_geom)
    if not aoi_polys or not item_polys:
        return True
    for o1, h1s in aoi_polys:
        b1 = _ring_bbox(o1)
        rings1 = [o1, *h1s]
        for o2, h2s in item_polys:
            b2 = _ring_bbox(o2)
            if not _bboxes_intersect(b1, b2):
                continue
            rings2 = [o2, *h2s]
            # Any vertex on polygon 1's exterior or hole boundary lying in polygon 2 (outside its holes)
            if any(
                _point_in_polygon(float(pt[0]), float(pt[1]), o2, h2s)
                for ring in rings1
                for pt in ring
            ):
                return True
            # Any vertex on polygon 2's exterior or hole boundary lying in polygon 1 (outside its holes)
            if any(
                _point_in_polygon(float(pt[0]), float(pt[1]), o1, h1s)
                for ring in rings2
                for pt in ring
            ):
                return True
            # Any boundary edge intersection (exterior or hole rings)
            edges1 = [edge for ring in rings1 for edge in _ring_edges(ring)]
            edges2 = [edge for ring in rings2 for edge in _ring_edges(ring)]
            for a1, a2 in edges1:
                for b1_pt, b2_pt in edges2:
                    if _segments_intersect(a1, a2, b1_pt, b2_pt):
                        return True
    return False


def _parse_retry_after(raw_header: str | None, cap_seconds: float = 15.0) -> float | None:
    if not raw_header:
        return None
    try:
        val = float(raw_header.strip())
    except ValueError:
        return None
    if val < 0:
        return None
    return min(val, cap_seconds)


def post_stac_search(
    payload: dict[str, Any],
    endpoint: str = MPC_STAC_SEARCH_URL,
    timeout_seconds: float = 30.0,
    max_attempts: int = 3,
    sleep_fn: Callable[[float], None] = time.sleep,
) -> dict[str, Any]:
    """POST a STAC search payload with bounded transient retry on 408/429/5xx."""
    body = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        endpoint,
        data=body,
        headers={
            "Content-Type": "application/json",
            "Accept": "application/geo+json, application/json",
            "User-Agent": "EOStage-Landsat-Availability/1.0",
        },
        method="POST",
    )
    backoff = 0.5
    last_error: Exception | None = None
    for attempt in range(1, max_attempts + 1):
        try:
            with urllib.request.urlopen(req, timeout=timeout_seconds) as resp:
                return json.loads(resp.read().decode("utf-8"))
        except urllib.error.HTTPError as exc:
            last_error = exc
            if exc.code not in TRANSIENT_HTTP_CODES or attempt == max_attempts:
                raise
            retry_after = _parse_retry_after(exc.headers.get("Retry-After") if exc.headers else None)
            sleep_fn(retry_after if retry_after is not None else backoff)
            backoff *= 2.0
        except urllib.error.URLError as exc:
            last_error = exc
            if attempt == max_attempts:
                raise
            sleep_fn(backoff)
            backoff *= 2.0
    assert last_error is not None
    raise last_error


def query_window_scene_count(
    bbox: Sequence[float],
    mission: str,
    datetime_range: str,
    max_cloud: float | None = None,
    aoi_geom: dict[str, Any] | None = None,
    search_fn: Callable[[dict[str, Any]], dict[str, Any]] | None = None,
    page_limit: int = 250,
    max_pages: int = 20,
) -> dict[str, Any]:
    """Count matching Landsat Collection 2 L2 scenes for one (mission, year) window.

    Continues paging whenever a `rel="next"` token is present (regardless of whether
    a gateway caps page size below `page_limit`), and reports `truncated=True` if a
    next token remains after `max_pages` or repeats cyclically.
    """
    fetcher = search_fn or post_stac_search
    query_filter: dict[str, Any] = {"platform": {"eq": mission}}
    if max_cloud is not None:
        query_filter["eo:cloud_cover"] = {"lte": float(max_cloud)}

    seen_ids: set[str] = set()
    seen_tokens: set[str] = set()
    token: str | None = None
    pages_fetched = 0
    truncated = False
    for _ in range(max_pages):
        payload: dict[str, Any] = {
            "collections": [LANDSAT_COLLECTION],
            "bbox": [float(v) for v in bbox],
            "datetime": datetime_range,
            "query": query_filter,
            "limit": page_limit,
            "fields": {
                "include": ["id", "geometry", "properties.platform", "properties.eo:cloud_cover"],
                "exclude": ["assets", "links"],
            },
        }
        if token:
            payload["token"] = token
        page = fetcher(payload)
        pages_fetched += 1
        features = page.get("features") or []
        for feat in features:
            if not isinstance(feat, dict):
                continue
            item_id = str(feat.get("id", "")).strip()
            if not item_id or item_id in seen_ids:
                continue
            if aoi_geom is not None and not polygons_intersect(aoi_geom, feat.get("geometry")):
                continue
            seen_ids.add(item_id)
        next_token: str | None = None
        for link in page.get("links") or []:
            if isinstance(link, dict) and link.get("rel") == "next":
                link_body = link.get("body")
                if isinstance(link_body, dict) and isinstance(link_body.get("token"), str):
                    next_token = link_body["token"]
                    break
        if not next_token:
            break
        if next_token in seen_tokens:
            truncated = True
            break
        seen_tokens.add(next_token)
        token = next_token
    else:
        if token is not None:
            truncated = True
    return {
        "count": len(seen_ids),
        "pages_fetched": pages_fetched,
        "truncated": truncated,
    }


def run_annual_availability(
    bbox: Sequence[float],
    start_year: int,
    end_year: int,
    missions: Sequence[str] = CANONICAL_MISSIONS,
    max_cloud: float | None = None,
    aoi_geom: dict[str, Any] | None = None,
    search_fn: Callable[[dict[str, Any]], dict[str, Any]] | None = None,
    page_limit: int = 250,
    max_pages: int = 20,
) -> dict[str, Any]:
    """Run pruned annual archive_scene_count audit across Landsat 4-9."""
    if len(bbox) != 4:
        raise ValueError("bbox must contain 4 numbers: min_lon min_lat max_lon max_lat")
    min_lon, min_lat, max_lon, max_lat = (float(v) for v in bbox)
    if min_lon >= max_lon or min_lat >= max_lat:
        raise ValueError("bbox min coordinates must be strictly less than max coordinates")

    plan = plan_mission_year_windows(start_year, end_year, missions)
    per_year: dict[int, dict[str, int]] = {
        year: {m: 0 for m in plan["missions"]} for year in range(start_year, end_year + 1)
    }
    truncated_windows: list[str] = []
    warnings: list[str] = []

    for win in plan["windows"]:
        win_res = query_window_scene_count(
            bbox=[min_lon, min_lat, max_lon, max_lat],
            mission=win["mission"],
            datetime_range=win["datetime"],
            max_cloud=max_cloud,
            aoi_geom=aoi_geom,
            search_fn=search_fn,
            page_limit=page_limit,
            max_pages=max_pages,
        )
        per_year[win["year"]][win["mission"]] = int(win_res["count"])
        if win_res["truncated"]:
            label = f"{win['mission']}:{win['year']}"
            truncated_windows.append(label)
            warnings.append(
                f"{label}: STAC pagination reached max_pages={max_pages} with a remaining next token; count is a lower bound"
            )

    rows: list[dict[str, Any]] = []
    grand_total = 0
    for year in range(start_year, end_year + 1):
        mission_counts = per_year[year]
        year_total = sum(mission_counts.values())
        grand_total += year_total
        row: dict[str, Any] = {"year": year}
        for mission in plan["missions"]:
            row[mission] = mission_counts[mission]
        row["total_archive_scene_count"] = year_total
        rows.append(row)

    return {
        "schema_version": "eostage.landsat-availability.v1",
        "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "provider": "microsoft-planetary-computer-stac",
        "collection": LANDSAT_COLLECTION,
        "metric": "archive_scene_count",
        "is_derived_statistics": True,
        "is_clear_observation_count": False,
        "truncated": bool(truncated_windows),
        "truncated_windows": truncated_windows,
        "warnings": warnings,
        "bbox_wgs84": [min_lon, min_lat, max_lon, max_lat],
        "polygon_filtered": aoi_geom is not None,
        "max_cloud_cover_pct": max_cloud,
        "start_year": start_year,
        "end_year": end_year,
        "missions": plan["missions"],
        "request_pruning": {
            "total_cartesian_pairs": plan["total_cartesian_pairs"],
            "queried_pairs": plan["queried_pairs"],
            "pruned_pairs": plan["pruned_pairs"],
            "pruned_fraction": plan["pruned_fraction"],
        },
        "total_archive_scene_count": grand_total,
        "rows": rows,
    }


def write_availability_csv(result: dict[str, Any], out_path: Path) -> None:
    """Write annual archive_scene_count CSV with explicit honesty metadata header."""
    out_path.parent.mkdir(parents=True, exist_ok=True)
    missions = result["missions"]
    fieldnames = ["year", *missions, "total_archive_scene_count"]
    with out_path.open("w", encoding="utf-8", newline="") as handle:
        handle.write(f"# metric={result['metric']}\n")
        handle.write(f"# collection={result['collection']}\n")
        handle.write(f"# is_derived_statistics={str(result['is_derived_statistics']).lower()}\n")
        handle.write(
            f"# is_clear_observation_count={str(result['is_clear_observation_count']).lower()}\n"
        )
        handle.write(f"# bbox_wgs84={json.dumps(result['bbox_wgs84'])}\n")
        writer = csv.DictWriter(handle, fieldnames=fieldnames)
        writer.writeheader()
        for row in result["rows"]:
            writer.writerow(row)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Credential-free Landsat C2 L2 annual archive_scene_count audit via MPC STAC."
    )
    parser.add_argument("--bbox", type=float, nargs=4, metavar=("MIN_LON", "MIN_LAT", "MAX_LON", "MAX_LAT"))
    parser.add_argument("--aoi-geojson", type=Path, default=None)
    parser.add_argument("--start-year", type=int, default=1984)
    parser.add_argument("--end-year", type=int, default=2025)
    parser.add_argument("--missions", type=str, default=",".join(CANONICAL_MISSIONS))
    parser.add_argument("--max-cloud", type=float, default=None)
    parser.add_argument("--out-csv", type=Path, default=None)
    parser.add_argument("--out-json", type=Path, default=None)
    parser.add_argument(
        "--check-clear-count-gate",
        action="store_true",
        help="Check the fail-closed CloudGEE clear_observation_count gate and exit.",
    )
    parser.add_argument("--gee-configured", action="store_true", default=False)
    args = parser.parse_args(argv)

    if args.check_clear_count_gate:
        gate = check_gee_clear_count_gate(args.gee_configured)
        print(json.dumps(gate, indent=2))
        return 0 if gate["ok"] else 2

    aoi_geom: dict[str, Any] | None = None
    bbox = args.bbox
    if args.aoi_geojson is not None:
        aoi_geom = json.loads(args.aoi_geojson.read_text(encoding="utf-8"))
        if bbox is None:
            rings = _extract_outer_rings(aoi_geom)
            if not rings:
                raise SystemExit("AOI GeoJSON contains no Polygon or MultiPolygon coordinates")
            all_boxes = [_ring_bbox(r) for r in rings]
            bbox = [
                min(b[0] for b in all_boxes),
                min(b[1] for b in all_boxes),
                max(b[2] for b in all_boxes),
                max(b[3] for b in all_boxes),
            ]
    if bbox is None:
        parser.error("Provide --bbox MIN_LON MIN_LAT MAX_LON MAX_LAT or --aoi-geojson PATH")

    missions = [m.strip() for m in args.missions.split(",") if m.strip()]
    result = run_annual_availability(
        bbox=bbox,
        start_year=args.start_year,
        end_year=args.end_year,
        missions=missions,
        max_cloud=args.max_cloud,
        aoi_geom=aoi_geom,
    )
    if args.out_csv is not None:
        write_availability_csv(result, args.out_csv)
    if args.out_json is not None:
        args.out_json.parent.mkdir(parents=True, exist_ok=True)
        args.out_json.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
