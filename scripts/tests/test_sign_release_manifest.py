#!/usr/bin/env python3
"""Unit tests for scripts/sign_release_manifest.py."""

from __future__ import annotations

import base64
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parents[1]
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import sign_release_manifest as srm  # noqa: E402


class TestEd25519Rfc8032Vectors(unittest.TestCase):
    """Verify pure-Python Ed25519 against official RFC 8032 Section 7.1 test vectors."""

    def test_rfc8032_vector_1_empty_message(self) -> None:
        seed = bytes.fromhex(
            "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"
        )
        expected_pub = bytes.fromhex(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
        )
        expected_sig = bytes.fromhex(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155"
            "5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        )
        pub = srm.ed25519_public_key_from_seed(seed)
        self.assertEqual(pub, expected_pub)
        sig = srm.ed25519_sign(seed, b"")
        self.assertEqual(sig, expected_sig)
        self.assertTrue(srm.ed25519_verify(pub, b"", sig))

    def test_rfc8032_vector_2_single_byte(self) -> None:
        seed = bytes.fromhex(
            "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb"
        )
        expected_pub = bytes.fromhex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        )
        msg = bytes.fromhex("72")
        expected_sig = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )
        pub = srm.ed25519_public_key_from_seed(seed)
        self.assertEqual(pub, expected_pub)
        sig = srm.ed25519_sign(seed, msg)
        self.assertEqual(sig, expected_sig)
        self.assertTrue(srm.ed25519_verify(pub, msg, sig))
        self.assertFalse(srm.ed25519_verify(pub, b"\x73", sig))


