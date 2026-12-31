#!/usr/bin/env python3
"""Publication-grade 3-panel Agg PNG/SVG figure generator for OPGD results.

Renders offline using Matplotlib's headless Agg backend:
- Panel a: Factor Detector q-statistic horizontal bar chart with significance
  stars (*** p<0.001, ** p<0.01, * p<0.05, ns) and optimal (method, K) labels.
- Panel b: Optimal Discretization q(method, K) multi-line sensitivity curve
  across equal, quantile, natural, geometric, and sd methods.
- Panel c: Upper-triangular Interaction Detector heatmap colored by q(X1 cap X2)
  with crisp interaction glyphs (NE, BE, IND, UW, NW).

Fails cleanly with PlotDependencyError if matplotlib is not installed.
"""

from __future__ import annotations

import argparse
import io
import json
import math
import os
import sys
from pathlib import Path
from typing import Any, Sequence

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

_WINDOWS_RESERVED_STEMS = frozenset(
    {
        "CON",
        "PRN",
        "AUX",
        "NUL",
        "CONIN$",
        "CONOUT$",
        "CLOCK$",
        *(f"COM{i}" for i in range(1, 10)),
        *(f"LPT{i}" for i in range(1, 10)),
        "COM\u00b9",
        "COM\u00b2",
        "COM\u00b3",
        "LPT\u00b9",
        "LPT\u00b2",
        "LPT\u00b3",
    }
)

_INTERACTION_ABBR: dict[str, str] = {
    "nonlinear-enhance": "NE",
    "bi-enhance": "BE",
    "independent": "IND",
    "uni-weaken": "UW",
    "nonlinear-weaken": "NW",
}

# Colorblind-safe Okabe-Ito palette for discretization method curves
_METHOD_STYLES: dict[str, tuple[str, str]] = {
    "equal": ("#0072B2", "o"),
    "quantile": ("#E69F00", "s"),
    "natural": ("#009E73", "^"),
    "geometric": ("#D55E00", "D"),
    "sd": ("#CC79A7", "v"),
}


class PlotDependencyError(RuntimeError):
    """Raised when optional matplotlib dependency is unavailable."""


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


def _validate_stem(stem: str) -> str:
    if _COMMON is not None:
        return _COMMON.validate_bare_filename(stem)
    if not isinstance(stem, str) or not stem.strip():
        raise ValueError("Figure stem must not be empty")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in stem):
        raise ValueError("Figure stem contains control characters")
    if "/" in stem or "\\" in stem or ".." in stem or ":" in stem or stem in {".", ".."}:
        raise ValueError(f"Invalid figure stem: {stem!r}")
    if stem.endswith((".", " ")):
        raise ValueError(f"Figure stem must not end with a dot or space: {stem!r}")
    if stem.split(".", 1)[0].rstrip(" ").upper() in _WINDOWS_RESERVED_STEMS:
        raise ValueError(f"Figure stem uses a reserved device name: {stem!r}")
    return stem


def _significance_stars(p_value: float | None) -> str:
    if p_value is None or not math.isfinite(p_value):
        return "ns"
    if p_value < 0.001:
        return "***"
    if p_value < 0.01:
        return "**"
    if p_value < 0.05:
        return "*"
    return "ns"


def _load_matplotlib() -> tuple[Any, Any]:
    try:
        import matplotlib

        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
    except ImportError as exc:
        raise PlotDependencyError(
            "OPGD plotting requires 'matplotlib' in the active geo_compute environment."
        ) from exc
    return matplotlib, plt


def _atomic_save_figure(fig: Any, target: Path, *, fmt: str, dpi: int) -> Path:
    buf = io.BytesIO()
    fig.savefig(buf, format=fmt, dpi=dpi, bbox_inches="tight")
    payload = buf.getvalue()
    if _COMMON is not None:
        return _COMMON.atomic_write_bytes(target, payload)
    target.parent.mkdir(parents=True, exist_ok=True)
    tmp_path = target.parent / f".{target.name}.tmp.{os.getpid()}"
    try:
        tmp_path.write_bytes(payload)
        os.replace(tmp_path, target)
    except Exception:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise
    return target


