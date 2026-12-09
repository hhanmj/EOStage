#!/usr/bin/env python3
"""Isolated optional Conda worker for lossless local burst-to-SAFE export.

The Rust host owns admission, disk checks, cancellation and pure-Rust SAFE
preflight.  This worker deliberately calls the Python API (never the upstream
CLI) with keep_files=True, partitions bursts by absolute orbit, verifies source
hashes, and leaves products in private staging for the host to inspect.
"""

from __future__ import annotations

import hashlib
import importlib
import importlib.metadata
import json
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
import traceback
import xml.etree.ElementTree as ET

RESULT_PREFIX = "EOSTAGE_JSON:"
SLC_RE = re.compile(r"^(S1[A-D])_(IW|EW)_SLC__1S[A-Z]{1,2}_\d{8}T\d{6}_\d{8}T\d{6}_(\d{6})_([0-9A-F]{4})$")
SWATH_RE = re.compile(r"^(IW|EW)[1-5]$")
POL_RE = re.compile(r"^(VV|VH|HV|HH)$")
MAX_BURST_FILES = 200_000


class WorkerError(Exception):
    def __init__(self, code: str, message: str):
        super().__init__(message)
        self.code = code


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def local_name(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def children(element: ET.Element, name: str) -> list[ET.Element]:
    return [child for child in element if local_name(child.tag) == name]


def child(element: ET.Element, name: str) -> ET.Element | None:
    return next((item for item in element if local_name(item.tag) == name), None)


def descendants(element: ET.Element, name: str) -> list[ET.Element]:
    return [item for item in element.iter() if local_name(item.tag) == name]


def text_of(element: ET.Element | None, name: str) -> str:
    node = child(element, name) if element is not None else None
    return (node.text or "").strip() if node is not None else ""


def required_int(value: str, label: str) -> int:
    try:
        return int(value)
    except (TypeError, ValueError) as exc:
        raise WorkerError("BURST_METADATA_INVALID", f"{label}缺少有效整数: {value!r}") from exc


def read_manifest(path: Path) -> tuple[dict[str, ET.Element], ET.Element]:
    try:
        root = ET.parse(path).getroot()
    except (ET.ParseError, OSError) as exc:
        raise WorkerError("BURST_METADATA_INVALID", f"无法解析 burst manifest {path}: {exc}") from exc
    objects = {
        obj.get("ID", ""): obj
        for obj in descendants(root, "metadataObject")
        if obj.get("ID")
    }
    return objects, root


def orbit_metadata(objects: dict[str, ET.Element]) -> tuple[int, str]:
    orbit_ref = objects.get("measurementOrbitReference")
    references = descendants(orbit_ref, "orbitReference") if orbit_ref is not None else []
    if orbit_ref is not None and local_name(orbit_ref.tag) == "orbitReference":
        references.insert(0, orbit_ref)
    if not references:
        raise WorkerError("BURST_METADATA_INVALID", "manifest 缺少 measurementOrbitReference")
    reference = references[0]
    starts = descendants(reference, "orbitNumber")
    if not starts:
        raise WorkerError("BURST_METADATA_INVALID", "measurementOrbitReference 缺少 orbitNumber")
    start = required_int((starts[0].text or "").strip(), "absolute orbit")
    if start <= 0 or (len(starts) > 1 and required_int((starts[1].text or "").strip(), "absolute orbit stop") != start):
        raise WorkerError("BURST_METADATA_INVALID", "burst 的 absolute orbit 无效或跨越多个轨道")
    passes = [item.text or "" for item in descendants(reference, "pass")]
    direction = passes[-1].strip().upper() if passes else ""
    return start, direction


def canonical_slc_name(parts: tuple[str, ...]) -> str | None:
    # Prefer the original SAFE granule (without .SAFE) when it is available.
    for part in reversed(parts):
        if SLC_RE.fullmatch(part.upper()):
            return part.upper()
    return None


def reconstruct_slc_name(objects: dict[str, ET.Element], direction: str, orbit: int, parts: tuple[str, ...]) -> str:
    canonical = canonical_slc_name(parts)
    if canonical:
        return canonical
    platform = objects.get("platform")
    numbers = descendants(platform, "number") if platform is not None else []
    platform_name = (numbers[0].text or "").strip().upper() if numbers else ""
    if platform_name not in {"S1A", "S1B", "S1C", "S1D"}:
        raise WorkerError("BURST_METADATA_INVALID", f"manifest platform 无效: {platform_name!r}")
    product_info = objects.get("generalProductInformation")
    # Real ASF burst manifests retain SLC product information even though their
    # resource URLs point at SL1__/SL2__ intermediate products.
    product_type = ""
    if product_info is not None:
        for node in product_info.iter():
            if local_name(node.tag) in {"productType", "product", "processingLevel"}:
                value = (node.text or "").strip().upper()
                if "SLC" in value:
                    product_type = "SLC"
                    break
    if not product_type:
        raise WorkerError("BURST_METADATA_INVALID", "manifest 未声明 SLC productType")
    acquisition = objects.get("acquisitionPeriod")
    if acquisition is None:
        raise WorkerError("BURST_METADATA_INVALID", "manifest 缺少 acquisitionPeriod")
    starts = descendants(acquisition, "startTime")
    stops = descendants(acquisition, "stopTime")
    if not starts or not stops:
        raise WorkerError("BURST_METADATA_INVALID", "acquisitionPeriod 缺少起止时间")
    start = (starts[0].text or "").strip()
    stop = (stops[0].text or "").strip()
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?", start) or not re.fullmatch(
        r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?", stop
    ):
        raise WorkerError("BURST_METADATA_INVALID", "acquisitionPeriod 时间格式无效")
    pass_code = {"ASCENDING": "A", "DESCENDING": "D"}.get(direction)
    if pass_code is None:
        raise WorkerError("BURST_METADATA_INVALID", f"orbit pass 无效: {direction!r}")
    # A burst folder commonly ends in the original four-hex-digit mission take
    # CRC.  It is the mission_data_take field consumed by burst2safe's API.
    crc = None
    for part in reversed(parts):
        match = re.search(r"(?:^|[_-])([0-9A-Fa-f]{4})$", part)
        if match:
            crc = match.group(1).upper()
            break
    if crc is None:
        raise WorkerError("BURST_METADATA_INVALID", "无法从 burst 文件夹恢复四位十六进制 mission take CRC")
    return f"{platform_name}_IW_SLC__1S{pass_code}_{start[:19].replace('-', '').replace(':', '')}_{stop[:19].replace('-', '').replace(':', '')}_{orbit:06d}_{crc}_0000"


