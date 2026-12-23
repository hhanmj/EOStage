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


if __name__ == "__main__":
    unittest.main()
