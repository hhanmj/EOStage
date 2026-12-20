#!/usr/bin/env python3
"""Offline unit tests for scripts/check_endpoints.py using local loopback HTTP mocks."""

from __future__ import annotations

import copy
import http.server
import threading
import unittest
from typing import Any

import check_endpoints as ce


class _MockEndpointHandler(http.server.BaseHTTPRequestHandler):
    flaky_calls = 0

    def log_message(self, format: str, *args: Any) -> None:  # noqa: A002
        return

    def _send(self, code: int, content_type: str, body: bytes = b"") -> None:
        self.send_response(code)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        if self.command != "HEAD" and body:
            self.wfile.write(body)

    def do_HEAD(self) -> None:  # noqa: N802
        if self.path == "/ok-head":
            self._send(200, "text/plain")
        elif self.path == "/fail-optional":
            self._send(503, "text/plain")
        else:
            self._send(404, "text/plain")

    def do_GET(self) -> None:  # noqa: N802
        if self.path == "/ok-json":
            self._send(200, "application/json; charset=utf-8", b'{"ok":true}')
        elif self.path == "/wrong-ct":
            self._send(200, "text/html; charset=utf-8", b"<html></html>")
        elif self.path == "/auth-gated":
            self._send(401, "application/json", b'{"error":"auth required"}')
        elif self.path == "/flaky":
            _MockEndpointHandler.flaky_calls += 1
            if _MockEndpointHandler.flaky_calls == 1:
                self._send(503, "text/plain", b"temporarily unavailable")
            else:
                self._send(200, "application/json", b'{"recovered":true}')
        elif self.path == "/down-503":
            self._send(503, "text/plain", b"service unavailable")
        else:
            self._send(404, "text/plain", b"not found")


class _ReusableThreadingHTTPServer(http.server.ThreadingHTTPServer):
    allow_reuse_address = True


class CheckEndpointsValidationTests(unittest.TestCase):
    def test_production_registry_passes_offline_validation(self) -> None:
        registry = ce.load_registry(ce.DEFAULT_REGISTRY)
        errors = ce.validate_registry(registry, repo_root=ce.REPO_ROOT)
        self.assertEqual(errors, [])

    def test_rejects_duplicate_ids_and_non_https_and_credentials(self) -> None:
        bad = {
            "schema_version": 1,
            "registry_id": "eostage.provider-endpoints.v1",
            "endpoints": [
                {
                    "id": "dup-id",
                    "provider": "p1",
                    "tier": "core",
                    "method": "GET",
                    "url": "http://example.com/api",
                    "expected_status": [200],
                    "timeout_sec": 10,
                    "source_anchor": "scripts/check_endpoints.py",
                },
                {
                    "id": "dup-id",
                    "provider": "p2",
                    "tier": "invalid-tier",
                    "method": "POST",
                    "url": "https://user:secret@example.com/api",
                    "expected_status": [],
                    "timeout_sec": 999,
                    "source_anchor": "does/not/exist.rs",
                },
            ],
        }
        errors = ce.validate_registry(bad, repo_root=ce.REPO_ROOT)
        joined = "\n".join(errors)
        self.assertIn("https://", joined)
        self.assertIn("duplicate id", joined)
        self.assertIn("never embed credentials", joined)
        self.assertIn("tier must be one of", joined)
        self.assertIn("method must be one of", joined)
        self.assertIn("timeout_sec", joined)
        self.assertIn("does not exist", joined)


