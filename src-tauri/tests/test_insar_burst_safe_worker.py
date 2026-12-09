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


def manifest(
    platform: str,
    orbit: int,
    date: str,
    resource_level: str,
    *,
    swath: str = "IW3",
    polarization: str = "VV",
    datatake: int = 41564,
    swaths: tuple[str, ...] | None = None,
    polarizations: tuple[str, ...] | None = None,
) -> str:
    """Realistic ESA/ASF 0.xml: SL1__/SL2__ resources and decimal take ID."""
    swath_tags = "".join(f"<s1sarl1:swath>{value}</s1sarl1:swath>" for value in (swaths or (swath,)))
    polarization_tags = "".join(f"<s1sarl1:polarisation>{value}</s1sarl1:polarisation>" for value in (polarizations or (polarization,)))
    return f'''<?xml version="1.0" encoding="UTF-8"?>
<xfdu:XFDU xmlns:xfdu="urn:esa:xfdu:1.0" xmlns:safe="http://www.esa.int/safe/sentinel-1.0" xmlns:s1sarl1="http://www.esa.int/safe/sentinel-1.0/sarl1/s1-sarl1.xsd">
  <metadataSection ID="metadata">
    <metadataObject ID="platform"><metadataWrap><xmlData>
      <safe:platform><safe:familyName>SENTINEL-1</safe:familyName><safe:number>{platform}</safe:number></safe:platform>
    </xmlData></metadataWrap></metadataObject>
    <metadataObject ID="generalProductInformation"><metadataWrap><xmlData>
      <safe:generalProductInformation><safe:productType>SLC</safe:productType></safe:generalProductInformation>
    </xmlData></metadataWrap></metadataObject>
    <metadataObject ID="acquisitionPeriod"><metadataWrap><xmlData>
      <safe:acquisitionPeriod><safe:startTime>{date[:10]}T06:11:22.123456Z</safe:startTime><safe:stopTime>{date[:10]}T06:11:35.654321Z</safe:stopTime></safe:acquisitionPeriod>
    </xmlData></metadataWrap></metadataObject>
    <metadataObject ID="measurementOrbitReference"><metadataWrap><xmlData>
      <safe:orbitReference>
        <safe:orbitNumber>{orbit}</safe:orbitNumber><safe:orbitNumber>{orbit}</safe:orbitNumber>
        <safe:relativeOrbitNumber>17</safe:relativeOrbitNumber>
        <safe:extension><safe:orbitProperties><safe:pass>Descending</safe:pass><safe:ascendingNodeTime>2026-10-06T00:00:00.000000Z</safe:ascendingNodeTime></safe:orbitProperties></safe:extension>
      </safe:orbitReference>
    </xmlData></metadataWrap></metadataObject>
  </metadataSection>
  <metadata><adsHeader>
    <s1sarl1:missionId>S1{platform}</s1sarl1:missionId>
    <s1sarl1:mode>{swath[:2]}</s1sarl1:mode>
    {swath_tags}
    {polarization_tags}
    <s1sarl1:missionDataTakeID>{datatake}</s1sarl1:missionDataTakeID>
  </adsHeader></metadata>
  <dataObjectSection>
    <dataObject ID="measurement"><byteStream><fileLocation href="measurement/{resource_level}"/></byteStream></dataObject>
  </dataObjectSection>
</xfdu:XFDU>'''


def make_burst(
    root: Path,
    folder: str,
    platform: str,
    orbit: int,
    date: str,
    level: str,
    *,
    swath: str = "IW3",
    polarization: str = "VV",
    datatake: int = 41564,
    filename: str = "0",
    swaths: tuple[str, ...] | None = None,
    polarizations: tuple[str, ...] | None = None,
) -> tuple[Path, Path]:
    burst_dir = root / folder
    burst_dir.mkdir(parents=True, exist_ok=True)
    tiff = burst_dir / f"{filename}.tiff"
    xml = burst_dir / f"{filename}.xml"
    tiff.write_bytes((f"tiff-fixture:{folder}:{filename}".encode()) * 13)
    xml.write_text(manifest(platform, orbit, date, level, swath=swath, polarization=polarization, datatake=datatake, swaths=swaths, polarizations=polarizations), encoding="utf-8")
    return tiff, xml


def snapshot(paths: list[Path]) -> dict[Path, tuple[int, str]]:
    return {path: (path.stat().st_size, hashlib.sha256(path.read_bytes()).hexdigest()) for path in paths}


