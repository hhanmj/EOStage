#!/usr/bin/env python3
"""EOStage managed geo-Python worker guardrail runtime (stdlib-only core).

Provides deterministic offline environment validation, Zone-R / Zone-W / Zone-F
path confinement, atomic file writers, pre-write CRS / grid / numeric health /
physical unit invariant checks, and atomic SHA-256 lineage sidecar emission
(`eostage.worker-lineage-sidecar.v1`).

Zero mandatory third-party imports so pure-stdlib scripts always run cleanly.
"""

from __future__ import annotations

import contextlib
import datetime
import hashlib
import json
import math
import os
import platform
import random
import re
import sys
from pathlib import Path
from typing import Any, Iterator, Sequence

SCHEMA_VERSION = "eostage.worker-lineage-sidecar.v1"
SIDECAR_FILENAME = ".eostage_lineage_sidecar.json"
MAX_SIDECAR_BYTES = 512 * 1024

DEFAULT_RANDOM_SEED = 42
MIN_CHUNK_MB = 16
MAX_CHUNK_MB = 128

_REMOTE_SCHEMES = (
    "http://",
    "https://",
    "ftp://",
    "s3://",
    "gs://",
    "az://",
    "file://",
    "ssh://",
)

_VSI_MARKERS = (
    "/vsicurl",
    "/vsis3",
    "/vsigs",
    "/vsiaz",
    "/vsihdfs",
    "/vsizip",
    "/vsioss",
    "/vsitar",
)

_GEOGRAPHIC_EPSG_CODES = frozenset(
    {
        "EPSG:4326",
        "EPSG:4269",
        "EPSG:4490",
        "EPSG:4979",
        "EPSG:4258",
        "EPSG:4322",
        "OGC:CRS84",
        "CRS84",
    }
)

_CATEGORICAL_FORBIDDEN_RESAMPLING = frozenset(
    {
        "bilinear",
        "cubic",
        "cubic_spline",
        "cubicspline",
        "lanczos",
        "average",
        "mean",
        "gauss",
    }
)

_CANONICAL_MASK_TOKENS = frozenset(
    {
        "mask",
        "qa",
        "qc",
        "bqa",
        "scl",
        "class",
        "classes",
        "classification",
        "landcover",
        "worldcover",
        "label",
        "labels",
        "binary",
    }
)

_DISCRETE_MASK_DTYPES = frozenset(
    {
        "bool",
        "boolean",
        "uint8",
        "int8",
        "uint16",
        "int16",
        "uint32",
        "int32",
        "byte",
    }
)

_PHYSICAL_DOMAIN_BOUNDS: dict[str, tuple[float, float]] = {
    "surface_reflectance": (-0.2, 1.6),
    "ndvi": (-1.0, 1.0),
    "ndwi": (-1.0, 1.0),
    "nbr": (-1.0, 1.0),
    "coherence": (0.0, 1.0),
    "opgd_q": (0.0, 1.0),
}

_TMP_COUNTER = 0


class GeoGuardrailError(RuntimeError):
    """Base exception for EOStage worker guardrail violations."""


class OfflineContractViolation(GeoGuardrailError):
    """Raised when network settings or remote/VSI paths violate the offline contract."""


class ZoneViolationError(GeoGuardrailError):
    """Raised when a path escapes Zone-R/Zone-W or touches forbidden Zone-F."""


class InvariantViolationError(GeoGuardrailError):
    """Raised when pre-write CRS, grid, numeric health, or unit invariants fail."""


def configure_utf8_io() -> None:
    """Reconfigure stdout/stderr to UTF-8 with replacement for Windows CP1252 safety."""
    for stream in (sys.stdout, sys.stderr):
        reconfig = getattr(stream, "reconfigure", None)
        if callable(reconfig):
            try:
                reconfig(encoding="utf-8", errors="replace")
            except (OSError, ValueError):
                pass


_WINDOWS_RESERVED_STEMS = frozenset(
    {
        "CON",
        "PRN",
        "AUX",
        "NUL",
        "CONIN$",
        "CONOUT$",
        "CLOCK$",
        "COM1",
        "COM2",
        "COM3",
        "COM4",
        "COM5",
        "COM6",
        "COM7",
        "COM8",
        "COM9",
        "COM\u00b9",
        "COM\u00b2",
        "COM\u00b3",
        "LPT1",
        "LPT2",
        "LPT3",
        "LPT4",
        "LPT5",
        "LPT6",
        "LPT7",
        "LPT8",
        "LPT9",
        "LPT\u00b9",
        "LPT\u00b2",
        "LPT\u00b3",
    }
)

_FORBIDDEN_ZONE_F_SEGMENTS = frozenset({".eostage", ".runs", ".git"})


def is_windows_reserved_device_stem(segment: str) -> bool:
    """Return True if a path segment's stem matches a Windows reserved device name."""
    if not segment:
        return False
    stem = segment.split(".", 1)[0].rstrip(" ").upper()
    return stem in _WINDOWS_RESERVED_STEMS