class TestManifestBuildSignVerify(unittest.TestCase):
    def test_key_format_roundtrip_and_cli_sign_verify(self) -> None:
        seed = bytes.fromhex(
            "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7"
        )
        pub = srm.ed25519_public_key_from_seed(seed)

        # Round-trip PKCS#8 PEM, base64, and hex private key formats
        self.assertEqual(srm.parse_private_key_seed(srm.encode_pkcs8_pem(seed)), seed)
        self.assertEqual(
            srm.parse_private_key_seed(base64.b64encode(seed).decode("ascii")), seed
        )
        self.assertEqual(srm.parse_private_key_seed(seed.hex()), seed)

        # Round-trip SPKI PEM, base64, and hex public key formats
        self.assertEqual(srm.parse_public_key_bytes(srm.encode_spki_pem(pub)), pub)
        self.assertEqual(
            srm.parse_public_key_bytes(base64.b64encode(pub).decode("ascii")), pub
        )
        self.assertEqual(srm.parse_public_key_bytes(pub.hex()), pub)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            win_exe = root / "EOStage_0.1.4_x64-setup.exe"
            mac_tar = root / "EOStage_0.1.4_aarch64.app.tar.gz"
            mac_dmg = root / "EOStage_0.1.4_aarch64.dmg"
            win_exe.write_bytes(b"MZ" + b"W" * 128)
            mac_tar.write_bytes(b"\x1f\x8b" + b"T" * 128)
            mac_dmg.write_bytes(b"D" * 128 + b"koly")

            manifest_path = root / "release-manifest.v1.json"
            sig_path = root / "release-manifest.v1.json.sig"
            key_file = root / "test.pem"
            key_file.write_text(srm.encode_pkcs8_pem(seed), encoding="utf-8")

            rc = srm.main(
                [
                    "build",
                    "--version",
                    "0.1.4",
                    "--tag",
                    "v0.1.4",
                    "--published-at",
                    "2026-04-20T00:00:00Z",
                    "--notes-summary-zh",
                    "测试签名清单",
                    "--key-id",
                    "eostage-release-2026-primary",
                    "--win-exe",
                    str(win_exe),
                    "--macos-app-tar-gz",
                    str(mac_tar),
                    "--macos-dmg",
                    str(mac_dmg),
                    "--output",
                    str(manifest_path),
                ]
            )
            self.assertEqual(rc, 0)

            parsed = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(parsed["schema_version"], 1)
            self.assertEqual(parsed["version"], "0.1.4")
            self.assertEqual(parsed["tag"], "v0.1.4")
            self.assertNotIn("tag_name", parsed)
            self.assertEqual(parsed["key_id"], "eostage-release-2026-primary")
            self.assertEqual(parsed["notes_summary_zh"], "测试签名清单")
            self.assertIn("windows-x86_64-nsis", parsed["artifacts"])
            self.assertIn("darwin-aarch64-app-tar", parsed["artifacts"])
            self.assertIn("darwin-aarch64-dmg", parsed["artifacts"])
            self.assertEqual(
                parsed["artifacts"]["windows-x86_64-nsis"]["install_kind"],
                "windows_nsis",
            )
            self.assertEqual(
                parsed["artifacts"]["darwin-aarch64-app-tar"]["install_kind"],
                "macos_app_tar_gz",
            )
            self.assertEqual(
                parsed["artifacts"]["darwin-aarch64-dmg"]["install_kind"],
                "macos_dmg",
            )
            for entry in parsed["artifacts"].values():
                self.assertEqual(
                    set(entry.keys()), {"filename", "sha256", "size", "install_kind"}
                )

            rc = srm.main(
                [
                    "sign",
                    "--manifest",
                    str(manifest_path),
                    "--output",
                    str(sig_path),
                    "--private-key-file",
                    str(key_file),
                ]
            )
            self.assertEqual(rc, 0)

            # Valid signature verifies with hex public key
            rc = srm.main(
                [
                    "verify",
                    "--manifest",
                    str(manifest_path),
                    "--signature",
                    str(sig_path),
                    "--public-key",
                    pub.hex(),
                ]
            )
            self.assertEqual(rc, 0)

            # 1-byte tampered manifest MUST fail verification
            tampered_manifest = root / "tampered.json"
            raw = bytearray(manifest_path.read_bytes())
            raw[0] ^= 0x01
            tampered_manifest.write_bytes(bytes(raw))
            rc = srm.main(
                [
                    "verify",
                    "--manifest",
                    str(tampered_manifest),
                    "--signature",
                    str(sig_path),
                    "--public-key",
                    pub.hex(),
                ]
            )
            self.assertEqual(rc, 1)

            # 1-byte tampered signature MUST fail verification
            tampered_sig = root / "tampered.sig"
            sig_raw = bytearray(base64.b64decode(sig_path.read_text(encoding="utf-8").strip()))
            sig_raw[-1] ^= 0xFF
            tampered_sig.write_text(
                base64.b64encode(bytes(sig_raw)).decode("ascii") + "\n",
                encoding="utf-8",
            )
            rc = srm.main(
                [
                    "verify",
                    "--manifest",
                    str(manifest_path),
                    "--signature",
                    str(tampered_sig),
                    "--public-key",
                    pub.hex(),
                ]
            )
            self.assertEqual(rc, 1)

    def test_sign_and_verify_via_env_var(self) -> None:
        seed = bytes.fromhex(
            "1111111111111111111111111111111111111111111111111111111111111111"
        )
        env_key = "TEST_EOSTAGE_UPDATE_ED25519_KEY"
        prev = os.environ.get(env_key)
        os.environ[env_key] = base64.b64encode(seed).decode("ascii")
        try:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                tar_file = root / "EOStage_0.1.5_aarch64.app.tar.gz"
                tar_file.write_bytes(b"\x1f\x8b" + b"Z" * 64)
                manifest_path = root / "release-manifest.v1.json"
                sig_path = root / "release-manifest.v1.json.sig"

                self.assertEqual(
                    srm.main(
                        [
                            "build",
                            "--version",
                            "0.1.5",
                            "--tag",
                            "v0.1.5",
                            "--macos-app-tar-gz",
                            str(tar_file),
                            "--output",
                            str(manifest_path),
                        ]
                    ),
                    0,
                )
                self.assertEqual(
                    srm.main(
                        [
                            "sign",
                            "--manifest",
                            str(manifest_path),
                            "--output",
                            str(sig_path),
                            "--private-key-env",
                            env_key,
                        ]
                    ),
                    0,
                )
                self.assertEqual(
                    srm.main(
                        [
                            "verify",
                            "--manifest",
                            str(manifest_path),
                            "--signature",
                            str(sig_path),
                            "--derive-from-private-key-env",
                            env_key,
                        ]
                    ),
                    0,
                )
        finally:
            if prev is None:
                os.environ.pop(env_key, None)
            else:
                os.environ[env_key] = prev

    def test_mismatched_tag_and_version_rejected(self) -> None:
        with self.assertRaises(ValueError):
            srm.build_manifest_v1(
                version="0.1.4",
                tag="v0.1.5",
                published_at="2026-04-20T00:00:00Z",
                key_id=srm.DEFAULT_KEY_ID,
                artifacts={},
            )

    def test_gitcode_mirror_workflow_syncs_signed_manifest_and_mac_tar(self) -> None:
        workflow_path = (
            Path(__file__).resolve().parents[2]
            / ".github"
            / "workflows"
            / "sync-gitcode-release.yml"
        )
        content = workflow_path.read_text(encoding="utf-8")
        self.assertIn('mac_tar_name = f"EOStage_{version}_aarch64.app.tar.gz"', content)
        self.assertIn('manifest_v1_name = "release-manifest.v1.json"', content)
        self.assertIn('manifest_v1_sig_name = "release-manifest.v1.json.sig"', content)
        self.assertIn("if has_v1_manifest != has_v1_sig:", content)
        self.assertIn("target_semver >= (0, 1, 5)", content)
        self.assertIn("reject_duplicate_keys", content)
        self.assertLess(
            content.index("manifest_v1_name,"),
            content.index("manifest_v1_sig_name,"),
        )
        # Ensure embedded Python block compiles cleanly.
        marker = "python3 - <<'PY'\n"
        start = content.index(marker) + len(marker)
        end = content.index("\n          PY", start)
        lines = content[start:end].splitlines()
        dedented = "\n".join(line[10:] if line.startswith(" " * 10) else line for line in lines)
        compile(dedented, str(workflow_path), "exec")

    def test_linux_appimage_and_deb_manifest_build_sign_verify(self) -> None:
        seed = bytes.fromhex(
            "2222222222222222222222222222222222222222222222222222222222222222"
        )
        pub = srm.ed25519_public_key_from_seed(seed)

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            appimage = root / "EOStage_0.2.0_amd64.AppImage"
            deb = root / "EOStage_0.2.0_amd64.deb"
            appimage.write_bytes(b"\x7fELF" + b"A" * 128)
            deb.write_bytes(b"!<arch>\n" + b"D" * 128)

            manifest_path = root / "release-manifest.v1.json"
            sig_path = root / "release-manifest.v1.json.sig"
            key_file = root / "linux-test.pem"
            key_file.write_text(srm.encode_pkcs8_pem(seed), encoding="utf-8")

            rc = srm.main(
                [
                    "build",
                    "--version",
                    "0.2.0",
                    "--tag",
                    "v0.2.0",
                    "--published-at",
                    "2026-05-01T00:00:00Z",
                    "--linux-appimage",
                    str(appimage),
                    "--linux-deb",
                    str(deb),
                    "--output",
                    str(manifest_path),
                ]
            )
            self.assertEqual(rc, 0)

            parsed = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertIn("linux-x86_64-appimage", parsed["artifacts"])
            self.assertIn("linux-x86_64-deb", parsed["artifacts"])
            self.assertEqual(
                parsed["artifacts"]["linux-x86_64-appimage"]["install_kind"],
                "linux_appimage",
            )
            self.assertEqual(
                parsed["artifacts"]["linux-x86_64-deb"]["install_kind"],
                "linux_deb",
            )
            self.assertEqual(
                parsed["artifacts"]["linux-x86_64-appimage"]["filename"],
                "EOStage_0.2.0_amd64.AppImage",
            )
            self.assertEqual(
                parsed["artifacts"]["linux-x86_64-deb"]["filename"],
                "EOStage_0.2.0_amd64.deb",
            )

            self.assertEqual(
                srm.main(
                    [
                        "sign",
                        "--manifest",
                        str(manifest_path),
                        "--output",
                        str(sig_path),
                        "--private-key-file",
                        str(key_file),
                    ]
                ),
                0,
            )
            self.assertEqual(
                srm.main(
                    [
                        "verify",
                        "--manifest",
                        str(manifest_path),
                        "--signature",
                        str(sig_path),
                        "--public-key",
                        pub.hex(),
                    ]
                ),
                0,
            )

    def test_release_workflow_includes_linux_packaging_and_valid_python(self) -> None:
        workflow_path = (
            Path(__file__).resolve().parents[2]
            / ".github"
            / "workflows"
            / "release.yml"
        )
        content = workflow_path.read_text(encoding="utf-8")
        self.assertIn("build-linux-installer:", content)
        self.assertIn("eostage-linux-installer", content)
        self.assertIn("--bundles deb,appimage -- --locked", content)
        self.assertIn('linux_appimage_name = f"EOStage_{version}_amd64.AppImage"', content)
        self.assertIn('linux_deb_name = f"EOStage_{version}_amd64.deb"', content)
        self.assertIn('"linux_x86_64_appimage":', content)
        self.assertIn('"linux_x86_64_deb":', content)
        self.assertIn('--linux-appimage "$EOSTAGE_LINUX_APPIMAGE"', content)
        self.assertIn('--linux-deb "$EOSTAGE_LINUX_DEB"', content)

        # Ensure every embedded python3 - <<'PY' block in release.yml compiles cleanly.
        idx = 0
        block_count = 0
        marker = "python3 - <<'PY'\n"
        while True:
            pos = content.find(marker, idx)
            if pos == -1:
                break
            start = pos + len(marker)
            end = content.index("\n          PY", start)
            lines = content[start:end].splitlines()
            dedented = "\n".join(
                line[10:] if line.startswith(" " * 10) else line for line in lines
            )
            compile(dedented, f"{workflow_path}#block-{block_count}", "exec")
            block_count += 1
            idx = end + 1
        self.assertGreaterEqual(block_count, 4)


if __name__ == "__main__":
    unittest.main()
