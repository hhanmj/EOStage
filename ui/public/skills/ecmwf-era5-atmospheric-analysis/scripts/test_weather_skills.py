#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 EOStage Contributors
# SPDX-License-Identifier: Apache-2.0
"""100% offline unit tests for ecmwf-era5-atmospheric-analysis skill scripts."""

from __future__ import annotations

import ast
from contextlib import redirect_stdout
from datetime import datetime, timezone
import hashlib
import http.client
import io
import json
import math
from pathlib import Path
import socket
import struct
import sys
import tempfile
import unittest
from unittest import mock
import urllib.error

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import arco_era5_profile
import cds_v2_fetch
import tropo_crosscheck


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
        self.mod = arco_era5_profile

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

        # Default metadata fetch uses Zarr v2 .zmetadata under the zarr-v3 dataset release prefix
        v2_meta = {
            "zarr_consolidated_format": 1,
            "metadata": {
                ".zattrs": {
                    "valid_time_start": "1940-01-01T00:00:00Z",
                    "valid_time_stop": "2026-09-30T23:00:00Z",
                    "valid_time_stop_era5t": "2026-12-25T23:00:00Z",
                },
                "2m_temperature/.zarray": {"shape": [100, 721, 1440], "chunks": [1, 721, 1440], "dtype": "<f4"},
            },
        }
        parsed_v2 = self.mod.parse_zarr_metadata(v2_meta)
        self.assertEqual(parsed_v2["zarr_format"], 2)
        self.assertEqual(parsed_v2["available_canonical_variables"], ["t2m"])
        self.assertEqual(parsed_v2["arrays"]["2m_temperature"]["dimension_separator"], ".")

        expected_default_meta_url = (
            "https://storage.googleapis.com/gcp-public-data-arco-era5/"
            "ar/full_37-1h-0p25deg-chunk-1.zarr-v3/.zmetadata"
        )
        self.assertEqual(self.mod.build_zarr_metadata_url(), expected_default_meta_url)
        self.assertEqual(
            self.mod.build_zarr_chunk_url("tcwv", (123, 0, 0)),
            "https://storage.googleapis.com/gcp-public-data-arco-era5/"
            "ar/full_37-1h-0p25deg-chunk-1.zarr-v3/total_column_water_vapour/123.0.0",
        )
        self.assertEqual(
            self.mod.build_zarr_chunk_url("tcwv", (123, 0, 0), store_format="v3"),
            "https://storage.googleapis.com/gcp-public-data-arco-era5/"
            "ar/full_37-1h-0p25deg-chunk-1.zarr-v3/total_column_water_vapour/c/123/0/0",
        )

        # Default fetch_zarr_metadata hits .zmetadata first
        def fake_default_opener(req, timeout=None):
            self.assertEqual(req.full_url, expected_default_meta_url)
            return _FakeResponse(json.dumps(v2_meta).encode("utf-8"))

        fetched_default = self.mod.fetch_zarr_metadata(opener=fake_default_opener)
        self.assertEqual(fetched_default["zarr_format"], 2)
        self.assertEqual(fetched_default["valid_time_stop_era5t"], "2026-12-25T23:00:00Z")

        # Falls back to zarr.json only when .zmetadata returns 404
        seen_meta_urls: list[str] = []

        def fake_fallback_opener(req, timeout=None):
            seen_meta_urls.append(req.full_url)
            if req.full_url.endswith("/.zmetadata"):
                raise urllib.error.HTTPError(
                    req.full_url, 404, "Not Found", hdrs=None, fp=io.BytesIO(b"")
                )
            return _FakeResponse(json.dumps(v3_meta).encode("utf-8"))

        fetched_fb = self.mod.fetch_zarr_metadata(opener=fake_fallback_opener)
        self.assertEqual(fetched_fb["zarr_format"], 3)
        self.assertEqual(len(seen_meta_urls), 2)
        self.assertTrue(seen_meta_urls[0].endswith(".zarr-v3/.zmetadata"))
        self.assertTrue(seen_meta_urls[1].endswith(".zarr-v3/zarr.json"))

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

    def test_p1_1_era5_37_level_exp_quadrature_and_surface_bounds(self) -> None:
        # Exact isothermal moist hydrostatic atmosphere on all 37 ERA5 pressure levels
        # T0 = 270 K, 1000 -> 1 hPa, e0 = 15 hPa, H_w = 2200 m
        t0 = 270.0
        p0 = 1000.0
        e0 = 15.0
        h_w = 2200.0
        g0 = self.mod.G0
        r_d = 287.058
        h_p = (r_d * t0) / g0
        eps = self.mod.EPSILON

        pressures = [float(p) for p in self.mod.ERA5_PRESSURE_LEVELS_HPA]
        zs = [-h_p * math.log(p / p0) for p in pressures]
        temps = [t0] * len(pressures)
        es = [e0 * math.exp(-z / h_w) for z in zs]
        qs = [(eps * e) / (p - (1.0 - eps) * e) for e, p in zip(es, pressures)]
        phis = [z * g0 for z in zs]

        integ = self.mod.integrate_profile_ztd_mm(
            pressures,
            temps,
            qs,
            phis,
            lat_deg=45.0,
            surface_height_m=0.0,
            include_top_residual=False,
        )
        # Analytic column integrals between z=0 (1000 hPa) and z_top (1 hPa)
        z_top = zs[-1]
        exact_zhd_mm = 1e-3 * (self.mod.K1_HYD * p0 / t0) * h_p * (1.0 - math.exp(-z_top / h_p))
        exact_zwd_mm = (
            1e-3
            * (self.mod.K2_PRIME * (e0 / t0) + self.mod.K3_WET * (e0 / (t0 * t0)))
            * h_w
            * (1.0 - math.exp(-z_top / h_w))
        )
        self.assertLess(abs(integ["zhd_mm"] - exact_zhd_mm), 0.5)
        self.assertLess(abs(integ["zwd_mm"] - exact_zwd_mm), 0.5)

        # surface_height_m >= top_height_m must fail closed with ValueError
        with self.assertRaises(ValueError):
            self.mod.integrate_profile_ztd_mm(
                pressures, temps, qs, phis, surface_height_m=z_top
            )
        with self.assertRaises(ValueError):
            self.mod.integrate_profile_ztd_mm(
                pressures, temps, qs, phis, surface_height_m=z_top + 100.0
            )

        # High-pressure coastal boundary: Ps = 1018 hPa (> 1000 hPa), z_1000 ~ +142 m
        shifted_phis = [(z + 142.0) * g0 for z in zs]
        without_sfc = self.mod.evaluate_sounding_payload(
            {
                "lat_deg": 45.0,
                "lon_deg": -122.0,
                "height_m": 0.0,
                "pressure_levels_hpa": pressures,
                "temperature_k": temps,
                "specific_humidity_kg_kg": qs,
                "geopotential_m2_s2": shifted_phis,
            }
        )
        with_sfc = self.mod.evaluate_sounding_payload(
            {
                "lat_deg": 45.0,
                "lon_deg": -122.0,
                "height_m": 0.0,
                "surface_pressure_hpa": 1018.0,
                "t2m_k": t0,
                "q_surface_kg_kg": qs[0],
                "pressure_levels_hpa": pressures,
                "temperature_k": temps,
                "specific_humidity_kg_kg": qs,
                "geopotential_m2_s2": shifted_phis,
            }
        )
        self.assertEqual(with_sfc["bottom_height_m"], 0.0)
        self.assertGreater(with_sfc["ztd_mm"] - without_sfc["ztd_mm"], 35.0)

    def test_p2_2_tun_fake_ip_dns_timeout_http_exception_and_cli_errors(self) -> None:
        # Literal 198.18.0.1 stays rejected
        with self.assertRaises(self.mod.SecurityError):
            self.mod.validate_https_url("https://198.18.0.1/gcp-public-data-arco-era5/zarr.json")

        # DNS Fake-IP 198.18.0.1 allowed for validated allowlisted domain
        fake_infos = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("198.18.0.1", 443))]
        with mock.patch.object(self.mod.socket, "getaddrinfo", return_value=fake_infos):
            self.assertEqual(
                self.mod.validate_https_url(
                    "https://storage.googleapis.com/gcp-public-data-arco-era5/ar/zarr.json",
                    resolve_dns=True,
                ),
                "https://storage.googleapis.com/gcp-public-data-arco-era5/ar/zarr.json",
            )

        # Non-finite / non-positive timeout_s and max_bytes rejected
        for bad_timeout in (float("nan"), float("inf"), 0.0, -5.0):
            with self.assertRaises(ValueError):
                self.mod.fetch_https_bytes(
                    self.mod.build_zarr_metadata_url("v3"),
                    timeout_s=bad_timeout,
                    opener=lambda req, timeout=None: _FakeResponse(b"{}"),
                )
        with self.assertRaises(ValueError):
            self.mod.fetch_https_bytes(
                self.mod.build_zarr_metadata_url("v3"),
                max_bytes=0,
                opener=lambda req, timeout=None: _FakeResponse(b"{}"),
            )

        # HTTPException caught cleanly in CLI
        with mock.patch.object(
            self.mod,
            "fetch_zarr_metadata",
            side_effect=http.client.BadStatusLine("HTTP/1.1 bad"),
        ):
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = self.mod.main(["metadata"])
            self.assertEqual(rc, 1)
            self.assertIn("blocked", json.loads(buf.getvalue()))

        # Missing required key in delay JSON emits structured JSON blocked report
        with tempfile.TemporaryDirectory() as tmp:
            bad_json = Path(tmp) / "missing_key.json"
            bad_json.write_text('{"lat_deg": 37.5}', encoding="utf-8")
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = self.mod.main(["delay", "--input", str(bad_json)])
            self.assertEqual(rc, 1)
            self.assertIn("blocked", json.loads(buf.getvalue()))

        # zarr_var path traversal check rejects ".."
        with mock.patch.dict(self.mod.VARIABLE_MAP, {"tcwv": {"name": "../secret"}}):
            with self.assertRaises(self.mod.SecurityError):
                self.mod.build_zarr_chunk_url("tcwv", (0, 0, 0))

    def test_netcdf_staging_preserves_normalized_epoch_utc(self) -> None:
        sounding = {
            "lat_deg": 37.5,
            "lon_deg": -122.0,
            "height_m": 100.0,
            "surface_pressure_hpa": 1000.0,
            "tcwv_kg_m2": 18.0,
            "t2m_k": 289.15,
            "epoch_utc": "20250714T132142Z",
        }
        evaluated = self.mod.evaluate_sounding_payload(sounding)
        self.assertEqual(evaluated["epoch_utc"], "2025-07-14T13:21:42Z")
        self.assertEqual(evaluated["time_bracketing"]["epoch_utc"], "2025-07-14T13:21:42Z")

        captured: dict[str, object] = {}

        class _FakeDataset:
            def __init__(self, data_vars, coords, attrs) -> None:
                captured["coords"] = coords
                captured["attrs"] = attrs

            def to_netcdf(self, path) -> None:
                captured["path"] = str(path)

        fake_xr = type("FakeXarray", (), {"Dataset": _FakeDataset})()
        with tempfile.TemporaryDirectory() as tmp:
            in_path = Path(tmp) / "sounding.json"
            nc_path = Path(tmp) / "out.nc"
            in_path.write_text(json.dumps(sounding), encoding="utf-8")
            with mock.patch.dict("sys.modules", {"xarray": fake_xr}):
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = self.mod.main(["delay", "--input", str(in_path), "--netcdf", str(nc_path)])
            self.assertEqual(rc, 0)
            self.assertEqual(captured["coords"]["epoch"], ["2025-07-14T13:21:42Z"])

            # Fallback from time_bracketing when top-level epoch_utc is absent
            nested_only = {
                "time_bracketing": {"epoch_utc": "2025-08-01T06:15:00Z"},
                "zhd_mm": 2300.0,
                "zwd_mm": 120.0,
                "ztd_mm": 2420.0,
            }
            with mock.patch.dict("sys.modules", {"xarray": fake_xr}):
                self.mod.stage_netcdf_profile([nested_only], nc_path)
            self.assertEqual(captured["coords"]["epoch"], ["2025-08-01T06:15:00Z"])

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
        self.mod = tropo_crosscheck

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

    def test_p2_1_spatial_profile_ulp_constant_and_rsc_guards(self) -> None:
        # Constant IEEE-754 arrays must return None (never 1.0 or 0.0 ULP noise)
        self.assertIsNone(self.mod.pearson_r([0.1, 0.1, 0.1], [0.1, 0.1, 0.1]))
        self.assertIsNone(self.mod.pearson_r([0.1, 0.1, 0.1], [1.0, 2.0, 3.0]))

        # spatial_profile length M=3 independent of temporal epoch_count N=5
        report = self.mod.crosscheck_series(
            [2300.0, 2305.0, 2310.0, 2315.0, 2320.0],
            [2301.0, 2304.0, 2312.0, 2314.0, 2321.0],
            spatial_profile={
                "elevations_m": [0.0, 1000.0, 2000.0],
                "era5_ztd_mm": [2350.0, 2330.0, 2310.0],
                "gacos_ztd_mm": [2352.0, 2331.0, 2309.0],
            },
        )
        self.assertEqual(report["epoch_count"], 5)
        self.assertEqual(report["spatial_stratification"]["point_count"], 3)
        self.assertAlmostEqual(report["spatial_stratification"]["era5"]["gradient_mm_km"], -20.0, places=3)
        self.assertEqual(report["spatial_stratification"]["era5"]["risk_flag"], "STRATIFIED_TROPO_HIGH")
        self.assertIn("gacos", report["spatial_stratification"])

        # Reject zero/non-finite steps in .ztd.rsc
        for bad_step in ("0", "nan", "inf"):
            with self.assertRaises(ValueError):
                self.mod.parse_gacos_rsc(
                    f"WIDTH 2\nFILE_LENGTH 2\nX_FIRST -122.0\nY_FIRST 38.0\nX_STEP {bad_step}\nY_STEP -0.5\n"
                )

        # Reject mismatched stat size before calling read_bytes()
        with tempfile.TemporaryDirectory() as tmp:
            ztd_path = Path(tmp) / "bad.ztd"
            rsc_path = Path(tmp) / "bad.ztd.rsc"
            rsc_path.write_text(
                "WIDTH 2\nFILE_LENGTH 2\nX_FIRST -122.0\nY_FIRST 38.0\nX_STEP 0.5\nY_STEP -0.5\n",
                encoding="utf-8",
            )
            ztd_path.write_bytes(b"short")
            with mock.patch.object(Path, "read_bytes", side_effect=AssertionError("should not read")):
                with self.assertRaises(ValueError):
                    self.mod.read_gacos_ztd_grid(ztd_path)


