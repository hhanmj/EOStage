#!/usr/bin/env python3
"""Isolated optional Conda worker for lossless local burst-to-SAFE export.

The Rust host owns admission, disk checks, cancellation and pure-Rust SAFE
preflight. This worker calls the Python API (never the upstream CLI) with
keep_files=True, partitions bursts by absolute orbit, verifies source hashes,
and leaves products in private staging for the host to inspect.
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
SLC_RE = re.compile(
    r"^(S1[A-D])_(IW|EW)_SLC__1S[A-Z]{1,2}_\d{8}T\d{6}_\d{8}T\d{6}_(\d{6})_([0-9A-F]{6})_([0-9A-F]{4})$"
)
SWATH_RE = re.compile(r"^(?:IW[1-3]|EW[1-5])$")
POL_RE = re.compile(r"^(?:VV|VH|HV|HH)$")
BURST_FOLDER_RE = re.compile(
    r"^S1_(\d+)_(IW[1-3]|EW[1-5])_(\d{8}T\d{6})_(VV|VH|HV|HH)_([0-9A-F]{4})(?:-BURST)?$",
    re.IGNORECASE,
)
SCENE_POL_CODES = {
    frozenset({"VV", "VH"}): "DV",
    frozenset({"HH", "HV"}): "DH",
    frozenset({"VV"}): "V",
    frozenset({"HH"}): "H",
    frozenset({"VH"}): "VH",
    frozenset({"HV"}): "HV",
}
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


def descendants(element: ET.Element | None, name: str) -> list[ET.Element]:
    if element is None:
        return []
    return [item for item in element.iter() if local_name(item.tag) == name]


def first_text(root: ET.Element, names: set[str]) -> str:
    for node in root.iter():
        if local_name(node.tag).lower() in names and (node.text or "").strip():
            return (node.text or "").strip()
    return ""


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
    references = descendants(orbit_ref, "orbitReference")
    if orbit_ref is not None and local_name(orbit_ref.tag) == "orbitReference":
        references.insert(0, orbit_ref)
    if not references:
        raise WorkerError("BURST_METADATA_INVALID", "manifest 缺少 measurementOrbitReference")
    reference = references[0]
    starts = descendants(reference, "orbitNumber")
    if not starts:
        raise WorkerError("BURST_METADATA_INVALID", "measurementOrbitReference 缺少 orbitNumber")
    start = required_int((starts[0].text or "").strip(), "absolute orbit")
    if start <= 0 or (
        len(starts) > 1
        and required_int((starts[1].text or "").strip(), "absolute orbit stop") != start
    ):
        raise WorkerError("BURST_METADATA_INVALID", "burst 的 absolute orbit 无效或跨越多个轨道")
    passes = [item.text or "" for item in descendants(reference, "pass")]
    direction = passes[-1].strip().upper() if passes else ""
    return start, direction


def canonical_slc_name(parts: tuple[str, ...]) -> str | None:
    # `parts` is innermost-first. Never let an unrelated outer directory supply
    # scientific identity for the burst being classified.
    for part in parts:
        if SLC_RE.fullmatch(part.upper()):
            return part.upper()
    return None


def burst_folder_fields(parts: tuple[str, ...]) -> dict[str, str] | None:
    for part in parts:
        match = BURST_FOLDER_RE.fullmatch(part)
        if match:
            return {
                "beam": match.group(2).upper()[:2],
                "swath": match.group(2).upper(),
                "polarization": match.group(4).upper(),
                "crc": match.group(5).upper(),
            }
    return None


def platform_from_manifest(root: ET.Element) -> str:
    mission_ids = [
        (node.text or "").strip().upper()
        for node in root.iter()
        if local_name(node.tag).lower() == "missionid"
    ]
    numbers = [
        (node.text or "").strip().upper()
        for node in descendants(root, "number")
    ]
    candidates: set[str] = set()
    for value in mission_ids:
        if re.fullmatch(r"S1[A-D]", value):
            candidates.add(value)
    for value in numbers:
        if value in {"A", "B", "C", "D"}:
            candidates.add(f"S1{value}")
        elif re.fullmatch(r"S1[A-D]", value):
            candidates.add(value)
    if len(candidates) != 1:
        raise WorkerError("BURST_METADATA_INVALID", f"manifest platform 无效或冲突: {sorted(candidates)}")
    return candidates.pop()


def mission_data_take(root: ET.Element) -> str:
    raw = first_text(root, {"missiondatatakeid"})
    if not raw:
        raise WorkerError("BURST_METADATA_INVALID", "manifest 缺少 missionDataTakeID")
    try:
        # ESA emits decimal integers (which may themselves have six digits);
        # an alphabetic A-F marker distinguishes an already-hex spelling.
        if re.fullmatch(r"[0-9A-Fa-f]{6}", raw) and re.search(r"[A-Fa-f]", raw):
            value = int(raw, 16)
        else:
            value = int(raw, 10)
    except ValueError as exc:
        raise WorkerError("BURST_METADATA_INVALID", f"missionDataTakeID 无效: {raw!r}") from exc
    if not 0 <= value <= 0xFFFFFF:
        raise WorkerError("BURST_METADATA_INVALID", f"missionDataTakeID 超出六位十六进制范围: {raw!r}")
    return f"{value:06X}"


def manifest_swath_polarization(root: ET.Element) -> tuple[set[str], set[str]]:
    swaths = {
        (node.text or "").strip().upper()
        for node in root.iter()
        if local_name(node.tag).lower() in {"swath", "subswathname"} and (node.text or "").strip()
    }
    polarizations = {
        (node.text or "").strip().upper()
        for node in root.iter()
        if local_name(node.tag).lower() in {"polarisation", "polarization"} and (node.text or "").strip()
    }
    if any(not SWATH_RE.fullmatch(swath) for swath in swaths):
        raise WorkerError("BURST_METADATA_INVALID", f"manifest swath 无效: {sorted(swaths)}")
    if any(not POL_RE.fullmatch(polarization) for polarization in polarizations):
        raise WorkerError("BURST_METADATA_INVALID", f"manifest polarization 无效: {sorted(polarizations)}")
    return swaths, polarizations


def manifest_beam(root: ET.Element) -> str | None:
    beam = first_text(root, {"mode", "modetype"}).upper() or None
    if beam not in {None, "IW", "EW"}:
        raise WorkerError("BURST_METADATA_INVALID", f"manifest beam mode 无效: {beam!r}")
    return beam


def reconstruct_slc_name(
    objects: dict[str, ET.Element],
    root: ET.Element,
    direction: str,
    orbit: int,
    parts: tuple[str, ...],
) -> str:
    folder = burst_folder_fields(parts)
    if folder is None and parts[0].upper().startswith("S1_"):
        raise WorkerError("BURST_METADATA_INVALID", f"无效 EOStage burst 文件夹: {parts[0]}")
    # A real EOStage burst folder is the authoritative innermost identity; an
    # outer canonical-looking directory must never override it.
    canonical = canonical_slc_name(parts) if folder is None else None
    if canonical:
        match = SLC_RE.fullmatch(canonical)
        assert match is not None
        if int(match.group(3)) != orbit:
            raise WorkerError("BURST_METADATA_INVALID", "canonical SLC orbit 与 manifest absolute orbit 不一致")
        return canonical
    platform = platform_from_manifest(root)
    product_info = objects.get("generalProductInformation")
    product_type = ""
    if product_info is not None:
        for node in product_info.iter():
            if local_name(node.tag).lower() in {"producttype", "product", "processinglevel"}:
                if "SLC" in (node.text or "").strip().upper():
                    product_type = "SLC"
                    break
    if not product_type:
        raise WorkerError("BURST_METADATA_INVALID", "manifest 未声明 SLC productType")
    acquisition = objects.get("acquisitionPeriod")
    starts = descendants(acquisition, "startTime")
    stops = descendants(acquisition, "stopTime")
    if not starts or not stops:
        raise WorkerError("BURST_METADATA_INVALID", "manifest 缺少 acquisitionPeriod 起止时间")
    start = (starts[0].text or "").strip()
    stop = (stops[0].text or "").strip()
    time_pattern = r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?"
    if not re.fullmatch(time_pattern, start) or not re.fullmatch(time_pattern, stop):
        raise WorkerError("BURST_METADATA_INVALID", "acquisitionPeriod 时间格式无效")
    xml_swaths, xml_pols = manifest_swath_polarization(root)
    beam = manifest_beam(root)
    if folder:
        swath = folder["swath"]
        polarization = folder["polarization"]
        beam = beam or folder["beam"]
        crc = folder["crc"]
    else:
        # Canonical SAFE-style local folders carry swath/polarization in
        # ancestor directories. XML is only a fallback for a singleton set.
        swath = next((part.upper() for part in parts if SWATH_RE.fullmatch(part.upper())), None)
        polarization = next((part.upper() for part in parts if POL_RE.fullmatch(part.upper())), None)
        if swath is None and len(xml_swaths) == 1:
            swath = next(iter(xml_swaths))
        if polarization is None and len(xml_pols) == 1:
            polarization = next(iter(xml_pols))
        if swath is None or polarization is None or beam is None:
            raise WorkerError("BURST_METADATA_INVALID", "无法从真实 burst 文件夹确定 swath/polarization/beam")
        crc = None
        for part in parts:
            match = re.search(r"(?:^|[_-])([0-9A-Fa-f]{4})$", part)
            if match:
                crc = match.group(1).upper()
                break
        if crc is None:
            raise WorkerError("BURST_METADATA_INVALID", "无法从 burst 文件夹恢复四位十六进制 unique ID")
    if xml_swaths and swath not in xml_swaths:
        raise WorkerError("BURST_METADATA_INVALID", f"burst swath {swath} 不在 manifest swaths {sorted(xml_swaths)} 中")
    if xml_pols and polarization not in xml_pols:
        raise WorkerError("BURST_METADATA_INVALID", f"burst polarization {polarization} 不在 manifest polarizations {sorted(xml_pols)} 中")
    if beam not in {"IW", "EW"} or swath is None or polarization is None or not swath.startswith(beam):
        raise WorkerError("BURST_METADATA_INVALID", "burst beam/swath/polarization 身份不完整")
    start_compact = start[:19].replace("-", "").replace(":", "")
    stop_compact = stop[:19].replace("-", "").replace(":", "")
    scene_pols = xml_pols or {polarization}
    scene_pol_code = SCENE_POL_CODES.get(frozenset(scene_pols))
    if scene_pol_code is None:
        raise WorkerError("BURST_METADATA_INVALID", f"不支持的父场景 polarization 组合: {sorted(scene_pols)}")
    return (
        f"{platform}_{beam}_SLC__1S{scene_pol_code}_"
        f"{start_compact}_{stop_compact}_{orbit:06d}_{mission_data_take(root)}_{crc}"
    )


def scan_burst_files(burst_input_dir: Path) -> tuple[dict[tuple[Path, str], dict[str, Path]], int]:
    if not burst_input_dir.is_dir():
        raise WorkerError("BURST_INPUT_DIR_INVALID", f"输入目录不存在或不是目录: {burst_input_dir}")
    files: dict[tuple[Path, str], dict[str, Path]] = {}
    incomplete_keys: set[tuple[Path, str]] = set()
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
                key = (path.parent, path.stem.lower())
                pair = files.setdefault(key, {})
                if suffix in pair:
                    # Case-colliding duplicate extensions are ambiguous and
                    # must never silently overwrite an already discovered file.
                    incomplete_keys.add(key)
                pair[suffix] = path
    incomplete_keys.update(key for key, pair in files.items() if set(pair) != {".tiff", ".xml"})
    return files, len(incomplete_keys)


def discover_burst_pairs_only(burst_input_dir: Path) -> list[dict[str, Path]]:
    files, incomplete = scan_burst_files(burst_input_dir)
    if not files:
        raise WorkerError("BURST_ASSET_PAIR_MISSING", "未发现有效 .tiff + .xml burst 文件对")
    if incomplete:
        raise WorkerError("BURST_ASSET_PAIR_INCOMPLETE", f"有 {incomplete} 个 burst 文件 stem 缺少配对或存在重复扩展名")
    return [files[key] for key in sorted(files, key=lambda key: (str(key[0]), key[1]))]


def discover_bursts(burst_input_dir: Path) -> list[dict[str, object]]:
    bursts: list[dict[str, object]] = []
    for pair in discover_burst_pairs_only(burst_input_dir):
        tiff = pair[".tiff"]
        parts = (tiff.parent.name, tiff.parent.parent.name, tiff.parent.parent.parent.name)
        if burst_folder_fields(parts):
            bursts.append(classify_burst(tiff, pair[".xml"]))
        else:
            # Canonical SAFE folders may require manifest swath/polarization;
            # defer classification until build_orbit_trees reads 0.xml.
            bursts.append({"tiff": tiff, "xml": pair[".xml"]})
    return bursts


def classify_burst(tiff: Path, xml: Path, root: ET.Element | None = None) -> dict[str, object]:
    parts = (tiff.parent.name, tiff.parent.parent.name, tiff.parent.parent.parent.name)
    folder = burst_folder_fields(parts)
    canonical_match = SLC_RE.fullmatch(canonical_slc_name(parts) or "")
    xml_swaths, xml_pols = manifest_swath_polarization(root) if root is not None else (set(), set())
    beam = manifest_beam(root) if root is not None else None
    # Local burst identity always wins over a multi-swath/multi-pol parent
    # manifest; XML fallback is safe only when its set is a singleton.
    swath = folder["swath"] if folder else next((part.upper() for part in parts if SWATH_RE.fullmatch(part.upper())), None)
    polarization = folder["polarization"] if folder else next((part.upper() for part in parts if POL_RE.fullmatch(part.upper())), None)
    if folder:
        beam = beam or folder["beam"]
    if canonical_match:
        beam = beam or canonical_match.group(2)
    if swath is None:
        match_swath = re.search(r"((?:IW[1-3]|EW[1-5]))", tiff.stem.upper())
        swath = match_swath.group(1) if match_swath else None
    if swath is None and len(xml_swaths) == 1:
        swath = next(iter(xml_swaths))
    if polarization is None:
        match_pol = re.search(r"(VV|VH|HV|HH)", xml.stem.upper())
        polarization = match_pol.group(1) if match_pol else None
    if polarization is None and len(xml_pols) == 1:
        polarization = next(iter(xml_pols))
    if swath is None or not SWATH_RE.fullmatch(swath):
        raise WorkerError("BURST_METADATA_INVALID", f"无法确定有效 burst swath: {tiff}")
    if polarization is None or not POL_RE.fullmatch(polarization):
        raise WorkerError("BURST_METADATA_INVALID", f"无法确定有效 burst polarization: {xml}")
    if xml_swaths and swath not in xml_swaths:
        raise WorkerError("BURST_METADATA_INVALID", f"burst swath {swath} 不在 manifest swaths {sorted(xml_swaths)} 中")
    if xml_pols and polarization not in xml_pols:
        raise WorkerError("BURST_METADATA_INVALID", f"burst polarization {polarization} 不在 manifest polarizations {sorted(xml_pols)} 中")
    beam = beam or swath[:2]
    if beam not in {"IW", "EW"} or not swath.startswith(beam):
        raise WorkerError("BURST_METADATA_INVALID", f"无效 beam/swath: {beam}/{swath}")
    burst_match = re.search(r"t?(\d+)(?=[_-]|$)", tiff.stem, flags=re.IGNORECASE)
    if not burst_match:
        raise WorkerError("BURST_METADATA_INVALID", f"TIFF 文件名缺少 burst index: {tiff.name}")
    return {
        "tiff": tiff,
        "xml": xml,
        "swath": swath,
        "polarization": polarization,
        "burst_index": int(burst_match.group(1)),
        "beam": beam,
    }


def build_orbit_trees(bursts: list[dict[str, object]]) -> dict[int, dict[str, dict]]:
    trees: dict[int, dict[str, dict]] = {}
    for burst in bursts:
        tiff = burst["tiff"]
        xml = burst["xml"]
        assert isinstance(tiff, Path) and isinstance(xml, Path)
        objects, root = read_manifest(xml)
        classified = classify_burst(tiff, xml, root)
        orbit, direction = orbit_metadata(objects)
        parts = (tiff.parent.name, tiff.parent.parent.name, tiff.parent.parent.parent.name)
        slc_name = reconstruct_slc_name(objects, root, direction, orbit, parts)
        tree = trees.setdefault(orbit, {}).setdefault(slc_name, {})
        swath = str(classified["swath"])
        pol = str(classified["polarization"])
        if not SWATH_RE.fullmatch(swath) or not POL_RE.fullmatch(pol):
            raise WorkerError("BURST_METADATA_INVALID", f"无效 swath/polarization: {swath}/{pol}")
        index = str(int(classified["burst_index"]))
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
    if output_dir == burst_input_dir or burst_input_dir in output_dir.parents or output_dir in burst_input_dir.parents:
        raise WorkerError("BURST_OUTPUT_DIR_INVALID", "输出目录不能与 burst 输入目录互相包含")
    bursts = discover_bursts(burst_input_dir)
    trees = build_orbit_trees(bursts)
    check_safe_collisions(output_dir)
    source_paths = [burst[key] for burst in bursts for key in ("tiff", "xml")]
    snapshots = {path: (path.stat().st_size, sha256(path)) for path in source_paths}
    output_dir.mkdir(parents=True, exist_ok=True)
    if job.get("staging_dir"):
        raw_staging = Path(str(job["staging_dir"])).expanduser()
        if raw_staging.is_symlink():
            raise WorkerError("BURST_OUTPUT_DIR_INVALID", "staging_dir 不能是符号链接")
        staging_dir = raw_staging.resolve()
        if output_dir not in staging_dir.parents or not staging_dir.name.startswith(".eostage-burst2safe-"):
            raise WorkerError("BURST_OUTPUT_DIR_INVALID", "staging_dir 必须位于输出目录内")
        if staging_dir.exists():
            if not staging_dir.is_dir() or any(staging_dir.iterdir()):
                raise WorkerError("BURST_OUTPUT_DIR_INVALID", "宿主预创建的 staging_dir 必须为空目录")
        else:
            staging_dir.mkdir(parents=False, exist_ok=False)
    else:
        staging_dir = Path(tempfile.mkdtemp(prefix=".eostage-burst2safe-", dir=output_dir))
    safe_dirs: list[str] = []
    try:
        module = importlib.import_module("burst2safe.local2safe")
        local2safe = getattr(module, "local2safe")
        for orbit in sorted(trees):
            work_dir = staging_dir / f"orbit_{orbit:06d}"
            work_dir.mkdir()
            result = Path(local2safe(
                trees[orbit],
                all_anns=bool(job.get("all_anns", False)),
                keep_files=True,
                work_dir=work_dir,
            ))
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
    valid_pairs = 0
    incomplete_pairs = 0
    raw = job.get("burst_input_dir")
    if raw:
        try:
            files, incomplete_pairs = scan_burst_files(Path(str(raw)).expanduser().resolve())
            valid_pairs = max(0, len(files) - incomplete_pairs)
        except WorkerError:
            # Probe reports availability and diagnostic counts; only export is
            # allowed to reject the user's burst selection.
            valid_pairs = 0
            incomplete_pairs = 0
    return {
        "burst2safe_available": available,
        "burst2safe_version": version,
        "gdal_available": installed("osgeo.gdal"),
        "tifffile_available": installed("tifffile"),
        "valid_burst_pairs": valid_pairs,
        "incomplete_burst_dirs": incomplete_pairs,
    }


def main(argv: list[str]) -> int:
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
