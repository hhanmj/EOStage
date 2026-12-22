from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import tempfile
import threading
import time
import unittest

SCRIPTS_DIR = Path(__file__).resolve().parents[1]
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import check_endpoints  # noqa: E402


def _url(scheme: str, host: str, path: str) -> str:
    return f"{scheme}://{host}{path}"


class _MockEndpointServer:
    """Thread-safe local HTTP mock server supporting per-path status sequences."""

    def __init__(self, routes: dict[str, list[int]]) -> None:
        self._lock = threading.Lock()
        self._routes = {path: list(codes) for path, codes in routes.items()}
        self.request_counts: dict[str, int] = {}

        parent = self

        class Handler(BaseHTTPRequestHandler):
            def _handle(self) -> None:
                with parent._lock:
                    parent.request_counts[self.path] = (
                        parent.request_counts.get(self.path, 0) + 1
                    )
                    seq = parent._routes.get(self.path)
                    if seq:
                        code = seq.pop(0) if len(seq) > 1 else seq[0]
                    else:
                        code = 404
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                body = b'{"ok":true}' if code != 204 else b""
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                if self.command != "HEAD" and body:
                    self.wfile.write(body)

            def do_GET(self) -> None:  # noqa: N802
                self._handle()

            def do_HEAD(self) -> None:  # noqa: N802
                self._handle()

            def log_message(self, format: str, *args: object) -> None:  # noqa: A002
                return

        self._server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self._server.server_address[1]
        self._thread = threading.Thread(target=self._server.serve_forever, daemon=True)

    def url(self, path: str) -> str:
        return _url("http", f"127.0.0.1:{self.port}", path)

    def __enter__(self) -> _MockEndpointServer:
        self._thread.start()
        return self

    def __exit__(self, exc_type, exc, tb) -> None:
        self._server.shutdown()
        self._server.server_close()
        self._thread.join(timeout=5)


def _sample_registry(endpoints: list[dict[str, object]]) -> dict[str, object]:
    return {
        "schema_version": 1,
        "registry_id": "eostage.provider-endpoints.v1",
        "endpoints": endpoints,
    }


def _endpoint(
    ep_id: str,
    url: str,
    *,
    tier: str = "core",
    method: str = "GET",
    expected_status: list[int] | None = None,
    timeout_seconds: float = 5,
) -> dict[str, object]:
    return {
        "id": ep_id,
        "name": f"Mock {ep_id}",
        "provider": ep_id,
        "tier": tier,
        "url": url,
        "method": method,
        "expected_status": expected_status or [200],
        "timeout_seconds": timeout_seconds,
        "auth": "none",
        "source_ref": "tests/mock",
    }


