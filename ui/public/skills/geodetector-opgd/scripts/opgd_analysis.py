#!/usr/bin/env python3
"""Clean-room Optimal Parameter Geodetector (OPGD) with pure-Python stdlib fallback.

Uses Python standard library math by default (so tabular CSV/GeoJSON OPGD and
unit tests run cleanly without third-party dependencies) and optionally uses
NumPy/SciPy/rasterio/matplotlib when installed for accelerated CDFs, GeoTIFF
sampling, and publication-grade 3-panel summary figures.

Implements Wang et al. (2010, 2016) & Song et al. (2020) OPGD:
- Optimal continuous discretization across equal, quantile, natural breaks (1D
  Fisher-Jenks DP), geometric interval, and standard-deviation schemes with a
  strict single-sample stratum guard (n_h >= min_stratum_size).
- Factor detector (q statistic + non-central F p-value).
- Interaction detector (all 5 canonical interaction classes + singleton warning).
- Risk detector (per-stratum stats + pairwise Welch's t-test + optional BH FDR).
- Ecological detector (explicit method: wang_ssw_ratio or gd_q_ratio).
- Deterministic JSON result, manifest, optional 3-panel figure, and optional
  _eostage_common SHA-256 lineage sidecar.
"""

from __future__ import annotations

import argparse
import bisect
import csv
import datetime
import hashlib
import json
import math
import os
import platform
import random
import sys
from pathlib import Path
from typing import Any, Callable, Sequence

try:
    import numpy as np
except ImportError:
    np = None  # type: ignore[assignment]

try:
    from scipy import stats as _SCIPY_STATS
except ImportError:
    _SCIPY_STATS = None


def _load_eostage_common() -> Any:
    try:
        import _eostage_common as common_mod  # type: ignore[import-not-found]

        return common_mod
    except ImportError:
        pass
    script_path = Path(__file__).resolve()
    for parent in script_path.parents:
        candidate_dir = parent / "runtime" / "geo_python"
        if (candidate_dir / "_eostage_common.py").is_file():
            candidate_str = str(candidate_dir)
            if candidate_str not in sys.path:
                sys.path.insert(0, candidate_str)
            try:
                import _eostage_common as common_mod  # type: ignore[import-not-found]

                return common_mod
            except ImportError:
                return None
    return None


_COMMON = _load_eostage_common()

SKILL_VERSION = "2.0.0"
SUPPORTED_DISCRETIZATION_METHODS = ("equal", "quantile", "natural", "geometric", "sd")
SUPPORTED_ECOLOGICAL_METHODS = ("wang_ssw_ratio", "gd_q_ratio")
DEFAULT_TRANSFORM_TOL = 1e-9


def _configure_utf8_io() -> None:
    if _COMMON is not None:
        _COMMON.configure_utf8_io()
        return
    for stream in (sys.stdout, sys.stderr):
        reconfig = getattr(stream, "reconfigure", None)
        if callable(reconfig):
            try:
                reconfig(encoding="utf-8", errors="replace")
            except (OSError, ValueError):
                pass


def _write_json_atomic(path: Path, payload: dict[str, Any]) -> Path:
    if _COMMON is not None:
        return _COMMON.atomic_write_json(path, payload)
    path.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(payload, indent=2, allow_nan=False) + "\n"
    tmp_path = path.parent / f".{path.name}.tmp.{os.getpid()}"
    try:
        tmp_path.write_text(text, encoding="utf-8")
        os.replace(tmp_path, path)
    except Exception:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise
    return path


def _to_float_list(values: Any) -> list[float]:
    if hasattr(values, "tolist"):
        raw = values.tolist()
    else:
        raw = list(values)
    return [float(v) for v in raw]


def _to_label_list(values: Any) -> list[Any]:
    if hasattr(values, "tolist"):
        return list(values.tolist())
    return list(values)


def _linspace(start: float, stop: float, num: int) -> list[float]:
    if num <= 1:
        return [float(start)]
    step = (stop - start) / (num - 1)
    out = [start + step * i for i in range(num - 1)]
    out.append(float(stop))
    return out


def _quantiles_sorted(sorted_vals: Sequence[float], probs: Sequence[float]) -> list[float]:
    n = len(sorted_vals)
    if n == 0:
        return []
    out: list[float] = []
    last = n - 1
    for p in probs:
        pos = p * last
        lo = int(math.floor(pos))
        hi = int(math.ceil(pos))
        if lo == hi:
            out.append(float(sorted_vals[lo]))
        else:
            frac = pos - lo
            out.append(float(sorted_vals[lo] * (1.0 - frac) + sorted_vals[hi] * frac))
    return out


def _mean(vals: Sequence[float]) -> float:
    return sum(vals) / len(vals)


def _variance(vals: Sequence[float], ddof: int = 0) -> float:
    n = len(vals)
    if n <= ddof:
        return 0.0
    mu = _mean(vals)
    return sum((v - mu) ** 2 for v in vals) / (n - ddof)


def _has_non_increasing_step(edges: Sequence[float]) -> bool:
    for i in range(len(edges) - 1):
        if edges[i + 1] <= edges[i]:
            return True
    return False


def _betacf(a: float, b: float, x: float) -> float:
    """Lentz continued fraction for regularized incomplete beta I_x(a, b)."""
    max_iter = 200
    eps = 3.0e-12
    fpmin = 1.0e-30
    qab = a + b
    qap = a + 1.0
    qam = a - 1.0
    c = 1.0
    d = 1.0 - qab * x / qap
    if abs(d) < fpmin:
        d = fpmin
    d = 1.0 / d
    h = d
    for m in range(1, max_iter + 1):
        m2 = 2 * m
        aa = m * (b - m) * x / ((qam + m2) * (a + m2))
        d = 1.0 + aa * d
        if abs(d) < fpmin:
            d = fpmin
        c = 1.0 + aa / c
        if abs(c) < fpmin:
            c = fpmin
        d = 1.0 / d
        h *= d * c
        aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2))
        d = 1.0 + aa * d
        if abs(d) < fpmin:
            d = fpmin
        c = 1.0 + aa / c
        if abs(c) < fpmin:
            c = fpmin
        d = 1.0 / d
        delta = d * c
        h *= delta
        if abs(delta - 1.0) < eps:
            break
    return h


def _reg_inc_beta(a: float, b: float, x: float) -> float:
    """Regularized incomplete beta function I_x(a, b)."""
    if x <= 0.0:
        return 0.0
    if x >= 1.0:
        return 1.0
    log_bt = (
        math.lgamma(a + b)
        - math.lgamma(a)
        - math.lgamma(b)
        + a * math.log(x)
        + b * math.log(1.0 - x)
    )
    bt = math.exp(log_bt)
    if x < (a + 1.0) / (a + b + 2.0):
        return min(1.0, max(0.0, bt * _betacf(a, b, x) / a))
    return min(1.0, max(0.0, 1.0 - bt * _betacf(b, a, 1.0 - x) / b))