def _split_cross_platform_segments(raw: str) -> list[str]:
    return [seg for seg in re.split(r"[/\\]+", raw) if seg]


def validate_path_components(path_or_str: str | Path, *, allow_parent_dotdot: bool = False) -> None:
    """Validate path components cross-platform against traversal, ADS colons, and Windows device names."""
    raw = str(path_or_str)
    segments = _split_cross_platform_segments(raw)
    for idx, seg in enumerate(segments):
        if seg == "..":
            if not allow_parent_dotdot:
                raise ZoneViolationError("Path traversal ('..') is forbidden")
            continue
        if seg == ".":
            continue
        # Allow Windows drive letter (e.g., C:) only as leading segment
        if idx == 0 and len(seg) == 2 and seg[0].isalpha() and seg[1] == ":":
            continue
        if ":" in seg:
            raise ZoneViolationError(f"NTFS Alternate Data Stream or colon is forbidden in segment: {seg!r}")
        if seg.endswith((".", " ")):
            raise ZoneViolationError(f"Trailing dot or space is forbidden in path segment: {seg!r}")
        if is_windows_reserved_device_stem(seg):
            raise ZoneViolationError(f"Windows reserved device name is forbidden in path segment: {seg!r}")


def validate_bare_filename(name: str) -> str:
    """Validate a bare filename or stem (no path separators, traversal, ADS, or reserved names)."""
    if not isinstance(name, str) or not name.strip():
        raise ZoneViolationError("Filename must not be empty")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in name):
        raise OfflineContractViolation("Filename contains control characters")
    if "/" in name or "\\" in name or name in {".", ".."}:
        raise ZoneViolationError(f"Expected a bare filename without path separators: {name!r}")
    validate_path_components(name, allow_parent_dotdot=False)
    return name


def reject_remote_or_vsi_path(path_or_uri: str | Path) -> None:
    """Reject GDAL /vsi* paths, remote URLs, UNC/Win32 device paths, and control characters fail-closed."""
    raw = str(path_or_uri)
    if not raw.strip():
        raise ZoneViolationError("Path must not be empty")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in raw):
        raise OfflineContractViolation("Path contains control characters")
    stripped = raw.strip()
    lower = stripped.lower()
    if (
        stripped.startswith(("\\\\", "//", "\\??\\", "/??/"))
        or lower.startswith(("\\\\?\\", "\\\\.\\", "//?/", "//./"))
    ):
        raise OfflineContractViolation(
            f"UNC or Win32 device path is forbidden in offline worker: {raw!r}"
        )
    if lower.startswith("/vsi") or any(marker in lower for marker in _VSI_MARKERS):
        raise OfflineContractViolation(
            f"GDAL /vsi* virtual filesystem path is forbidden in offline worker: {raw!r}"
        )
    for scheme in _REMOTE_SCHEMES:
        if scheme in lower:
            raise OfflineContractViolation(
                f"Remote or URI scheme '{scheme}' is forbidden in offline worker: {raw!r}"
            )


def assert_offline_environment() -> dict[str, str]:
    """Verify deterministic offline environment variables and enforce safe defaults."""
    proj_net = os.environ.get("PROJ_NETWORK", "").strip().upper()
    if proj_net in {"ON", "1", "TRUE", "YES"}:
        raise OfflineContractViolation(
            "PHY-VDATUM-003: PROJ_NETWORK must be OFF for deterministic offline execution"
        )

    vsi_curl = os.environ.get("CPL_VSIL_CURL_ALLOWED_EXTENSIONS", "").strip().upper()
    if vsi_curl and vsi_curl != "NONE":
        raise OfflineContractViolation(
            f"CPL_VSIL_CURL_ALLOWED_EXTENSIONS must be NONE, got {vsi_curl!r}"
        )

    defaults = {
        "PROJ_NETWORK": "OFF",
        "CPL_VSIL_CURL_ALLOWED_EXTENSIONS": "NONE",
        "GDAL_DISABLE_READDIR_ON_OPEN": "EMPTY_DIR",
        "GDAL_HTTP_TIMEOUT": "1",
        "NO_PROXY": "*",
        "no_proxy": "*",
    }
    for key, val in defaults.items():
        if not os.environ.get(key):
            os.environ[key] = val

    return {key: os.environ[key] for key in defaults}