class EndpointHealthTests(unittest.TestCase):
    def test_real_registry_offline_validation_passes_fast(self) -> None:
        start = time.monotonic()
        rc = check_endpoints.main(["--offline-validate"])
        elapsed = time.monotonic() - start
        self.assertEqual(rc, 0)
        self.assertLess(elapsed, 2.0)

        registry = json.loads(
            check_endpoints.DEFAULT_REGISTRY_PATH.read_text(encoding="utf-8")
        )
        ids = {ep["id"] for ep in registry["endpoints"]}
        for required_core in (
            "asf_search_api",
            "nasa_cmr",
            "asf_s1_orbits",
            "cdse_odata_metadata",
            "planetary_computer_stac",
            "earth_search_stac",
            "usgs_m2m_stable",
        ):
            self.assertIn(required_core, ids)
        for required_optional in (
            "isro_bhoonidhi_stac",
            "gdacs_geojson_api",
            "gacos_root",
            "geoboundaries_api",
            "osm_nominatim",
            "aliyun_datav_boundary",
        ):
            self.assertIn(required_optional, ids)

    def test_script_never_reads_environment_variables(self) -> None:
        source = (SCRIPTS_DIR / "check_endpoints.py").read_text(encoding="utf-8")
        self.assertNotIn("os.environ", source)
        self.assertNotIn("os.getenv", source)
        self.assertNotIn("environ.get", source)

    def test_offline_validate_rejects_contract_violations_with_exit_2(self) -> None:
        cases = [
            (
                "non_https",
                _sample_registry(
                    [_endpoint("bad_http", _url("http", "example.invalid", "/health"))]
                ),
            ),
            (
                "duplicate_ids",
                _sample_registry(
                    [
                        _endpoint("dup_ep", _url("https", "example.invalid", "/a")),
                        _endpoint("dup_ep", _url("https", "example.invalid", "/b")),
                    ]
                ),
            ),
            (
                "timeout_too_low",
                _sample_registry(
                    [
                        _endpoint(
                            "low_to",
                            _url("https", "example.invalid", "/a"),
                            timeout_seconds=0,
                        )
                    ]
                ),
            ),
            (
                "timeout_too_high",
                _sample_registry(
                    [
                        _endpoint(
                            "high_to",
                            _url("https", "example.invalid", "/a"),
                            timeout_seconds=61,
                        )
                    ]
                ),
            ),
            (
                "userinfo_in_url",
                _sample_registry(
                    [
                        _endpoint(
                            "cred_url",
                            _url("https", "user:pass@example.invalid", "/a"),
                        )
                    ]
                ),
            ),
            (
                "auth_not_none",
                _sample_registry(
                    [
                        {
                            **_endpoint("bad_auth", _url("https", "example.invalid", "/a")),
                            "auth": "bearer",
                        }
                    ]
                ),
            ),
            (
                "invalid_status_code",
                _sample_registry(
                    [
                        _endpoint(
                            "bad_status",
                            _url("https", "example.invalid", "/a"),
                            expected_status=[999],
                        )
                    ]
                ),
            ),
        ]
        with tempfile.TemporaryDirectory() as tmpdir:
            for name, payload in cases:
                with self.subTest(case=name):
                    reg_path = Path(tmpdir) / f"{name}.json"
                    reg_path.write_text(json.dumps(payload), encoding="utf-8")
                    rc = check_endpoints.main(
                        ["--offline-validate", "--registry", str(reg_path)]
                    )
                    self.assertEqual(rc, 2)

    def test_live_200_and_expected_401_403_pass(self) -> None:
        routes = {
            "/ok": [200],
            "/m2m-401": [401],
            "/m2m-403": [403],
            "/head-ok": [200],
        }
        with _MockEndpointServer(routes) as srv:
            registry = _sample_registry(
                [
                    _endpoint("core_ok", srv.url("/ok")),
                    _endpoint(
                        "core_m2m_401",
                        srv.url("/m2m-401"),
                        expected_status=[200, 401, 403, 405],
                    ),
                    _endpoint(
                        "core_m2m_403",
                        srv.url("/m2m-403"),
                        expected_status=[200, 401, 403, 405],
                    ),
                    _endpoint("core_head", srv.url("/head-ok"), method="HEAD"),
                ]
            )
            self.assertEqual(
                check_endpoints.validate_registry_data(
                    registry, allow_loopback_http=True
                ),
                [],
            )
            report, rc = check_endpoints.run_live_checks(
                registry, tier="all", retries=2, retry_backoff_seconds=0.0
            )
            self.assertEqual(rc, 0)
            self.assertEqual(report["summary"]["passed"], 4)
            self.assertEqual(report["summary"]["core_failed"], 0)
            self.assertEqual(report["summary"]["optional_warned"], 0)
            statuses = {r["id"]: r["status_code"] for r in report["results"]}
            self.assertEqual(statuses["core_ok"], 200)
            self.assertEqual(statuses["core_m2m_401"], 401)
            self.assertEqual(statuses["core_m2m_403"], 403)
            self.assertEqual(statuses["core_head"], 200)

    def test_live_retry_recovery_from_transient_503(self) -> None:
        routes = {"/flaky": [503, 503, 200]}
        with _MockEndpointServer(routes) as srv:
            registry = _sample_registry([_endpoint("flaky_core", srv.url("/flaky"))])
            report, rc = check_endpoints.run_live_checks(
                registry, tier="core", retries=2, retry_backoff_seconds=0.0
            )
            self.assertEqual(rc, 0)
            self.assertEqual(srv.request_counts["/flaky"], 3)
            res = report["results"][0]
            self.assertTrue(res["ok"])
            self.assertEqual(res["attempts"], 3)
            self.assertEqual(res["status_code"], 200)

    def test_live_core_503_failure_returns_exit_1(self) -> None:
        routes = {"/ok": [200], "/down": [503]}
        with _MockEndpointServer(routes) as srv:
            registry = _sample_registry(
                [
                    _endpoint("core_ok", srv.url("/ok")),
                    _endpoint("core_down", srv.url("/down")),
                ]
            )
            report, rc = check_endpoints.run_live_checks(
                registry, tier="all", retries=1, retry_backoff_seconds=0.0
            )
            self.assertEqual(rc, 1)
            self.assertEqual(report["summary"]["core_failed"], 1)
            self.assertEqual(srv.request_counts["/down"], 2)
            failed = next(r for r in report["results"] if r["id"] == "core_down")
            self.assertFalse(failed["ok"])
            self.assertEqual(failed["severity"], "fail")
            self.assertEqual(failed["status_code"], 503)

    def test_live_optional_tier_failure_warns_with_exit_0(self) -> None:
        routes = {"/core-ok": [200], "/opt-down": [503]}
        with _MockEndpointServer(routes) as srv:
            registry = _sample_registry(
                [
                    _endpoint("core_ok", srv.url("/core-ok"), tier="core"),
                    _endpoint("opt_down", srv.url("/opt-down"), tier="optional"),
                ]
            )
            report, rc = check_endpoints.run_live_checks(
                registry, tier="all", retries=1, retry_backoff_seconds=0.0
            )
            self.assertEqual(rc, 0)
            self.assertEqual(report["summary"]["core_failed"], 0)
            self.assertEqual(report["summary"]["optional_warned"], 1)
            warned = next(r for r in report["results"] if r["id"] == "opt_down")
            self.assertFalse(warned["ok"])
            self.assertEqual(warned["severity"], "warn")

            md = check_endpoints.render_markdown_summary(report)
            self.assertIn("| `opt_down` |", md)
            self.assertIn("| WARN |", md)

    def test_tier_core_skips_optional_endpoints(self) -> None:
        routes = {"/core-ok": [200], "/opt-down": [503]}
        with _MockEndpointServer(routes) as srv:
            registry = _sample_registry(
                [
                    _endpoint("core_ok", srv.url("/core-ok"), tier="core"),
                    _endpoint("opt_down", srv.url("/opt-down"), tier="optional"),
                ]
            )
            report, rc = check_endpoints.run_live_checks(
                registry, tier="core", retries=0, retry_backoff_seconds=0.0
            )
            self.assertEqual(rc, 0)
            self.assertEqual(report["summary"]["total"], 1)
            self.assertNotIn("/opt-down", srv.request_counts)


if __name__ == "__main__":
    unittest.main()
