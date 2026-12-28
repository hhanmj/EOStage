#!/usr/bin/env python3
"""Deterministic builder and offline CI verifier for Crameri Scientific Colour Maps v8.0.1 SSOT.

Generates `contracts/colormaps/crameri-v8.0.1.json` from the official Zenodo
`ScientificColourMaps8.zip` archive (DOI: 10.5281/zenodo.8409685, v8.0.1, MIT License)
without ever committing the 66 MB archive into the repository.

Usage:
  Rebuild from official Zenodo archive:
    python3 scripts/build_crameri_luts.py --source <path/to/ScientificColourMaps8.zip>

  Offline CI integrity & polarity check (no archive required):
    python3 scripts/build_crameri_luts.py --check
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import re
import sys
import zipfile
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUT = REPO_ROOT / "contracts" / "colormaps" / "crameri-v8.0.1.json"
THIRD_PARTY_NOTICES = REPO_ROOT / "THIRD-PARTY-NOTICES.md"

OFFICIAL_VERSION = "8.0.1"
OFFICIAL_DOI = "10.5281/zenodo.8409685"
OFFICIAL_ARCHIVE_NAME = "ScientificColourMaps8.zip"
OFFICIAL_ARCHIVE_MD5 = "e63c1d2dbed7eb9c8a177ab8da37365b"
OFFICIAL_ARCHIVE_SHA256 = (
    "fe8ccf8e26d87b6703e96e4da1a6872f14a79e725c7025bc9db034898b8fc02c"
)
OFFICIAL_CITATION = (
    "Crameri, F., Shephard, G. E., & Heron, P. J. (2020). "
    "The misuse of colour in science communication. "
    "Nature Communications, 11, 5444. "
    "https://doi.org/10.1038/s41467-020-19160-7"
)
OFFICIAL_SOFTWARE_CITATION = (
    "Crameri, F. (2023). Scientific colour maps (Version 8.0.1) "
    "[Computer software]. Zenodo. https://doi.org/10.5281/zenodo.8409685"
)

LEGACY_ALIASES: dict[str, str] = {
    "rdbu_r": "vik_r",
    "rdbu": "vik_r",
    "redblue": "vik_r",
    "turbo_r": "roma",
    "turbo": "roma",
    "jet_r": "roma",
    "jet": "roma",
    "rainbow": "roma",
    "viridis": "batlow",
    "twilight_shifted": "romaO",
    "twilight": "romaO",
    "hsv": "romaO",
    "hydro": "oslo",
}

# Ordered canonical catalog of the 19 official Crameri v8.0.1 colormaps.
PRESET_SPECS: list[dict[str, Any]] = [
    # Diverging (unified negative=red/warm subsidence, neutral=0, positive=blue/cool uplift;
    # bam preserves magenta-white-green high colorblind contrast).
    {
        "id": "roma",
        "base": "roma",
        "reversed": False,
        "category": "diverging",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": ["velocity", "los_displacement", "deformation_3d"],
        "polarity": {
            "negative_color_key": "red",
            "neutral_color_key": "light_neutral",
            "positive_color_key": "blue",
        },
    },
    {
        "id": "vik_r",
        "base": "vik",
        "reversed": True,
        "category": "diverging",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": [],
        "polarity": {
            "negative_color_key": "red",
            "neutral_color_key": "white",
            "positive_color_key": "blue",
        },
    },
    {
        "id": "berlin_r",
        "base": "berlin",
        "reversed": True,
        "category": "diverging",
        "zero_anchored": True,
        "recommended_dark_mode": True,
        "default_for": [],
        "polarity": {
            "negative_color_key": "red",
            "neutral_color_key": "dark_neutral",
            "positive_color_key": "blue",
        },
    },
    {
        "id": "broc_r",
        "base": "broc",
        "reversed": True,
        "category": "diverging",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": [],
        "polarity": {
            "negative_color_key": "olive_brown",
            "neutral_color_key": "white",
            "positive_color_key": "blue",
        },
    },
    {
        "id": "cork_r",
        "base": "cork",
        "reversed": True,
        "category": "diverging",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": [],
        "polarity": {
            "negative_color_key": "green",
            "neutral_color_key": "white",
            "positive_color_key": "blue",
        },
    },
    {
        "id": "bam",
        "base": "bam",
        "reversed": False,
        "category": "diverging",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": [],
        "polarity": {
            "negative_color_key": "magenta",
            "neutral_color_key": "white",
            "positive_color_key": "green",
        },
    },
    # Sequential
    {
        "id": "batlow",
        "base": "batlow",
        "reversed": False,
        "category": "sequential",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": ["scalar", "dem_land"],
    },
    {
        "id": "batlowW",
        "base": "batlowW",
        "reversed": False,
        "category": "sequential",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": [],
    },
    {
        "id": "lajolla",
        "base": "lajolla",
        "reversed": False,
        "category": "sequential",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": ["gradient_magnitude"],
    },
    {
        "id": "bilbao",
        "base": "bilbao",
        "reversed": False,
        "category": "sequential",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": ["uncertainty"],
    },
    {
        "id": "oslo",
        "base": "oslo",
        "reversed": False,
        "category": "sequential",
        "zero_anchored": False,
        "recommended_dark_mode": True,
        "default_for": ["coherence", "hydro"],
    },
    {
        "id": "lipari",
        "base": "lipari",
        "reversed": False,
        "category": "sequential",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": [],
    },
    {
        "id": "glasgow",
        "base": "glasgow",
        "reversed": False,
        "category": "sequential",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": [],
    },
    # Cyclic
    {
        "id": "romaO",
        "base": "romaO",
        "reversed": False,
        "category": "cyclic",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": ["wrapped_phase", "aspect"],
    },
    {
        "id": "bamO",
        "base": "bamO",
        "reversed": False,
        "category": "cyclic",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": [],
    },
    {
        "id": "brocO",
        "base": "brocO",
        "reversed": False,
        "category": "cyclic",
        "zero_anchored": False,
        "recommended_dark_mode": False,
        "default_for": [],
    },
    # Multi-sequential (topo/bathymetry, zero sea-level pivot)
    {
        "id": "oleron",
        "base": "oleron",
        "reversed": False,
        "category": "multi_sequential",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": ["dem_topo_bathy"],
    },
    {
        "id": "bukavu",
        "base": "bukavu",
        "reversed": False,
        "category": "multi_sequential",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": [],
    },
    {
        "id": "fes",
        "base": "fes",
        "reversed": False,
        "category": "multi_sequential",
        "zero_anchored": True,
        "recommended_dark_mode": False,
        "default_for": [],
    },
]

REQUIRED_BASE_NAMES: list[str] = [spec["base"] for spec in PRESET_SPECS]
HEX_SHA256_RE = re.compile(r"^[0-9a-f]{64}$")
HEX_RGB_256_RE = re.compile(r"^[0-9a-f]{1536}$")


def relative_luminance(rgb: tuple[int, int, int]) -> float:
    r, g, b = (c / 255.0 for c in rgb)
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def decode_rgb_hex(rgb_hex: str) -> list[tuple[int, int, int]]:
    if not HEX_RGB_256_RE.match(rgb_hex):
        raise ValueError(f"Expected 1536 lowercase hex chars, got len={len(rgb_hex)}")
    raw = bytes.fromhex(rgb_hex)
    return [(raw[i], raw[i + 1], raw[i + 2]) for i in range(0, 768, 3)]


def parse_crameri_txt(raw_bytes: bytes, label: str) -> list[tuple[int, int, int]]:
    text = raw_bytes.decode("utf-8")
    rows: list[tuple[int, int, int]] = []
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        line = raw_line.strip()
        if not line:
            continue
        parts = line.split()
        if len(parts) != 3:
            raise ValueError(
                f"{label}:{line_no}: expected 3 RGB floats, got {len(parts)}"
            )
        vals = [float(p) for p in parts]
        for v in vals:
            if not math.isfinite(v) or v < 0.0 or v > 1.0:
                raise ValueError(
                    f"{label}:{line_no}: RGB value out of [0, 1] range: {v}"
                )
        q = tuple(int(round(min(max(v, 0.0), 1.0) * 255.0)) for v in vals)
        rows.append((q[0], q[1], q[2]))
    if len(rows) != 256:
        raise ValueError(f"{label}: expected 256 LUT rows, got {len(rows)}")
    return rows


def find_zip_member(zf: zipfile.ZipFile, base_name: str) -> str:
    candidates = [
        f"{base_name}/{base_name}.txt",
        f"ScientificColourMaps8/{base_name}/{base_name}.txt",
    ]
    names = set(zf.namelist())
    for candidate in candidates:
        if candidate in names:
            return candidate
    suffix = f"/{base_name}/{base_name}.txt"
    for member in sorted(names):
        if member.endswith(suffix):
            return member
    raise FileNotFoundError(
        f"Could not find {base_name}/{base_name}.txt inside archive"
    )


def verify_polarities(
    base_luts: dict[str, dict[str, Any]], presets: list[dict[str, Any]]
) -> None:
    preset_by_id = {p["id"]: p for p in presets}

    def effective_lut(preset_id: str) -> list[tuple[int, int, int]]:
        preset = preset_by_id[preset_id]
        lut = decode_rgb_hex(base_luts[preset["base"]]["rgb_hex"])
        return list(reversed(lut)) if preset["reversed"] else lut

    # 1. Red/warm-negative -> blue/cool-positive diverging maps.
    for pid in ("roma", "vik_r", "berlin_r", "broc_r"):
        lut = effective_lut(pid)
        r0, _g0, b0 = lut[0]
        r255, _g255, b255 = lut[255]
        if not (r0 > b0):
            raise AssertionError(
                f"{pid}: idx=0 must be warm/red-negative (R > B), got {lut[0]}"
            )
        if not (b255 > r255):
            raise AssertionError(
                f"{pid}: idx=255 must be cool/blue-positive (B > R), got {lut[255]}"
            )

    # 2. cork_r: green-negative -> light neutral -> blue-positive.
    cork_lut = effective_lut("cork_r")
    if not (cork_lut[0][1] > cork_lut[0][2]):
        raise AssertionError(
            f"cork_r: idx=0 must be green-negative (G > B), got {cork_lut[0]}"
        )
    if not (cork_lut[255][2] > cork_lut[255][1] and cork_lut[255][2] > cork_lut[255][0]):
        raise AssertionError(
            f"cork_r: idx=255 must be blue-positive (B > G, B > R), got {cork_lut[255]}"
        )

    # 3. bam: magenta-negative -> white neutral -> green-positive.
    bam_lut = effective_lut("bam")
    if not (bam_lut[0][0] > bam_lut[0][1] and bam_lut[0][2] > bam_lut[0][1]):
        raise AssertionError(
            f"bam: idx=0 must be magenta-negative (R > G and B > G), got {bam_lut[0]}"
        )
    if not (bam_lut[255][1] > bam_lut[255][0] and bam_lut[255][1] > bam_lut[255][2]):
        raise AssertionError(
            f"bam: idx=255 must be green-positive (G > R and G > B), got {bam_lut[255]}"
        )

    # 4. Diverging center luminance checks (dark vs light neutral).
    berlin_lut = effective_lut("berlin_r")
    for idx in (127, 128):
        lum = relative_luminance(berlin_lut[idx])
        if not (lum < 0.15):
            raise AssertionError(
                f"berlin_r: idx={idx} must be dark neutral (L < 0.15), got L={lum:.4f}"
            )
    for pid in ("roma", "vik_r", "broc_r", "cork_r", "bam"):
        lut = effective_lut(pid)
        for idx in (127, 128):
            lum = relative_luminance(lut[idx])
            if not (lum > 0.75):
                raise AssertionError(
                    f"{pid}: idx={idx} must be light neutral (L > 0.75), got L={lum:.4f}"
                )

    # 5. Cyclic endpoint continuity.
    for pid in ("romaO", "bamO", "brocO"):
        lut = effective_lut(pid)
        dist = math.dist(lut[0], lut[255])
        if not (dist < 12.0):
            raise AssertionError(
                f"{pid}: cyclic endpoints must be seamless (dist < 12), got {dist:.2f}"
            )


def build_from_source(source_path: Path, out_path: Path) -> None:
    if not source_path.exists():
        raise FileNotFoundError(f"Source path not found: {source_path}")

    base_luts: dict[str, dict[str, Any]] = {}
    category_by_base = {spec["base"]: spec["category"] for spec in PRESET_SPECS}

    if source_path.is_file() and source_path.suffix.lower() == ".zip":
        archive_bytes = source_path.read_bytes()
        archive_md5 = hashlib.md5(archive_bytes).hexdigest()
        archive_sha256 = hashlib.sha256(archive_bytes).hexdigest()
        if archive_md5 != OFFICIAL_ARCHIVE_MD5:
            raise ValueError(
                f"Archive MD5 mismatch: expected {OFFICIAL_ARCHIVE_MD5}, got {archive_md5}"
            )
        if archive_sha256 != OFFICIAL_ARCHIVE_SHA256:
            raise ValueError(
                f"Archive SHA-256 mismatch: expected {OFFICIAL_ARCHIVE_SHA256}, got {archive_sha256}"
            )
        with zipfile.ZipFile(source_path, "r") as zf:
            for base_name in REQUIRED_BASE_NAMES:
                member = find_zip_member(zf, base_name)
                raw = zf.read(member)
                txt_sha256 = hashlib.sha256(raw).hexdigest()
                rows = parse_crameri_txt(raw, member)
                rgb_hex = "".join(f"{r:02x}{g:02x}{b:02x}" for r, g, b in rows)
                base_luts[base_name] = {
                    "source_txt_path": member,
                    "source_txt_sha256": txt_sha256,
                    "category": category_by_base[base_name],
                    "samples": 256,
                    "rgb_hex": rgb_hex,
                }
    elif source_path.is_dir():
        archive_sha256 = OFFICIAL_ARCHIVE_SHA256
        for base_name in REQUIRED_BASE_NAMES:
            txt_path = source_path / base_name / f"{base_name}.txt"
            if not txt_path.exists():
                raise FileNotFoundError(f"Missing LUT file: {txt_path}")
            raw = txt_path.read_bytes()
            txt_sha256 = hashlib.sha256(raw).hexdigest()
            rows = parse_crameri_txt(raw, f"{base_name}/{base_name}.txt")
            rgb_hex = "".join(f"{r:02x}{g:02x}{b:02x}" for r, g, b in rows)
            base_luts[base_name] = {
                "source_txt_path": f"{base_name}/{base_name}.txt",
                "source_txt_sha256": txt_sha256,
                "category": category_by_base[base_name],
                "samples": 256,
                "rgb_hex": rgb_hex,
            }
    else:
        raise ValueError("Source must be ScientificColourMaps8.zip or an extracted directory")

    verify_polarities(base_luts, PRESET_SPECS)

    payload: dict[str, Any] = {
        "schema_version": "eostage.colormaps.v1",
        "source": {
            "name": "Fabio Crameri Scientific Colour Maps",
            "version": OFFICIAL_VERSION,
            "doi": OFFICIAL_DOI,
            "license": "MIT",
            "citation": OFFICIAL_CITATION,
            "software_citation": OFFICIAL_SOFTWARE_CITATION,
            "archive_filename": OFFICIAL_ARCHIVE_NAME,
            "archive_md5": OFFICIAL_ARCHIVE_MD5,
            "archive_sha256": archive_sha256,
        },
        "legacy_aliases": LEGACY_ALIASES,
        "base_luts": base_luts,
        "presets": PRESET_SPECS,
    }

    out_path.parent.mkdir(parents=True, exist_ok=True)
    rendered = json.dumps(payload, indent=2, ensure_ascii=True) + "\n"
    out_path.write_text(rendered, encoding="utf-8")
    print(
        f"Wrote {out_path.relative_to(REPO_ROOT)} "
        f"({len(base_luts)} base LUTs, {len(PRESET_SPECS)} presets, {len(rendered)} bytes)"
    )


def check_ssot(out_path: Path) -> None:
    if not out_path.exists():
        raise FileNotFoundError(f"SSOT file missing: {out_path}")

    data = json.loads(out_path.read_text(encoding="utf-8"))
    if data.get("schema_version") != "eostage.colormaps.v1":
        raise AssertionError(f"Unexpected schema_version: {data.get('schema_version')}")

    source = data.get("source", {})
    if source.get("version") != OFFICIAL_VERSION:
        raise AssertionError(f"Expected version {OFFICIAL_VERSION}, got {source.get('version')}")
    if source.get("doi") != OFFICIAL_DOI:
        raise AssertionError(f"Expected DOI {OFFICIAL_DOI}, got {source.get('doi')}")
    if source.get("license") != "MIT":
        raise AssertionError(f"Expected MIT license, got {source.get('license')}")
    if source.get("archive_sha256") != OFFICIAL_ARCHIVE_SHA256:
        raise AssertionError("archive_sha256 mismatch in SSOT metadata")
    if "Nature Communications, 11, 5444" not in source.get("citation", ""):
        raise AssertionError("Standard Crameri et al. (2020) citation missing in SSOT metadata")

    base_luts = data.get("base_luts", {})
    missing_bases = [name for name in REQUIRED_BASE_NAMES if name not in base_luts]
    if missing_bases:
        raise AssertionError(f"Missing base LUTs: {missing_bases}")

    for name in REQUIRED_BASE_NAMES:
        entry = base_luts[name]
        if entry.get("samples") != 256:
            raise AssertionError(f"{name}: samples must be 256")
        if not HEX_SHA256_RE.match(entry.get("source_txt_sha256", "")):
            raise AssertionError(f"{name}: invalid source_txt_sha256")
        decode_rgb_hex(entry.get("rgb_hex", ""))

    presets = data.get("presets", [])
    preset_ids = [p["id"] for p in presets]
    expected_ids = [p["id"] for p in PRESET_SPECS]
    if preset_ids != expected_ids:
        raise AssertionError(f"Preset list mismatch: {preset_ids} != {expected_ids}")

    # Verify deterministic `_r` naming matches `reversed` flag.
    for preset in presets:
        is_r_suffix = preset["id"].endswith("_r")
        if bool(preset["reversed"]) != is_r_suffix:
            raise AssertionError(
                f"Preset {preset['id']}: reversed={preset['reversed']} does not match _r suffix"
            )
        expected_base = preset["id"][:-2] if is_r_suffix else preset["id"]
        if preset["base"] != expected_base:
            raise AssertionError(
                f"Preset {preset['id']}: base={preset['base']} != {expected_base}"
            )

    # Verify legacy aliases resolve to valid preset IDs.
    aliases = data.get("legacy_aliases", {})
    for alias, target in LEGACY_ALIASES.items():
        if aliases.get(alias) != target:
            raise AssertionError(f"Legacy alias {alias} expected {target}, got {aliases.get(alias)}")
        if target not in preset_ids:
            raise AssertionError(f"Legacy alias {alias} target {target} not in presets")

    verify_polarities(base_luts, presets)

    # Verify THIRD-PARTY-NOTICES.md attribution.
    if not THIRD_PARTY_NOTICES.exists():
        raise FileNotFoundError(f"Missing {THIRD_PARTY_NOTICES}")
    notices = THIRD_PARTY_NOTICES.read_text(encoding="utf-8")
    for token in (
        "Scientific Colour Maps",
        OFFICIAL_VERSION,
        OFFICIAL_DOI,
        "Crameri, F., Shephard, G. E., & Heron, P. J. (2020)",
        "MIT",
    ):
        if token not in notices:
            raise AssertionError(
                f"THIRD-PARTY-NOTICES.md missing required attribution token: {token!r}"
            )

    print(
        f"OK: {out_path.relative_to(REPO_ROOT)} verified "
        f"({len(base_luts)} base LUTs, {len(presets)} presets, polarities & notices OK)"
    )


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Build or verify Crameri Scientific Colour Maps v8.0.1 SSOT JSON."
    )
    parser.add_argument(
        "--source",
        type=Path,
        default=None,
        help="Path to official ScientificColourMaps8.zip or extracted directory.",
    )
    parser.add_argument(
        "--out",
        type=Path,
        default=DEFAULT_OUT,
        help="Output SSOT JSON path (default: contracts/colormaps/crameri-v8.0.1.json).",
    )
    parser.add_argument(
        "--check",
        action="store_true",
        help="Run offline CI integrity, polarity, and attribution checks.",
    )
    args = parser.parse_args()

    out_path = args.out if args.out.is_absolute() else (REPO_ROOT / args.out)
    if args.source is not None:
        build_from_source(args.source, out_path)
    if args.check or args.source is None:
        check_ssot(out_path)
    return 0


if __name__ == "__main__":
    sys.exit(main())
