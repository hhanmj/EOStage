#!/usr/bin/env python3
"""Clean-room Optimal Parameter Geodetector (OPGD) using pure NumPy (+ optional SciPy).

Implements Wang et al. (2010, 2016) & Song et al. (2020) OPGD:
- Optimal continuous discretization across equal, quantile, natural breaks (1D
  Fisher-Jenks DP), and standard-deviation schemes with a strict single-sample
  stratum guard (n_h >= min_stratum_size).
- Factor detector (q statistic + non-central F p-value).
- Interaction detector (all 5 canonical interaction classes + singleton warning).
- Risk detector (per-stratum stats + pairwise Welch's t-test).
- Ecological detector (explicit method: wang_ssw_ratio or gd_q_ratio).
- Deterministic JSON result + provenance manifest (SHA-256, seed, row counts).
"""

from __future__ import annotations

import argparse
import csv
import datetime
import hashlib
import json
import math
import platform
import sys
from pathlib import Path
from typing import Any, Sequence

import numpy as np

try:
    from scipy import stats as _SCIPY_STATS
except ImportError:
    _SCIPY_STATS = None

SUPPORTED_DISCRETIZATION_METHODS = ("equal", "quantile", "natural", "sd")
SUPPORTED_ECOLOGICAL_METHODS = ("wang_ssw_ratio", "gd_q_ratio")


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


def _weighted_fisher_jenks_edges(values: np.ndarray, k: int, max_bins: int = 128) -> np.ndarray | None:
    """1D Fisher-Jenks optimal variance-minimizing break edges via DP."""
    arr = np.sort(np.asarray(values, dtype=np.float64))
    uniq, counts = np.unique(arr, return_counts=True)
    if len(uniq) < k:
        return None
    if len(uniq) > max_bins:
        # Quantile-compressed weighted centers preserve exact order while bounding O(k * M^2).
        q_edges = np.quantile(arr, np.linspace(0.0, 1.0, max_bins + 1))
        q_edges = np.unique(q_edges)
        if len(q_edges) - 1 < k:
            return None
        bin_idx = np.clip(np.searchsorted(q_edges[1:-1], arr, side="right"), 0, len(q_edges) - 2)
        n_bins = len(q_edges) - 1
        w = np.bincount(bin_idx, minlength=n_bins).astype(np.float64)
        s = np.bincount(bin_idx, weights=arr, minlength=n_bins).astype(np.float64)
        s2 = np.bincount(bin_idx, weights=arr * arr, minlength=n_bins).astype(np.float64)
        keep = w > 0
        w, s, s2 = w[keep], s[keep], s2[keep]
        centers = s / w
        upper_bounds = q_edges[1:][keep]
    else:
        w = counts.astype(np.float64)
        centers = uniq.astype(np.float64)
        s = w * centers
        s2 = w * centers * centers
        upper_bounds = centers

    m = len(w)
    if m < k:
        return None

    cw = np.concatenate(([0.0], np.cumsum(w)))
    cs = np.concatenate(([0.0], np.cumsum(s)))
    cs2 = np.concatenate(([0.0], np.cumsum(s2)))

    def seg_cost(i: int, j: int) -> float:
        tw = cw[j] - cw[i]
        if tw <= 0.0:
            return 0.0
        ts = cs[j] - cs[i]
        ts2 = cs2[j] - cs2[i]
        return max(0.0, ts2 - (ts * ts) / tw)

    inf = float("inf")
    dp = np.full((k + 1, m + 1), inf, dtype=np.float64)
    split = np.zeros((k + 1, m + 1), dtype=np.int64)
    dp[0, 0] = 0.0

    for c in range(1, k + 1):
        for j in range(c, m + 1):
            best_cost = inf
            best_i = c - 1
            for i in range(c - 1, j):
                cand = dp[c - 1, i] + seg_cost(i, j)
                if cand < best_cost:
                    best_cost = cand
                    best_i = i
            dp[c, j] = best_cost
            split[c, j] = best_i

    if not math.isfinite(dp[k, m]):
        return None

    cut_indices: list[int] = []
    cur = m
    for c in range(k, 1, -1):
        prev = int(split[c, cur])
        cut_indices.append(prev)
        cur = prev
    cut_indices.reverse()

    internal = [float(0.5 * (upper_bounds[idx - 1] + centers[idx])) for idx in cut_indices]
    edges = np.asarray([float(arr[0]), *internal, float(arr[-1])], dtype=np.float64)
    if np.any(np.diff(edges) <= 0.0):
        return None
    return edges