def init_determinism(seed: int | None = None, *, max_threads: int | None = None) -> int:
    """Pin RNG seeds and BLAS/OpenMP thread counts for reproducible execution."""
    if seed is None:
        raw_seed = os.environ.get("EOSTAGE_RANDOM_SEED", "").strip()
        if raw_seed:
            try:
                seed = int(raw_seed)
            except ValueError as exc:
                raise GeoGuardrailError(
                    f"Invalid EOSTAGE_RANDOM_SEED value: {raw_seed!r}"
                ) from exc
        else:
            seed = DEFAULT_RANDOM_SEED

    random.seed(seed)

    if max_threads is None:
        raw_threads = os.environ.get("EOSTAGE_MAX_THREADS", "").strip()
        if raw_threads:
            try:
                max_threads = max(1, int(raw_threads))
            except ValueError as exc:
                raise GeoGuardrailError(
                    f"Invalid EOSTAGE_MAX_THREADS value: {raw_threads!r}"
                ) from exc
        else:
            max_threads = min(4, max(1, os.cpu_count() or 1))
    else:
        max_threads = max(1, int(max_threads))

    thread_str = str(max_threads)
    for var in (
        "OPENBLAS_NUM_THREADS",
        "OMP_NUM_THREADS",
        "MKL_NUM_THREADS",
        "NUMEXPR_NUM_THREADS",
    ):
        os.environ[var] = thread_str

    if not os.environ.get("PYTHONHASHSEED"):
        os.environ["PYTHONHASHSEED"] = "0"

    try:
        import numpy as np  # type: ignore[import-not-found]

        np.random.seed(seed % (2**32))
    except ImportError:
        pass

    return seed


def recommended_chunk_bytes(default_mb: int = 64) -> int:
    """Return memory-safe chunk size in bytes (<= 10% of EOSTAGE_MAX_MEMORY_MB, clamped 16-128 MiB)."""
    raw_mem = os.environ.get("EOSTAGE_MAX_MEMORY_MB", "").strip()
    if raw_mem:
        try:
            mem_mb = float(raw_mem)
            if math.isfinite(mem_mb) and mem_mb > 0.0:
                target_mb = max(MIN_CHUNK_MB, min(MAX_CHUNK_MB, int(math.floor(mem_mb * 0.10))))
                return target_mb * 1024 * 1024
        except ValueError:
            pass
    clamped_mb = max(MIN_CHUNK_MB, min(MAX_CHUNK_MB, int(default_mb)))
    return clamped_mb * 1024 * 1024


def _is_relative_to(path: Path, root: Path) -> bool:
    try:
        path.relative_to(root)
        return True
    except ValueError:
        return False


def _has_forbidden_zone_f_segment(path: Path | str) -> bool:
    raw_str = str(path)
    for seg in _split_cross_platform_segments(raw_str):
        if seg.lower() in _FORBIDDEN_ZONE_F_SEGMENTS:
            return True
    if isinstance(path, Path):
        for part in path.parts:
            if part.lower() in _FORBIDDEN_ZONE_F_SEGMENTS:
                return True
    return False


def _parse_env_json(env_key: str, expected_type: type) -> Any:
    raw = os.environ.get(env_key, "").strip()
    if not raw:
        return expected_type()
    try:
        parsed = json.loads(raw)
    except json.JSONDecodeError as exc:
        raise ZoneViolationError(f"Malformed JSON in {env_key}: {exc}") from exc
    if not isinstance(parsed, expected_type):
        raise ZoneViolationError(
            f"{env_key} must decode to {expected_type.__name__}, got {type(parsed).__name__}"
        )
    return parsed


def _get_forbidden_roots() -> list[Path]:
    raw_list = _parse_env_json("EOSTAGE_FORBIDDEN_PATHS_JSON", list)
    roots: list[Path] = []
    for item in raw_list:
        if isinstance(item, str) and item.strip():
            roots.append(Path(item).expanduser().resolve(strict=False))
    return roots


def _get_zone_w_root_pair() -> tuple[Path, Path]:
    raw = (
        os.environ.get("EOSTAGE_OUTPUTS_DIR", "").strip()
        or os.environ.get("EOSTAGE_WORKSPACE_SCRATCH", "").strip()
    )
    if not raw:
        raise ZoneViolationError(
            "Zone-W root not configured: set EOSTAGE_OUTPUTS_DIR or EOSTAGE_WORKSPACE_SCRATCH"
        )
    root = Path(raw).expanduser()
    if root.is_symlink():
        raise ZoneViolationError(f"Zone-W root must not be a symlink: {root}")
    return root, root.resolve(strict=False)


def _get_zone_w_root() -> Path:
    return _get_zone_w_root_pair()[1]


def _get_scratch_root_pair() -> tuple[Path, Path] | None:
    raw = os.environ.get("EOSTAGE_WORKSPACE_SCRATCH", "").strip()
    if not raw:
        return None
    root = Path(raw).expanduser()
    if root.is_symlink():
        raise ZoneViolationError(f"Zone-W scratch root must not be a symlink: {root}")
    return root, root.resolve(strict=False)


def _get_scratch_root() -> Path | None:
    pair = _get_scratch_root_pair()
    return pair[1] if pair is not None else None


def _get_mounts_map() -> dict[str, Path]:
    raw_map = _parse_env_json("EOSTAGE_MOUNTS_JSON", dict)
    mounts: dict[str, Path] = {}
    for alias, target in raw_map.items():
        if isinstance(alias, str) and isinstance(target, str) and alias.strip() and target.strip():
            mounts[alias.strip()] = Path(target).expanduser().resolve(strict=False)
    return mounts


