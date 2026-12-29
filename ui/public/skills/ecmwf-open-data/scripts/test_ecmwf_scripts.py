#!/usr/bin/env python3
"""Offline unit tests for ecmwf-open-data helper scripts (stdlib only)."""

from __future__ import annotations

import importlib.util
from pathlib import Path
import unittest


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class EcmwfStatusScriptTests(unittest.TestCase):
    def setUp(self) -> None:
        scripts_dir = Path(__file__).resolve().parent
        self.mod = _load_module("ecmwf_status_mod", scripts_dir / "ecmwf_status.py")

    def test_outage_report_ok_when_components_healthy(self) -> None:
        def fake_fetch(url: str):
            if url.endswith("/status"):
                return {
                    "nodes": [
                        {"node": {"Title": "DISSEMINATION", "Status": "Ok"}},
                        {"node": {"Title": "WEB-SERVICES", "Status": "Ok"}},
                    ]
                }
            return {"nodes": []}

        report = self.mod.outage_report("open-data", fetch=fake_fetch, now=1_700_000_000)
        self.assertEqual(report["state"], "ok")
        self.assertIn("no problem", report["summary"])

    def test_network_barrier_reports_degraded_outage(self) -> None:
        def fake_fetch(url: str):
            if url.endswith("/status"):
                return {
                    "nodes": [
                        {
                            "node": {
                                "Title": "DISSEMINATION",
                                "Status": "Degraded",
                                "Last notification": "Delayed feed",
                            }
                        }
                    ]
                }
            return {"nodes": []}

        barrier = self.mod.network_barrier(
            "open-data", "connection timed out", fetch=fake_fetch, now=1_700_000_000
        )
        self.assertEqual(barrier["status"]["state"], "degraded")
        self.assertIn("known outage", barrier["agent"])


class EcmwfOdCatalogScriptTests(unittest.TestCase):
    def setUp(self) -> None:
        scripts_dir = Path(__file__).resolve().parent
        self.cat = _load_module("odcatalog_mod", scripts_dir / "odcatalog.py")

    def test_0p1_ifs_cycle_50r1_sfc_and_pl_url_layout_and_azure_mirror(self) -> None:
        from datetime import datetime, timezone

        run = datetime(2026, 6, 1, 0, tzinfo=timezone.utc)
        # Default 0p25 remains unchanged
        url_0p25 = self.cat.file_url(run, "ifs", "oper", 24, source="ecmwf")
        self.assertTrue(
            url_0p25.endswith("/20260601/00z/ifs/0p25/oper/20260601000000-24h-oper-fc.grib2"),
            url_0p25,
        )

        # 0p1 surface (-sfc) default
        url_sfc = self.cat.file_url(run, "ifs", "oper", 24, source="aws", resol="0p1")
        self.assertEqual(
            url_sfc,
            "https://ecmwf-forecasts.s3.eu-central-1.amazonaws.com/20260601/00z/ifs/0p1/oper/20260601000000-24h-oper-fc-sfc.grib2",
        )

        # 0p1 pressure levels (-pl) via explicit levtype or levelist inference + azure mirror
        url_pl = self.cat.file_url(
            run, "ifs", "oper", 24, source="azure", resol="0p1", levtype="pl"
        )
        self.assertEqual(
            url_pl,
            "https://ai4edataeuwest.blob.core.windows.net/ecmwf/20260601/00z/ifs/0p1/oper/20260601000000-24h-oper-fc-pl.grib2",
        )
        url_pl_inferred = self.cat.file_url(
            run, "ifs", "enfo", 12, source="azure", resol="0p1", levelist=["850", "500"]
        )
        self.assertTrue(
            url_pl_inferred.endswith("/0p1/enfo/20260601000000-12h-enfo-ef-pl.grib2"),
            url_pl_inferred,
        )

        # Non-IFS model rejects 0p1 cleanly
        with self.assertRaises(ValueError):
            self.cat.file_url(run, "aifs-single", "oper", 24, resol="0p1")


if __name__ == "__main__":
    unittest.main()