def f_sf(x: float, df1: float, df2: float) -> float:
    """Upper-tail survival function P(F >= x) for central F(df1, df2)."""
    if x <= 0.0:
        return 1.0
    if not math.isfinite(x):
        return 0.0
    if _SCIPY_STATS is not None:
        return float(_SCIPY_STATS.f.sf(x, df1, df2))
    z = df2 / (df2 + df1 * x)
    return _reg_inc_beta(0.5 * df2, 0.5 * df1, z)


def t_two_sided_p(t_stat: float, df: float) -> float:
    """Two-sided p-value for Student's t distribution with df degrees of freedom."""
    if not math.isfinite(t_stat) or df <= 0.0:
        return 1.0
    if _SCIPY_STATS is not None:
        return float(2.0 * _SCIPY_STATS.t.sf(abs(t_stat), df))
    x = df / (df + t_stat * t_stat)
    return min(1.0, max(0.0, _reg_inc_beta(0.5 * df, 0.5, x)))


def _format_sig(val: float, sig: int = 8) -> float:
    """Format a finite float with scale-safe significant digits so small SI values never zero out."""
    if not math.isfinite(val) or val == 0.0:
        return 0.0
    return float(f"{val:.{sig}g}")


def noncentral_f_sf(x: float, df1: float, df2: float, nc: float) -> float:
    """Upper-tail survival function P(F' >= x) for non-central F(df1, df2, nc)."""
    if x <= 0.0:
        return 1.0
    if not math.isfinite(x):
        return 0.0
    if nc <= 1e-12:
        return f_sf(x, df1, df2)
    if _SCIPY_STATS is not None:
        return float(_SCIPY_STATS.ncf.sf(x, df1, df2, nc))
    # For extreme non-centrality (half_nc > 2e6), use Patnaik's matched central-F approximation
    # so runtime stays O(1) while preserving tail accuracy.
    half_nc = 0.5 * nc
    if half_nc > 2_000_000.0:
        scale = (df1 + nc) / df1
        df_star = ((df1 + nc) ** 2) / (df1 + 2.0 * nc)
        return f_sf(x / scale, df_star, df2)

    # Exact Poisson-weighted survival sum using 1 - I_y(a, b) = I_{1-y}(b, a) to avoid
    # catastrophic cancellation near p = 0.
    one_minus_y = df2 / (df1 * x + df2)
    # Start summation around Poisson mode for numerical stability at large nc.
    k0 = int(math.floor(half_nc))
    log_w0 = -half_nc + k0 * math.log(half_nc) - math.lgamma(k0 + 1)
    w0 = math.exp(log_w0)
    sf = w0 * _reg_inc_beta(0.5 * df2, 0.5 * df1 + k0, one_minus_y)

    # Scale upward loop ceiling dynamically with Poisson std sqrt(half_nc)
    max_up = max(500, int(16.0 * math.sqrt(half_nc)) + 100)
    w = w0
    for j in range(k0 + 1, k0 + max_up + 1):
        w *= half_nc / j
        if w < 1e-15:
            break
        sf += w * _reg_inc_beta(0.5 * df2, 0.5 * df1 + j, one_minus_y)

    # Walk downward from k0 - 1
    w = w0
    for j in range(k0 - 1, -1, -1):
        w *= (j + 1) / half_nc
        if w < 1e-15:
            break
        sf += w * _reg_inc_beta(0.5 * df2, 0.5 * df1 + j, one_minus_y)

    return min(1.0, max(0.0, sf))


def _weighted_fisher_jenks_edges(
    values: Sequence[float], k: int, max_bins: int = 128
) -> list[float] | None:
    """1D Fisher-Jenks optimal variance-minimizing break edges via DP."""
    arr = sorted(_to_float_list(values))
    if not arr:
        return None
    uniq: list[float] = []
    counts: list[int] = []
    for v in arr:
        if uniq and v == uniq[-1]:
            counts[-1] += 1
        else:
            uniq.append(v)
            counts.append(1)

    if len(uniq) < k:
        return None
    if len(uniq) > max_bins:
        # Quantile-compressed weighted centers preserve exact order while bounding O(k * M^2).
        raw_q = _quantiles_sorted(arr, _linspace(0.0, 1.0, max_bins + 1))
        q_edges: list[float] = []
        for qv in raw_q:
            if not q_edges or qv > q_edges[-1]:
                q_edges.append(qv)
        n_bins = len(q_edges) - 1
        if n_bins < k:
            return None
        w_bins = [0.0] * n_bins
        s_bins = [0.0] * n_bins
        s2_bins = [0.0] * n_bins
        internal_q = q_edges[1:-1]
        for v in arr:
            b = bisect.bisect_right(internal_q, v)
            if b >= n_bins:
                b = n_bins - 1
            w_bins[b] += 1.0
            s_bins[b] += v
            s2_bins[b] += v * v
        w: list[float] = []
        s: list[float] = []
        s2: list[float] = []
        centers: list[float] = []
        upper_bounds: list[float] = []
        for b in range(n_bins):
            if w_bins[b] > 0.0:
                w.append(w_bins[b])
                s.append(s_bins[b])
                s2.append(s2_bins[b])
                centers.append(s_bins[b] / w_bins[b])
                upper_bounds.append(q_edges[b + 1])
    else:
        w = [float(c) for c in counts]
        centers = list(uniq)
        s = [wi * ci for wi, ci in zip(w, centers)]
        s2 = [wi * ci * ci for wi, ci in zip(w, centers)]
        upper_bounds = list(centers)

    m = len(w)
    if m < k:
        return None

    cw = [0.0] * (m + 1)
    cs = [0.0] * (m + 1)
    cs2 = [0.0] * (m + 1)
    for idx in range(m):
        cw[idx + 1] = cw[idx] + w[idx]
        cs[idx + 1] = cs[idx] + s[idx]
        cs2[idx + 1] = cs2[idx] + s2[idx]

    def seg_cost(i: int, j: int) -> float:
        tw = cw[j] - cw[i]
        if tw <= 0.0:
            return 0.0
        ts = cs[j] - cs[i]
        ts2 = cs2[j] - cs2[i]
        return max(0.0, ts2 - (ts * ts) / tw)

    inf = float("inf")
    dp = [[inf] * (m + 1) for _ in range(k + 1)]
    split = [[0] * (m + 1) for _ in range(k + 1)]
    dp[0][0] = 0.0

    for c in range(1, k + 1):
        prev_dp = dp[c - 1]
        cur_dp = dp[c]
        cur_split = split[c]
        for j in range(c, m + 1):
            best_cost = inf
            best_i = c - 1
            for i in range(c - 1, j):
                cand = prev_dp[i] + seg_cost(i, j)
                if cand < best_cost:
                    best_cost = cand
                    best_i = i
            cur_dp[j] = best_cost
            cur_split[j] = best_i

    if not math.isfinite(dp[k][m]):
        return None

    cut_indices: list[int] = []
    cur = m
    for c in range(k, 1, -1):
        prev = split[c][cur]
        cut_indices.append(prev)
        cur = prev
    cut_indices.reverse()

    internal = [float(0.5 * (upper_bounds[idx - 1] + centers[idx])) for idx in cut_indices]
    edges = [float(arr[0]), *internal, float(arr[-1])]
    if _has_non_increasing_step(edges):
        return None
    return edges