def _get_zone_r_roots() -> tuple[dict[str, Path], list[Path]]:
    mounts = _get_mounts_map()
    roots: list[Path] = list(mounts.values())
    allowed_raw = _parse_env_json("EOSTAGE_ALLOWED_READ_ROOTS_JSON", list)
    for item in allowed_raw:
        if isinstance(item, str) and item.strip():
            roots.append(Path(item).expanduser().resolve(strict=False))
    for env_key in ("EOSTAGE_WORKSPACE_SCRATCH", "EOSTAGE_OUTPUTS_DIR"):
        val = os.environ.get(env_key, "").strip()
        if val:
            roots.append(Path(val).expanduser().resolve(strict=False))
    # Deduplicate while preserving order
    unique_roots: list[Path] = []
    seen: set[Path] = set()
    for r in roots:
        if r not in seen:
            seen.add(r)
            unique_roots.append(r)
    return mounts, unique_roots


def _check_not_forbidden(candidate: Path, raw_candidate: Path | None = None) -> None:
    if _has_forbidden_zone_f_segment(candidate):
        raise ZoneViolationError(f"Zone-F path access is forbidden: {candidate.name}")
    if raw_candidate is not None and _has_forbidden_zone_f_segment(raw_candidate):
        raise ZoneViolationError(f"Zone-F path access is forbidden: {raw_candidate.name}")
    for forbidden in _get_forbidden_roots():
        if _is_relative_to(candidate, forbidden):
            raise ZoneViolationError("Target path is inside a forbidden Zone-F root")


def _check_no_symlink_in_subpath(root: Path, target: Path) -> None:
    """Verify neither target nor any intermediate segment below root is a symlink."""
    rel = target.relative_to(root)
    cur = root
    if cur.is_symlink():
        raise ZoneViolationError("Zone-W root must not be a symlink")
    for part in rel.parts:
        cur = cur / part
        if cur.is_symlink():
            raise ZoneViolationError(f"Symlink is forbidden inside Zone-W: {part!r}")


def _is_os_root_symlink(path: Path) -> bool:
    """Return True only for well-known macOS OS-level root aliases (/var, /tmp, /etc)."""
    return sys.platform == "darwin" and str(path) in {"/var", "/tmp", "/etc"}


def _match_absolute_to_writable_root(
    raw_path: Path, root_pairs: Sequence[tuple[Path, Path]]
) -> tuple[Path, Path] | None:
    """Match an absolute path to a writable root without resolving the relative tail."""
    for raw_root, resolved_root in root_pairs:
        if _is_relative_to(raw_path, resolved_root):
            return resolved_root, raw_path.relative_to(resolved_root)
        if _is_relative_to(raw_path, raw_root):
            return resolved_root, raw_path.relative_to(raw_root)

    # Handle OS root aliases (e.g. /var/folders/... vs /private/var/folders/...) by resolving
    # ONLY candidate ancestor prefixes, never the relative tail inside Zone-W.
    resolved_map = {resolved_root: resolved_root for _, resolved_root in root_pairs}
    for anc in (raw_path, *raw_path.parents):
        if anc.is_symlink() and not _is_os_root_symlink(anc):
            continue
        anc_resolved = anc.resolve(strict=False)
        if anc_resolved in resolved_map:
            return anc_resolved, raw_path.relative_to(anc)
    return None


def resolve_zone_r_input(path_or_alias: str | Path) -> Path:
    """Resolve and validate a read-only Zone-R input path, rejecting symlink escapes and Zone-F."""
    reject_remote_or_vsi_path(path_or_alias)
    validate_path_components(path_or_alias, allow_parent_dotdot=True)
    mounts, allowed_roots = _get_zone_r_roots()
    if not allowed_roots:
        raise ZoneViolationError(
            "No Zone-R read roots configured (set EOSTAGE_MOUNTS_JSON or EOSTAGE_ALLOWED_READ_ROOTS_JSON)"
        )

    raw_str = str(path_or_alias).strip()
    candidate: Path | None = None

    # Expand mount alias syntax: "alias" or "alias/subpath"
    normalized_slash = raw_str.replace("\\", "/")
    for alias, mount_root in mounts.items():
        if normalized_slash == alias:
            candidate = mount_root
            break
        prefix = f"{alias}/"
        if normalized_slash.startswith(prefix):
            rel_sub = normalized_slash[len(prefix) :]
            candidate = mount_root / rel_sub
            break

    if candidate is None:
        candidate = Path(raw_str).expanduser()

    # Check Zone-F and allowed-root containment BEFORE checking existence so outside
    # paths never leak file existence via differing error messages.
    pre_resolved = candidate.resolve(strict=False)
    _check_not_forbidden(pre_resolved, raw_candidate=candidate)
    if not any(_is_relative_to(pre_resolved, root) for root in allowed_roots):
        raise ZoneViolationError(
            "Path escapes allowed Zone-R read roots (symlink escape or unauthorized directory)"
        )

    try:
        resolved = candidate.resolve(strict=True)
    except FileNotFoundError as exc:
        raise ZoneViolationError(f"Zone-R input does not exist: {candidate.name}") from exc

    _check_not_forbidden(resolved, raw_candidate=candidate)

    if not any(_is_relative_to(resolved, root) for root in allowed_roots):
        raise ZoneViolationError(
            "Path escapes allowed Zone-R read roots (symlink escape or unauthorized directory)"
        )

    return resolved