class CdsV2FetchTests(unittest.TestCase):
    def setUp(self) -> None:
        self.mod = cds_v2_fetch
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
            self.mod.build_execute_url("../../other/path")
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

    def test_p1_2_secret_scrubbing_control_chars_job_id_and_http_exception(self) -> None:
        # Quoted / JSON PRIVATE-TOKEN forms must be redacted
        for sample in (
            '{"PRIVATE-TOKEN": "fixture-json-tok-123"}',
            "{'Private-token': 'fixture-sq-tok-456'}",
            'PRIVATE-TOKEN="fixture-eq-tok-789"',
        ):
            out = self.mod.scrub_secrets(sample)
            self.assertNotIn("fixture-", out)
            self.assertIn("<redacted>", out)

        # Control chars rejected before header build without echoing secret or repr
        bad_key = "synthetic-ctrl\r\nInjected-Header:1"
        report_ctrl = self.mod.submit_and_poll(
            "reanalysis-era5-single-levels",
            {"inputs": {}},
            api_key=bad_key,
            opener=lambda req, timeout=None: _FakeResponse(b"{}"),
        )
        self.assertIn("blocked", report_ctrl)
        self.assertNotIn("synthetic-ctrl", json.dumps(report_ctrl))
        self.assertNotIn(repr(bad_key), json.dumps(report_ctrl))

        # Legacy <uid>:<token> suffix and repr() variants are scrubbed
        legacy = "12345:fixture-legacy-suffix-xyz"
        out_legacy = self.mod.scrub_secrets(
            f"err suffix=fixture-legacy-suffix-xyz repr={legacy!r}",
            (legacy,),
        )
        self.assertNotIn("fixture-legacy-suffix-xyz", out_legacy)
        self.assertNotIn("12345", out_legacy)

        # Path traversal job IDs rejected
        for bad_job in (".", "..", "job..1", "../escape"):
            with self.assertRaises(self.mod.SecurityError):
                self.mod._validate_job_id(bad_job)

        # http.client.HTTPException caught and scrubbed
        def opener_bad_status(req, timeout=None):
            raise http.client.BadStatusLine(f"broken {self.fake_secret}")

        report_http = self.mod.submit_and_poll(
            "reanalysis-era5-single-levels",
            {"inputs": {}},
            api_key=self.fake_secret,
            opener=opener_bad_status,
        )
        self.assertIn("blocked", report_http)
        self.assertNotIn(self.fake_secret, json.dumps(report_http))

    def test_p1_3_base_url_normalization_and_rfc7807_403_licence_url(self) -> None:
        # Both bare origin and /api-suffixed base URLs normalize cleanly without /api/api or /api/datasets
        for base in (
            "https://cds.climate.copernicus.eu",
            "https://cds.climate.copernicus.eu/",
            "https://cds.climate.copernicus.eu/api",
            "https://cds.climate.copernicus.eu/api/",
        ):
            exec_url = self.mod.build_execute_url("reanalysis-era5-pressure-levels", base_url=base)
            self.assertEqual(
                exec_url,
                "https://cds.climate.copernicus.eu/api/retrieve/v1/processes/reanalysis-era5-pressure-levels/execute",
            )
            lic_url = self.mod.extract_licence_url(
                "reanalysis-era5-pressure-levels",
                403,
                json.dumps(
                    {
                        "type": "https://cds.climate.copernicus.eu/api/retrieve/v1/problems/licence-not-accepted",
                        "title": "Required licences not accepted",
                        "detail": "Please accept the required licence on the dataset download page.",
                    }
                ),
                base_url=base,
            )
            self.assertEqual(
                lic_url,
                "https://cds.climate.copernicus.eu/datasets/reanalysis-era5-pressure-levels?tab=download#manage-licences",
            )

        # Unquoted trailing ] and } stripped
        text_url = "Required licence [https://cds.climate.copernicus.eu/datasets/reanalysis-era5-single-levels?tab=download#manage-licences]}"
        self.assertEqual(
            self.mod.extract_licence_url("reanalysis-era5-single-levels", 403, text_url),
            "https://cds.climate.copernicus.eu/datasets/reanalysis-era5-single-levels?tab=download#manage-licences",
        )

        # Reject query, fragment, and unexpected path segments on base URL
        for bad_base in (
            "https://cds.climate.copernicus.eu/api?foo=bar",
            "https://cds.climate.copernicus.eu/api#frag",
            "https://cds.climate.copernicus.eu/other",
        ):
            with self.assertRaises(self.mod.SecurityError):
                self.mod._normalize_base_url(bad_base)

        # Resolve CDSAPI_URL and explicit CDS rc file url:
        with tempfile.TemporaryDirectory() as tmp:
            rc_file = Path(tmp) / "cds_test_rc.ini"
            rc_file.write_text(
                "url: https://ads.atmosphere.copernicus.eu/api\nkey: fixture-rc-key-01\n",
                encoding="utf-8",
            )
            self.assertEqual(
                self.mod._resolve_base_url_internal(env={}, rc_path=rc_file),
                "https://ads.atmosphere.copernicus.eu/api",
            )
            self.assertEqual(
                self.mod._resolve_base_url_internal(
                    env={"CDSAPI_URL": "https://cds.climate.copernicus.eu/api"},
                    rc_path=rc_file,
                ),
                "https://cds.climate.copernicus.eu/api",
            )

    def test_cds_ewc_object_store_download_no_private_token_and_rc_env_expansion(self) -> None:
        # Verified EWC object-store hosts allowed for artifact downloads, NEVER for PRIVATE-TOKEN API calls
        for host in ("object-store.os-api.cci1.ecmwf.int", "object-store.os-api.cci2.ecmwf.int"):
            self.assertEqual(
                self.mod.validate_https_url(f"https://{host}/bucket/result.nc"),
                f"https://{host}/bucket/result.nc",
            )
            with self.assertRaises(self.mod.SecurityError):
                self.mod.build_execute_url("reanalysis-era5-single-levels", base_url=f"https://{host}")

        artifact_bytes = b"EWC-OBJECT-STORE-NETCDF-FIXTURE"
        dl_url = "https://object-store.os-api.cci2.ecmwf.int/bucket/era5_result.nc"
        poll_count = 0

        def fake_ewc_opener(req, timeout=None):
            nonlocal poll_count
            if req.full_url.endswith("/execute"):
                self.assertEqual(req.get_header("Private-token"), self.fake_secret)
                return _FakeResponse(json.dumps({"jobID": "job-ewc-42"}).encode("utf-8"), status=201)
            if req.full_url.endswith("/jobs/job-ewc-42"):
                poll_count += 1
                return _FakeResponse(json.dumps({"status": "successful"}).encode("utf-8"))
            if req.full_url.endswith("/jobs/job-ewc-42/results"):
                return _FakeResponse(json.dumps({"asset": {"value": {"href": dl_url}}}).encode("utf-8"))
            if req.full_url == dl_url:
                self.assertIsNone(req.get_header("Private-token"))
                return _FakeResponse(artifact_bytes)
            raise AssertionError(f"Unexpected URL: {req.full_url}")

        with tempfile.TemporaryDirectory() as tmp:
            out_path = Path(tmp) / "ewc.nc"
            result = self.mod.submit_and_poll(
                "reanalysis-era5-single-levels",
                {"inputs": {}},
                api_key=self.fake_secret,
                output_path=out_path,
                opener=fake_ewc_opener,
                sleep_fn=lambda _: None,
                monotonic_fn=lambda: 0.0,
            )
            self.assertEqual(result["status"], "successful")
            self.assertEqual(out_path.read_bytes(), artifact_bytes)

            # CDSAPI_RC and ECMWF_DATASTORES_RC_FILE with tilde expansion
            rc_file = Path(tmp) / "cds_fixture_rc.ini"
            rc_file.write_text(
                "url: https://ads.atmosphere.copernicus.eu/api\nkey: fixture-env-rc-01\n",
                encoding="utf-8",
            )
            with mock.patch.dict("os.environ", {"HOME": tmp}, clear=False):
                self.assertEqual(
                    self.mod.credential_status(
                        env={"CDSAPI_RC": "~/cds_fixture_rc.ini"},
                        rc_path=None,
                    ),
                    {"configured": True, "source": "rc_file"},
                )
                self.assertEqual(
                    self.mod.credential_status(
                        env={"ECMWF_DATASTORES_RC_FILE": "~/cds_fixture_rc.ini"},
                        rc_path=None,
                    ),
                    {"configured": True, "source": "rc_file"},
                )
                self.assertEqual(
                    self.mod._resolve_base_url_internal(
                        env={"ECMWF_DATASTORES_RC_FILE": "~/cds_fixture_rc.ini"},
                        rc_path=None,
                    ),
                    "https://ads.atmosphere.copernicus.eu/api",
                )

    def test_p2_2_cds_fake_ip_limits_and_cli_json_error(self) -> None:
        # Literal 198.18.0.1 blocked; DNS Fake-IP for allowlisted domain allowed
        with self.assertRaises(self.mod.SecurityError):
            self.mod.validate_https_url("https://198.18.0.1/api")
        fake_infos = [(socket.AF_INET, socket.SOCK_STREAM, 6, "", ("198.18.0.1", 443))]
        with mock.patch.object(self.mod.socket, "getaddrinfo", return_value=fake_infos):
            self.assertEqual(
                self.mod.validate_https_url(
                    "https://cds.climate.copernicus.eu/api/retrieve/v1/processes/x",
                    resolve_dns=True,
                ),
                "https://cds.climate.copernicus.eu/api/retrieve/v1/processes/x",
            )

        # max_bytes <= 0 and NaN timeout rejected
        with self.assertRaises(ValueError):
            self.mod.read_bounded_bytes(io.BytesIO(b"x"), 0)
        with self.assertRaises(ValueError):
            self.mod._validate_timeout(float("nan"))

        # Content-Length pre-check rejects oversized response before reading body
        oversized = _FakeResponse(
            b"small",
            headers={"Content-Length": str(self.mod.MAX_JSON_BYTES + 1)},
        )
        with mock.patch.object(oversized, "read", side_effect=AssertionError("must pre-reject")):
            report_cl = self.mod.submit_and_poll(
                "reanalysis-era5-single-levels",
                {"inputs": {}},
                api_key=self.fake_secret,
                opener=lambda req, timeout=None: oversized,
            )
        self.assertIn("Content-Length", report_cl["why"])

        # Malformed request JSON in CLI emits structured JSON blocked report
        with tempfile.TemporaryDirectory() as tmp:
            bad_req = Path(tmp) / "bad.json"
            bad_req.write_text("{not valid json", encoding="utf-8")
            with mock.patch.dict("os.environ", {"CDSAPI_KEY": self.fake_secret}, clear=False):
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = self.mod.main(
                        ["fetch", "--dataset", "reanalysis-era5-single-levels", "--request", str(bad_req)]
                    )
            self.assertEqual(rc, 1)
            parsed = json.loads(buf.getvalue())
            self.assertIn("blocked", parsed)
            self.assertNotIn(self.fake_secret, buf.getvalue())


if __name__ == "__main__":
    unittest.main()