def _geometric_edges(
    vmin: float,
    vmax: float,
    k: int,
    *,
    allow_shift: bool = True,
) -> tuple[list[float], float] | None:
    """Compute geometric-progression break edges with deterministic non-positive shift."""
    if vmin <= 0.0:
        if not allow_shift:
            return None
        shift = 1.0 - vmin
    else:
        shift = 0.0

    lo = vmin + shift
    hi = vmax + shift
    if not (math.isfinite(lo) and math.isfinite(hi)) or lo <= 0.0 or hi <= lo:
        return None

    ratio = (hi / lo) ** (1.0 / k)
    if not math.isfinite(ratio) or ratio <= 1.0:
        return None

    internal = [lo * (ratio ** i) - shift for i in range(1, k)]
    edges = [float(vmin), *[float(e) for e in internal], float(vmax)]
    if _has_non_increasing_step(edges):
        return None
    return edges, float(shift)


def discretize_series_with_meta(
    values: Sequence[float],
    method: str,
    k: int,
    *,
    allow_geometric_shift: bool = True,
) -> tuple[list[int], list[float], dict[str, Any]] | None:
    """Discretize a 1D continuous vector into k strata, returning labels, edges, and metadata."""
    arr = _to_float_list(values)
    if not arr or k < 2:
        return None
    vmin = min(arr)
    vmax = max(arr)
    if not (math.isfinite(vmin) and math.isfinite(vmax)) or vmin == vmax:
        return None

    meta: dict[str, Any] = {}
    if method == "equal":
        edges = _linspace(vmin, vmax, k + 1)
    elif method == "quantile":
        edges = _quantiles_sorted(sorted(arr), _linspace(0.0, 1.0, k + 1))
        if _has_non_increasing_step(edges):
            return None
    elif method == "natural":
        fj = _weighted_fisher_jenks_edges(arr, k)
        if fj is None:
            return None
        edges = fj
    elif method == "geometric":
        geo = _geometric_edges(vmin, vmax, k, allow_shift=allow_geometric_shift)
        if geo is None:
            return None
        edges, shift_applied = geo
        meta["shift_applied"] = shift_applied
    elif method == "sd":
        mu = _mean(arr)
        sd = math.sqrt(_variance(arr, ddof=0))
        if sd <= 0.0:
            return None
        half = (k - 1) / 2.0
        # Symmetric SD breakpoints clipped strictly inside (vmin, vmax)
        step = 1.0 if k <= 5 else 0.75
        internal = [mu + (i - half + 0.5) * step * sd for i in range(k - 1)]
        if any(e <= vmin or e >= vmax for e in internal):
            # Fall back to half-SD scaling so breaks stay inside data support
            step = (vmax - vmin) / (k * sd * 1.1)
            internal = [mu + (i - half + 0.5) * step * sd for i in range(k - 1)]
        edges = [vmin, *internal, vmax]
        if _has_non_increasing_step(edges):
            return None
    else:
        raise ValueError(f"Unsupported discretization method: {method!r}")

    internal_edges = edges[1:-1]
    labels = [bisect.bisect_right(internal_edges, v) for v in arr]
    return labels, [float(e) for e in edges], meta


def discretize_series(
    values: Sequence[float],
    method: str,
    k: int,
    *,
    allow_geometric_shift: bool = True,
) -> tuple[list[int], list[float]] | None:
    """Discretize a 1D continuous vector into k strata using the named method."""
    out = discretize_series_with_meta(
        values, method, k, allow_geometric_shift=allow_geometric_shift
    )
    if out is None:
        return None
    labels, edges, _ = out
    return labels, edges


def factor_detector(
    y: Sequence[float],
    strata: Sequence[Any],
    min_stratum_size: int = 2,
) -> dict[str, Any]:
    """Compute Factor Detector q-statistic and Wang et al. (2016) non-central F p-value."""
    y_arr = _to_float_list(y)
    s_arr = _to_label_list(strata)
    n = len(y_arr)
    if n < 3:
        raise ValueError("Need at least 3 observations for factor detector")
    y_mean = _mean(y_arr)
    sst = sum((v - y_mean) ** 2 for v in y_arr)
    if sst <= 0.0:
        raise ValueError("Target variable has zero variance")

    grouped: dict[str, list[float]] = {}
    for y_val, lbl in zip(y_arr, s_arr):
        key = str(lbl)
        if key not in grouped:
            grouped[key] = []
        grouped[key].append(y_val)

    ordered_keys = sorted(grouped.keys())
    num_strata = len(ordered_keys)
    counts_list = [len(grouped[key]) for key in ordered_keys]
    min_count = min(counts_list)
    if num_strata < 2:
        return {
            "valid": False,
            "reason": "FEWER_THAN_TWO_STRATA",
            "n_strata": num_strata,
            "min_stratum_count": min_count,
        }
    if min_count < min_stratum_size:
        return {
            "valid": False,
            "reason": "STRATUM_BELOW_MIN_SIZE",
            "n_strata": num_strata,
            "min_stratum_count": min_count,
        }

    ssw = 0.0
    means: list[float] = []
    for key in ordered_keys:
        grp = grouped[key]
        mu_h = _mean(grp)
        means.append(mu_h)
        ssw += sum((v - mu_h) ** 2 for v in grp)

    q = max(0.0, min(1.0, 1.0 - ssw / sst))
    sigma2 = sst / n
    sum_mean_sq = sum(m * m for m in means)
    sum_sqrt_n_mean = sum(math.sqrt(c) * m for c, m in zip(counts_list, means))
    lam = max(0.0, (sum_mean_sq - (sum_sqrt_n_mean ** 2) / n) / sigma2)

    df1 = num_strata - 1
    df2 = n - num_strata
    if df2 <= 0:
        f_val = float("inf")
        p_val = 0.0
    elif q >= 1.0 - 1e-15:
        f_val = float("inf")
        p_val = 0.0
    else:
        f_val = (df2 / df1) * (q / (1.0 - q))
        p_val = noncentral_f_sf(f_val, float(df1), float(df2), lam)

    return {
        "valid": True,
        "q": round(q, 6),
        "_q_raw": q,
        "_ssw_raw": ssw,
        "_sst_raw": sst,
        "f_stat": round(f_val, 6) if math.isfinite(f_val) else None,
        "lambda": round(lam, 6),
        "df1": df1,
        "df2": df2,
        "p_value": round(p_val, 8),
        "ssw": _format_sig(ssw, 8),
        "sst": _format_sig(sst, 8),
        "n": n,
        "n_strata": num_strata,
        "min_stratum_count": min_count,
        "stratum_counts": {key: cnt for key, cnt in zip(ordered_keys, counts_list)},
    }