class CheckEndpointsLiveProbeTests(unittest.TestCase):
    server: _ReusableThreadingHTTPServer
    thread: threading.Thread
    base_url: str

    @classmethod
    def setUpClass(cls) -> None:
        cls.server = _ReusableThreadingHTTPServer(("127.0.0.1", 0), _MockEndpointHandler)
        port = cls.server.server_address[1]
        cls.base_url = f"http://127.0.0.1:{port}"
        cls.thread = threading.Thread(target=cls.server.serve_forever, daemon=True)
        cls.thread.start()

    @classmethod
    def tearDownClass(cls) -> None:
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join(timeout=5)

    def setUp(self) -> None:
        _MockEndpointHandler.flaky_calls = 0

    def _entry(self, **overrides: Any) -> dict[str, Any]:
        base: dict[str, Any] = {
            "id": "mock-endpoint",
            "provider": "mock",
            "tier": "core",
            "method": "GET",
            "url": f"{self.base_url}/ok-json",
            "expected_status": [200],
            "timeout_sec": 5,
            "source_anchor": "scripts/check_endpoints.py",
        }
        base.update(overrides)
        return base

    def test_probe_passes_on_matching_status_and_content_type(self) -> None:
        entry = self._entry(expected_content_type_prefix="application/json")
        res = ce.probe_endpoint(entry, retries=0)
        self.assertTrue(res.ok)
        self.assertEqual(res.status_code, 200)
        self.assertEqual(res.attempts, 1)

    def test_probe_fails_on_content_type_mismatch(self) -> None:
        entry = self._entry(
            url=f"{self.base_url}/wrong-ct",
            expected_content_type_prefix="application/json",
        )
        res = ce.probe_endpoint(entry, retries=1, backoff_sec=0.01)
        self.assertFalse(res.ok)
        self.assertEqual(res.status_code, 200)
        self.assertEqual(res.attempts, 1)
        self.assertIn("Content-Type mismatch", res.error or "")

    def test_probe_accepts_expected_401_for_keyless_reachability(self) -> None:
        entry = self._entry(
            url=f"{self.base_url}/auth-gated",
            expected_status=[200, 401, 403],
        )
        res = ce.probe_endpoint(entry, retries=0)
        self.assertTrue(res.ok)
        self.assertEqual(res.status_code, 401)

    def test_probe_recovers_after_transient_503_retry(self) -> None:
        entry = self._entry(
            url=f"{self.base_url}/flaky",
            expected_content_type_prefix="application/json",
        )
        res = ce.probe_endpoint(entry, retries=2, backoff_sec=0.01)
        self.assertTrue(res.ok)
        self.assertEqual(res.status_code, 200)
        self.assertEqual(res.attempts, 2)

    def test_exit_codes_distinguish_core_failure_from_optional_warning(self) -> None:
        registry_optional_warn = {
            "schema_version": 1,
            "registry_id": "eostage.provider-endpoints.v1",
            "endpoints": [
                self._entry(id="core-ok", tier="core", method="HEAD", url=f"{self.base_url}/ok-head"),
                self._entry(
                    id="opt-down",
                    tier="optional",
                    method="HEAD",
                    url=f"{self.base_url}/fail-optional",
                ),
            ],
        }
        self.assertEqual(
            ce.validate_registry(
                registry_optional_warn,
                repo_root=ce.REPO_ROOT,
                allow_http_loopback=True,
            ),
            [],
        )
        report, code = ce.run_live_checks(
            registry_optional_warn,
            tier="all",
            retries=0,
            backoff_sec=0.01,
        )
        self.assertEqual(code, 0)
        self.assertEqual(report["summary"]["core_failures"], 0)
        self.assertEqual(report["summary"]["optional_warnings"], 1)
        self.assertIn("**WARN**", ce.render_markdown(report))

        registry_core_fail = copy.deepcopy(registry_optional_warn)
        registry_core_fail["endpoints"].append(
            self._entry(id="core-down", tier="core", url=f"{self.base_url}/down-503")
        )
        report_fail, code_fail = ce.run_live_checks(
            registry_core_fail,
            tier="all",
            retries=0,
            backoff_sec=0.01,
        )
        self.assertEqual(code_fail, 1)
        self.assertEqual(report_fail["summary"]["core_failures"], 1)
        self.assertIn("**FAIL**", ce.render_markdown(report_fail))


if __name__ == "__main__":
    unittest.main()
