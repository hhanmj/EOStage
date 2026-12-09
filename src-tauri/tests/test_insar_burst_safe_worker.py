"""Adversarial unit tests for the optional, isolated burst2safe worker."""

from contextlib import redirect_stderr, redirect_stdout
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import sys
import tempfile
import types
import unittest
from unittest.mock import patch

WORKER_PATH = Path(__file__).resolve().parents[1] / "src" / "insar_burst_safe_worker.py"
SPEC = importlib.util.spec_from_file_location("insar_burst_safe_worker_under_test", WORKER_PATH)
assert SPEC and SPEC.loader
worker = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(worker)


def manifest(platform: str, orbit: int, date: str, resource_level: str) -> str:
    """Realistic ASF/ESA metadata: resources are intermediate SL1__/SL2__."""
    return f'''<?xml version="1.0" encoding="UTF-8"?>
<xfdu:XFDU xmlns:xfdu="urn:esa:xfdu:1.0" xmlns:safe="http://www.esa.int/safe/sentinel-1.0">
  <metadataSection ID="metadata">
    <metadataObject ID="platform"><metadataWrap><xmlData>
      <safe:platform><safe:familyName>SENTINEL-1</safe:familyName><safe:number>{platform}</safe:number></safe:platform>
    </xmlData></metadataWrap></metadataObject>
    <metadataObject ID="generalProductInformation"><metadataWrap><xmlData>
      <safe:generalProductInformation><safe:productType>SLC</safe:productType><safe:missionDataTakeId>2BCD</safe:missionDataTakeId></safe:generalProductInformation>
    </xmlData></metadataWrap></metadataObject>
    <metadataObject ID="acquisitionPeriod"><metadataWrap><xmlData>
      <safe:acquisitionPeriod><safe:startTime>{date[:10]}T06:11:22.123456Z</safe:startTime><safe:stopTime>{date[:10]}T06:11:35.654321Z</safe:stopTime></safe:acquisitionPeriod>
    </xmlData></metadataWrap></metadataObject>
    <metadataObject ID="measurementOrbitReference"><metadataWrap><xmlData>
      <safe:orbitReference>
        <safe:orbitNumber>{orbit}</safe:orbitNumber><safe:orbitNumber>{orbit}</safe:orbitNumber>
        <safe:relativeOrbitNumber>17</safe:relativeOrbitNumber>
        <safe:extension><safe:orbitProperties><safe:pass>Descending</safe:pass><safe:ascendingNodeTime>2024-01-01T00:00:00.000000Z</safe:ascendingNodeTime></safe:orbitProperties></safe:extension>
      </safe:orbitReference>
    </xmlData></metadataWrap></metadataObject>
  </metadataSection>
  <dataObjectSection>
    <dataObject ID="measurement"><byteStream><fileLocation href="measurement/{resource_level}"/></byteStream></dataObject>
  </dataObjectSection>
</xfdu:XFDU>'''


def make_burst(root: Path, folder: str, pol: str, platform: str, orbit: int, date: str, level: str) -> tuple[Path, Path]:
    burst_dir = root / folder / "IW2" / pol
    burst_dir.mkdir(parents=True)
    tiff = burst_dir / "6.tiff"
    xml = burst_dir / "6.xml"
    tiff.write_bytes((f"tiff-fixture:{folder}:{pol}".encode()) * 13)
    xml.write_text(manifest(platform, orbit, date, level), encoding="utf-8")
    return tiff, xml


def snapshot(paths: list[Path]) -> dict[Path, tuple[int, str]]:
    return {path: (path.stat().st_size, hashlib.sha256(path.read_bytes()).hexdigest()) for path in paths}


class BurstSafeWorkerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="eostage-burst-safe-test-")
        self.root = Path(self.temp.name)

    def tearDown(self) -> None:
        self.temp.cleanup()

    def test_multi_orbit_manifest_reconstruction_and_lossless_export(self) -> None:
        input_dir = self.root / "bursts"
        first = make_burst(input_dir, "S1D_IW_SLC__intermediate-2BCD", "VV", "S1D", 12345, "2024-01-01", "SL1__")
        second = make_burst(input_dir, "S1C_IW_SLC__intermediate-3CDE", "VV", "S1C", 54321, "2024-01-02", "SL2__")
        before = snapshot([first[0], first[1], second[0], second[1]])
        calls = []
        created = []

        def local2safe(tree, *, all_anns, keep_files, work_dir):
            calls.append((tree, all_anns, keep_files, Path(work_dir)))
            safe = Path(work_dir) / "fixture_product.SAFE"
            safe.mkdir()
            (safe / "manifest.safe").write_text("<xfdu/>", encoding="utf-8")
            created.append(safe)
            return safe

        package = types.ModuleType("burst2safe")
        package.__path__ = []
        module = types.ModuleType("burst2safe.local2safe")
        module.local2safe = local2safe
        job = {"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(self.root / "out"), "all_anns": True}
        with patch.dict(sys.modules, {"burst2safe": package, "burst2safe.local2safe": module}):
            result = worker.export_job(job)
        self.assertTrue(result["source_files_preserved"])
        self.assertEqual(before, snapshot([first[0], first[1], second[0], second[1]]))
        self.assertEqual([call[0] for call in calls], [
            {key: value for key, value in calls[0][0].items() if key.startswith("S1D_")},
            {key: value for key, value in calls[1][0].items() if key.startswith("S1C_")},
        ])
        self.assertEqual([Path(call[3]).name for call in calls], ["orbit_012345", "orbit_054321"])
        for tree, all_anns, keep_files, work_dir in calls:
            self.assertTrue(all_anns)
            self.assertTrue(keep_files)
            self.assertEqual(work_dir.parent, Path(result["staging_dir"]))
            slc_name = next(iter(tree))
            self.assertRegex(slc_name, r"^S1[CD]_IW_SLC__1SD_\d{8}T\d{6}_\d{8}T\d{6}_\d{6}_[0-9A-F]{4}_0000$")
            self.assertEqual(Path(tree[slc_name]["IW2"]["VV"]["6"]["METADATA"]).resolve(), (first[1] if slc_name.startswith("S1D_") else second[1]).resolve())
            self.assertNotIn("SL1__", slc_name)
            self.assertNotIn("SL2__", slc_name)
        self.assertEqual({Path(path) for path in result["safe_dirs"]}, set(created))
        self.assertFalse((self.root / "out" / "fixture_product.SAFE").exists())

    def test_canonical_slc_granule_is_preferred(self) -> None:
        input_dir = self.root / "bursts"
        name = "S1A_IW_SLC__1SDV_20240101T061122_20240101T061135_001234_ABCD"
        make_burst(input_dir, name, "VV", "S1A", 1234, "2024-01-01", "SL1__")
        bursts = worker.discover_bursts(input_dir)
        trees = worker.build_orbit_trees(bursts)
        self.assertEqual(list(trees[1234]), [name])

    def test_incomplete_pairs_fail_closed_with_structured_error_and_no_output(self) -> None:
        for missing_xml in (True, False):
            with self.subTest(missing_xml=missing_xml):
                input_dir = self.root / f"bursts-{missing_xml}"
                burst_dir = input_dir / "S1D_IW_SLC__1SDV_20240101T061122_20240101T061135_2BCD" / "vv"
                burst_dir.mkdir(parents=True)
                if missing_xml:
                    (burst_dir / "t001_iw2_vv.tiff").write_bytes(b"tiff")
                else:
                    (burst_dir / "t001_iw2_vv.xml").write_text(manifest("S1D", 12345, "2024-01-01", "SL1__"))
                output = self.root / f"out-{missing_xml}"
                job_path = self.root / f"job-{missing_xml}.json"
                job_path.write_text(json.dumps({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)}))
                stdout = io.StringIO()
                with redirect_stdout(stdout), redirect_stderr(io.StringIO()):
                    exit_code = worker.main(["insar_burst_safe_worker.py", str(job_path)])
                self.assertEqual(exit_code, 1)
                payload = json.loads(stdout.getvalue().strip().removeprefix(worker.RESULT_PREFIX))
                self.assertFalse(payload["ok"])
                self.assertEqual(payload["error_code"], "BURST_ASSET_PAIR_INCOMPLETE")
                self.assertIn("不完整", payload["message"])
                self.assertFalse(output.exists())

    def test_existing_safe_collision_never_calls_local2safe_or_clobbers(self) -> None:
        input_dir = self.root / "bursts"
        make_burst(input_dir, "S1D_IW_SLC__1SDV_20240101T061122_20240101T061135_2BCD", "VV", "S1D", 12345, "2024-01-01", "SL1__")
        output = self.root / "out"
        existing = output / "important.SAFE"
        existing.mkdir(parents=True)
        marker = existing / "manifest.safe"
        marker.write_bytes(b"do-not-clobber")
        called = []
        package = types.ModuleType("burst2safe")
        package.__path__ = []
        module = types.ModuleType("burst2safe.local2safe")
        module.local2safe = lambda *args, **kwargs: called.append((args, kwargs))
        with patch.dict(sys.modules, {"burst2safe": package, "burst2safe.local2safe": module}):
            with self.assertRaises(worker.WorkerError) as caught:
                worker.export_job({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)})
        self.assertEqual(caught.exception.code, "BURST_SAFE_DESTINATION_EXISTS")
        self.assertEqual(called, [])
        self.assertEqual(marker.read_bytes(), b"do-not-clobber")
        self.assertEqual(list(output.iterdir()), [existing])

    def test_source_tampering_discards_staging_product(self) -> None:
        input_dir = self.root / "bursts"
        tiff, xml = make_burst(input_dir, "S1D_IW_SLC__1SDV_20240101T061122_20240101T061135_2BCD", "VV", "S1D", 12345, "2024-01-01", "SL1__")
        output = self.root / "out"

        def tamper(tree, *, all_anns, keep_files, work_dir):
            tiff.write_bytes(b"corrupted")
            safe = Path(work_dir) / "bad.SAFE"
            safe.mkdir()
            return safe

        package = types.ModuleType("burst2safe")
        package.__path__ = []
        module = types.ModuleType("burst2safe.local2safe")
        module.local2safe = tamper
        with patch.dict(sys.modules, {"burst2safe": package, "burst2safe.local2safe": module}):
            with self.assertRaises(worker.WorkerError) as caught:
                worker.export_job({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)})
        self.assertEqual(caught.exception.code, "BURST_SOURCE_FILE_CHANGED")
        self.assertEqual(list(output.iterdir()), [])

    def test_local2safe_failure_returns_structured_error_and_removes_staging(self) -> None:
        input_dir = self.root / "bursts"
        make_burst(input_dir, "S1D_IW_SLC__intermediate-2BCD", "VV", "S1D", 12345, "2024-01-01", "SL1__")
        output = self.root / "out"
        package = types.ModuleType("burst2safe")
        package.__path__ = []
        module = types.ModuleType("burst2safe.local2safe")

        def fail(tree, *, all_anns, keep_files, work_dir):
            (Path(work_dir) / "partial.SAFE").mkdir()
            raise RuntimeError("fixture conversion failure")

        module.local2safe = fail
        with patch.dict(sys.modules, {"burst2safe": package, "burst2safe.local2safe": module}):
            with self.assertRaises(RuntimeError):
                worker.export_job({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)})
        self.assertEqual(list(output.iterdir()), [])

    def test_incomplete_discovery_fails_before_metadata_classification(self) -> None:
        input_dir = self.root / "bursts"
        burst_dir = input_dir / "S1D_IW_SLC__intermediate-2BCD" / "vv"
        burst_dir.mkdir(parents=True)
        (burst_dir / "t001_iw2_vv.tiff").write_bytes(b"tiff")
        with self.assertRaises(worker.WorkerError) as caught:
            worker.discover_bursts(input_dir)
        self.assertEqual(caught.exception.code, "BURST_ASSET_PAIR_INCOMPLETE")

    def test_probe_handles_stubbed_available_and_missing_runtime(self) -> None:
        package = types.ModuleType("burst2safe")
        package.__path__ = []
        module = types.ModuleType("burst2safe.local2safe")
        module.local2safe = lambda *args, **kwargs: None
        with patch.dict(sys.modules, {"burst2safe": package, "burst2safe.local2safe": module}), patch.object(
            worker.importlib.metadata, "version", return_value="0.8.0"
        ), patch.object(worker.importlib, "import_module", side_effect=lambda name: (_ for _ in ()).throw(ImportError(name)) if name == "osgeo.gdal" else importlib.import_module(name)):
            response = worker.probe_job({})
        self.assertTrue(response["burst2safe_available"])
        self.assertEqual(response["burst2safe_version"], "0.8.0")
        self.assertFalse(response["gdal_available"])
        with patch.dict(sys.modules, {"burst2safe": package, "burst2safe.local2safe": types.ModuleType("burst2safe.local2safe")}):
            response = worker.probe_job({})
        self.assertFalse(response["burst2safe_available"])


if __name__ == "__main__":
    unittest.main()