def resolve_zone_w_output(rel_path: str | Path) -> Path:
    """Resolve and confine an output path strictly inside Zone-W, rejecting symlinks and Zone-R/Zone-F."""
    reject_remote_or_vsi_path(rel_path)
    validate_path_components(rel_path, allow_parent_dotdot=False)
    zone_w_raw, zone_w_root = _get_zone_w_root_pair()
    root_pairs: list[tuple[Path, Path]] = [(zone_w_raw, zone_w_root)]
    scratch_pair = _get_scratch_root_pair()
    if scratch_pair is not None and scratch_pair[1] != zone_w_root:
        root_pairs.append(scratch_pair)

    raw_str = str(rel_path).strip()
    raw_path = Path(raw_str)
    if ".." in raw_path.parts or ".." in _split_cross_platform_segments(raw_str):
        raise ZoneViolationError("Path traversal ('..') is forbidden in Zone-W outputs")

    if raw_path.is_absolute():
        matched = _match_absolute_to_writable_root(raw_path, root_pairs)
        if matched is None:
            raise ZoneViolationError("Output path is outside Zone-W writable workspace")
        matching_root, rel_tail = matched
        candidate = matching_root / rel_tail
    else:
        matching_root = zone_w_root
        candidate = zone_w_root / raw_path

    _check_no_symlink_in_subpath(matching_root, candidate)
    resolved = candidate.resolve(strict=False)

    if not _is_relative_to(resolved, matching_root):
        raise ZoneViolationError("Resolved output path escapes Zone-W writable root")

    _check_not_forbidden(resolved, raw_candidate=raw_path)

    # Explicitly reject writing into any read-only Zone-R mount
    for mount_root in _get_mounts_map().values():
        if _is_relative_to(resolved, mount_root):
            raise ZoneViolationError("Write into read-only Zone-R mount is forbidden")

    resolved.parent.mkdir(parents=True, exist_ok=True)
    return resolved


def atomic_write_bytes(target: Path | str, data: bytes) -> Path:
    """Atomically write bytes to target (fsync + os.replace), enforcing Zone-W when configured."""
    global _TMP_COUNTER
    if os.environ.get("EOSTAGE_OUTPUTS_DIR") or os.environ.get("EOSTAGE_WORKSPACE_SCRATCH"):
        resolved = resolve_zone_w_output(target)
    else:
        raw_target = Path(target)
        reject_remote_or_vsi_path(raw_target)
        validate_path_components(raw_target, allow_parent_dotdot=False)
        if ".." in raw_target.parts or ".." in _split_cross_platform_segments(str(target)):
            raise ZoneViolationError("Path traversal ('..') is forbidden")
        # Reject symlink on target or any non-OS-root parent segment
        for seg_path in (raw_target, *raw_target.parents):
            if seg_path == Path(seg_path.anchor) or _is_os_root_symlink(seg_path):
                continue
            if seg_path.is_symlink():
                raise ZoneViolationError("Refusing to write through a symlink")
        resolved = raw_target.resolve(strict=False)
        _check_not_forbidden(resolved, raw_candidate=raw_target)
        resolved.parent.mkdir(parents=True, exist_ok=True)

    _TMP_COUNTER += 1
    tmp_path = resolved.parent / f".{resolved.name}.tmp.{os.getpid()}.{_TMP_COUNTER}"
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL
    if hasattr(os, "O_BINARY"):
        flags |= os.O_BINARY
    fd = os.open(str(tmp_path), flags, 0o600)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp_path, resolved)
    except Exception:
        try:
            tmp_path.unlink(missing_ok=True)
        except OSError:
            pass
        raise
    return resolved


def atomic_write_json(target: Path | str, payload: dict[str, Any], *, indent: int = 2) -> Path:
    """Atomically write deterministic UTF-8 JSON with allow_nan=False and sort_keys=True."""
    text = json.dumps(payload, indent=indent, sort_keys=True, allow_nan=False) + "\n"
    return atomic_write_bytes(target, text.encode("utf-8"))


def recommend_metric_epsg(lon: float, lat: float, span_deg: float = 0.0) -> str:
    """Recommend a metric projected EPSG code matching physics_guard.rs conventions."""
    if not (math.isfinite(lon) and math.isfinite(lat) and math.isfinite(span_deg)):
        raise InvariantViolationError("lon, lat, and span_deg must be finite numbers")
    if not (-180.0 <= lon <= 180.0 and -90.0 <= lat <= 90.0):
        raise InvariantViolationError(f"Coordinates out of WGS84 bounds: lon={lon}, lat={lat}")
    if lat >= 70.0:
        return "EPSG:3413"
    if lat <= -70.0:
        return "EPSG:3031"
    if span_deg > 6.0:
        return "EPSG:6933"
    zone = min(60, max(1, int(math.floor((lon + 180.0) / 6.0)) + 1))
    prefix = "326" if lat >= 0.0 else "327"
    return f"EPSG:{prefix}{zone:02d}"


