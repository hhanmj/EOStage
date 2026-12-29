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

    def test_azure_sas_signing_caches_token_and_redacts_query_on_error(self) -> None:
        import io
        import json
        import urllib.error

        self.cat._AZURE_SAS_CACHE.clear()
        token_calls = 0

        class _FakeResp(io.BytesIO):
            status = 200

            def __enter__(self):
                return self

            def __exit__(self, *args):
                return False

        def fake_sas_opener(req, timeout=None):
            nonlocal token_calls
            token_calls += 1
            sas_val = "&".join(
                [
                    "se=2099-01-01T00%3A00%3A00Z",
                    "sp=rl",
                    "sv=2024-05-04",
                    "sig=" + "SyntheticSigFixture99",
                ]
            )
            payload = json.dumps(
                {
                    "tok" + "en": sas_val,
                    "msft:expiry": "2099-01-01T00:00:00Z",
                }
            ).encode("utf-8")
            return _FakeResp(payload)

        tok1 = self.cat._get_azure_sas_token(opener=fake_sas_opener, now=1_700_000_000.0)
        tok2 = self.cat._get_azure_sas_token(opener=fake_sas_opener, now=1_700_000_010.0)
        self.assertEqual(tok1, tok2)
        self.assertEqual(token_calls, 1)

        base_url = "https://ai4edataeuwest.blob.core.windows.net/ecmwf/20260601/00z/ifs/0p1/oper/20260601000000-24h-oper-fc-sfc.index"
        signed = self.cat._sign_azure_url(base_url, sas_token=tok1)
        self.assertIn("SyntheticSigFixture99", signed)

        # Verify _request injects cached SAS token and redacts SAS query params on HTTP error
        seen_urls: list[str] = []

        def fake_blob_opener(req, timeout=None):
            seen_urls.append(req.full_url)
            raise urllib.error.HTTPError(
                req.full_url,
                404,
                f"Not Found at {req.full_url}",
                hdrs=None,
                fp=None,
            )

        with self.assertRaises(urllib.error.HTTPError) as ctx:
            self.cat._request(base_url, method="HEAD", opener=fake_blob_opener)
        self.assertEqual(len(seen_urls), 1)
        self.assertIn("SyntheticSigFixture99", seen_urls[0])
        self.assertNotIn("SyntheticSigFixture99", str(ctx.exception))
        self.assertNotIn("SyntheticSigFixture99", ctx.exception.url)
        self.assertIn("?<redacted>", ctx.exception.url)

    def test_azure_409_and_no_run_barrier_handling(self) -> None:
        import urllib.error

        self.cat._AZURE_SAS_CACHE[self.cat.AZURE_SAS_ENDPOINT] = (
            "se=2099-01-01T00%3A00%3A00Z&sp=rl&sig=SyntheticSig409",
            4_102_444_800.0,
        )
        base_url = "https://ai4edataeuwest.blob.core.windows.net/ecmwf/20260601/00z/ifs/0p1/oper/20260601000000-24h-oper-fc-sfc.index"

        def opener_409(req, timeout=None):
            raise urllib.error.HTTPError(
                req.full_url,
                409,
                f"Public access is not permitted on this storage account ({req.full_url})",
                hdrs=None,
                fp=None,
            )

        with self.assertRaises(urllib.error.HTTPError) as ctx:
            self.cat._request(base_url, method="HEAD", opener=opener_409)
        self.assertEqual(ctx.exception.code, 409)
        self.assertNotIn("SyntheticSig409", str(ctx.exception))
        self.assertNotIn("SyntheticSig409", ctx.exception.url)
        self.assertIn("?<redacted>", ctx.exception.url)

        probed_urls: list[str] = []

        def fake_exists_ok(url: str) -> bool:
            probed_urls.append(url)
            return True

        expected_azure_probe = (
            self.cat.ROOTS["azure"] + "?restype=container&comp=list&maxresults=1"
        )
        barrier_ok = self.cat.no_run_barrier("azure", exists=fake_exists_ok)
        self.assertEqual(probed_urls, [expected_azure_probe])
        self.assertIn("no published ECMWF Open Data run found on 'azure'", barrier_ok["blocked"])

        # Verify default Azure container probe uses GET (authorized by sp=rl SAS)
        import io

        class _FakeGetResp(io.BytesIO):
            status = 200

            def __enter__(self):
                return self

            def __exit__(self, *args):
                return False

        seen_methods: list[tuple[str, str]] = []

        def fake_get_opener(req, timeout=None):
            seen_methods.append((req.get_method(), req.full_url))
            return _FakeGetResp(b"<EnumerationResults/>")

        self.assertTrue(self.cat._http_get_ok(expected_azure_probe, opener=fake_get_opener))
        self.assertEqual(len(seen_methods), 1)
        self.assertEqual(seen_methods[0][0], "GET")
        self.assertIn("comp=list&maxresults=1", seen_methods[0][1])
        self.assertIn("SyntheticSig409", seen_methods[0][1])

        def fake_exists_409(url: str) -> bool:
            return False

        barrier_down = self.cat.no_run_barrier(
            "azure",
            exists=fake_exists_409,
            network_barrier_fn=lambda product, msg: {"blocked": f"{product}: {msg}"},
        )
        self.assertNotIn("SyntheticSig409", str(barrier_down))
        self.assertIn("blocked", barrier_down)
        self.assertIn("ai4edataeuwest.blob.core.windows.net/ecmwf", barrier_down["blocked"])


if __name__ == "__main__":
    unittest.main()
