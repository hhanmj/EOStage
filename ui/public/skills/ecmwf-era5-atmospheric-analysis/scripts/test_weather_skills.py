#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 EOStage Contributors
# SPDX-License-Identifier: Apache-2.0
"""100% offline unit tests for ecmwf-era5-atmospheric-analysis skill scripts."""

from __future__ import annotations

import ast
from datetime import datetime, timezone
import hashlib
import importlib.util
import io
import json
import math
from pathlib import Path
import struct
import tempfile
import unittest
import urllib.error


def _load_script(name: str, filename: str):
    path = Path(__file__).resolve().parent / filename
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class _FakeResponse(io.BytesIO):
    def __init__(self, data: bytes, status: int = 200, headers: dict[str, str] | None = None) -> None:
        super().__init__(data)
        self.status = status
        self.headers = headers or {"Content-Length": str(len(data))}

    def __enter__(self):
        return self

    def __exit__(self, *args):
        return False


class ArcoEra5ProfileTests(unittest.TestCase):
    def setUp(self) -> None:
        self.mod = _load_script("arco_era5_profile_mod", "arco_era5_profile.py")

    def test_longitude_normalization_and_antimeridian_split(self) -> None:
        self.assertAlmostEqual(self.mod.normalize_lon_360(-122.5), 237.5)
        self.assertAlmostEqual(self.mod.normalize_lon_360(0.0), 0.0)
        self.assertAlmostEqual(self.mod.normalize_lon_360(360.0), 0.0)
        self.assertAlmostEqual(self.mod.normalize_lon_360(-180.0), 180.0)

        # Standard western hemisphere bbox -> single slice
        single = self.mod.normalize_and_split_aoi([-122.5, 37.5, -121.5, 38.5])
        self.assertEqual(len(single), 1)
        self.assertAlmostEqual(single[0]["west"], 237.5)
        self.assertAlmostEqual(single[0]["east"], 238.5)

        # Antimeridian crossing bbox in [-180, 180] -> contiguous [178, 182] in [0, 360)
        anti = self.mod.normalize_and_split_aoi([178.0, -20.0, -178.0, -16.0])
        self.assertEqual(len(anti), 1)
        self.assertAlmostEqual(anti[0]["west"], 178.0)
        self.assertAlmostEqual(anti[0]["east"], 182.0)

        # Prime-meridian crossing bbox -> splits into [358, 360) and [0, 2]
        split = self.mod.normalize_and_split_aoi([-2.0, 51.0, 2.0, 52.0])
        self.assertEqual(len(split), 2)
        self.assertAlmostEqual(split[0]["west"], 358.0)
        self.assertAlmostEqual(split[0]["east"], 360.0)
        self.assertAlmostEqual(split[1]["west"], 0.0)
        self.assertAlmostEqual(split[1]["east"], 2.0)

        idx0 = self.mod.grid_indices_for_slice(split[0])
        self.assertEqual(idx0["lon_stop"], 1439)

    def test_hourly_epoch_bracketing(self) -> None:
        dt = self.mod.parse_utc_epoch("2025-07-14T13:30:00Z")
        b = self.mod.bracket_hourly_epoch(dt)
        self.assertEqual(b["t0_utc"], "2025-07-14T13:00:00Z")
        self.assertEqual(b["t1_utc"], "2025-07-14T14:00:00Z")
        self.assertAlmostEqual(b["weight_t1"], 0.5)
        self.assertAlmostEqual(b["weight_t0"], 0.5)

        compact = self.mod.parse_utc_epoch("20250714T132142Z")
        self.assertEqual(compact, datetime(2025, 7, 14, 13, 21, 42, tzinfo=timezone.utc))
        b2 = self.mod.bracket_hourly_epoch(compact)
        self.assertAlmostEqual(b2["weight_t1"], (21 * 60 + 42) / 3600.0, places=5)

    def test_zarr_v3_and_v2_metadata_parsing(self) -> None:
        v3_meta = {
            "zarr_format": 3,
            "node_type": "group",
            "attributes": {
                "valid_time_start": "1940-01-01T00:00:00Z",
                "valid_time_stop": "2026-09-30T23:00:00Z",
                "valid_time_stop_era5t": "2026-12-25T23:00:00Z",
                "last_updated": "2026-12-26T04:00:00Z",
            },
            "consolidated_metadata": {
                "metadata": {
                    "surface_pressure": {
                        "node_type": "array",
                        "shape": [750000, 721, 1440],
                        "data_type": "float32",
                        "chunk_grid": {"configuration": {"chunk_shape": [1, 721, 1440]}},
                    },
                    "total_column_water_vapour": {
                        "node_type": "array",
                        "shape": [750000, 721, 1440],
                        "data_type": "float32",
                        "chunk_grid": {"configuration": {"chunk_shape": [1, 721, 1440]}},
                    },
                }
            },
        }
        parsed_v3 = self.mod.parse_zarr_metadata(v3_meta)
        self.assertEqual(parsed_v3["zarr_format"], 3)
        self.assertEqual(parsed_v3["array_count"], 2)
        self.assertEqual(parsed_v3["available_canonical_variables"], ["sp", "tcwv"])

        # Mocked HTTP fetch path
        def fake_opener(req, timeout=None):
            self.assertEqual(req.full_url, self.mod.build_zarr_metadata_url("v3"))
            return _FakeResponse(json.dumps(v3_meta).encode("utf-8"))

        fetched = self.mod.fetch_zarr_metadata(store_format="v3", opener=fake_opener)
        self.assertEqual(fetched["valid_time_stop_era5t"], "2026-12-25T23:00:00Z")

        v2_meta = {
            "zarr_consolidated_format": 1,
            "metadata": {
                ".zattrs": {"valid_time_start": "1940-01-01", "valid_time_stop": "2026-09-30"},
                "2m_temperature/.zarray": {"shape": [100, 721, 1440], "chunks": [1, 721, 1440], "dtype": "<f4"},
            },
        }
        parsed_v2 = self.mod.parse_zarr_metadata(v2_meta)
        self.assertEqual(parsed_v2["zarr_format"], 2)
        self.assertEqual(parsed_v2["available_canonical_variables"], ["t2m"])

    def test_physics_saastamoinen_bevis_vertical_and_los_within_half_mm(self) -> None:
        # Reference 1: Standard sea-level mid-latitude atmosphere (P=1013.25 hPa, lat=45 deg, h=0)
        zhd_ref_mm = 2306.9676
        zhd_calc = self.mod.saastamoinen_zhd_mm(1013.25, lat_deg=45.0, height_m=0.0)
        self.assertLess(abs(zhd_calc - zhd_ref_mm), 0.5)

        # Reference 2: Elevated station (P=800 hPa, lat=30 deg, h=2000 m)
        expected_elev_mm = (0.0022768 * 800.0 / (1.0 - 0.00266 * math.cos(math.radians(60.0)) - 0.00028 * 2.0)) * 1000.0
        self.assertLess(
            abs(self.mod.saastamoinen_zhd_mm(800.0, lat_deg=30.0, height_m=2000.0) - expected_elev_mm),
            0.05,
        )

        # Reference 3: Askne & Nordius / Bevis ZWD for TCWV=20 kg/m2, T2m=288.15 K (~126.80 mm)
        zwd_calc = self.mod.fast_zwd_from_tcwv_mm(20.0, t2m_k=288.15)
        self.assertLess(abs(zwd_calc - 126.803), 0.5)

        # Reference 4: Synthetic hydrostatic dry atmosphere vertical integral vs Saastamoinen
        # Build fine hydrostatic column from z=0 to z=45000 m (isothermal T=250 K -> exact p(z))
        t_iso = 250.0
        p0 = 1013.25
        g0 = self.mod.G0
        r_d = 287.058
        zs = [i * 250.0 for i in range(181)]
        pressures = [p0 * math.exp(-(g0 * z) / (r_d * t_iso)) for z in zs]
        temps = [t_iso] * len(zs)
        qs = [0.0] * len(zs)
        phis = [z * g0 for z in zs]
        integ = self.mod.integrate_profile_ztd_mm(
            pressures, temps, qs, phis, lat_deg=45.0, surface_height_m=0.0
        )
        # Dry profile -> ZWD exactly 0.0 mm
        self.assertAlmostEqual(integ["zwd_mm"], 0.0, places=4)
        # Verify hydrostatic refractivity integral agrees closely with Saastamoinen (~2307 mm)
        # (k1*Rd/g0 = 77.60*287.058/(100*9.80665) = 2.2715 vs Davis 2.2768 => ~5 mm systematic)
        self.assertGreater(integ["zhd_mm"], 2295.0)
        self.assertLess(integ["zhd_mm"], 2315.0)

        # Reference 5: LOS projection at 60 deg (cos(60)=0.5 -> exactly 2x zenith diff)
        los = self.mod.project_los_delay_mm(2400.0, 2350.0, incidence_angle_deg=60.0)
        self.assertLess(abs(los - 100.0), 0.01)

    def test_host_allowlist_ssrf_and_bounded_size_rejection(self) -> None:
        bad_urls = [
            "http://storage.googleapis.com/gcp-public-data-arco-era5/ar/zarr.json",
            "https://evil.example.org/payload.json",
            "https://127.0.0.1/metadata",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/internal",
            "https://user:pass@storage.googleapis.com/file",
            "https://storage.googleapis.com:8443/file",
            "https://localhost/file",
        ]
        for url in bad_urls:
            with self.assertRaises(self.mod.SecurityError, msg=url):
                self.mod.validate_https_url(url)

        # Bounded reader fails closed when stream exceeds max_bytes
        with self.assertRaises(self.mod.SecurityError):
            self.mod.read_bounded_bytes(io.BytesIO(b"A" * 1024), 512)

        # Allowlisted GCS URL passes
        self.assertTrue(self.mod.build_zarr_chunk_url("tcwv", (123, 0, 0)).startswith("https://storage.googleapis.com/"))