def stub_local2safe(calls: list, created: list[Path] | None = None):
    package = types.ModuleType("burst2safe")
    package.__path__ = []
    module = types.ModuleType("burst2safe.local2safe")

    def local2safe(tree, *, all_anns, keep_files, work_dir):
        calls.append((tree, all_anns, keep_files, Path(work_dir)))
        safe = Path(work_dir) / "fixture_product.SAFE"
        safe.mkdir()
        (safe / "manifest.safe").write_text("<xfdu/>", encoding="utf-8")
        if created is not None:
            created.append(safe)
        return safe

    module.local2safe = local2safe
    return {"burst2safe": package, "burst2safe.local2safe": module}


class BurstSafeWorkerTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="eostage-burst-safe-test-")
        self.root = Path(self.temp.name)

    def tearDown(self) -> None:
        self.temp.cleanup()

    def test_real_manifest_and_eostage_folder_reconstruct_ten_field_slc_name(self) -> None:
        input_dir = self.root / "S1A_IW_SLC__1SV_20200101T000000_20200101T000030_000001_000001_0001" / "bursts"
        tiff, xml = make_burst(
            input_dir,
            "S1_078090_IW3_20261006T054934_VV_A25C-BURST",
            "D",
            4019,
            "2026-10-06",
            "SL1__",
            datatake=0xA25C,
        )
        bursts = worker.discover_bursts(input_dir)
        self.assertEqual(bursts[0]["swath"], "IW3")
        self.assertEqual(bursts[0]["polarization"], "VV")
        self.assertEqual(bursts[0]["beam"], "IW")
        trees = worker.build_orbit_trees(bursts)
        expected = "S1D_IW_SLC__1SV_20261006T061122_20261006T061135_004019_00A25C_A25C"
        self.assertEqual(list(trees[4019]), [expected])
        self.assertIsNotNone(worker.SLC_RE.fullmatch(expected))
        self.assertEqual(expected.split("_")[-2:], ["00A25C", "A25C"])
        leaf = trees[4019][expected]["IW3"]["VV"]["0"]
        self.assertEqual(leaf["DATA"], str(tiff))
        self.assertEqual(leaf["METADATA"], str(xml))
        self.assertNotIn("SL1__", expected)
        decimal_take_xml = worker.ET.fromstring(manifest("D", 4019, "2026-10-06", "SL1__", datatake=415640))
        self.assertEqual(worker.mission_data_take(decimal_take_xml), f"{415640:06X}")

    def test_multi_swath_manifest_uses_local_iw3_for_eostage_and_canonical_layouts(self) -> None:
        all_swaths = ("IW1", "IW2", "IW3")
        for layout in ("eostage", "canonical"):
            with self.subTest(layout=layout):
                input_dir = self.root / layout
                if layout == "eostage":
                    make_burst(
                        input_dir,
                        "S1_078090_IW3_20261006T054934_VV_A25C-BURST",
                        "D",
                        4019,
                        "2026-10-06",
                        "SL1__",
                        swaths=all_swaths,
                    )
                else:
                    burst_dir = input_dir / "S1D_IW_SLC__1SV_20261006T061122_20261006T061135_004019_00A25C_A25C" / "IW3" / "VV"
                    burst_dir.mkdir(parents=True)
                    (burst_dir / "6.tiff").write_bytes(b"tiff")
                    (burst_dir / "6.xml").write_text(manifest("D", 4019, "2026-10-06", "SL1__", swaths=all_swaths))
                bursts = worker.discover_bursts(input_dir)
                trees = worker.build_orbit_trees(bursts)
                slc_name = next(iter(trees[4019]))
                self.assertIn("IW3", trees[4019][slc_name])
                self.assertNotIn("IW1", trees[4019][slc_name])
                self.assertEqual(set(trees[4019][slc_name]["IW3"]["VV"]), {"0" if layout == "eostage" else "6"})

    def test_dual_polarization_scene_shares_one_parent_slc_name(self) -> None:
        input_dir = self.root / "bursts"
        both_pols = ("VV", "VH")
        make_burst(
            input_dir,
            "S1_078090_IW3_20261006T054934_VV_A25C-BURST",
            "D",
            4019,
            "2026-10-06",
            "SL1__",
            polarization="VV",
            polarizations=both_pols,
        )
        make_burst(
            input_dir,
            "S1_078090_IW3_20261006T054934_VH_A25C-BURST",
            "D",
            4019,
            "2026-10-06",
            "SL1__",
            polarization="VH",
            polarizations=both_pols,
        )
        trees = worker.build_orbit_trees(worker.discover_bursts(input_dir))
        self.assertEqual(len(trees[4019]), 1)
        slc_name = next(iter(trees[4019]))
        self.assertIn("_SLC__1SDV_", slc_name)
        self.assertEqual(set(trees[4019][slc_name]["IW3"]), {"VV", "VH"})
        self.assertEqual(set(trees[4019][slc_name]["IW3"]["VV"]), {"0"})
        self.assertEqual(set(trees[4019][slc_name]["IW3"]["VH"]), {"0"})

    def test_multi_orbit_manifest_reconstruction_and_lossless_export(self) -> None:
        input_dir = self.root / "bursts"
        first = make_burst(input_dir, "S1_078090_IW3_20261006T054934_VV_A25C-BURST", "D", 4019, "2026-10-06", "SL1__")
        second = make_burst(
            input_dir,
            "S1_078091_EW2_20261007T054934_VH_A25D-BURST",
            "C",
            54321,
            "2026-10-07",
            "SL2__",
            swath="EW2",
            polarization="VH",
            datatake=0xA25D,
        )
        before = snapshot([first[0], first[1], second[0], second[1]])
        calls = []
        created = []
        job = {"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(self.root / "out"), "all_anns": True}
        with patch.dict(sys.modules, stub_local2safe(calls, created)):
            result = worker.export_job(job)
        self.assertTrue(result["source_files_preserved"])
        self.assertEqual(before, snapshot([first[0], first[1], second[0], second[1]]))
        self.assertEqual([call[0] for call in calls], [
            {key: value for key, value in calls[0][0].items() if key.startswith("S1D_")},
            {key: value for key, value in calls[1][0].items() if key.startswith("S1C_")},
        ])
        self.assertEqual([Path(call[3]).name for call in calls], ["orbit_004019", "orbit_054321"])
        for tree, all_anns, keep_files, work_dir in calls:
            self.assertTrue(all_anns)
            self.assertTrue(keep_files)
            self.assertEqual(work_dir.parent, Path(result["staging_dir"]))
            slc_name = next(iter(tree))
            self.assertRegex(slc_name, r"^S1[CD]_(IW|EW)_SLC__1S[A-Z]+_\d{8}T\d{6}_\d{8}T\d{6}_\d{6}_[0-9A-F]{6}_[0-9A-F]{4}$")
        self.assertEqual({Path(path) for path in result["safe_dirs"]}, set(created))
        self.assertFalse((self.root / "out" / "fixture_product.SAFE").exists())

    def test_precreated_empty_staging_dir_matches_rust_host_contract(self) -> None:
        input_dir = self.root / "bursts"
        make_burst(input_dir, "S1_078090_IW3_20261006T054934_VV_A25C-BURST", "D", 4019, "2026-10-06", "SL1__")
        output_dir = self.root / "out"
        output_dir.mkdir()
        staging_dir = output_dir / ".eostage-burst2safe-host-owned"
        staging_dir.mkdir()
        calls = []
        job = {
            "mode": "export",
            "burst_input_dir": str(input_dir),
            "output_dir": str(output_dir),
            "staging_dir": str(staging_dir),
        }
        with patch.dict(sys.modules, stub_local2safe(calls)):
            result = worker.export_job(job)
        self.assertEqual(Path(result["staging_dir"]), staging_dir.resolve())
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][3].parent, staging_dir.resolve())
        self.assertTrue(result["source_files_preserved"])

    def test_non_empty_staging_dir_is_rejected_without_calling_local2safe(self) -> None:
        input_dir = self.root / "bursts"
        make_burst(input_dir, "S1_078090_IW3_20261006T054934_VV_A25C-BURST", "D", 4019, "2026-10-06", "SL1__")
        output_dir = self.root / "out"
        output_dir.mkdir()
        staging_dir = output_dir / ".eostage-burst2safe-host-owned"
        staging_dir.mkdir()
        sentinel = staging_dir / "must-remain.txt"
        sentinel.write_text("host-owned", encoding="utf-8")
        calls = []
        job = {
            "mode": "export",
            "burst_input_dir": str(input_dir),
            "output_dir": str(output_dir),
            "staging_dir": str(staging_dir),
        }
        with patch.dict(sys.modules, stub_local2safe(calls)):
            with self.assertRaises(worker.WorkerError) as caught:
                worker.export_job(job)
        self.assertEqual(caught.exception.code, "BURST_OUTPUT_DIR_INVALID")
        self.assertEqual(calls, [])
        self.assertEqual(sentinel.read_text(encoding="utf-8"), "host-owned")

    def test_multi_burst_single_directory_preserves_every_stem_and_hash(self) -> None:
        input_dir = self.root / "bursts"
        folder = "S1_078090_IW3_20261006T054934_VV_A25C-BURST"
        first = make_burst(input_dir, folder, "D", 4019, "2026-10-06", "SL1__", filename="t001")
        second = make_burst(input_dir, folder, "D", 4019, "2026-10-06", "SL1__", filename="t002")
        before = snapshot([first[0], first[1], second[0], second[1]])
        bursts = worker.discover_bursts(input_dir)
        self.assertEqual(len(bursts), 2)
        trees = worker.build_orbit_trees(bursts)
        slc_name = next(iter(trees[4019]))
        self.assertEqual(set(trees[4019][slc_name]["IW3"]["VV"]), {"1", "2"})
        calls = []
        with patch.dict(sys.modules, stub_local2safe(calls)):
            result = worker.export_job({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(self.root / "out")})
        self.assertEqual(len(calls), 1)
        self.assertEqual(set(calls[0][0][slc_name]["IW3"]["VV"]), {"1", "2"})
        self.assertTrue(result["source_files_preserved"])
        self.assertEqual(before, snapshot([first[0], first[1], second[0], second[1]]))

    def test_mixed_valid_and_incomplete_stems_fail_closed_without_cross_wiring(self) -> None:
        input_dir = self.root / "bursts"
        folder = "S1_078090_IW3_20261006T054934_VV_A25C-BURST"
        make_burst(input_dir, folder, "D", 4019, "2026-10-06", "SL1__", filename="t001")
        (input_dir / folder / "t002.tiff").write_bytes(b"unmatched")
        output = self.root / "out"
        job_path = self.root / "job.json"
        job_path.write_text(json.dumps({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)}))
        stdout = io.StringIO()
        with redirect_stdout(stdout), redirect_stderr(io.StringIO()):
            exit_code = worker.main(["insar_burst_safe_worker.py", str(job_path)])
        self.assertEqual(exit_code, 1)
        payload = json.loads(stdout.getvalue().strip().removeprefix(worker.RESULT_PREFIX))
        self.assertFalse(payload["ok"])
        self.assertEqual(payload["error_code"], "BURST_ASSET_PAIR_INCOMPLETE")
        self.assertFalse(output.exists())

    def test_case_colliding_duplicate_extension_fails_closed(self) -> None:
        input_dir = self.root / "bursts"
        folder = input_dir / "S1_078090_IW3_20261006T054934_VV_A25C-BURST"
        folder.mkdir(parents=True)
        (folder / "T001.tiff").write_bytes(b"one")
        (folder / "t001.TIFF").write_bytes(b"two")
        (folder / "t001.xml").write_text(manifest("D", 4019, "2026-10-06", "SL1__"))
        # macOS's default case-insensitive filesystem collapses these two
        # directory entries; emulate a case-sensitive host to exercise the
        # duplicate-extension admission branch itself.
        with patch.object(worker.os, "walk", return_value=[(str(folder), [], ["T001.tiff", "t001.TIFF", "t001.xml"])]):
            with self.assertRaises(worker.WorkerError) as caught:
                worker.discover_bursts(input_dir)
        self.assertEqual(caught.exception.code, "BURST_ASSET_PAIR_INCOMPLETE")

    def test_invalid_iw4_folder_is_rejected(self) -> None:
        input_dir = self.root / "bursts"
        folder = input_dir / "S1_078090_IW4_20261006T054934_VV_A25C-BURST"
        folder.mkdir(parents=True)
        (folder / "0.tiff").write_bytes(b"tiff")
        (folder / "0.xml").write_text(manifest("D", 4019, "2026-10-06", "SL1__"))
        with self.assertRaises(worker.WorkerError) as caught:
            worker.build_orbit_trees(worker.discover_bursts(input_dir))
        self.assertEqual(caught.exception.code, "BURST_METADATA_INVALID")

    def test_canonical_slc_granule_is_preferred(self) -> None:
        input_dir = self.root / "bursts"
        name = "S1A_IW_SLC__1SV_20261006T061122_20261006T061135_004019_00A25C_A25C"
        make_burst(input_dir, name, "A", 4019, "2026-10-06", "SL1__")
        trees = worker.build_orbit_trees(worker.discover_bursts(input_dir))
        self.assertEqual(list(trees[4019]), [name])

    def test_incomplete_pairs_fail_closed_with_structured_error_and_no_output(self) -> None:
        for missing_xml in (True, False):
            with self.subTest(missing_xml=missing_xml):
                input_dir = self.root / f"bursts-{missing_xml}"
                burst_dir = input_dir / "S1_078090_IW3_20261006T054934_VV_A25C-BURST"
                burst_dir.mkdir(parents=True)
                if missing_xml:
                    (burst_dir / "0.tiff").write_bytes(b"tiff")
                else:
                    (burst_dir / "0.xml").write_text(manifest("D", 4019, "2026-10-06", "SL1__"))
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
                self.assertFalse(output.exists())

    def test_existing_safe_collision_never_calls_local2safe_or_clobbers(self) -> None:
        input_dir = self.root / "bursts"
        make_burst(input_dir, "S1_078090_IW3_20261006T054934_VV_A25C-BURST", "D", 4019, "2026-10-06", "SL1__")
        output = self.root / "out"
        existing = output / "important.SAFE"
        existing.mkdir(parents=True)
        marker = existing / "manifest.safe"
        marker.write_bytes(b"do-not-clobber")
        called = []
        with patch.dict(sys.modules, stub_local2safe(called)):
            with self.assertRaises(worker.WorkerError) as caught:
                worker.export_job({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)})
        self.assertEqual(caught.exception.code, "BURST_SAFE_DESTINATION_EXISTS")
        self.assertEqual(called, [])
        self.assertEqual(marker.read_bytes(), b"do-not-clobber")
        self.assertEqual(list(output.iterdir()), [existing])

    def test_source_tampering_discards_staging_product(self) -> None:
        input_dir = self.root / "bursts"
        tiff, _ = make_burst(input_dir, "S1_078090_IW3_20261006T054934_VV_A25C-BURST", "D", 4019, "2026-10-06", "SL1__")
        output = self.root / "out"

        def tamper(tree, *, all_anns, keep_files, work_dir):
            tiff.write_bytes(b"corrupted")
            safe = Path(work_dir) / "bad.SAFE"
            safe.mkdir()
            return safe

        modules = stub_local2safe([])
        modules["burst2safe.local2safe"].local2safe = tamper
        with patch.dict(sys.modules, modules):
            with self.assertRaises(worker.WorkerError) as caught:
                worker.export_job({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)})
        self.assertEqual(caught.exception.code, "BURST_SOURCE_FILE_CHANGED")
        self.assertEqual(list(output.iterdir()), [])

    def test_local2safe_failure_returns_structured_error_and_removes_staging(self) -> None:
        input_dir = self.root / "bursts"
        make_burst(input_dir, "S1_078090_IW3_20261006T054934_VV_A25C-BURST", "D", 4019, "2026-10-06", "SL1__")
        output = self.root / "out"

        def fail(tree, *, all_anns, keep_files, work_dir):
            (Path(work_dir) / "partial.SAFE").mkdir()
            raise RuntimeError("fixture conversion failure")

        modules = stub_local2safe([])
        modules["burst2safe.local2safe"].local2safe = fail
        with patch.dict(sys.modules, modules):
            with self.assertRaises(RuntimeError):
                worker.export_job({"mode": "export", "burst_input_dir": str(input_dir), "output_dir": str(output)})
        self.assertEqual(list(output.iterdir()), [])

    def test_probe_is_non_throwing_for_empty_and_incomplete_directories(self) -> None:
        package = types.ModuleType("burst2safe")
        package.__path__ = []
        module = types.ModuleType("burst2safe.local2safe")
        module.local2safe = lambda *args, **kwargs: None
        empty = self.root / "empty"
        empty.mkdir()
        incomplete = self.root / "incomplete"
        folder = incomplete / "S1_078090_IW3_20261006T054934_VV_A25C-BURST"
        folder.mkdir(parents=True)
        (folder / "0.tiff").write_bytes(b"tiff")
        with patch.dict(sys.modules, {"burst2safe": package, "burst2safe.local2safe": module}):
            for path, expected_valid, expected_incomplete in ((empty, 0, 0), (incomplete, 0, 1)):
                with self.subTest(path=path):
                    response = worker.probe_job({"mode": "probe", "burst_input_dir": str(path)})
                    self.assertTrue(response["burst2safe_available"])
                    self.assertEqual(response["valid_burst_pairs"], expected_valid)
                    self.assertEqual(response["incomplete_burst_dirs"], expected_incomplete)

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