def optimize_discretization(
    y: Sequence[float],
    x: Sequence[float],
    methods: Sequence[str] = SUPPORTED_DISCRETIZATION_METHODS,
    k_min: int = 3,
    k_max: int = 8,
    min_stratum_size: int = 2,
    allow_geometric_shift: bool = True,
) -> dict[str, Any]:
    """Search (method, k) grid maximizing valid Factor Detector q with singleton guard."""
    candidates: list[dict[str, Any]] = []
    best: dict[str, Any] | None = None
    best_labels: list[int] | None = None

    for method in methods:
        for k in range(k_min, k_max + 1):
            disc = discretize_series_with_meta(
                x, method, k, allow_geometric_shift=allow_geometric_shift
            )
            if disc is None:
                candidates.append(
                    {"method": method, "k": k, "valid": False, "reason": "DEGENERATE_BREAKS"}
                )
                continue
            labels, edges, meta = disc
            fd = factor_detector(y, labels, min_stratum_size=min_stratum_size)
            if fd["valid"] and fd["n_strata"] < k:
                fd = {
                    "valid": False,
                    "reason": "EMPTY_STRATUM",
                    "n_strata": fd["n_strata"],
                    "min_stratum_count": 0,
                }
            rec: dict[str, Any] = {
                "method": method,
                "k": k,
                "valid": fd["valid"],
                "q": fd.get("q"),
                "p_value": fd.get("p_value"),
                "min_stratum_count": fd.get("min_stratum_count"),
                "reason": fd.get("reason"),
                "edges": [round(e, 6) for e in edges],
            }
            if "shift_applied" in meta:
                rec["shift_applied"] = round(float(meta["shift_applied"]), 6)
            candidates.append(rec)
            if fd["valid"]:
                if best is None or fd["_q_raw"] > best["factor"]["_q_raw"]:
                    best = {
                        "method": method,
                        "k": k,
                        "edges": [round(e, 6) for e in edges],
                        "shift_applied": rec.get("shift_applied"),
                        "factor": fd,
                    }
                    best_labels = labels

    return {
        "selected": best,
        "labels": best_labels,
        "candidates_evaluated": len(candidates),
        "candidates": candidates,
    }


def classify_interaction(q1: float, q2: float, q12: float, tol: float = 1e-9) -> str:
    """Classify pairwise interaction into one of the 5 canonical Wang et al. classes."""
    q_min = min(q1, q2)
    q_max = max(q1, q2)
    q_sum = q1 + q2
    if q12 < q_min - tol:
        return "nonlinear-weaken"
    if q12 < q_max - tol:
        return "uni-weaken"
    if abs(q12 - q_sum) <= tol:
        return "independent"
    if q12 > q_sum + tol:
        return "nonlinear-enhance"
    return "bi-enhance"


def interaction_detector(
    y: Sequence[float],
    factor_strata: dict[str, Sequence[Any]],
    factor_q: dict[str, float],
) -> list[dict[str, Any]]:
    """Evaluate all pairwise factor interactions X_i cap X_j."""
    names = sorted(factor_strata.keys())
    y_arr = _to_float_list(y)
    y_mean = _mean(y_arr)
    sst = sum((v - y_mean) ** 2 for v in y_arr)
    results: list[dict[str, Any]] = []

    for i in range(len(names)):
        for j in range(i + 1, len(names)):
            f1, f2 = names[i], names[j]
            s1 = _to_label_list(factor_strata[f1])
            s2 = _to_label_list(factor_strata[f2])
            joint_groups: dict[tuple[str, str], list[float]] = {}
            for y_val, a, b in zip(y_arr, s1, s2):
                key = (str(a), str(b))
                if key not in joint_groups:
                    joint_groups[key] = []
                joint_groups[key].append(y_val)
            singleton_count = sum(1 for grp in joint_groups.values() if len(grp) < 2)
            ssw12 = 0.0
            for grp in joint_groups.values():
                mu_g = _mean(grp)
                ssw12 += sum((v - mu_g) ** 2 for v in grp)
            q12 = max(0.0, min(1.0, 1.0 - ssw12 / sst))
            q1 = factor_q[f1]
            q2 = factor_q[f2]
            results.append(
                {
                    "factor_1": f1,
                    "factor_2": f2,
                    "q_1": round(q1, 6),
                    "q_2": round(q2, 6),
                    "q_interaction": round(q12, 6),
                    "interaction_type": classify_interaction(q1, q2, q12),
                    "joint_strata": len(joint_groups),
                    "singleton_joint_strata": singleton_count,
                }
            )
    return results


def _benjamini_hochberg(p_values: Sequence[float]) -> list[float]:
    """Compute Benjamini-Hochberg FDR-adjusted p-values preserving original order."""
    m = len(p_values)
    if m == 0:
        return []
    order = sorted(range(m), key=lambda idx: p_values[idx])
    adjusted = [0.0] * m
    running_min = 1.0
    for rank_idx in range(m - 1, -1, -1):
        orig_idx = order[rank_idx]
        rank = rank_idx + 1
        cand = min(1.0, p_values[orig_idx] * m / rank)
        if cand < running_min:
            running_min = cand
        adjusted[orig_idx] = running_min
    return adjusted


def risk_detector(
    y: Sequence[float],
    strata: Sequence[Any],
    alpha: float = 0.05,
    fdr: bool = False,
) -> dict[str, Any]:
    """Per-stratum summary stats and pairwise Welch's t-test matrix with optional BH FDR."""
    y_arr = _to_float_list(y)
    s_arr = _to_label_list(strata)
    grouped: dict[str, list[float]] = {}
    for y_val, lbl in zip(y_arr, s_arr):
        key = str(lbl)
        if key not in grouped:
            grouped[key] = []
        grouped[key].append(y_val)

    ordered_keys = sorted(grouped.keys())
    stratum_stats: list[dict[str, Any]] = []
    groups: list[list[float]] = []

    for key in ordered_keys:
        grp = grouped[key]
        groups.append(grp)
        n_h = len(grp)
        mean_h = _mean(grp)
        std_h = math.sqrt(_variance(grp, ddof=1)) if n_h > 1 else 0.0
        stratum_stats.append(
            {
                "stratum": key,
                "count": n_h,
                "mean": round(mean_h, 6),
                "std": round(std_h, 6),
            }
        )

    pairwise: list[dict[str, Any]] = []
    raw_p_values: list[float] = []
    for i in range(len(ordered_keys)):
        for j in range(i + 1, len(ordered_keys)):
            g1, g2 = groups[i], groups[j]
            n1, n2 = len(g1), len(g2)
            m1, m2 = _mean(g1), _mean(g2)
            v1 = _variance(g1, ddof=1) if n1 > 1 else 0.0
            v2 = _variance(g2, ddof=1) if n2 > 1 else 0.0
            se2 = (v1 / n1 if n1 > 0 else 0.0) + (v2 / n2 if n2 > 0 else 0.0)
            if se2 <= 0.0:
                t_val = 0.0 if abs(m1 - m2) < 1e-15 else float("inf")
                df = float(max(n1 + n2 - 2, 1))
                p_val = 1.0 if t_val == 0.0 else 0.0
            else:
                t_val = (m1 - m2) / math.sqrt(se2)
                denom = ((v1 / n1) ** 2) / max(n1 - 1, 1) + ((v2 / n2) ** 2) / max(n2 - 1, 1)
                df = (se2 ** 2) / denom if denom > 0.0 else float(max(n1 + n2 - 2, 1))
                p_val = t_two_sided_p(t_val, df)
            raw_p_values.append(p_val)
            pairwise.append(
                {
                    "stratum_1": ordered_keys[i],
                    "stratum_2": ordered_keys[j],
                    "mean_diff": round(m1 - m2, 6),
                    "t_stat": round(t_val, 6) if math.isfinite(t_val) else None,
                    "welch_df": round(df, 4),
                    "p_value": round(p_val, 8),
                    "significant": bool(p_val < alpha),
                }
            )

    if fdr and pairwise:
        adj_ps = _benjamini_hochberg(raw_p_values)
        for pair, p_adj in zip(pairwise, adj_ps):
            pair["p_adjusted"] = round(p_adj, 8)
            pair["significant"] = bool(p_adj < alpha)

    return {
        "alpha": alpha,
        "test": "welch_t_two_sided",
        "fdr_method": "benjamini_hochberg" if fdr else None,
        "strata": stratum_stats,
        "pairwise": pairwise,
    }