def discretize_series(
    values: np.ndarray,
    method: str,
    k: int,
) -> tuple[np.ndarray, list[float]] | None:
    """Discretize a 1D continuous vector into k strata using the named method."""
    arr = np.asarray(values, dtype=np.float64)
    vmin = float(np.min(arr))
    vmax = float(np.max(arr))
    if not (math.isfinite(vmin) and math.isfinite(vmax)) or vmin == vmax or k < 2:
        return None

    if method == "equal":
        edges = np.linspace(vmin, vmax, k + 1)
    elif method == "quantile":
        edges = np.quantile(arr, np.linspace(0.0, 1.0, k + 1))
        if np.any(np.diff(edges) <= 0.0):
            return None
    elif method == "natural":
        edges = _weighted_fisher_jenks_edges(arr, k)
        if edges is None:
            return None
    elif method == "sd":
        mu = float(np.mean(arr))
        sd = float(np.std(arr, ddof=0))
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
        edges = np.asarray([vmin, *internal, vmax], dtype=np.float64)
        if np.any(np.diff(edges) <= 0.0):
            return None
    else:
        raise ValueError(f"Unsupported discretization method: {method!r}")

    labels = np.searchsorted(edges[1:-1], arr, side="right").astype(np.int64)
    return labels, [float(e) for e in edges]


def factor_detector(
    y: np.ndarray,
    strata: np.ndarray,
    min_stratum_size: int = 2,
) -> dict[str, Any]:
    """Compute Factor Detector q-statistic and Wang et al. (2016) non-central F p-value."""
    y_arr = np.asarray(y, dtype=np.float64)
    s_arr = np.asarray(strata)
    n = len(y_arr)
    if n < 3:
        raise ValueError("Need at least 3 observations for factor detector")
    sst = float(np.sum((y_arr - np.mean(y_arr)) ** 2))
    if sst <= 0.0:
        raise ValueError("Target variable has zero variance")

    uniq_labels, inverse = np.unique(s_arr, return_inverse=True)
    num_strata = len(uniq_labels)
    stratum_counts = np.bincount(inverse)
    min_count = int(np.min(stratum_counts))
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
    counts_list: list[int] = []
    for idx in range(num_strata):
        grp = y_arr[inverse == idx]
        mu_h = float(np.mean(grp))
        means.append(mu_h)
        counts_list.append(int(len(grp)))
        ssw += float(np.sum((grp - mu_h) ** 2))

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
        "stratum_counts": {str(lbl): int(cnt) for lbl, cnt in zip(uniq_labels, counts_list)},
    }