def _select_top_continuous_factor(result: dict[str, Any]) -> tuple[str | None, dict[str, Any] | None]:
    disc = result.get("discretization") or {}
    factors = result.get("factor_detector") or {}
    best_name: str | None = None
    best_q = -1.0
    for name, info in disc.items():
        if not isinstance(info, dict):
            continue
        grid = info.get("search_grid")
        if not grid:
            continue
        fd = factors.get(name) or {}
        q_val = float(fd.get("q", -1.0)) if fd.get("q") is not None else -1.0
        if q_val > best_q:
            best_q = q_val
            best_name = name
    if best_name is None:
        return None, None
    return best_name, disc[best_name]


def render_opgd_summary(
    result: dict[str, Any],
    out_dir: Path | str,
    *,
    stem: str = "opgd_summary",
    dpi: int = 300,
) -> dict[str, Any]:
    """Render a 3-panel publication-grade OPGD summary figure (PNG + SVG)."""
    if not result.get("ok"):
        raise ValueError("Cannot render OPGD figure for a failed OPGD result payload")

    safe_stem = _validate_stem(stem)
    matplotlib, plt = _load_matplotlib()
    if _COMMON is not None and (
        os.environ.get("EOSTAGE_OUTPUTS_DIR", "").strip()
        or os.environ.get("EOSTAGE_WORKSPACE_SCRATCH", "").strip()
    ):
        out_path = _COMMON.resolve_zone_w_output(out_dir)
    else:
        out_path = Path(out_dir)
    out_path.mkdir(parents=True, exist_ok=True)

    rc_overrides = {
        "font.family": "DejaVu Sans",
        "font.size": 8,
        "axes.titlesize": 9,
        "axes.labelsize": 8,
        "xtick.labelsize": 7.5,
        "ytick.labelsize": 7.5,
        "legend.fontsize": 7,
        "axes.linewidth": 0.8,
        "pdf.fonttype": 42,
        "svg.fonttype": "none",
        "savefig.facecolor": "white",
        "figure.facecolor": "white",
    }

    factors: dict[str, dict[str, Any]] = result.get("factor_detector") or {}
    disc_map: dict[str, dict[str, Any]] = result.get("discretization") or {}
    interactions: list[dict[str, Any]] = result.get("interaction_detector") or []

    sorted_factors = sorted(
        factors.items(),
        key=lambda item: float(item[1].get("q", 0.0)),
        reverse=True,
    )

    with matplotlib.rc_context(rc_overrides):
        fig, axes = plt.subplots(1, 3, figsize=(11.2, 3.6), constrained_layout=True)
        ax_a, ax_b, ax_c = axes

        # --- Panel a: Factor Detector q-statistic horizontal bar chart ---
        ax_a.set_title("a  Factor Detector ($q$-statistic)", loc="left", fontweight="bold", pad=8)
        if sorted_factors:
            labels_a: list[str] = []
            q_vals: list[float] = []
            p_vals: list[float | None] = []
            bar_colors: list[str] = []
            for fname, fd in sorted_factors:
                dinfo = disc_map.get(fname)
                if dinfo and dinfo.get("selected_method") and dinfo.get("selected_k"):
                    tag = f"{fname}\n({dinfo['selected_method']}, K={dinfo['selected_k']})"
                else:
                    tag = f"{fname}\n(discrete)"
                labels_a.append(tag)
                q_vals.append(float(fd.get("q", 0.0)))
                pv = fd.get("p_value")
                p_vals.append(float(pv) if pv is not None else None)
                bar_colors.append("#0072B2" if (pv is not None and float(pv) < 0.05) else "#94A3B8")

            y_pos = list(range(len(labels_a)))
            ax_a.barh(y_pos, q_vals, color=bar_colors, edgecolor="#1E293B", linewidth=0.5, height=0.62)
            ax_a.set_yticks(y_pos)
            ax_a.set_yticklabels(labels_a)
            ax_a.invert_yaxis()
            ax_a.set_xlim(0.0, min(1.18, max(0.25, max(q_vals) * 1.24)))
            ax_a.set_xlabel("Explanatory power ($q$)")
            ax_a.grid(axis="x", linestyle="--", alpha=0.35, linewidth=0.6)
            ax_a.spines["top"].set_visible(False)
            ax_a.spines["right"].set_visible(False)
            for idx, (qv, pv) in enumerate(zip(q_vals, p_vals)):
                stars = _significance_stars(pv)
                ax_a.text(
                    qv + 0.015,
                    idx,
                    f"{qv:.3f} {stars}",
                    va="center",
                    ha="left",
                    fontsize=7.2,
                    color="#0F172A",
                )
        else:
            ax_a.text(0.5, 0.5, "No valid factors", ha="center", va="center", transform=ax_a.transAxes)
            ax_a.set_axis_off()

        # --- Panel b: Optimal Discretization q(method, K) curve ---
        top_name, top_disc = _select_top_continuous_factor(result)
        title_b = (
            f"b  Optimal Discretization ({top_name})"
            if top_name
            else "b  Optimal Discretization"
        )
        ax_b.set_title(title_b, loc="left", fontweight="bold", pad=8)
        if top_name and top_disc and top_disc.get("search_grid"):
            by_method: dict[str, list[tuple[int, float]]] = {}
            for entry in top_disc["search_grid"]:
                if not entry.get("valid") or entry.get("q") is None:
                    continue
                m = str(entry["method"])
                by_method.setdefault(m, []).append((int(entry["k"]), float(entry["q"])))

            all_k: list[int] = []
            for method, pts in sorted(by_method.items()):
                pts.sort(key=lambda pair: pair[0])
                ks = [p[0] for p in pts]
                qs = [p[1] for p in pts]
                all_k.extend(ks)
                color, marker = _METHOD_STYLES.get(method, ("#334155", "o"))
                ax_b.plot(
                    ks,
                    qs,
                    label=method,
                    color=color,
                    marker=marker,
                    markersize=4.2,
                    linewidth=1.35,
                )

            sel_m = top_disc.get("selected_method")
            sel_k = top_disc.get("selected_k")
            sel_q = factors.get(top_name, {}).get("q")
            if sel_m and sel_k is not None and sel_q is not None:
                ax_b.scatter(
                    [int(sel_k)],
                    [float(sel_q)],
                    s=70,
                    marker="*",
                    color="#111827",
                    zorder=6,
                    label=f"opt ({sel_m}, K={sel_k})",
                )
            if all_k:
                ax_b.set_xticks(sorted(set(all_k)))
            ax_b.set_ylim(0.0, 1.05)
            ax_b.set_xlabel("Number of classes ($K$)")
            ax_b.set_ylabel("$q$-statistic")
            ax_b.grid(True, linestyle="--", alpha=0.35, linewidth=0.6)
            ax_b.spines["top"].set_visible(False)
            ax_b.spines["right"].set_visible(False)
            ax_b.legend(frameon=True, facecolor="white", framealpha=0.85, loc="best", ncol=2)
        else:
            ax_b.text(
                0.5,
                0.5,
                "No continuous discretization\nsearch grid available",
                ha="center",
                va="center",
                fontsize=7.5,
                color="#475569",
                transform=ax_b.transAxes,
            )
            ax_b.set_xticks([])
            ax_b.set_yticks([])

        # --- Panel c: Upper-triangular Interaction Detector heatmap ---
        ax_c.set_title("c  Interaction Detector ($q(X_i \\cap X_j)$)", loc="left", fontweight="bold", pad=8)
        factor_names = [name for name, _ in sorted_factors]
        nf = len(factor_names)
        if nf >= 1:
            name_to_idx = {name: idx for idx, name in enumerate(factor_names)}
            matrix: list[list[float]] = [[math.nan] * nf for _ in range(nf)]
            annot: list[list[str]] = [[""] * nf for _ in range(nf)]

            for idx, name in enumerate(factor_names):
                qv = float(factors[name].get("q", 0.0))
                matrix[idx][idx] = qv
                annot[idx][idx] = f"{qv:.2f}"

            for row in interactions:
                f1 = row.get("factor_1")
                f2 = row.get("factor_2")
                if f1 not in name_to_idx or f2 not in name_to_idx:
                    continue
                i, j = name_to_idx[f1], name_to_idx[f2]
                r_idx, c_idx = (i, j) if i < j else (j, i)
                q12 = float(row.get("q_interaction", 0.0))
                abbr = _INTERACTION_ABBR.get(str(row.get("interaction_type", "")), "?")
                matrix[r_idx][c_idx] = q12
                annot[r_idx][c_idx] = f"{abbr}\n{q12:.2f}"

            cmap = matplotlib.colormaps["viridis"].with_extremes(bad="#F8FAFC")
            im = ax_c.imshow(matrix, cmap=cmap, vmin=0.0, vmax=1.0, aspect="equal")
            ax_c.set_xticks(range(nf))
            ax_c.set_yticks(range(nf))
            ax_c.set_xticklabels(factor_names, rotation=32, ha="right")
            ax_c.set_yticklabels(factor_names)

            for r_idx in range(nf):
                for c_idx in range(r_idx, nf):
                    val = matrix[r_idx][c_idx]
                    if not math.isfinite(val):
                        continue
                    txt_color = "#FFFFFF" if val < 0.58 else "#0F172A"
                    ax_c.text(
                        c_idx,
                        r_idx,
                        annot[r_idx][c_idx],
                        ha="center",
                        va="center",
                        fontsize=6.5,
                        fontweight="bold" if r_idx != c_idx else "normal",
                        color=txt_color,
                    )

            cbar = fig.colorbar(im, ax=ax_c, fraction=0.046, pad=0.04)
            cbar.set_label("$q$", fontsize=7.5)
            cbar.ax.tick_params(labelsize=6.8)
            ax_c.set_xlabel("NE: nonlinear-enh, BE: bi-enh, UW/NW: weaken", fontsize=6.4, labelpad=4)
        else:
            ax_c.text(0.5, 0.5, "No interactions", ha="center", va="center", transform=ax_c.transAxes)
            ax_c.set_axis_off()

        png_path = _atomic_save_figure(fig, out_path / f"{safe_stem}.png", fmt="png", dpi=dpi)
        svg_path = _atomic_save_figure(fig, out_path / f"{safe_stem}.svg", fmt="svg", dpi=dpi)
        plt.close(fig)

    return {
        "png": str(png_path),
        "svg": str(svg_path),
        "dpi": dpi,
        "panels": ["factor_q", "optimal_discretization", "interaction_heatmap"],
    }