def ecological_detector(
    factor_results: dict[str, dict[str, Any]],
    method: str = "wang_ssw_ratio",
    alpha: float = 0.05,
) -> list[dict[str, Any]]:
    """Compare spatial impact significance between factor pairs with explicit formula."""
    if method not in SUPPORTED_ECOLOGICAL_METHODS:
        raise ValueError(
            f"Unsupported ecological method {method!r}; choose from {SUPPORTED_ECOLOGICAL_METHODS}"
        )
    names = sorted(factor_results.keys())
    rows: list[dict[str, Any]] = []
    for i in range(len(names)):
        for j in range(i + 1, len(names)):
            f1, f2 = names[i], names[j]
            r1, r2 = factor_results[f1], factor_results[f2]
            n1, n2 = int(r1["n"]), int(r2["n"])
            ssw1 = float(r1.get("_ssw_raw", r1["ssw"]))
            ssw2 = float(r2.get("_ssw_raw", r2["ssw"]))
            df1, df2 = max(n1 - 1, 1), max(n2 - 1, 1)
            if method == "wang_ssw_ratio":
                # Keep each factor's (n, df, ssw) coupled when ordering numerator >= denominator:
                # F = [N_num * df_den * SSW_num] / [N_den * df_num * SSW_den] ~ F(df_num, df_den).
                term1 = n1 * df2 * ssw1
                term2 = n2 * df1 * ssw2
                if term1 == 0.0 and term2 == 0.0:
                    num_df, den_df = df1, df2
                    f_val = 1.0
                    p_val = f_sf(f_val, float(num_df), float(den_df))
                elif term1 >= term2:
                    num_df, den_df = df1, df2
                    f_val = (term1 / term2) if term2 > 0.0 else float("inf")
                    p_val = f_sf(f_val, float(num_df), float(den_df))
                else:
                    num_df, den_df = df2, df1
                    f_val = (term2 / term1) if term1 > 0.0 else float("inf")
                    p_val = f_sf(f_val, float(num_df), float(den_df))
                tail = "upper_tail_max_over_min_ssw"
            else:
                q1 = float(r1.get("_q_raw", r1["q"]))
                q2 = float(r2.get("_q_raw", r2["q"]))
                # Explicit unexplained-variance ratio (1 - q_low) / (1 - q_high) with matched dfs
                unexp1 = max(1.0 - q1, 1e-15)
                unexp2 = max(1.0 - q2, 1e-15)
                if unexp1 >= unexp2:
                    num_df, den_df = df1, df2
                    f_val = unexp1 / unexp2
                else:
                    num_df, den_df = df2, df1
                    f_val = unexp2 / unexp1
                p_val = f_sf(f_val, float(num_df), float(den_df))
                tail = "upper_tail_unexplained_ratio"
            rows.append(
                {
                    "factor_1": f1,
                    "factor_2": f2,
                    "method": method,
                    "tail": tail,
                    "alpha": alpha,
                    "df1": num_df,
                    "df2": den_df,
                    "f_stat": round(f_val, 6) if math.isfinite(f_val) else None,
                    "p_value": round(p_val, 8),
                    "significant": bool(p_val < alpha),
                }
            )
    return rows


def _file_sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def _normalize_affine6(transform: Any, label: str) -> tuple[float, float, float, float, float, float]:
    """Extract the 6 affine coefficients (a, b, c, d, e, f) and verify finiteness."""
    raw = tuple(transform)
    if len(raw) < 6:
        raise ValueError(f"Affine transform for {label} must contain at least 6 coefficients")
    coeffs = tuple(float(v) for v in raw[:6])
    if not all(math.isfinite(v) for v in coeffs):
        raise ValueError(f"Affine transform for {label} contains non-finite coefficients: {coeffs}")
    return coeffs  # type: ignore[return-value]


def validate_affine_transform(
    name: str,
    factor_transform: Any,
    target_transform: Any,
    tol: float = DEFAULT_TRANSFORM_TOL,
) -> None:
    """Reject misaligned factor grids (origin, pixel size, or rotation) before cell pairing."""
    t_affine = _normalize_affine6(target_transform, "target")
    f_affine = _normalize_affine6(factor_transform, f"factor {name!r}")
    for idx, (f_val, t_val) in enumerate(zip(f_affine, t_affine)):
        if abs(f_val - t_val) > tol:
            raise ValueError(
                f"Affine transform mismatch for factor {name!r} at coeff[{idx}]: "
                f"{f_affine} != {t_affine} (tol={tol})"
            )


def _as_2d_grid(arr: Any, label: str) -> tuple[list[list[Any]], tuple[int, int]]:
    rows_raw = arr.tolist() if hasattr(arr, "tolist") else list(arr)
    if not rows_raw or not isinstance(rows_raw[0], (list, tuple)):
        raise ValueError(f"{label} must be a non-empty 2D array")
    n_rows = len(rows_raw)
    n_cols = len(rows_raw[0])
    grid: list[list[Any]] = []
    for row in rows_raw:
        r_list = list(row)
        if len(r_list) != n_cols:
            raise ValueError(f"{label} must be rectangular")
        grid.append(r_list)
    return grid, (n_rows, n_cols)