def optimize_discretization(
    y: np.ndarray,
    x: np.ndarray,
    methods: Sequence[str] = SUPPORTED_DISCRETIZATION_METHODS,
    k_min: int = 3,
    k_max: int = 8,
    min_stratum_size: int = 2,
) -> dict[str, Any]:
    """Search (method, k) grid maximizing valid Factor Detector q with singleton guard."""
    candidates: list[dict[str, Any]] = []
    best: dict[str, Any] | None = None
    best_labels: np.ndarray | None = None

    for method in methods:
        for k in range(k_min, k_max + 1):
            disc = discretize_series(x, method, k)
            if disc is None:
                candidates.append(
                    {"method": method, "k": k, "valid": False, "reason": "DEGENERATE_BREAKS"}
                )
                continue
            labels, edges = disc
            fd = factor_detector(y, labels, min_stratum_size=min_stratum_size)
            rec = {
                "method": method,
                "k": k,
                "valid": fd["valid"],
                "q": fd.get("q"),
                "p_value": fd.get("p_value"),
                "min_stratum_count": fd.get("min_stratum_count"),
                "reason": fd.get("reason"),
                "edges": [round(e, 6) for e in edges],
            }
            candidates.append(rec)
            if fd["valid"]:
                if best is None or fd["_q_raw"] > best["factor"]["_q_raw"]:
                    best = {
                        "method": method,
                        "k": k,
                        "edges": [round(e, 6) for e in edges],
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
    y: np.ndarray,
    factor_strata: dict[str, np.ndarray],
    factor_q: dict[str, float],
) -> list[dict[str, Any]]:
    """Evaluate all pairwise factor interactions X_i cap X_j."""
    names = sorted(factor_strata.keys())
    y_arr = np.asarray(y, dtype=np.float64)
    sst = float(np.sum((y_arr - np.mean(y_arr)) ** 2))
    results: list[dict[str, Any]] = []

    for i in range(len(names)):
        for j in range(i + 1, len(names)):
            f1, f2 = names[i], names[j]
            s1, s2 = factor_strata[f1], factor_strata[f2]
            joint = np.array([f"{a}|{b}" for a, b in zip(s1, s2)], dtype=object)
            uniq, inv = np.unique(joint, return_inverse=True)
            counts = np.bincount(inv)
            singleton_count = int(np.sum(counts < 2))
            ssw12 = 0.0
            for idx in range(len(uniq)):
                grp = y_arr[inv == idx]
                ssw12 += float(np.sum((grp - np.mean(grp)) ** 2))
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
                    "joint_strata": int(len(uniq)),
                    "singleton_joint_strata": singleton_count,
                }
            )
    return results