def main(argv: Sequence[str] | None = None) -> int:
    _configure_utf8_io()
    parser = argparse.ArgumentParser(
        description="Render publication-grade 3-panel OPGD summary figure (PNG + SVG)."
    )
    parser.add_argument("--results", type=Path, required=True, help="Path to opgd_results.json")
    parser.add_argument("--out-dir", type=Path, required=True, help="Output directory in Zone-W")
    parser.add_argument("--stem", type=str, default="opgd_summary", help="Output filename stem")
    parser.add_argument("--dpi", type=int, default=300, help="Raster PNG resolution in DPI")
    args = parser.parse_args(argv)

    results_path = args.results
    if _COMMON is not None and any(
        os.environ.get(k, "").strip()
        for k in (
            "EOSTAGE_MOUNTS_JSON",
            "EOSTAGE_ALLOWED_READ_ROOTS_JSON",
            "EOSTAGE_WORKSPACE_SCRATCH",
            "EOSTAGE_OUTPUTS_DIR",
        )
    ):
        results_path = _COMMON.resolve_zone_r_input(args.results)

    payload = json.loads(results_path.read_text(encoding="utf-8"))
    try:
        meta = render_opgd_summary(payload, args.out_dir, stem=args.stem, dpi=args.dpi)
    except PlotDependencyError as exc:
        print(
            json.dumps(
                {"ok": False, "error_code": "MISSING_MATPLOTLIB", "message": str(exc)},
                indent=2,
                allow_nan=False,
            )
        )
        return 3

    print(json.dumps({"ok": True, **meta}, indent=2, allow_nan=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