def discover_burst_pairs_only(burst_input_dir: Path) -> list[dict[str, Path]]:
    if not burst_input_dir.is_dir():
        raise WorkerError("BURST_INPUT_DIR_INVALID", f"输入目录不存在或不是目录: {burst_input_dir}")
    files: dict[Path, dict[str, Path]] = {}
    total = 0
    for root, dirs, names in os.walk(burst_input_dir, followlinks=False):
        dirs[:] = sorted(name for name in dirs if not (Path(root) / name).is_symlink())
        for name in sorted(names):
            path = Path(root) / name
            if path.is_symlink() or not path.is_file():
                continue
            total += 1
            if total > MAX_BURST_FILES:
                raise WorkerError("BURST_ASSET_LIMIT_EXCEEDED", "burst 文件数量超过安全上限")
            suffix = path.suffix.lower()
            if suffix in {".tiff", ".xml"}:
                files.setdefault(path.parent, {})[suffix] = path
    if not files:
        raise WorkerError("BURST_ASSET_PAIR_MISSING", "未发现有效 .tiff + .xml burst 文件对")
    incomplete = sorted(str(parent) for parent, pair in files.items() if len(pair) != 2)
    if incomplete:
        raise WorkerError("BURST_ASSET_PAIR_INCOMPLETE", "burst 文件对不完整: " + ", ".join(incomplete[:8]))
    return [files[parent] for parent in sorted(files, key=str)]


def discover_bursts(burst_input_dir: Path) -> list[dict[str, object]]:
    return [
        classify_burst(pair[".tiff"], pair[".xml"])
        for pair in discover_burst_pairs_only(burst_input_dir)
    ]


