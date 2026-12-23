from __future__ import annotations

import contextlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import io
import json
import os
from pathlib import Path
import socket
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock

SCRIPTS_DIR = Path(__file__).resolve().parents[1]
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import check_endpoints  # noqa: E402


def _url(scheme: str, host: str, path: str) -> str:
    return f"{scheme}://{host}{path}"


class _MockEndpointServer:
    """Thread-safe local HTTP mock server supporting per-path response sequences.

    A route value is a list of entries where each entry is either an integer
    status code, a ``(status, headers)`` tuple, or the string ``"malformed"``
    which emits a non-HTTP status line.
    """

    def __init__(self, routes: dict[str, list[object]]) -> None:
        self._lock = threading.Lock()
        self._routes = {path: list(entries) for path, entries in routes.items()}
        self.request_counts: dict[str, int] = {}
        self.request_headers: dict[str, dict[str, str]] = {}

        parent = self

        class Handler(BaseHTTPRequestHandler):
            def _handle(self) -> None:
                with parent._lock:
                    parent.request_counts[self.path] = (
                        parent.request_counts.get(self.path, 0) + 1
                    )
                    parent.request_headers[self.path] = {
                        name.lower(): value for name, value in self.headers.items()
                    }
                    seq = parent._routes.get(self.path)
                    if seq:
                        entry = seq.pop(0) if len(seq) > 1 else seq[0]
                    else:
                        entry = 404
                if entry == "malformed":
                    # Deliberately emit a non-HTTP status line so the probe sees
                    # http.client.BadStatusLine instead of a status code.
                    self.wfile.write(b"NOT_HTTP\r\n\r\n")
                    self.wfile.flush()
                    self.close_connection = True
                    return
                headers: dict[str, str] = {}
                if isinstance(entry, tuple):
                    code, headers = entry
                else:
                    code = int(entry)
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                for name, value in headers.items():
                    self.send_header(name, value)
                body = b'{"ok":true}' if code not in (204, 301, 302, 304) else b""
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

    def total_requests(self) -> int:
        return sum(self.request_counts.values())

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
    **overrides: object,
) -> dict[str, object]:
    entry: dict[str, object] = {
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
    entry.update(overrides)
    return entry


def _addr_info(*addresses: str) -> list[tuple[int, int, int, str, tuple[str, int]]]:
    """Build socket.getaddrinfo-shaped answers for the given IP addresses."""
    infos: list[tuple[int, int, int, str, tuple[str, int]]] = []
    for address in addresses:
        family = socket.AF_INET6 if ":" in address else socket.AF_INET
        infos.append((family, socket.SOCK_STREAM, 6, "", (address, 443)))
    return infos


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
            "cdse_odata_products",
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

    def test_registry_entries_pin_live_probe_urls_and_expected_status(self) -> None:
        """Pin the Round-2 audit findings so live probe drift fails offline."""
        registry = json.loads(
            check_endpoints.DEFAULT_REGISTRY_PATH.read_text(encoding="utf-8")
        )
        entries = {ep["id"]: ep for ep in registry["endpoints"]}
        pinned = {
            "asf_search_api": (
                "https://api.daac.asf.alaska.edu/services/search/param"
                "?dataset=SENTINEL-1&maxResults=1&output=count",
                [200],
                "crates/insar-provider/src/asf/client.rs::ASF_SEARCH_URL",
            ),
            "nasa_cmr": (
                "https://cmr.earthdata.nasa.gov/search/granules.json"
                "?provider=ASF&page_size=1",
                [200],
                "crates/insar-provider/src/asf/client.rs::CMR_GRANULES_URL",
            ),
            "cdse_odata_products": (
                "https://catalogue.dataspace.copernicus.eu/odata/v1/Products?$top=1",
                [200],
                "crates/insar-provider/src/cdse/catalog_client.rs"
                "::CDSE_ODATA_CATALOGUE_BASE",
            ),
            "usgs_m2m_stable": (
                "https://m2m.cr.usgs.gov/api/api/json/stable/",
                [200, 401, 403, 404, 405],
                "crates/insar-provider/src/usgs_m2m/endpoint.rs"
                "::USGS_M2M_STABLE_ORIGIN",
            ),
            "isro_bhoonidhi_stac": (
                "https://bhoonidhi-api.nrsc.gov.in/",
                [200, 301, 302, 401, 403, 404],
                "crates/insar-provider/src/bhoonidhi/mod.rs::BHOONIDHI_API_BASE_URL",
            ),
        }
        for ep_id, (url, expected_status, source_ref) in pinned.items():
            with self.subTest(entry=ep_id):
                entry = entries.get(ep_id)
                self.assertIsNotNone(entry, f"missing registry entry {ep_id}")
                assert entry is not None
                self.assertEqual(entry["url"], url)
                self.assertEqual(entry["expected_status"], expected_status)
                self.assertEqual(entry["source_ref"], source_ref)
        self.assertNotIn("cdse_odata_metadata", entries)
        # The Products route must stay derivable from CDSE_ODATA_CATALOGUE_BASE.
        self.assertTrue(
            check_endpoints._paths_are_related("/odata/v1/Products", "/odata/v1/")
        )
        # Every pinned URL must still satisfy the contract and source_ref checks.
        self.assertEqual(check_endpoints.validate_registry_data(registry), [])

    def test_script_never_reads_environment_variables(self) -> None:
        source = (SCRIPTS_DIR / "check_endpoints.py").read_text(encoding="utf-8")
        self.assertNotIn("os.environ", source)
        self.assertNotIn("os.getenv", source)
        self.assertNotIn("environ.get", source)
        # Probes must build an explicit opener instead of urllib's default
        # urlopen(), which silently picks up proxy configuration.
        self.assertNotIn("urllib.request.urlopen(", source)
        self.assertIn("ProxyHandler({})", source)
        self.assertNotIn("getproxies", source)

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

    def test_offline_validate_rejects_local_private_reserved_and_plaintext_urls(
        self,
    ) -> None:
        unsafe_urls = [
            _url("https", "127.0.0.1", "/admin"),
            _url("https", "localhost", "/admin"),
            _url("https", "169.254.169.254", "/latest/meta-data/"),
            _url("https", "10.0.0.1", "/internal"),
            _url("https", "192.168.10.20", "/internal"),
            _url("https", "[::1]", "/internal"),
            _url("https", "0.0.0.0", "/internal"),
            _url("http", "www.gacos.net", "/"),
        ]
        with tempfile.TemporaryDirectory() as tmpdir:
            for index, url in enumerate(unsafe_urls):
                with self.subTest(url=url):
                    payload = _sample_registry(
                        [_endpoint("unsafe_target", url, tier="optional")]
                    )
                    reg_path = Path(tmpdir) / f"unsafe-{index}.json"
                    reg_path.write_text(json.dumps(payload), encoding="utf-8")
                    offline_rc = check_endpoints.main(
                        ["--offline-validate", "--registry", str(reg_path)]
                    )
                    self.assertEqual(offline_rc, 2)
                    # --live must reject the same registry before probing anything.
                    live_rc = check_endpoints.main(
                        ["--live", "--retries", "0", "--registry", str(reg_path)]
                    )
                    self.assertEqual(live_rc, 2)

        ip_errors = check_endpoints.validate_registry_data(
            _sample_registry(
                [_endpoint("internal_ip", _url("https", "10.0.0.1", "/internal"))]
            ),
            validate_source_refs=False,
        )
        self.assertTrue(
            any("must not target loopback, private" in err for err in ip_errors),
            ip_errors,
        )
        localhost_errors = check_endpoints.validate_registry_data(
            _sample_registry(
                [_endpoint("local_name", _url("https", "localhost", "/admin"))]
            ),
            validate_source_refs=False,
        )
        self.assertTrue(
            any("must not target localhost" in err for err in localhost_errors),
            localhost_errors,
        )

    def test_loopback_http_requires_explicit_test_mode(self) -> None:
        payload = _sample_registry(
            [_endpoint("loopback_mock", "http://127.0.0.1:8080/health", tier="optional")]
        )
        self.assertTrue(
            check_endpoints.validate_registry_data(payload, validate_source_refs=False)
        )
        self.assertEqual(
            check_endpoints.validate_registry_data(
                payload, allow_loopback_http=True, validate_source_refs=False
            ),
            [],
        )

    def test_offline_validate_rejects_invalid_ports_and_malformed_ipv6(self) -> None:
        cases = {
            "port_out_of_range": "https://example.com:99999/health",
            "port_not_numeric": "https://example.com:abc/health",
            "malformed_ipv6": "https://[::1/health",
        }
        with tempfile.TemporaryDirectory() as tmpdir:
            for name, url in cases.items():
                with self.subTest(case=name):
                    payload = _sample_registry(
                        [_endpoint("bad_url", url, tier="optional")]
                    )
                    reg_path = Path(tmpdir) / f"{name}.json"
                    reg_path.write_text(json.dumps(payload), encoding="utf-8")
                    rc = check_endpoints.main(
                        ["--offline-validate", "--registry", str(reg_path)]
                    )
                    self.assertEqual(rc, 2)
                    errors = check_endpoints.validate_registry_data(
                        payload, validate_source_refs=False
                    )
                    self.assertTrue(any(".url:" in err for err in errors), errors)

        port_errors = check_endpoints.validate_registry_data(
            _sample_registry(
                [_endpoint("bad_port", "https://example.com:99999/health")]
            ),
            validate_source_refs=False,
        )
        self.assertTrue(any("numeric port" in err for err in port_errors), port_errors)
        ipv6_errors = check_endpoints.validate_registry_data(
            _sample_registry([_endpoint("bad_ipv6", "https://[::1/health")]),
            validate_source_refs=False,
        )
        self.assertTrue(
            any("not a valid URL" in err for err in ipv6_errors), ipv6_errors
        )

    def test_string_length_checks_match_schema_max_length(self) -> None:
        def errors_for(**overrides: object) -> list[str]:
            entry = _endpoint("len_case", _url("https", "example.invalid", "/health"))
            entry.update(overrides)
            return check_endpoints.validate_registry_data(
                _sample_registry([entry]), validate_source_refs=False
            )

        too_long_name = "   " + "a" * 120 + "   "
        self.assertTrue(any("name:" in err for err in errors_for(name=too_long_name)))
        # Raw length is what the schema maxLength limits; surrounding spaces count.
        self.assertEqual(errors_for(name="  " + "a" * 118), [])
        self.assertTrue(any("name:" in err for err in errors_for(name="   ")))
        self.assertTrue(
            any("provider:" in err for err in errors_for(provider="   " + "p" * 64))
        )
        self.assertTrue(any("notes:" in err for err in errors_for(notes="n" * 301)))
        self.assertTrue(
            any("source_ref:" in err for err in errors_for(source_ref="s" * 201))
        )

    def test_gacos_root_registry_entry_matches_source_constant(self) -> None:
        registry = json.loads(
            check_endpoints.DEFAULT_REGISTRY_PATH.read_text(encoding="utf-8")
        )
        gacos = next(ep for ep in registry["endpoints"] if ep["id"] == "gacos_root")
        self.assertEqual(gacos["url"], "http://www.gacos.net/")
        self.assertEqual(
            gacos["source_ref"],
            "crates/insar-provider/src/gacos_delivery.rs::GACOS_WEB_ROOT",
        )
        self.assertIn(301, gacos["expected_status"])
        self.assertIn(302, gacos["expected_status"])
        self.assertTrue(str(gacos["transport_exception"]).strip())

        source = (
            check_endpoints.ROOT
            / "crates"
            / "insar-provider"
            / "src"
            / "gacos_delivery.rs"
        ).read_text(encoding="utf-8")
        self.assertIn(
            'pub const GACOS_WEB_ROOT: &str = "http://www.gacos.net/";', source
        )
        self.assertEqual(check_endpoints.validate_registry_data(registry), [])

    def test_transport_exception_allows_only_plaintext_source_constants(self) -> None:
        gacos_entry = _endpoint(
            "gacos_root",
            "http://www.gacos.net/",
            tier="optional",
            expected_status=[200, 301, 302, 403],
            source_ref="crates/insar-provider/src/gacos_delivery.rs::GACOS_WEB_ROOT",
            transport_exception="Mirrors the plaintext GACOS_WEB_ROOT source constant.",
        )
        self.assertEqual(
            check_endpoints.validate_registry_data(_sample_registry([gacos_entry])), []
        )

        without_exception = dict(gacos_entry)
        without_exception.pop("transport_exception")
        errors = check_endpoints.validate_registry_data(
            _sample_registry([without_exception])
        )
        self.assertTrue(any("https scheme" in err for err in errors), errors)

        https_constant = _endpoint(
            "nominatim_plaintext",
            "http://nominatim.osm.org/status",
            tier="optional",
            source_ref="crates/insar-provider/src/boundary.rs::NOMINATIM_SEARCH_URL",
            transport_exception="Not valid for an https source constant.",
        )
        errors = check_endpoints.validate_registry_data(
            _sample_registry([https_constant])
        )
        self.assertTrue(any("transport_exception" in err for err in errors), errors)

        https_url_with_exception = _endpoint(
            "gacos_https",
            "https://www.gacos.net/",
            tier="optional",
            transport_exception="Exceptions only apply to plaintext http:// urls.",
        )
        errors = check_endpoints.validate_registry_data(
            _sample_registry([https_url_with_exception]), validate_source_refs=False
        )
        self.assertTrue(any("transport_exception" in err for err in errors), errors)

    def test_source_ref_validation_rejects_missing_files_constants_and_url_drift(
        self,
    ) -> None:
        def errors_for(url: str, source_ref: str) -> list[str]:
            entry = _endpoint(
                "ref_case", url, tier="optional", source_ref=source_ref
            )
            return check_endpoints.validate_registry_data(_sample_registry([entry]))

        cases = {
            "missing_file": (
                "https://api.daac.asf.alaska.edu/services/search/param",
                "crates/insar-provider/src/missing_module.rs::ASF_SEARCH_URL",
            ),
            "missing_constant": (
                "https://api.daac.asf.alaska.edu/services/search/param",
                "crates/insar-provider/src/asf/client.rs::NOT_A_REAL_CONSTANT",
            ),
            "malformed_reference": (
                "https://api.daac.asf.alaska.edu/services/search/param",
                "crates/insar-provider/src/asf/client.rs",
            ),
            "outside_provider_src": (
                "https://api.daac.asf.alaska.edu/services/search/param",
                "scripts/check_endpoints.py::USER_AGENT",
            ),
            "path_traversal": (
                "https://api.daac.asf.alaska.edu/services/search/param",
                "crates/insar-provider/src/../../insar-core/src/lib.rs::SOME_CONST",
            ),
            "scheme_drift": (
                "https://www.gacos.net/",
                "crates/insar-provider/src/gacos_delivery.rs::GACOS_WEB_ROOT",
            ),
            "host_drift": (
                "https://api.example.invalid/services/search/param",
                "crates/insar-provider/src/asf/client.rs::ASF_SEARCH_URL",
            ),
            "path_drift": (
                "https://api.daac.asf.alaska.edu/unrelated/endpoint",
                "crates/insar-provider/src/asf/client.rs::ASF_SEARCH_URL",
            ),
        }
        for name, (url, source_ref) in cases.items():
            with self.subTest(case=name):
                errors = errors_for(url, source_ref)
                self.assertTrue(
                    any("source_ref" in err for err in errors), (name, errors)
                )

        valid = _endpoint(
            "valid_ref",
            "https://api.daac.asf.alaska.edu/services/search/param?maxResults=1",
            tier="core",
            source_ref="crates/insar-provider/src/asf/client.rs::ASF_SEARCH_URL",
        )
        self.assertEqual(
            check_endpoints.validate_registry_data(_sample_registry([valid])), []
        )

        with tempfile.TemporaryDirectory() as tmpdir:
            drifted = _sample_registry(
                [
                    _endpoint(
                        "gacos_https_drift",
                        "https://www.gacos.net/",
                        tier="optional",
                        source_ref=(
                            "crates/insar-provider/src/gacos_delivery.rs::GACOS_WEB_ROOT"
                        ),
                    )
                ]
            )
            reg_path = Path(tmpdir) / "drift.json"
            reg_path.write_text(json.dumps(drifted), encoding="utf-8")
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
                    registry, allow_loopback_http=True, validate_source_refs=False
                ),
                [],
            )
            report, rc = check_endpoints.run_live_checks(
                registry,
                tier="all",
                retries=2,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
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

    def test_live_probe_reports_3xx_without_following_redirects(self) -> None:
        routes = {
            "/redirect": [(302, {"Location": "/target"})],
            "/moved": [(301, {"Location": "/target"})],
            "/target": [200],
        }
        with _MockEndpointServer(routes) as srv:
            registry = _sample_registry(
                [
                    _endpoint(
                        "core_redirect",
                        srv.url("/redirect"),
                        expected_status=[301, 302],
                    ),
                    _endpoint(
                        "opt_moved",
                        srv.url("/moved"),
                        tier="optional",
                        expected_status=[301, 302],
                    ),
                ]
            )
            report, rc = check_endpoints.run_live_checks(
                registry,
                tier="all",
                retries=0,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
            )
            self.assertEqual(rc, 0)
            statuses = {r["id"]: r["status_code"] for r in report["results"]}
            self.assertEqual(statuses, {"core_redirect": 302, "opt_moved": 301})
            self.assertTrue(all(r["ok"] for r in report["results"]))
            self.assertNotIn("/target", srv.request_counts)

            strict = _sample_registry(
                [
                    _endpoint(
                        "core_redirect",
                        srv.url("/redirect"),
                        expected_status=[200],
                    )
                ]
            )
            strict_report, strict_rc = check_endpoints.run_live_checks(
                strict,
                tier="all",
                retries=0,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
            )
            self.assertEqual(strict_rc, 1)
            self.assertEqual(strict_report["results"][0]["status_code"], 302)
            self.assertFalse(strict_report["results"][0]["ok"])
            self.assertNotIn("/target", srv.request_counts)

    def test_probe_ignores_proxy_environment_and_never_contacts_proxy(self) -> None:
        with mock.patch.object(
            check_endpoints.urllib.request,
            "getproxies",
            side_effect=AssertionError("proxy configuration must never be read"),
        ):
            opener = check_endpoints.build_probe_opener()
        for scheme in ("http", "https"):
            chain = opener.handle_open.get(scheme, [])
            self.assertEqual(
                [type(handler).__name__ for handler in chain],
                ["HTTPHandler" if scheme == "http" else "HTTPSHandler"],
            )
        for handler in opener.handlers:
            self.assertFalse(getattr(handler, "proxies", {}))

        with _MockEndpointServer({}) as proxy, _MockEndpointServer({"/ok": [200]}) as srv:
            proxy_url = f"http://loopback-user:loopback-demo@127.0.0.1:{proxy.port}"
            env = {
                "HTTP_PROXY": proxy_url,
                "HTTPS_PROXY": proxy_url,
                "ALL_PROXY": proxy_url,
                "http_proxy": proxy_url,
                "https_proxy": proxy_url,
                "all_proxy": proxy_url,
            }
            with mock.patch.dict(os.environ, env):
                registry = _sample_registry([_endpoint("core_ok", srv.url("/ok"))])
                result = check_endpoints.probe_endpoint(
                    registry["endpoints"][0],
                    retries=0,
                    retry_backoff_seconds=0.0,
                    allow_loopback_targets=True,
                )
            self.assertTrue(result.ok, result.error)
            self.assertEqual(result.status_code, 200)
            self.assertEqual(srv.request_counts.get("/ok"), 1)
            self.assertEqual(proxy.total_requests(), 0)

    def test_user_agent_header_carries_repository_url(self) -> None:
        self.assertEqual(
            check_endpoints.USER_AGENT,
            "EOStage-Endpoint-Health/1.0 (+https://github.com/hhanmj/EOStage)",
        )
        with _MockEndpointServer({"/ok": [200]}) as srv:
            entry = _endpoint("core_ok", srv.url("/ok"))
            result = check_endpoints.probe_endpoint(
                entry,
                retries=0,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
            )
            self.assertTrue(result.ok, result.error)
            headers = srv.request_headers.get("/ok", {})
            self.assertEqual(headers.get("user-agent"), check_endpoints.USER_AGENT)

    def test_malformed_status_line_is_contained_per_endpoint(self) -> None:
        routes = {"/ok": [200], "/garbage": ["malformed"]}
        with _MockEndpointServer(routes) as srv:
            optional_registry = _sample_registry(
                [
                    _endpoint("core_ok", srv.url("/ok"), tier="core"),
                    _endpoint("opt_garbage", srv.url("/garbage"), tier="optional"),
                ]
            )
            report, rc = check_endpoints.run_live_checks(
                optional_registry,
                tier="all",
                retries=1,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(report["summary"]["optional_warned"], 1)
            garbage = next(r for r in report["results"] if r["id"] == "opt_garbage")
            self.assertFalse(garbage["ok"])
            self.assertEqual(garbage["severity"], "warn")
            self.assertIsNone(garbage["status_code"])
            self.assertIn("network error", garbage["error"])
            self.assertEqual(garbage["attempts"], 2)

            core_registry = _sample_registry(
                [_endpoint("core_garbage", srv.url("/garbage"), tier="core")]
            )
            core_report, core_rc = check_endpoints.run_live_checks(
                core_registry,
                tier="all",
                retries=0,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
            )
            self.assertEqual(core_rc, 1)
            self.assertEqual(core_report["results"][0]["severity"], "fail")
            self.assertIn("network error", core_report["results"][0]["error"])

    def test_probe_contains_invalid_url_errors(self) -> None:
        entry = _endpoint(
            "bad_url", "unknown-scheme://example.invalid/health", tier="optional"
        )
        result = check_endpoints.probe_endpoint(
            entry, retries=0, retry_backoff_seconds=0.0
        )
        self.assertFalse(result.ok)
        self.assertEqual(result.severity, "warn")
        self.assertIsNone(result.status_code)
        self.assertIn("network error", result.error)

    def test_live_probe_refuses_hostname_resolving_to_non_public_address(self) -> None:
        # The reviewer's scenario: a valid registry URL whose hostname resolves
        # to a loopback HTTP server must be refused before any request is sent.
        with _MockEndpointServer({"/ok": [200]}) as srv:
            entry = _endpoint(
                "gacos_live",
                "https://gacos.invalid/",
                tier="core",
                expected_status=[200],
                source_ref="tests/mock",
            )
            with mock.patch.object(
                check_endpoints.socket,
                "getaddrinfo",
                return_value=_addr_info("127.0.0.1"),
            ):
                result = check_endpoints.probe_endpoint(
                    entry, retries=2, retry_backoff_seconds=0.0
                )
            self.assertFalse(result.ok)
            self.assertEqual(result.severity, "fail")
            self.assertIsNone(result.status_code)
            self.assertEqual(result.attempts, 1)
            self.assertIn("refused", result.error or "")
            self.assertIn("127.0.0.1", result.error or "")
            self.assertEqual(srv.total_requests(), 0)

        # Any non-public answer in the resolution result refuses the target,
        # including mixed public/private and IPv4-mapped IPv6 answers.
        for answer in (
            ("93.184.216.34", "10.0.0.5"),
            ("93.184.216.34", "169.254.169.254"),
            ("93.184.216.34", "::ffff:127.0.0.1"),
            ("100.64.0.1",),
        ):
            with self.subTest(answer=answer):
                entry = _endpoint("dns_rebind", "https://blocked.invalid/", tier="optional")
                with mock.patch.object(
                    check_endpoints.socket,
                    "getaddrinfo",
                    return_value=_addr_info(*answer),
                ):
                    result = check_endpoints.probe_endpoint(
                        entry, retries=0, retry_backoff_seconds=0.0
                    )
                self.assertFalse(result.ok)
                self.assertEqual(result.severity, "warn")
                self.assertIn("refused", result.error or "")

        # Exit-code semantics: optional refusals warn (exit 0), core refusals fail (exit 1).
        registry = _sample_registry(
            [
                _endpoint("opt_refused", "https://blocked.invalid/", tier="optional"),
            ]
        )
        with mock.patch.object(
            check_endpoints.socket,
            "getaddrinfo",
            return_value=_addr_info("127.0.0.1"),
        ):
            report, rc = check_endpoints.run_live_checks(
                registry, tier="all", retries=0, retry_backoff_seconds=0.0
            )
        self.assertEqual(rc, 0)
        self.assertEqual(report["summary"]["optional_warned"], 1)
        self.assertEqual(report["results"][0]["severity"], "warn")
        self.assertIn("refused", report["results"][0]["error"])

        core_registry = _sample_registry(
            [_endpoint("core_refused", "https://blocked.invalid/", tier="core")]
        )
        with mock.patch.object(
            check_endpoints.socket,
            "getaddrinfo",
            return_value=_addr_info("127.0.0.1"),
        ):
            core_report, core_rc = check_endpoints.run_live_checks(
                core_registry, tier="all", retries=0, retry_backoff_seconds=0.0
            )
        self.assertEqual(core_rc, 1)
        self.assertEqual(core_report["summary"]["core_failed"], 1)
        self.assertIn("refused", core_report["results"][0]["error"])

        # A public answer is not refused and proceeds to the connection stage.
        entry = _endpoint("public_dns", "https://public.invalid/ok")
        with mock.patch.object(
            check_endpoints.socket,
            "getaddrinfo",
            return_value=_addr_info("93.184.216.34"),
        ), mock.patch.object(
            check_endpoints._PROBE_OPENER,
            "open",
            side_effect=check_endpoints.urllib.error.URLError(
                "connection disabled in test"
            ),
        ) as open_mock:
            result = check_endpoints.probe_endpoint(
                entry, retries=0, retry_backoff_seconds=0.0
            )
        self.assertEqual(open_mock.call_count, 1)
        self.assertFalse(result.ok)
        self.assertIn("network error", result.error or "")
        self.assertNotIn("refused", result.error or "")

    def test_live_probe_reports_dns_resolution_failure(self) -> None:
        entry = _endpoint("dns_down", "https://unresolvable.invalid/", tier="optional")
        with mock.patch.object(
            check_endpoints.socket,
            "getaddrinfo",
            side_effect=socket.gaierror("name resolution failed"),
        ):
            result = check_endpoints.probe_endpoint(
                entry, retries=1, retry_backoff_seconds=0.0
            )
        self.assertFalse(result.ok)
        self.assertEqual(result.severity, "warn")
        self.assertEqual(result.attempts, 2)
        self.assertIn("dns resolution failed", result.error or "")
        self.assertIn("network error", result.error or "")

    def test_offline_validation_never_resolves_hostnames(self) -> None:
        with mock.patch.object(
            check_endpoints.socket,
            "getaddrinfo",
            side_effect=AssertionError("offline validation must stay DNS-free"),
        ):
            rc = check_endpoints.main(["--offline-validate"])
        self.assertEqual(rc, 0)

    def test_offline_validate_rejects_malformed_json_value_types(self) -> None:
        base_url = _url("https", "example.invalid", "/health")
        cases: dict[str, tuple[str, dict[str, object]]] = {
            "tier_list": ("tier", {"tier": []}),
            "tier_dict": ("tier", {"tier": {"core": True}}),
            "method_dict": ("method", {"method": {}}),
            "method_list": ("method", {"method": ["GET"]}),
            "expected_status_dict_element": ("expected_status", {"expected_status": [{}]}),
            "expected_status_nested_list": ("expected_status", {"expected_status": [[200]]}),
            "expected_status_not_list": ("expected_status", {"expected_status": "200"}),
            "url_object": ("url", {"url": {}}),
            "name_list": ("name", {"name": []}),
            "source_ref_dict": ("source_ref", {"source_ref": {}}),
            "timeout_list": ("timeout_seconds", {"timeout_seconds": []}),
            "timeout_string": ("timeout_seconds", {"timeout_seconds": "15"}),
            "timeout_bool": ("timeout_seconds", {"timeout_seconds": True}),
            "notes_list": ("notes", {"notes": []}),
            "auth_list": ("auth", {"auth": ["none"]}),
        }
        with tempfile.TemporaryDirectory() as tmpdir:
            for name, (field, overrides) in cases.items():
                with self.subTest(case=name):
                    entry = _endpoint("typed_case", base_url, tier="optional")
                    entry.update(overrides)
                    payload = _sample_registry([entry])
                    errors = check_endpoints.validate_registry_data(payload)
                    self.assertTrue(errors, name)
                    self.assertTrue(
                        any(f".{field}:" in err for err in errors), (name, errors)
                    )
                    reg_path = Path(tmpdir) / f"{name}.json"
                    reg_path.write_text(json.dumps(payload), encoding="utf-8")
                    with contextlib.redirect_stderr(io.StringIO()) as stderr:
                        rc = check_endpoints.main(
                            ["--offline-validate", "--registry", str(reg_path)]
                        )
                        live_rc = check_endpoints.main(
                            [
                                "--live",
                                "--retries",
                                "0",
                                "--registry",
                                str(reg_path),
                            ]
                        )
                    self.assertEqual(rc, 2, name)
                    self.assertEqual(live_rc, 2, name)
                    self.assertIn("CONTRACT ERROR:", stderr.getvalue())
                    self.assertNotIn("Traceback", stderr.getvalue())

    def test_run_live_checks_contains_unexpected_probe_crash(self) -> None:
        registry = _sample_registry(
            [
                _endpoint(
                    "core_crash", _url("https", "example.invalid", "/health"), tier="core"
                ),
                _endpoint(
                    "opt_crash",
                    _url("https", "example.invalid", "/health"),
                    tier="optional",
                ),
            ]
        )
        with mock.patch.object(
            check_endpoints, "probe_endpoint", side_effect=RuntimeError("boom")
        ):
            report, rc = check_endpoints.run_live_checks(registry, tier="all", retries=0)
        self.assertEqual(rc, 1)
        severities = {r["id"]: r["severity"] for r in report["results"]}
        self.assertEqual(severities, {"core_crash": "fail", "opt_crash": "warn"})
        self.assertTrue(
            all("probe crashed" in (r["error"] or "") for r in report["results"])
        )

    def test_live_retry_recovery_from_transient_503(self) -> None:
        routes = {"/flaky": [503, 503, 200]}
        with _MockEndpointServer(routes) as srv:
            registry = _sample_registry([_endpoint("flaky_core", srv.url("/flaky"))])
            report, rc = check_endpoints.run_live_checks(
                registry,
                tier="core",
                retries=2,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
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
                registry,
                tier="all",
                retries=1,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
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
                registry,
                tier="all",
                retries=1,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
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
                registry,
                tier="core",
                retries=0,
                retry_backoff_seconds=0.0,
                allow_loopback_targets=True,
            )
            self.assertEqual(rc, 0)
            self.assertEqual(report["summary"]["total"], 1)
            self.assertNotIn("/opt-down", srv.request_counts)

    def test_live_main_writes_json_and_markdown_reports(self) -> None:
        routes = {"/ok": [200], "/down": [503]}
        with _MockEndpointServer(routes) as srv, tempfile.TemporaryDirectory() as tmpdir:
            registry = _sample_registry(
                [
                    _endpoint("core_ok", srv.url("/ok"), tier="core"),
                    _endpoint("opt_down", srv.url("/down"), tier="optional"),
                ]
            )
            json_path = Path(tmpdir) / "report" / "endpoint-health-report.json"
            markdown_path = Path(tmpdir) / "report" / "endpoint-health-summary.md"
            # Loopback mock endpoints are rejected by both the CLI validator and
            # the live DNS guard, so this CLI wiring test injects the test-only
            # registry at the loader seam and disables the live target resolver.
            patch_stack = contextlib.ExitStack()
            with patch_stack:
                patch_stack.enter_context(
                    mock.patch.object(
                        check_endpoints,
                        "load_and_validate_registry",
                        return_value=(registry, []),
                    )
                )
                patch_stack.enter_context(
                    mock.patch.object(
                        check_endpoints, "_validate_live_target", return_value=None
                    )
                )
                rc = check_endpoints.main(
                    [
                        "--live",
                        "--retries",
                        "0",
                        "--retry-backoff-seconds",
                        "0",
                        "--json-report",
                        str(json_path),
                        "--markdown-summary",
                        str(markdown_path),
                    ]
                )
            self.assertEqual(rc, 0)
            self.assertTrue(json_path.is_file())
            self.assertTrue(markdown_path.is_file())
            report = json.loads(json_path.read_text(encoding="utf-8"))
            self.assertEqual(report["summary"]["total"], 2)
            self.assertEqual(report["summary"]["passed"], 1)
            self.assertEqual(report["summary"]["optional_warned"], 1)
            self.assertEqual(report["summary"]["exit_code"], 0)
            markdown = markdown_path.read_text(encoding="utf-8")
            self.assertIn("| `opt_down` |", markdown)
            self.assertIn("| WARN |", markdown)

            core_failure = _sample_registry(
                [_endpoint("core_down", srv.url("/down"), tier="core")]
            )
            with mock.patch.object(
                check_endpoints,
                "load_and_validate_registry",
                return_value=(core_failure, []),
            ), mock.patch.object(
                check_endpoints, "_validate_live_target", return_value=None
            ):
                failing_rc = check_endpoints.main(
                    [
                        "--live",
                        "--retries",
                        "0",
                        "--retry-backoff-seconds",
                        "0",
                        "--json-report",
                        str(json_path),
                    ]
                )
            self.assertEqual(failing_rc, 1)
            failing_report = json.loads(json_path.read_text(encoding="utf-8"))
            self.assertEqual(failing_report["summary"]["core_failed"], 1)
            self.assertEqual(failing_report["summary"]["exit_code"], 1)


if __name__ == "__main__":
    unittest.main()