def _normalize_crs_string(crs: Any) -> str:
    if crs is None:
        return ""
    to_string = getattr(crs, "to_string", None)
    if callable(to_string):
        val = str(to_string()).strip()
        if val:
            return val
    return str(crs).strip()


def _is_geographic_crs(crs: Any, crs_str: str) -> bool:
    is_geo_attr = getattr(crs, "is_geographic", None)
    if isinstance(is_geo_attr, bool):
        return is_geo_attr
    upper = crs_str.upper().strip()
    if upper in _GEOGRAPHIC_EPSG_CODES:
        return True
    if ("GEOGCS[" in upper or "GEOGCRS[" in upper) and not (
        "PROJCS[" in upper or "PROJCRS[" in upper
    ):
        return True
    return False


def verify_crs_before_write(crs: Any, *, require_projected: bool = False) -> str:
    """Verify CRS presence (PHY-CRS-003) and optional projected-CRS requirement (PHY-CRS-001)."""
    crs_str = _normalize_crs_string(crs)
    if not crs_str:
        raise InvariantViolationError("PHY-CRS-003: CRS is missing or empty before write")
    if require_projected and _is_geographic_crs(crs, crs_str):
        raise InvariantViolationError(
            f"PHY-CRS-001: Metric operation requires a projected CRS, got geographic CRS {crs_str!r}"
        )
    return crs_str


def _normalize_affine6(transform: Sequence[Any], label: str) -> tuple[float, ...]:
    raw = tuple(transform)
    if len(raw) < 6:
        raise InvariantViolationError(
            f"PHY-CRS-004: Affine transform for {label} must have >= 6 coefficients"
        )
    coeffs = tuple(float(v) for v in raw[:6])
    if not all(math.isfinite(v) for v in coeffs):
        raise InvariantViolationError(
            f"PHY-CRS-004: Affine transform for {label} has non-finite coefficients"
        )
    return coeffs


def verify_grid_alignment(
    ref_crs: Any,
    ref_transform: Sequence[float],
    ref_shape: Sequence[int],
    other_crs: Any,
    other_transform: Sequence[float],
    other_shape: Sequence[int],
    tol: float = 1e-9,
) -> None:
    """Verify identical CRS, shape, and 6-parameter affine transform within tol (PHY-CRS-004)."""
    ref_crs_str = verify_crs_before_write(ref_crs)
    other_crs_str = verify_crs_before_write(other_crs)
    if ref_crs_str != other_crs_str:
        raise InvariantViolationError(
            f"PHY-CRS-004: CRS mismatch ({other_crs_str!r} != {ref_crs_str!r})"
        )
    if tuple(ref_shape) != tuple(other_shape):
        raise InvariantViolationError(
            f"PHY-CRS-004: Grid shape mismatch ({tuple(other_shape)} != {tuple(ref_shape)})"
        )
    ref_aff = _normalize_affine6(ref_transform, "reference")
    other_aff = _normalize_affine6(other_transform, "other")
    for idx, (a, b) in enumerate(zip(ref_aff, other_aff)):
        if abs(a - b) > tol:
            raise InvariantViolationError(
                f"PHY-CRS-004: Affine transform mismatch at coeff[{idx}]: {a} != {b} (tol={tol})"
            )


def is_expected_constant_mask_artifact(artifact_name: str, dtype: str | None = None) -> bool:
    """Mirror geo_compute.rs::is_expected_constant_mask_artifact stem semantics."""
    if not artifact_name:
        return False
    stem = Path(artifact_name).stem.lower()
    tokens = [tok for tok in re.split(r"[^a-z0-9]+", stem) if tok]
    if not tokens:
        return False
    for tok in tokens:
        if tok in _CANONICAL_MASK_TOKENS or (tok.endswith("mask") and len(tok) > 4):
            return True
    if any(tok in {"valid", "validity"} for tok in tokens):
        if len(tokens) == 1:
            return True
        if dtype is None or dtype.strip().lower() in _DISCRETE_MASK_DTYPES:
            return True
    return False


def _iter_flat_floats(values: Any) -> Iterator[float]:
    ravel = getattr(values, "ravel", None)
    if callable(ravel):
        seq = ravel().tolist()
        for item in seq:
            yield float(item)
        return
    if isinstance(values, (list, tuple)):
        for item in values:
            if isinstance(item, (list, tuple)):
                yield from _iter_flat_floats(item)
            else:
                yield float(item)
        return
    for item in values:
        yield float(item)