class TropoCrosscheckTests(unittest.TestCase):
    def setUp(self) -> None:
        self.mod = _load_script("tropo_crosscheck_mod", "tropo_crosscheck.py")

    def test_offline_ast_has_zero_network_subprocess_or_dynamic_exec(self) -> None:
        script_path = Path(__file__).resolve().parent / "tropo_crosscheck.py"
        tree = ast.parse(script_path.read_text(encoding="utf-8"))
        banned_imports = {
            "urllib", "http", "socket", "ssl", "requests", "httpx",
            "aiohttp", "ftplib", "subprocess", "pty", "pickle", "ctypes", "marshal",
        }
        for node in ast.walk(tree):
            if isinstance(node, ast.Import):
                for alias in node.names:
                    self.assertNotIn(alias.name.split(".")[0], banned_imports)
            elif isinstance(node, ast.ImportFrom):
                top = (node.module or "").split(".")[0]
                self.assertNotIn(top, banned_imports)
            elif isinstance(node, ast.Call) and isinstance(node.func, ast.Name):
                self.assertNotIn(node.func.id, {"eval", "exec", "compile", "__import__"})

    def test_crosscheck_stats_outliers_and_stratification(self) -> None:
        era5 = [2300.0, 2310.0, 2320.0, 2330.0, 2340.0]
        gacos = [2302.0, 2311.0, 2319.0, 2331.0, 2375.0]  # last epoch outlier (+35 mm)
        elevs = [0.0, 500.0, 1000.0, 1500.0, 2000.0]
        epochs = ["20250101", "20250113", "20250125", "20250206", "20250218"]
        report = self.mod.crosscheck_series(
            era5,
            gacos,
            epochs=epochs,
            elevations_m=elevs,
            incidence_angle_deg=60.0,
            outlier_threshold_mm=25.0,
        )
        self.assertGreater(report["pearson_r"], 0.90)
        self.assertEqual(report["outlier_count"], 1)
        self.assertEqual(report["outliers"][0]["epoch"], "20250218")
        self.assertAlmostEqual(report["los_rmse_mm"], report["rmse_mm"] * 2.0, places=3)
        # Slope = 40 mm / 2 km = 20 mm/km; relief = 2 km -> 40 mm > 15 mm => HIGH
        self.assertEqual(report["era5_stratification"]["risk_flag"], "STRATIFIED_TROPO_HIGH")
        self.assertAlmostEqual(report["era5_stratification"]["gradient_mm_km"], 20.0, places=3)

    def test_gacos_binary_ztd_and_rsc_reader(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            ztd_path = Path(tmp) / "20250101.ztd"
            rsc_path = Path(tmp) / "20250101.ztd.rsc"
            rsc_path.write_text(
                "WIDTH 2\nFILE_LENGTH 2\nX_FIRST -122.0\nY_FIRST 38.0\nX_STEP 0.5\nY_STEP -0.5\n",
                encoding="utf-8",
            )
            ztd_path.write_bytes(struct.pack("<4f", 2.30, 2.31, 2.32, 2.33))
            grid, meta = self.mod.read_gacos_ztd_grid(ztd_path)
            sampled = self.mod.sample_gacos_ztd_mm(grid, meta, lat_deg=37.5, lon_deg=-121.5)
            self.assertAlmostEqual(sampled, 2330.0, places=1)


class CdsV2FetchTests(unittest.TestCase):
    def setUp(self) -> None:
        self.mod = _load_script("cds_v2_fetch_mod", "cds_v2_fetch.py")
        self.fake_secret = "synthetic-cds-token-0001-must-not-leak"

    def test_presence_only_credential_status(self) -> None:
        status = self.mod.credential_status(env={"CDSAPI_KEY": self.fake_secret}, rc_path=Path("/nonexistent"))
        self.assertEqual(status, {"configured": True, "source": "env"})
        self.assertNotIn(self.fake_secret, json.dumps(status))

        empty = self.mod.credential_status(env={}, rc_path=Path("/nonexistent"))
        self.assertEqual(empty, {"configured": False, "source": "none"})

    def test_http_403_licence_trap_and_secret_scrubbing(self) -> None:
        licence_url = (
            "https://cds.climate.copernicus.eu/datasets/"
            "reanalysis-era5-pressure-levels?tab=download#manage-licences"
        )
        err_payload = json.dumps(
            {
                "title": "Required licences not accepted",
                "detail": f"Accept terms at {licence_url} (token={self.fake_secret})",
            }
        ).encode("utf-8")

        def opener_403(req, timeout=None):
            self.assertEqual(req.get_header("Private-token"), self.fake_secret)
            self.assertNotIn(self.fake_secret, req.full_url)
            raise urllib.error.HTTPError(
                req.full_url, 403, "Forbidden", hdrs=None, fp=io.BytesIO(err_payload)
            )

        payload = self.mod.build_execute_payload(
            variables=["geopotential"],
            year=["2025"],
            month=["07"],
            day=["14"],
            time_utc=["13:00"],
            area_nwse=[38.5, -122.5, 37.5, -121.5],
        )
        report = self.mod.submit_and_poll(
            "reanalysis-era5-pressure-levels",
            payload,
            api_key=self.fake_secret,
            opener=opener_403,
        )
        self.assertEqual(report["licence_url"], licence_url)
        self.assertIn("blocked", report)
        self.assertNotIn(self.fake_secret, json.dumps(report))
        self.assertIn("<redacted>", report["why"])

    def test_async_job_polling_and_bounded_download(self) -> None:
        artifact_bytes = b"NETCDF-SYNTHETIC-FIXTURE-PAYLOAD"
        dl_url = "https://storage.googleapis.com/gcp-public-data-arco-era5/mock_result.nc"
        calls: list[tuple[str, str]] = []
        poll_count = 0

        def fake_opener(req, timeout=None):
            nonlocal poll_count
            calls.append((req.get_method(), req.full_url))
            if req.full_url.endswith("/execute"):
                self.assertEqual(req.get_header("Private-token"), self.fake_secret)
                return _FakeResponse(json.dumps({"jobID": "job-abc-123"}).encode("utf-8"), status=201)
            if req.full_url.endswith("/jobs/job-abc-123"):
                poll_count += 1
                state = "running" if poll_count == 1 else "successful"
                return _FakeResponse(json.dumps({"status": state}).encode("utf-8"))
            if req.full_url.endswith("/jobs/job-abc-123/results"):
                return _FakeResponse(json.dumps({"asset": {"value": {"href": dl_url}}}).encode("utf-8"))
            if req.full_url == dl_url:
                self.assertIsNone(req.get_header("Private-token"))
                return _FakeResponse(artifact_bytes)
            raise AssertionError(f"Unexpected URL: {req.full_url}")

        sleeps: list[float] = []
        with tempfile.TemporaryDirectory() as tmp:
            out_path = Path(tmp) / "era5.nc"
            payload = self.mod.build_execute_payload(
                variables=["surface_pressure"],
                year=["2025"],
                month=["07"],
                day=["14"],
                time_utc=["13:00"],
            )
            result = self.mod.submit_and_poll(
                "reanalysis-era5-single-levels",
                payload,
                api_key=self.fake_secret,
                output_path=out_path,
                opener=fake_opener,
                sleep_fn=sleeps.append,
                monotonic_fn=lambda: 0.0,
            )
            self.assertEqual(result["status"], "successful")
            self.assertEqual(result["sha256"], hashlib.sha256(artifact_bytes).hexdigest())
            self.assertEqual(out_path.read_bytes(), artifact_bytes)
            self.assertEqual(sleeps, [2.0])
            self.assertNotIn(self.fake_secret, json.dumps(result))

    def test_host_allowlist_and_dataset_id_traversal_rejected(self) -> None:
        with self.assertRaises(ValueError):
            self.mod.build_execute_url("../../etc/passwd")
        with self.assertRaises(self.mod.SecurityError):
            self.mod.validate_https_url("https://evil.example.org/api/retrieve/v1/jobs/1")
        with self.assertRaises(self.mod.SecurityError):
            self.mod.validate_https_url("http://cds.climate.copernicus.eu/api")
        with self.assertRaises(self.mod.SecurityError):
            self.mod.validate_https_url("https://192.168.1.10/api")

        scrubbed = self.mod.scrub_secrets(
            "Header PRIVATE-TOKEN: fixture-header-val and param=%s" % self.fake_secret,
            (self.fake_secret,),
        )
        self.assertNotIn("fixture-header-val", scrubbed)
        self.assertNotIn(self.fake_secret, scrubbed)


if __name__ == "__main__":
    unittest.main()