def classify_burst(tiff: Path, xml: Path) -> dict[str, object]:
    parts = (tiff.parent.name, tiff.parent.parent.name, tiff.parent.parent.parent.name)
    canonical = canonical_slc_name(parts)
    match = SLC_RE.fullmatch(canonical or "")
    if match:
        beam = match.group(2)
    else:
        beams = {part.split("_")[1] for part in parts if re.match(r"^S1[A-D]_(IW|EW)_", part.upper())}
        if len(beams) != 1:
            raise WorkerError("BURST_METADATA_INVALID", f"无法从目录确定 IW/EW beam mode: {tiff.parent}")
        beam = beams.pop()
    stem = tiff.stem
    # ASF's documented download names are numeric (6.tiff / 6.xml); their
    # containing folders carry IW3 and VV.  Some local exports retain those
    # fields in filenames instead, so accept both layouts deterministically.
    ancestors = [part.upper() for part in (tiff.parent.name, tiff.parent.parent.name, tiff.parent.parent.parent.name)]
    swath = next((part for part in ancestors if SWATH_RE.fullmatch(part)), None)
    polarization = next((part for part in ancestors if POL_RE.fullmatch(part)), None)
    if swath is None:
        match_swath = re.search(r"((IW|EW)[1-5])", stem.upper())
        swath = match_swath.group(1) if match_swath else None
    if polarization is None:
        match_pol = re.search(r"(VV|VH|HV|HH)", xml.stem.upper())
        polarization = match_pol.group(1) if match_pol else None
    if swath is None:
        raise WorkerError("BURST_METADATA_INVALID", f"无法确定 burst swath: {tiff}")
    if polarization is None:
        raise WorkerError("BURST_METADATA_INVALID", f"无法确定 burst polarization: {xml}")
    burst_match = re.search(r"t?(\d+)(?=[_-]|$)", tiff.stem, flags=re.IGNORECASE)
    if not burst_match:
        raise WorkerError("BURST_METADATA_INVALID", f"TIFF 文件名缺少 burst index: {tiff.name}")
    return {"tiff": tiff, "xml": xml, "swath": swath, "polarization": polarization, "burst_index": int(burst_match.group(1)), "beam": beam}


def build_orbit_trees(bursts: list[dict[str, object]]) -> dict[int, dict[str, dict]]:
    trees: dict[int, dict[str, dict]] = {}
    for burst in bursts:
        tiff = burst["tiff"]
        xml = burst["xml"]
        assert isinstance(tiff, Path) and isinstance(xml, Path)
        objects, _ = read_manifest(xml)
        orbit, direction = orbit_metadata(objects)
        slc_name = reconstruct_slc_name(objects, direction, orbit, (tiff.parent.name, tiff.parent.parent.name, tiff.parent.parent.parent.name))
        tree = trees.setdefault(orbit, {}).setdefault(slc_name, {})
        swath = str(burst["swath"])
        pol = str(burst["polarization"])
        if not SWATH_RE.fullmatch(swath) or not POL_RE.fullmatch(pol):
            raise WorkerError("BURST_METADATA_INVALID", f"无效 swath/polarization: {swath}/{pol}")
        index = str(int(burst["burst_index"]))
        leaves = tree.setdefault(swath, {}).setdefault(pol, {})
        if index in leaves:
            raise WorkerError("BURST_ASSET_DUPLICATE", f"重复 burst index: {slc_name}/{swath}/{pol}/{index}")
        leaves[index] = {"DATA": str(tiff), "METADATA": str(xml)}
    return trees


def check_safe_collisions(output_dir: Path) -> None:
    if output_dir.is_dir():
        collisions = sorted(path.name for path in output_dir.iterdir() if path.name.upper().endswith(".SAFE"))
        if collisions:
            raise WorkerError("BURST_SAFE_DESTINATION_EXISTS", "输出目录已有 SAFE 产品，拒绝覆盖: " + ", ".join(collisions))