def verify_numeric_health(
    values: Any,
    *,
    nodata: float | None = None,
    valid_range: tuple[float, float] | None = None,
    allow_constant_mask: bool = False,
    artifact_name: str = "",
    dtype: str | None = None,
    min_valid_fraction: float = 0.05,
    warn_valid_fraction: float = 0.20,
    is_categorical: bool = False,
    resampling_method: str | None = None,
) -> dict[str, Any]:
    """Verify pre-write numeric health, strictly preserving 0.0 != nodata/NaN."""
    if is_categorical and resampling_method:
        if resampling_method.strip().lower() in _CATEGORICAL_FORBIDDEN_RESAMPLING:
            raise InvariantViolationError(
                f"PHY-CRS-005: Resampling/aggregation '{resampling_method}' is forbidden on categorical data"
            )

    total = 0
    nan_count = 0
    inf_count = 0
    nodata_count = 0
    zero_count = 0
    valid_values: list[float] = []

    nodata_is_finite = nodata is not None and math.isfinite(nodata)
    nodata_tol = (
        sys.float_info.epsilon * max(abs(nodata), 1.0) if nodata_is_finite and nodata is not None else 0.0
    )

    for v in _iter_flat_floats(values):
        total += 1
        if math.isnan(v):
            nan_count += 1
            continue
        if not math.isfinite(v):
            inf_count += 1
            continue
        if nodata_is_finite and nodata is not None and abs(v - nodata) <= nodata_tol:
            nodata_count += 1
            continue
        if v == 0.0:
            zero_count += 1
        valid_values.append(v)

    if total == 0 or not valid_values:
        raise InvariantViolationError("PHY-OPT-003: ALL_NODATA — no valid finite values present")

    valid_fraction = len(valid_values) / total
    nan_fraction = nan_count / total
    warnings: list[str] = []

    if valid_fraction < min_valid_fraction:
        raise InvariantViolationError(
            f"PHY-OPT-003: valid_fraction {valid_fraction:.4f} is below minimum {min_valid_fraction:.4f}"
        )
    if valid_fraction < warn_valid_fraction:
        warnings.append(f"LOW_VALID_FRACTION:{valid_fraction:.4f}")

    valid_values.sort()
    n_valid = len(valid_values)
    vmin = valid_values[0]
    vmax = valid_values[-1]

    def _pick(q: float) -> float:
        idx = min(n_valid - 1, max(0, int(round((n_valid - 1) * q))))
        return valid_values[idx]

    if vmin == vmax:
        constant_ok = allow_constant_mask or is_expected_constant_mask_artifact(
            artifact_name, dtype=dtype
        )
        if not constant_ok:
            raise InvariantViolationError(
                f"PHY-OPT-003: CONSTANT_ARRAY — all {n_valid} valid values equal {vmin}"
            )
        warnings.append("CONSTANT_MASK_ALLOWED")

    if valid_range is not None:
        lo, hi = valid_range
        if vmin < lo or vmax > hi:
            raise InvariantViolationError(
                f"Value range [{vmin}, {vmax}] exceeds physical bounds [{lo}, {hi}]"
            )

    mean_val = sum(valid_values) / n_valid
    return {
        "total": total,
        "valid_count": n_valid,
        "zero_count": zero_count,
        "nan_count": nan_count,
        "inf_count": inf_count,
        "nodata_count": nodata_count,
        "valid_fraction": round(valid_fraction, 6),
        "nan_fraction": round(nan_fraction, 6),
        "stats": {
            "min": vmin,
            "p2": _pick(0.02),
            "p50": _pick(0.50),
            "p98": _pick(0.98),
            "max": vmax,
            "mean": mean_val,
        },
        "warnings": warnings,
    }


def verify_physical_units(
    unit: str | None,
    *,
    quantity: str | None = None,
    values_stats: dict[str, float] | None = None,
) -> str:
    """Verify explicit physical unit tag and optional domain range bounds."""
    if unit is None or not str(unit).strip():
        raise InvariantViolationError("Physical unit metadata tag must be a non-empty string")
    clean_unit = str(unit).strip()
    if quantity is not None:
        bounds = _PHYSICAL_DOMAIN_BOUNDS.get(quantity.strip().lower())
        if bounds is not None and values_stats is not None:
            lo, hi = bounds
            vmin = values_stats.get("min")
            vmax = values_stats.get("max")
            if vmin is not None and vmin < lo:
                raise InvariantViolationError(
                    f"Physical quantity '{quantity}' min={vmin} below bound {lo}"
                )
            if vmax is not None and vmax > hi:
                raise InvariantViolationError(
                    f"Physical quantity '{quantity}' max={vmax} exceeds bound {hi}"
                )
    return clean_unit


def file_sha256(path: Path) -> str:
    """Compute SHA-256 hex digest of a file streamed in 64 KiB chunks."""
    h = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def _sanitize_rel_path(path: Path, out_dir: Path | None = None) -> str:
    """Strip machine-local absolute prefixes while preserving Zone-W subdirectory paths."""
    resolved = path.resolve(strict=False)
    candidates: list[tuple[str, Path]] = []
    # Prioritize EOSTAGE_OUTPUTS_DIR / EOSTAGE_WORKSPACE_SCRATCH so subdirectory prefixes
    # below Zone-W (e.g. 'opgd_run/opgd_results.json') are preserved for Host Slice S1.
    for env_key in ("EOSTAGE_OUTPUTS_DIR", "EOSTAGE_WORKSPACE_SCRATCH"):
        raw = os.environ.get(env_key, "").strip()
        if raw:
            candidates.append(("", Path(raw).expanduser().resolve(strict=False)))
    if out_dir is not None:
        candidates.append(("", out_dir.resolve(strict=False)))
    for alias, mount_root in sorted(_get_mounts_map().items()):
        candidates.append((f"{alias}/", mount_root))

    for prefix, root in candidates:
        if _is_relative_to(resolved, root):
            rel = resolved.relative_to(root).as_posix()
            return f"{prefix}{rel}" if rel != "." else prefix.rstrip("/") or resolved.name
    return resolved.name