def risk_detector(
    y: np.ndarray,
    strata: np.ndarray,
    alpha: float = 0.05,
) -> dict[str, Any]:
    """Per-stratum summary stats and pairwise Welch's t-test matrix."""
    y_arr = np.asarray(y, dtype=np.float64)
    s_arr = np.asarray(strata)
    uniq, inv = np.unique(s_arr, return_inverse=True)
    stratum_stats: list[dict[str, Any]] = []
    groups: list[np.ndarray] = []

    for idx, lbl in enumerate(uniq):
        grp = y_arr[inv == idx]
        groups.append(grp)
        n_h = int(len(grp))
        mean_h = float(np.mean(grp))
        std_h = float(np.std(grp, ddof=1)) if n_h > 1 else 0.0
        stratum_stats.append(
            {
                "stratum": str(lbl),
                "count": n_h,
                "mean": round(mean_h, 6),
                "std": round(std_h, 6),
            }
        )

    pairwise: list[dict[str, Any]] = []
    for i in range(len(uniq)):
        for j in range(i + 1, len(uniq)):
            g1, g2 = groups[i], groups[j]
            n1, n2 = len(g1), len(g2)
            m1, m2 = float(np.mean(g1)), float(np.mean(g2))
            v1 = float(np.var(g1, ddof=1)) if n1 > 1 else 0.0
            v2 = float(np.var(g2, ddof=1)) if n2 > 1 else 0.0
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
            pairwise.append(
                {
                    "stratum_1": str(uniq[i]),
                    "stratum_2": str(uniq[j]),
                    "mean_diff": round(m1 - m2, 6),
                    "t_stat": round(t_val, 6) if math.isfinite(t_val) else None,
                    "welch_df": round(df, 4),
                    "p_value": round(p_val, 8),
                    "significant": bool(p_val < alpha),
                }
            )

    return {
        "alpha": alpha,
        "test": "welch_t_two_sided",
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


def sample_arrays_to_records(
    target_array: np.ndarray,
    factor_arrays: dict[str, np.ndarray],
    target_col: str = "target",
    target_nodata: float | None = None,
    factor_nodata: dict[str, float | None] | None = None,
    stride: int = 1,
) -> list[dict[str, Any]]:
    """Sample aligned 2D raster arrays on a regular grid, preserving 0.0 != NoData."""
    t_arr = np.asarray(target_array, dtype=np.float64)
    if t_arr.ndim != 2:
        raise ValueError("target_array must be a 2D array")
    if stride < 1:
        raise ValueError("stride must be >= 1")
    for name, f_arr in factor_arrays.items():
        if np.asarray(f_arr).shape != t_arr.shape:
            raise ValueError(
                f"Factor raster {name!r} shape {np.asarray(f_arr).shape} != target shape {t_arr.shape}"
            )
    nodata_map = factor_nodata or {}
    sub_t = t_arr[::stride, ::stride]
    valid = np.isfinite(sub_t)
    if target_nodata is not None and math.isfinite(target_nodata):
        valid &= sub_t != target_nodata
    sub_factors: dict[str, np.ndarray] = {}
    for name, f_arr in factor_arrays.items():
        arr_2d = np.asarray(f_arr)[::stride, ::stride]
        sub_factors[name] = arr_2d
        nd = nodata_map.get(name)
        if np.issubdtype(arr_2d.dtype, np.floating):
            valid &= np.isfinite(arr_2d)
        if nd is not None:
            valid &= arr_2d != nd

    ys, xs = np.nonzero(valid)
    records: list[dict[str, Any]] = []
    for r, c in zip(ys.tolist(), xs.tolist()):
        rec: dict[str, Any] = {target_col: float(sub_t[r, c])}
        for name, arr_2d in sub_factors.items():
            rec[name] = arr_2d[r, c].item()
        records.append(rec)
    return records


def load_raster_stack_records(
    target_path: Path,
    factor_paths: dict[str, Path],
    target_col: str = "target",
    stride: int = 1,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Sample aligned single-band GeoTIFF rasters into tabular OPGD records."""
    try:
        import rasterio
    except ImportError as exc:
        raise RuntimeError(
            "Raster stack sampling requires 'rasterio' in the active geo_compute environment."
        ) from exc

    with rasterio.open(target_path) as src:
        target_arr = src.read(1)
        target_crs = str(src.crs) if src.crs else None
        target_nodata = src.nodata
        target_shape = target_arr.shape
        target_transform = tuple(src.transform)[:6]

    factor_arrays: dict[str, np.ndarray] = {}
    factor_nodata: dict[str, float | None] = {}
    factor_digests: dict[str, str] = {}
    for name, fpath in sorted(factor_paths.items()):
        with rasterio.open(fpath) as fsrc:
            f_crs = str(fsrc.crs) if fsrc.crs else None
            if target_crs and f_crs and f_crs != target_crs:
                raise ValueError(f"CRS mismatch for factor {name!r}: {f_crs} != {target_crs}")
            f_arr = fsrc.read(1)
            if f_arr.shape != target_shape:
                raise ValueError(
                    f"Grid shape mismatch for factor {name!r}: {f_arr.shape} != {target_shape}"
                )
            factor_arrays[name] = f_arr
            factor_nodata[name] = fsrc.nodata
            factor_digests[name] = _file_sha256(fpath)

    records = sample_arrays_to_records(
        target_array=target_arr,
        factor_arrays=factor_arrays,
        target_col=target_col,
        target_nodata=target_nodata,
        factor_nodata=factor_nodata,
        stride=stride,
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
        rng = np.random.default_rng(seed)
        idx = np.sort(rng.choice(len(clean_rows), size=max_rows, replace=False))
        clean_rows = [clean_rows[int(i)] for i in idx]
        subsampled = True

    y = np.asarray([r[target_col] for r in clean_rows], dtype=np.float64)
    factor_outputs: dict[str, dict[str, Any]] = {}
    discretization_outputs: dict[str, dict[str, Any]] = {}
    selected_strata: dict[str, np.ndarray] = {}
    selected_q: dict[str, float] = {}
    warnings: list[str] = []

    for col in continuous_factors:
        x = np.asarray([r[col] for r in clean_rows], dtype=np.float64)
        opt = optimize_discretization(
            y,
            x,
            methods=methods,
            k_min=k_min,
            k_max=k_max,
            min_stratum_size=min_stratum_size,
        )
        discretization_outputs[col] = {
            "candidates_evaluated": opt["candidates_evaluated"],
            "selected_method": opt["selected"]["method"] if opt["selected"] else None,
            "selected_k": opt["selected"]["k"] if opt["selected"] else None,
            "selected_edges": opt["selected"]["edges"] if opt["selected"] else None,
        }
        if opt["selected"] is None or opt["labels"] is None:
            warnings.append(f"{col}: no valid discretization met min_stratum_size={min_stratum_size}")
            continue
        fd = opt["selected"]["factor"]
        selected_q[col] = float(fd.get("_q_raw", fd["q"]))
        factor_outputs[col] = fd
        selected_strata[col] = opt["labels"]

    for col in discrete_factors:
        labels = np.asarray([r[col] for r in clean_rows], dtype=object)
        n_groups = len(np.unique(labels))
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
        col: risk_detector(y, strata, alpha=alpha) for col, strata in sorted(selected_strata.items())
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
            "seed": seed,
        },
        "warnings": warnings,
        "discretization": discretization_outputs,
        "factor_detector": factor_outputs,
        "interaction_detector": interactions,
        "risk_detector": risks,
        "ecological_detector": ecological,
    }


def main(argv: Sequence[str] | None = None) -> int:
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
    parser.add_argument("--min-rows", type=int, default=30)
    parser.add_argument("--max-rows", type=int, default=10000)
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--confirm-clean", action="store_true", default=False)
    parser.add_argument("--out-dir", type=Path, default=None)
    args = parser.parse_args(argv)

    cont = [c.strip() for c in args.factors.split(",") if c.strip()]
    disc = [c.strip() for c in args.discrete_factors.split(",") if c.strip()]
    raster_meta: dict[str, Any] | None = None
    if args.raster_target is not None:
        factor_paths: dict[str, Path] = {}
        for pair in args.raster_factors.split(","):
            pair = pair.strip()
            if not pair:
                continue
            if "=" not in pair:
                parser.error(f"Expected name=path in --raster-factors, got {pair!r}")
            fname, fpath = pair.split("=", 1)
            factor_paths[fname.strip()] = Path(fpath.strip())
        if not factor_paths:
            parser.error("--raster-factors is required with --raster-target")
        records, raster_meta = load_raster_stack_records(
            args.raster_target,
            factor_paths,
            target_col=args.target,
            stride=args.raster_stride,
        )
        if not cont and not disc:
            cont = sorted(factor_paths.keys())
        input_path_for_hash = args.raster_target
    elif args.input is not None:
        records = load_tabular_rows(args.input)
        input_path_for_hash = args.input
    else:
        parser.error("Provide either --input PATH or --raster-target PATH")

    result = run_opgd_from_records(
        records=records,
        target_col=args.target,
        continuous_factors=cont,
        discrete_factors=disc,
        k_min=args.k_min,
        k_max=args.k_max,
        min_stratum_size=args.min_stratum_size,
        ecological_method=args.ecological_method,
        alpha=args.alpha,
        min_rows=args.min_rows,
        max_rows=args.max_rows,
        seed=args.seed,
        confirm_clean=args.confirm_clean,
    )

    if args.out_dir is not None and result.get("ok"):
        args.out_dir.mkdir(parents=True, exist_ok=True)
        res_path = args.out_dir / "opgd_results.json"
        res_path.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
        manifest = {
            "schema_version": "eostage.opgd-manifest.v1",
            "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime(
                "%Y-%m-%dT%H:%M:%SZ"
            ),
            "input_filename": input_path_for_hash.name,
            "input_sha256": _file_sha256(input_path_for_hash),
            "output_results_file": res_path.name,
            "output_results_sha256": _file_sha256(res_path),
            "row_counts": result["row_counts"],
            "parameters": result["parameters"],
            "raster_sampling": raster_meta,
            "runtime": {
                "python": platform.python_version(),
                "numpy": np.__version__,
                "scipy_available": _SCIPY_STATS is not None,
            },
        }
        (args.out_dir / "opgd_manifest.json").write_text(
            json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
        )

    print(json.dumps(result, indent=2))
    return 0 if result.get("ok") else 2


if __name__ == "__main__":
    raise SystemExit(main())