def export_job(job: dict[str, object]) -> dict[str, object]:
    output_dir = Path(str(job["output_dir"])).expanduser().resolve()
    burst_input_dir = Path(str(job["burst_input_dir"])).expanduser().resolve()
    if output_dir == burst_input_dir or burst_input_dir in output_dir.parents:
        raise WorkerError("BURST_OUTPUT_DIR_INVALID", "输出目录不能位于 burst 输入目录内")
    bursts = discover_bursts(burst_input_dir)
    trees = build_orbit_trees(bursts)
    check_safe_collisions(output_dir)
    source_paths = [burst[key] for burst in bursts for key in ("tiff", "xml")]
    snapshots = {path: (path.stat().st_size, sha256(path)) for path in source_paths}
    output_dir.mkdir(parents=True, exist_ok=True)
    if job.get("staging_dir"):
        staging_dir = Path(str(job["staging_dir"])).expanduser().resolve()
        if output_dir not in staging_dir.parents or not staging_dir.name.startswith(".eostage-burst2safe-"):
            raise WorkerError("BURST_OUTPUT_DIR_INVALID", "staging_dir 必须位于输出目录内")
        staging_dir.mkdir(parents=True, exist_ok=False)
    else:
        staging_dir = Path(tempfile.mkdtemp(prefix=".eostage-burst2safe-", dir=output_dir))
    safe_dirs: list[str] = []
    try:
        module = importlib.import_module("burst2safe.local2safe")
        local2safe = getattr(module, "local2safe")
        for orbit in sorted(trees):
            work_dir = staging_dir / f"orbit_{orbit:06d}"
            work_dir.mkdir()
            orbit_tree = trees[orbit]
            result = Path(local2safe(orbit_tree, all_anns=bool(job.get("all_anns", False)), keep_files=True, work_dir=work_dir))
            if not result.is_absolute():
                result = work_dir / result
            result = result.resolve()
            if work_dir.resolve() not in result.parents or not result.is_dir() or result.suffix.upper() != ".SAFE":
                raise WorkerError("BURST2SAFE_OUTPUT_INVALID", f"burst2safe 返回无效 SAFE 路径: {result}")
            if (output_dir / result.name).exists():
                raise WorkerError("BURST_SAFE_DESTINATION_EXISTS", f"目标 SAFE 已存在，拒绝覆盖: {result.name}")
            safe_dirs.append(str(result))
        changed = []
        for path, (size, digest) in snapshots.items():
            if not path.is_file() or path.stat().st_size != size or sha256(path) != digest:
                changed.append(str(path))
        if changed:
            raise WorkerError("BURST_SOURCE_FILE_CHANGED", "源文件大小或 SHA-256 已变化: " + ", ".join(changed[:8]))
        return {"safe_dirs": safe_dirs, "source_files_preserved": True, "staging_dir": str(staging_dir)}
    except BaseException:
        shutil.rmtree(staging_dir, ignore_errors=True)
        raise


def probe_job(job: dict[str, object]) -> dict[str, object]:
    def installed(module_name: str) -> bool:
        try:
            importlib.import_module(module_name)
            return True
        except Exception:
            return False

    version = None
    try:
        version = importlib.metadata.version("burst2safe")
    except importlib.metadata.PackageNotFoundError:
        pass
    try:
        from burst2safe.local2safe import local2safe  # noqa: F401
        available = True
    except Exception:
        available = False
    response = {
        "burst2safe_available": available,
        "burst2safe_version": version,
        "gdal_available": installed("osgeo.gdal"),
        "tifffile_available": installed("tifffile"),
    }
    raw = job.get("burst_input_dir")
    if raw:
        bursts = discover_burst_pairs_only(Path(str(raw)).expanduser().resolve())
        response["valid_burst_pairs"] = len(bursts)
        response["incomplete_burst_dirs"] = 0
    else:
        response["valid_burst_pairs"] = 0
        response["incomplete_burst_dirs"] = 0
    return response


def main(argv: list[str]) -> int:
    job: dict[str, object] = {}
    try:
        if len(argv) != 2:
            raise WorkerError("BURST_WORKER_USAGE", "usage: python -I worker.py <job_json>")
        job = json.loads(Path(argv[1]).read_text(encoding="utf-8"))
        if not isinstance(job, dict):
            raise WorkerError("BURST_WORKER_USAGE", "job JSON 必须是对象")
        mode = job.get("mode")
        if mode == "export":
            result = export_job(job)
        elif mode == "probe":
            result = probe_job(job)
        else:
            raise WorkerError("BURST_WORKER_USAGE", f"未知 mode: {mode!r}")
        print(RESULT_PREFIX + json.dumps({"ok": True, **result}, ensure_ascii=False), flush=True)
        return 0
    except WorkerError as exc:
        payload = {"ok": False, "error_code": exc.code, "message": str(exc)}
    except Exception as exc:
        payload = {"ok": False, "error_code": "BURST_WORKER_ERROR", "message": f"{type(exc).__name__}: {exc}"}
        traceback.print_exc(file=sys.stderr)
    print(RESULT_PREFIX + json.dumps(payload, ensure_ascii=False), flush=True)
    return 1


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