class LineageRecorder:
    """Worker-stage provenance recorder writing atomic `.eostage_lineage_sidecar.json`."""

    def __init__(
        self,
        skill_id: str,
        skill_version: str,
        parameters: dict[str, Any],
        *,
        seed: int | None = None,
    ) -> None:
        self.skill_id = skill_id
        self.skill_version = skill_version
        self.parameters = dict(parameters)
        self.seed = seed
        self.inputs: list[dict[str, Any]] = []
        self.outputs: list[dict[str, Any]] = []
        self.qa_checks: list[dict[str, Any]] = []

    def record_input(
        self,
        path: Path | str,
        *,
        crs: str | None = None,
        unit: str | None = None,
        vertical_datum: str | None = None,
        nodata: float | None = None,
    ) -> None:
        p = Path(path)
        entry: dict[str, Any] = {
            "rel_path": _sanitize_rel_path(p),
            "sha256": file_sha256(p),
            "size_bytes": p.stat().st_size,
        }
        if crs is not None:
            entry["crs"] = crs
        if unit is not None:
            entry["unit"] = unit
        if vertical_datum is not None:
            entry["vertical_datum"] = vertical_datum
        if nodata is not None and math.isfinite(nodata):
            entry["nodata"] = nodata
        self.inputs.append(entry)

    def record_output(
        self,
        path: Path | str,
        *,
        role: str,
        crs: str | None = None,
        unit: str | None = None,
        health: dict[str, Any] | None = None,
        out_dir: Path | None = None,
    ) -> None:
        p = Path(path)
        entry: dict[str, Any] = {
            "rel_path": _sanitize_rel_path(p, out_dir=out_dir),
            "role": role,
            "sha256": file_sha256(p),
            "size_bytes": p.stat().st_size,
        }
        if crs is not None:
            entry["crs"] = crs
        if unit is not None:
            entry["unit"] = unit
        if health is not None:
            entry["valid_fraction"] = health.get("valid_fraction")
            entry["stats"] = health.get("stats")
        self.outputs.append(entry)

    def record_check(self, rule_id: str, status: str, detail: str) -> None:
        self.qa_checks.append(
            {
                "rule_id": str(rule_id),
                "status": str(status),
                "detail": str(detail),
            }
        )

    def to_dict(self) -> dict[str, Any]:
        return {
            "schema_version": SCHEMA_VERSION,
            "generated_at_utc": datetime.datetime.now(datetime.timezone.utc).strftime(
                "%Y-%m-%dT%H:%M:%SZ"
            ),
            "skill_id": self.skill_id,
            "skill_version": self.skill_version,
            "seed": self.seed,
            "parameters": self.parameters,
            "inputs": list(self.inputs),
            "outputs": list(self.outputs),
            "qa_checks": list(self.qa_checks),
            "runtime": {
                "python": platform.python_version(),
                "platform": platform.system(),
            },
        }

    def flush_sidecar(self, out_dir: Path | None = None) -> Path:
        if os.environ.get("EOSTAGE_OUTPUTS_DIR", "").strip():
            target = resolve_zone_w_output(SIDECAR_FILENAME)
        elif out_dir is not None:
            target = Path(out_dir) / SIDECAR_FILENAME
        else:
            target = resolve_zone_w_output(SIDECAR_FILENAME)
        payload = self.to_dict()
        encoded = (json.dumps(payload, indent=2, sort_keys=True, allow_nan=False) + "\n").encode(
            "utf-8"
        )
        if len(encoded) > MAX_SIDECAR_BYTES:
            raise GeoGuardrailError(
                f"Lineage sidecar size {len(encoded)} bytes exceeds limit {MAX_SIDECAR_BYTES}"
            )
        return atomic_write_bytes(target, encoded)


@contextlib.contextmanager
def eo_run(
    skill_id: str,
    skill_version: str,
    parameters: dict[str, Any],
    *,
    out_dir: Path | None = None,
    seed: int | None = None,
    check_offline: bool = True,
) -> Iterator[LineageRecorder]:
    """Context manager initializing guardrails and flushing lineage sidecar on clean exit."""
    configure_utf8_io()
    if check_offline:
        assert_offline_environment()
    resolved_seed = init_determinism(seed)
    recorder = LineageRecorder(
        skill_id=skill_id,
        skill_version=skill_version,
        parameters=parameters,
        seed=resolved_seed,
    )
    yield recorder
    recorder.flush_sidecar(out_dir=out_dir)