def sample_arrays_to_records(
    target_array: Any,
    factor_arrays: dict[str, Any],
    target_col: str = "target",
    target_nodata: float | None = None,
    factor_nodata: dict[str, float | None] | None = None,
    stride: int = 1,
    target_transform: Any | None = None,
    factor_transforms: dict[str, Any] | None = None,
    transform_tol: float = DEFAULT_TRANSFORM_TOL,
) -> list[dict[str, Any]]:
    """Sample aligned 2D raster arrays on a regular grid, preserving 0.0 != NoData."""
    if stride < 1:
        raise ValueError("stride must be >= 1")
    t_grid, t_shape = _as_2d_grid(target_array, "target_array")

    if target_transform is not None or factor_transforms:
        if target_transform is None:
            raise ValueError("target_transform is required when factor_transforms is supplied")
        f_tmap = factor_transforms or {}
        for name in sorted(factor_arrays.keys()):
            if name not in f_tmap or f_tmap[name] is None:
                raise ValueError(f"Missing affine transform for factor {name!r}")
            validate_affine_transform(name, f_tmap[name], target_transform, tol=transform_tol)

    f_grids: dict[str, list[list[Any]]] = {}
    for name, f_arr in factor_arrays.items():
        grid, shape = _as_2d_grid(f_arr, f"factor {name!r}")
        if shape != t_shape:
            raise ValueError(f"Factor raster {name!r} shape {shape} != target shape {t_shape}")
        f_grids[name] = grid

    nodata_map = factor_nodata or {}
    t_nd_finite = target_nodata is not None and math.isfinite(target_nodata)
    n_rows, n_cols = t_shape
    records: list[dict[str, Any]] = []

    for r in range(0, n_rows, stride):
        t_row = t_grid[r]
        for c in range(0, n_cols, stride):
            t_val = float(t_row[c])
            if not math.isfinite(t_val):
                continue
            if t_nd_finite and t_val == target_nodata:
                continue
            rec: dict[str, Any] = {target_col: t_val}
            valid_cell = True
            for name, grid in f_grids.items():
                val = grid[r][c]
                nd = nodata_map.get(name)
                if isinstance(val, float) and not math.isfinite(val):
                    valid_cell = False
                    break
                if nd is not None and val == nd:
                    valid_cell = False
                    break
                rec[name] = val
            if valid_cell:
                records.append(rec)
    return records


def load_raster_stack_records(
    target_path: Path,
    factor_paths: dict[str, Path],
    target_col: str = "target",
    stride: int = 1,
    transform_tol: float = DEFAULT_TRANSFORM_TOL,
    open_fn: Callable[[Path], Any] | None = None,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Sample aligned single-band GeoTIFF rasters into tabular OPGD records."""
    if open_fn is None:
        try:
            import rasterio
        except ImportError as exc:
            raise RuntimeError(
                "Raster stack sampling requires 'rasterio' in the active geo_compute environment."
            ) from exc
        opener: Callable[[Path], Any] = rasterio.open
    else:
        opener = open_fn

    with opener(target_path) as src:
        target_arr = src.read(1)
        target_crs = str(src.crs) if src.crs else None
        target_nodata = src.nodata
        _, target_shape = _as_2d_grid(target_arr, "target raster")
        target_transform = _normalize_affine6(src.transform, "target")

    factor_arrays: dict[str, Any] = {}
    factor_nodata: dict[str, float | None] = {}
    factor_transforms: dict[str, tuple[float, float, float, float, float, float]] = {}
    factor_digests: dict[str, str] = {}
    for name, fpath in sorted(factor_paths.items()):
        with opener(fpath) as fsrc:
            f_crs = str(fsrc.crs) if fsrc.crs else None
            if (target_crs or f_crs) and f_crs != target_crs:
                raise ValueError(f"CRS mismatch for factor {name!r}: {f_crs} != {target_crs}")
            f_transform = _normalize_affine6(fsrc.transform, f"factor {name!r}")
            validate_affine_transform(name, f_transform, target_transform, tol=transform_tol)
            f_arr = fsrc.read(1)
            _, f_shape = _as_2d_grid(f_arr, f"factor {name!r}")
            if f_shape != target_shape:
                raise ValueError(
                    f"Grid shape mismatch for factor {name!r}: {f_shape} != {target_shape}"
                )
            factor_arrays[name] = f_arr
            factor_nodata[name] = fsrc.nodata
            factor_transforms[name] = f_transform
            factor_digests[name] = _file_sha256(fpath)

    records = sample_arrays_to_records(
        target_array=target_arr,
        factor_arrays=factor_arrays,
        target_col=target_col,
        target_nodata=target_nodata,
        factor_nodata=factor_nodata,
        stride=stride,
        target_transform=target_transform,
        factor_transforms=factor_transforms,
        transform_tol=transform_tol,
    )
    meta = {
        "crs": target_crs,
        "shape": list(target_shape),
        "transform": list(target_transform),
        "stride": stride,
        "target_sha256": _file_sha256(target_path),
        "factor_sha256": factor_digests,
    }
    return records, meta


def load_tabular_rows(path: Path) -> list[dict[str, Any]]:
    """Load tabular records from CSV or GeoJSON FeatureCollection."""
    suffix = path.suffix.lower()
    if suffix in {".geojson", ".json"}:
        doc = json.loads(path.read_text(encoding="utf-8"))
        feats = doc.get("features") if isinstance(doc, dict) else None
        if not isinstance(feats, list):
            raise ValueError("GeoJSON input must contain a FeatureCollection 'features' array")
        return [dict(f.get("properties") or {}) for f in feats if isinstance(f, dict)]
    with path.open("r", encoding="utf-8-sig", newline="") as handle:
        return list(csv.DictReader(handle))


def run_opgd_from_records(
    records: Sequence[dict[str, Any]],
    target_col: str,
    continuous_factors: Sequence[str],
    discrete_factors: Sequence[str] = (),
    methods: Sequence[str] = SUPPORTED_DISCRETIZATION_METHODS,
    k_min: int = 3,
    k_max: int = 8,
    min_stratum_size: int = 2,
    ecological_method: str = "wang_ssw_ratio",
    alpha: float = 0.05,
    min_rows: int = 30,
    max_rows: int = 10000,
    seed: int = 42,
    confirm_clean: bool = False,
    allow_geometric_shift: bool = True,
    fdr: bool = False,
) -> dict[str, Any]:
    """Run full OPGD pipeline on in-memory records with preflight confirmation gate."""
    all_factors = [*continuous_factors, *discrete_factors]
    if not all_factors:
        raise ValueError("Provide at least one continuous or discrete factor column")

    raw_count = len(records)
    clean_rows: list[dict[str, Any]] = []
    missing_count = 0

    for row in records:
        try:
            y_val = float(row[target_col])
            if not math.isfinite(y_val):
                missing_count += 1
                continue
        except (KeyError, TypeError, ValueError):
            missing_count += 1
            continue

        parsed: dict[str, Any] = {target_col: y_val}
        bad = False
        for col in continuous_factors:
            try:
                val = float(row[col])
                if not math.isfinite(val):
                    bad = True
                    break
                parsed[col] = val
            except (KeyError, TypeError, ValueError):
                bad = True
                break
        if bad:
            missing_count += 1
            continue
        for col in discrete_factors:
            raw_val = row.get(col)
            if raw_val is None or str(raw_val).strip() == "":
                bad = True
                break
            parsed[col] = str(raw_val).strip()
        if bad:
            missing_count += 1
            continue
        clean_rows.append(parsed)

    needs_subsample = len(clean_rows) > max_rows
    if (missing_count > 0 or needs_subsample) and not confirm_clean:
        return {
            "ok": False,
            "error_code": "PREFLIGHT_CONFIRMATION_REQUIRED",
            "preflight": {
                "raw_rows": raw_count,
                "missing_or_invalid_rows": missing_count,
                "clean_rows": len(clean_rows),
                "exceeds_max_rows": needs_subsample,
                "max_rows": max_rows,
                "seed": seed,
            },
            "message": (
                "Re-run with --confirm-clean to explicitly approve dropping missing rows "
                "or deterministic subsampling."
            ),
        }

    if len(clean_rows) < min_rows:
        return {
            "ok": False,
            "error_code": "INSUFFICIENT_VALID_ROWS",
            "preflight": {
                "raw_rows": raw_count,
                "missing_or_invalid_rows": missing_count,
                "clean_rows": len(clean_rows),
                "min_rows": min_rows,
            },
        }

    subsampled = False
    if needs_subsample:
        rng = random.Random(seed)
        idx = sorted(rng.sample(range(len(clean_rows)), max_rows))
        clean_rows = [clean_rows[i] for i in idx]
        subsampled = True

    y = [float(r[target_col]) for r in clean_rows]
    factor_outputs: dict[str, dict[str, Any]] = {}
    discretization_outputs: dict[str, dict[str, Any]] = {}
    selected_strata: dict[str, Sequence[Any]] = {}
    selected_q: dict[str, float] = {}
    warnings: list[str] = []

    for col in continuous_factors:
        x = [float(r[col]) for r in clean_rows]
        opt = optimize_discretization(
            y,
            x,
            methods=methods,
            k_min=k_min,
            k_max=k_max,
            min_stratum_size=min_stratum_size,
            allow_geometric_shift=allow_geometric_shift,
        )
        compact_grid = [
            {
                "method": c["method"],
                "k": c["k"],
                "valid": c["valid"],
                "q": c.get("q"),
                "p_value": c.get("p_value"),
                "min_stratum_count": c.get("min_stratum_count"),
                "reason": c.get("reason"),
                **( {"shift_applied": c["shift_applied"]} if "shift_applied" in c else {} ),
            }
            for c in opt["candidates"]
        ]
        discretization_outputs[col] = {
            "candidates_evaluated": opt["candidates_evaluated"],
            "selected_method": opt["selected"]["method"] if opt["selected"] else None,
            "selected_k": opt["selected"]["k"] if opt["selected"] else None,
            "selected_edges": opt["selected"]["edges"] if opt["selected"] else None,
            "selected_shift_applied": (
                opt["selected"].get("shift_applied") if opt["selected"] else None
            ),
            "search_grid": compact_grid,
        }
        if opt["selected"] is None or opt["labels"] is None:
            warnings.append(f"{col}: no valid discretization met min_stratum_size={min_stratum_size}")
            continue
        fd = opt["selected"]["factor"]
        selected_q[col] = float(fd.get("_q_raw", fd["q"]))
        factor_outputs[col] = fd
        selected_strata[col] = opt["labels"]

    for col in discrete_factors:
        labels = [str(r[col]) for r in clean_rows]
        n_groups = len(set(labels))
        if n_groups > len(clean_rows) // 2:
            warnings.append(f"{col}: high-cardinality discrete factor ({n_groups} groups)")
        fd = factor_detector(y, labels, min_stratum_size=min_stratum_size)
        if not fd["valid"]:
            warnings.append(f"{col}: rejected by factor detector ({fd['reason']})")
            continue
        selected_q[col] = float(fd.get("_q_raw", fd["q"]))
        factor_outputs[col] = fd
        selected_strata[col] = labels

    interactions = interaction_detector(y, selected_strata, selected_q)
    risks = {
        col: risk_detector(y, strata, alpha=alpha, fdr=fdr)
        for col, strata in sorted(selected_strata.items())
    }
    ecological = ecological_detector(
        factor_outputs,
        method=ecological_method,
        alpha=alpha,
    )

    # Strip internal unrounded float64 fields only after all four detectors finish
    for fd in factor_outputs.values():
        for internal_key in ("_q_raw", "_ssw_raw", "_sst_raw"):
            fd.pop(internal_key, None)

    return {
        "ok": True,
        "schema_version": "eostage.opgd.v1",
        "target": target_col,
        "row_counts": {
            "raw": raw_count,
            "dropped_missing": missing_count,
            "subsampled": subsampled,
            "analyzed": len(clean_rows),
        },
        "parameters": {
            "methods": list(methods),
            "k_min": k_min,
            "k_max": k_max,
            "min_stratum_size": min_stratum_size,
            "ecological_method": ecological_method,
            "alpha": alpha,
            "fdr": fdr,
            "allow_geometric_shift": allow_geometric_shift,
            "seed": seed,
        },
        "warnings": warnings,
        "discretization": discretization_outputs,
        "factor_detector": factor_outputs,
        "interaction_detector": interactions,
        "risk_detector": risks,
        "ecological_detector": ecological,
    }


def _try_render_plot(result: dict[str, Any], out_dir: Path) -> tuple[dict[str, Any] | None, str | None]:
    script_dir = str(Path(__file__).resolve().parent)
    if script_dir not in sys.path:
        sys.path.insert(0, script_dir)
    try:
        import opgd_plot  # type: ignore[import-not-found]
    except ImportError as exc:
        return None, f"Plotting skipped: opgd_plot module unavailable ({exc})"
    try:
        return opgd_plot.render_opgd_summary(result, out_dir), None
    except opgd_plot.PlotDependencyError as exc:
        return None, f"Plotting skipped: {exc}"


def _zone_r_configured() -> bool:
    return any(
        os.environ.get(k, "").strip()
        for k in (
            "EOSTAGE_MOUNTS_JSON",
            "EOSTAGE_ALLOWED_READ_ROOTS_JSON",
            "EOSTAGE_WORKSPACE_SCRATCH",
            "EOSTAGE_OUTPUTS_DIR",
        )
    )


def _zone_w_configured() -> bool:
    return any(
        os.environ.get(k, "").strip()
        for k in ("EOSTAGE_OUTPUTS_DIR", "EOSTAGE_WORKSPACE_SCRATCH")
    )


def main(argv: Sequence[str] | None = None) -> int:
    _configure_utf8_io()
    parser = argparse.ArgumentParser(description="Clean-room Optimal Parameter Geodetector (OPGD).")
    parser.add_argument("--input", type=Path, default=None, help="Input CSV or GeoJSON path")
    parser.add_argument("--raster-target", type=Path, default=None, help="Target GeoTIFF path")
    parser.add_argument(
        "--raster-factors",
        type=str,
        default="",
        help="Comma-separated name=path pairs for aligned factor GeoTIFFs",
    )
    parser.add_argument("--raster-stride", type=int, default=1, help="Grid sampling stride for rasters")
    parser.add_argument("--target", type=str, default="target", help="Continuous target variable column")
    parser.add_argument("--factors", type=str, default="", help="Comma-separated continuous factors")
    parser.add_argument(
        "--discrete-factors", type=str, default="", help="Comma-separated categorical factors"
    )
    parser.add_argument(
        "--methods",
        type=str,
        default=",".join(SUPPORTED_DISCRETIZATION_METHODS),
        help="Comma-separated discretization methods (equal,quantile,natural,geometric,sd)",
    )
    parser.add_argument("--k-min", type=int, default=3)
    parser.add_argument("--k-max", type=int, default=8)
    parser.add_argument("--min-stratum-size", type=int, default=2)
    parser.add_argument(
        "--ecological-method",
        type=str,
        default="wang_ssw_ratio",
        choices=SUPPORTED_ECOLOGICAL_METHODS,
    )
    parser.add_argument("--alpha", type=float, default=0.05)
    parser.add_argument("--fdr", action="store_true", default=False, help="Apply Benjamini-Hochberg FDR to risk detector")
    parser.add_argument(
        "--no-geometric-shift",
        action="store_true",
        default=False,
        help="Fail closed on non-positive values in geometric discretization instead of shifting",
    )
    parser.add_argument("--min-rows", type=int, default=30)
    parser.add_argument("--max-rows", type=int, default=10000)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--confirm-clean", action="store_true", default=False)
    parser.add_argument("--plot", dest="plot", action="store_true", default=True, help="Emit 3-panel PNG/SVG summary figure when --out-dir is set")
    parser.add_argument("--no-plot", dest="plot", action="store_false", help="Disable 3-panel summary figure generation")
    parser.add_argument("--out-dir", type=Path, default=None)
    args = parser.parse_args(argv)

    if _COMMON is not None:
        _COMMON.assert_offline_environment()
        _COMMON.init_determinism(args.seed)

    methods_list = [m.strip() for m in args.methods.split(",") if m.strip()]
    if not methods_list:
        parser.error("--methods must specify at least one discretization method")
    for m in methods_list:
        if m not in SUPPORTED_DISCRETIZATION_METHODS:
            parser.error(
                f"Unsupported method {m!r}; choose from {SUPPORTED_DISCRETIZATION_METHODS}"
            )

    use_zone_r = _COMMON is not None and _zone_r_configured()
    use_zone_w = _COMMON is not None and _zone_w_configured()

    resolved_out_dir: Path | None = None
    if args.out_dir is not None:
        resolved_out_dir = (
            _COMMON.resolve_zone_w_output(args.out_dir) if use_zone_w else args.out_dir
        )

    cont = [c.strip() for c in args.factors.split(",") if c.strip()]
    disc = [c.strip() for c in args.discrete_factors.split(",") if c.strip()]
    raster_meta: dict[str, Any] | None = None
    input_paths_for_lineage: list[Path] = []
    if args.raster_target is not None:
        resolved_raster_target = (
            _COMMON.resolve_zone_r_input(args.raster_target) if use_zone_r else args.raster_target
        )
        factor_paths: dict[str, Path] = {}
        for pair in args.raster_factors.split(","):
            pair = pair.strip()
            if not pair:
                continue
            if "=" not in pair:
                parser.error(f"Expected name=path in --raster-factors, got {pair!r}")
            fname, fpath = pair.split("=", 1)
            raw_fp = Path(fpath.strip())
            factor_paths[fname.strip()] = (
                _COMMON.resolve_zone_r_input(raw_fp) if use_zone_r else raw_fp
            )
        if not factor_paths:
            parser.error("--raster-factors is required with --raster-target")
        records, raster_meta = load_raster_stack_records(
            resolved_raster_target,
            factor_paths,
            target_col=args.target,
            stride=args.raster_stride,
        )
        if not cont and not disc:
            cont = sorted(factor_paths.keys())
        input_path_for_hash = resolved_raster_target
        input_paths_for_lineage = [
            resolved_raster_target,
            *[factor_paths[k] for k in sorted(factor_paths)],
        ]
    elif args.input is not None:
        resolved_input = _COMMON.resolve_zone_r_input(args.input) if use_zone_r else args.input
        records = load_tabular_rows(resolved_input)
        input_path_for_hash = resolved_input
        input_paths_for_lineage = [resolved_input]
    else:
        parser.error("Provide either --input PATH or --raster-target PATH")

    result = run_opgd_from_records(
        records=records,
        target_col=args.target,
        continuous_factors=cont,
        discrete_factors=disc,
        methods=methods_list,
        k_min=args.k_min,
        k_max=args.k_max,
        min_stratum_size=args.min_stratum_size,
        ecological_method=args.ecological_method,
        alpha=args.alpha,
        min_rows=args.min_rows,
        max_rows=args.max_rows,
        seed=args.seed,
        confirm_clean=args.confirm_clean,
        allow_geometric_shift=not args.no_geometric_shift,
        fdr=args.fdr,
    )

    if resolved_out_dir is not None and result.get("ok"):
        resolved_out_dir.mkdir(parents=True, exist_ok=True)
        plot_outputs: dict[str, Any] | None = None
        if args.plot:
            plot_outputs, plot_warning = _try_render_plot(result, resolved_out_dir)
            if plot_warning:
                result["warnings"].append(plot_warning)

        res_path = _write_json_atomic(resolved_out_dir / "opgd_results.json", result)
        manifest = {
            "schema_version": "eostage.opgd-manifest.v1",
            "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime(
                "%Y-%m-%dT%H:%M:%SZ"
            ),
            "input_filename": input_path_for_hash.name,
            "input_sha256": _file_sha256(input_path_for_hash),
            "output_results_file": res_path.name,
            "output_results_sha256": _file_sha256(res_path),
            "plot_outputs": plot_outputs,
            "row_counts": result["row_counts"],
            "parameters": result["parameters"],
            "raster_sampling": raster_meta,
            "runtime": {
                "python": platform.python_version(),
                "numpy": np.__version__ if np is not None else None,
                "numpy_available": np is not None,
                "scipy_available": _SCIPY_STATS is not None,
                "eostage_common_available": _COMMON is not None,
            },
        }
        manifest_path = _write_json_atomic(resolved_out_dir / "opgd_manifest.json", manifest)

        if _COMMON is not None:
            recorder = _COMMON.LineageRecorder(
                skill_id="geodetector-opgd",
                skill_version=SKILL_VERSION,
                parameters=result["parameters"],
                seed=args.seed,
            )
            for in_path in input_paths_for_lineage:
                recorder.record_input(
                    in_path,
                    crs=raster_meta.get("crs") if raster_meta else None,
                )
            recorder.record_output(res_path, role="opgd_results_json", out_dir=resolved_out_dir)
            recorder.record_output(
                manifest_path, role="opgd_manifest_json", out_dir=resolved_out_dir
            )
            if plot_outputs:
                png_p = Path(plot_outputs["png"])
                svg_p = Path(plot_outputs["svg"])
                if png_p.is_file():
                    recorder.record_output(
                        png_p, role="opgd_summary_png", out_dir=resolved_out_dir
                    )
                if svg_p.is_file():
                    recorder.record_output(
                        svg_p, role="opgd_summary_svg", out_dir=resolved_out_dir
                    )
            recorder.record_check(
                "OPGD-FACTOR-001",
                "pass",
                f"Evaluated {len(result['factor_detector'])} valid factors over {result['row_counts']['analyzed']} rows",
            )
            recorder.flush_sidecar(out_dir=resolved_out_dir)

    print(json.dumps(result, indent=2, allow_nan=False))
    return 0 if result.get("ok") else 2


if __name__ == "__main__":
    raise SystemExit(main())
