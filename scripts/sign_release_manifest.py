#!/usr/bin/env python3
"""Build, sign, and verify EOStage release-manifest.v1.json using Ed25519.

Zero-dependency RFC 8032 Ed25519 signing/verification tool for CI and offline
release key management.

Offline key generation (run on an air-gapped or maintainer workstation, NEVER
commit private keys to the repository):

    python3 scripts/sign_release_manifest.py keygen --key-id eostage-release-2026-primary

Store the printed private key ONLY in GitHub Actions Secrets:
  - EOSTAGE_UPDATE_ED25519_PRIVATE_KEY (32-byte raw seed base64 or PKCS#8 PEM)
  - EOSTAGE_UPDATE_ED25519_KEY_ID      (e.g. eostage-release-2026-primary or eostage-release-2026-standby)

Embed the printed 32-byte public key hex/array into:
  - src-tauri/src/app_update_trust.rs (TRUSTED_ED25519_KEYS)
"""

from __future__ import annotations

import argparse
import base64
import datetime
import hashlib
import json
import os
import secrets
import sys
from pathlib import Path
from typing import Any, Dict, Optional, Tuple

# ---------------------------------------------------------------------------
# Pure-Python RFC 8032 Ed25519 implementation (stdlib only)
# ---------------------------------------------------------------------------

_P = (1 << 255) - 19
_L = (1 << 252) + 27742317777372353535851937790883648493
_D = (-121665 * pow(121666, _P - 2, _P)) % _P
_I = pow(2, (_P - 1) // 4, _P)


def _ed_recover_x(y: int, sign: int) -> Optional[int]:
    if y >= _P:
        return None
    x2 = (y * y - 1) * pow(_D * y * y + 1, _P - 2, _P) % _P
    if x2 == 0:
        return None if sign else 0
    x = pow(x2, (_P + 3) // 8, _P)
    if (x * x - x2) % _P != 0:
        x = (x * _I) % _P
    if (x * x - x2) % _P != 0:
        return None
    if (x & 1) != sign:
        x = _P - x
    return x


_BY = (4 * pow(5, _P - 2, _P)) % _P
_BX = _ed_recover_x(_BY, 0)
assert _BX is not None
_BASE_POINT = (_BX, _BY, 1, (_BX * _BY) % _P)
_NEUTRAL_POINT = (0, 1, 1, 0)


def _point_add(
    p1: Tuple[int, int, int, int],
    p2: Tuple[int, int, int, int],
) -> Tuple[int, int, int, int]:
    x1, y1, z1, t1 = p1
    x2, y2, z2, t2 = p2
    a = ((y1 - x1) * (y2 - x2)) % _P
    b = ((y1 + x1) * (y2 + x2)) % _P
    c = (2 * t1 * t2 * _D) % _P
    d = (2 * z1 * z2) % _P
    e = (b - a) % _P
    f = (d - c) % _P
    g = (d + c) % _P
    h = (b + a) % _P
    return (
        (e * f) % _P,
        (g * h) % _P,
        (f * g) % _P,
        (e * h) % _P,
    )


def _point_mul(
    scalar: int, point: Tuple[int, int, int, int]
) -> Tuple[int, int, int, int]:
    result = _NEUTRAL_POINT
    addend = point
    k = scalar
    while k > 0:
        if k & 1:
            result = _point_add(result, addend)
        addend = _point_add(addend, addend)
        k >>= 1
    return result


def _point_encode(point: Tuple[int, int, int, int]) -> bytes:
    x, y, z, _ = point
    z_inv = pow(z, _P - 2, _P)
    x = (x * z_inv) % _P
    y = (y * z_inv) % _P
    encoded = y | ((x & 1) << 255)
    return encoded.to_bytes(32, "little")


def _point_decode(data: bytes) -> Optional[Tuple[int, int, int, int]]:
    if len(data) != 32:
        return None
    raw = int.from_bytes(data, "little")
    y = raw & ((1 << 255) - 1)
    sign = raw >> 255
    x = _ed_recover_x(y, sign)
    if x is None:
        return None
    return (x, y, 1, (x * y) % _P)


def _point_equal(
    p1: Tuple[int, int, int, int],
    p2: Tuple[int, int, int, int],
) -> bool:
    x1, y1, z1, _ = p1
    x2, y2, z2, _ = p2
    if (x1 * z2 - x2 * z1) % _P != 0:
        return False
    if (y1 * z2 - y2 * z1) % _P != 0:
        return False
    return True


def _clamp_scalar(digest_first_32: bytes) -> int:
    arr = bytearray(digest_first_32)
    arr[0] &= 248
    arr[31] &= 127
    arr[31] |= 64
    return int.from_bytes(arr, "little")


def ed25519_public_key_from_seed(seed: bytes) -> bytes:
    if len(seed) != 32:
        raise ValueError(f"Ed25519 seed must be 32 bytes, got {len(seed)}")
    h = hashlib.sha512(seed).digest()
    a = _clamp_scalar(h[:32])
    return _point_encode(_point_mul(a, _BASE_POINT))


def ed25519_sign(seed: bytes, message: bytes) -> bytes:
    if len(seed) != 32:
        raise ValueError(f"Ed25519 seed must be 32 bytes, got {len(seed)}")
    h = hashlib.sha512(seed).digest()
    a = _clamp_scalar(h[:32])
    prefix = h[32:]
    pub = _point_encode(_point_mul(a, _BASE_POINT))
    r = int.from_bytes(hashlib.sha512(prefix + message).digest(), "little") % _L
    r_enc = _point_encode(_point_mul(r, _BASE_POINT))
    k = int.from_bytes(hashlib.sha512(r_enc + pub + message).digest(), "little") % _L
    s = (r + k * a) % _L
    return r_enc + s.to_bytes(32, "little")


def ed25519_verify(public_key: bytes, message: bytes, signature: bytes) -> bool:
    if len(public_key) != 32 or len(signature) != 64:
        return False
    pub_pt = _point_decode(public_key)
    r_pt = _point_decode(signature[:32])
    if pub_pt is None or r_pt is None:
        return False
    s = int.from_bytes(signature[32:], "little")
    if s >= _L:
        return False
    k = (
        int.from_bytes(
            hashlib.sha512(signature[:32] + public_key + message).digest(),
            "little",
        )
        % _L
    )
    lhs = _point_mul(s, _BASE_POINT)
    rhs = _point_add(r_pt, _point_mul(k, pub_pt))
    return _point_equal(lhs, rhs)


# ---------------------------------------------------------------------------
# Key encoding/decoding helpers (raw base64, hex, PKCS#8 / SPKI PEM)
# ---------------------------------------------------------------------------

_PKCS8_ED25519_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
_SPKI_ED25519_PREFIX = bytes.fromhex("302a300506032b6570032100")


def encode_pkcs8_pem(seed: bytes) -> str:
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be 32 bytes")
    der = _PKCS8_ED25519_PREFIX + seed
    b64 = base64.b64encode(der).decode("ascii")
    lines = [b64[i : i + 64] for i in range(0, len(b64), 64)]
    return "-----BEGIN PRIVATE KEY-----\n" + "\n".join(lines) + "\n-----END PRIVATE KEY-----\n"


def encode_spki_pem(public_key: bytes) -> str:
    if len(public_key) != 32:
        raise ValueError("Ed25519 public key must be 32 bytes")
    der = _SPKI_ED25519_PREFIX + public_key
    b64 = base64.b64encode(der).decode("ascii")
    lines = [b64[i : i + 64] for i in range(0, len(b64), 64)]
    return "-----BEGIN PUBLIC KEY-----\n" + "\n".join(lines) + "\n-----END PUBLIC KEY-----\n"


def parse_private_key_seed(raw_text: str) -> bytes:
    """Parse a 32-byte Ed25519 seed from PKCS#8 PEM, base64, or hex."""
    text = raw_text.strip()
    if not text:
        raise ValueError("Private key material is empty")
    if "BEGIN PRIVATE KEY" in text:
        body = "".join(
            line.strip()
            for line in text.splitlines()
            if line.strip() and not line.strip().startswith("-----")
        )
        der = base64.b64decode(body)
        if der.startswith(_PKCS8_ED25519_PREFIX) and len(der) == len(_PKCS8_ED25519_PREFIX) + 32:
            return der[-32:]
        # Fallback: locate the standard OCTET STRING(0x04, 0x20) inside PKCS#8
        idx = der.find(b"\x04\x20")
        if idx != -1 and len(der) >= idx + 34:
            return der[idx + 2 : idx + 34]
        raise ValueError("Unsupported PKCS#8 Ed25519 private key structure")

    # Try 64-char hex first
    if len(text) == 64:
        try:
            seed = bytes.fromhex(text)
            if len(seed) == 32:
                return seed
        except ValueError:
            pass

    # Try base64 (raw 32-byte seed or 64-byte seed+pub)
    decoded = base64.b64decode(text)
    if len(decoded) == 32:
        return decoded
    if len(decoded) == 64:
        return decoded[:32]
    raise ValueError(
        f"Unsupported Ed25519 private key encoding (decoded {len(decoded)} bytes; expected 32-byte seed or PKCS#8 PEM)"
    )


def parse_public_key_bytes(raw_text: str) -> bytes:
    """Parse a 32-byte Ed25519 public key from SPKI PEM, base64, or hex."""
    text = raw_text.strip()
    if not text:
        raise ValueError("Public key material is empty")
    if "BEGIN PUBLIC KEY" in text:
        body = "".join(
            line.strip()
            for line in text.splitlines()
            if line.strip() and not line.strip().startswith("-----")
        )
        der = base64.b64decode(body)
        if der.startswith(_SPKI_ED25519_PREFIX) and len(der) == len(_SPKI_ED25519_PREFIX) + 32:
            return der[-32:]
        raise ValueError("Unsupported SPKI Ed25519 public key structure")

    if len(text) == 64:
        try:
            pub = bytes.fromhex(text)
            if len(pub) == 32:
                return pub
        except ValueError:
            pass

    decoded = base64.b64decode(text)
    if len(decoded) == 32:
        return decoded
    raise ValueError(
        f"Unsupported Ed25519 public key encoding (decoded {len(decoded)} bytes; expected 32 bytes)"
    )


# ---------------------------------------------------------------------------
# Manifest construction and file hashing
# ---------------------------------------------------------------------------


def sha256_file(path: Path) -> Tuple[str, int]:
    hasher = hashlib.sha256()
    size = 0
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(1024 * 1024)
            if not chunk:
                break
            hasher.update(chunk)
            size += len(chunk)
    return hasher.hexdigest(), size


DEFAULT_KEY_ID = "eostage-release-2026-primary"
STANDBY_KEY_ID = "eostage-release-2026-standby"

PLATFORM_WINDOWS_X86_64_NSIS = "windows-x86_64-nsis"
PLATFORM_DARWIN_AARCH64_APP_TAR = "darwin-aarch64-app-tar"
PLATFORM_DARWIN_AARCH64_DMG = "darwin-aarch64-dmg"
PLATFORM_LINUX_X86_64_APPIMAGE = "linux-x86_64-appimage"
PLATFORM_LINUX_X86_64_DEB = "linux-x86_64-deb"

INSTALL_KIND_WINDOWS_NSIS = "windows_nsis"
INSTALL_KIND_MACOS_APP_TAR_GZ = "macos_app_tar_gz"
INSTALL_KIND_MACOS_DMG = "macos_dmg"
INSTALL_KIND_LINUX_APPIMAGE = "linux_appimage"
INSTALL_KIND_LINUX_DEB = "linux_deb"


def _normalize_version(value: str) -> str:
    return value.strip().lstrip("vV")


def build_manifest_v1(
    *,
    version: str,
    tag: str,
    published_at: str,
    key_id: str,
    artifacts: Dict[str, Dict[str, Any]],
    min_supported_version: Optional[str] = None,
    notes_summary_zh: Optional[str] = None,
) -> Dict[str, Any]:
    if not version.strip() or not tag.strip():
        raise ValueError("Manifest version and tag must be non-empty")
    if _normalize_version(version) != _normalize_version(tag):
        raise ValueError(f"Manifest tag '{tag}' does not match version '{version}'")
    manifest: Dict[str, Any] = {
        "schema_version": 1,
        "key_id": key_id,
        "version": version,
        "tag": tag,
        "published_at": published_at,
    }
    if min_supported_version is not None and min_supported_version.strip():
        manifest["min_supported_version"] = min_supported_version.strip()
    if notes_summary_zh is not None and notes_summary_zh.strip():
        manifest["notes_summary_zh"] = notes_summary_zh.strip()
    manifest["artifacts"] = artifacts
    return manifest


def serialize_manifest_bytes(manifest: Dict[str, Any]) -> bytes:
    return (
        json.dumps(manifest, indent=2, ensure_ascii=True, sort_keys=False) + "\n"
    ).encode("utf-8")


def _build_artifact_entry(
    file_path: Path,
    *,
    install_kind: str,
    filename: Optional[str] = None,
) -> Dict[str, Any]:
    digest, size = sha256_file(file_path)
    return {
        "filename": filename or file_path.name,
        "sha256": digest,
        "size": size,
        "install_kind": install_kind,
    }


# ---------------------------------------------------------------------------
# CLI subcommands
# ---------------------------------------------------------------------------


def _cmd_keygen(args: argparse.Namespace) -> int:
    seed = secrets.token_bytes(32)
    pub = ed25519_public_key_from_seed(seed)
    rust_bytes = ", ".join(f"0x{b:02x}" for b in pub)

    print(f"key_id: {args.key_id}")
    print("")
    print("=== GITHUB ACTIONS SECRET (STORE EOSTAGE_UPDATE_ED25519_PRIVATE_KEY) ===")
    print(base64.b64encode(seed).decode("ascii"))
    print("")
    print("=== PKCS#8 PEM PRIVATE KEY (OPTIONAL ALTERNATIVE FOR SECRET) ===")
    print(encode_pkcs8_pem(seed).rstrip())
    print("")
    print("=== PUBLIC KEY (SAFE TO COMMIT IN src-tauri/src/app_update_trust.rs) ===")
    print(f"hex:    {pub.hex()}")
    print(f"base64: {base64.b64encode(pub).decode('ascii')}")
    print(f"rust:   [{rust_bytes}]")
    return 0


def _cmd_build(args: argparse.Namespace) -> int:
    published_at = args.published_at or datetime.datetime.now(
        datetime.timezone.utc
    ).strftime("%Y-%m-%dT%H:%M:%SZ")
    artifacts: Dict[str, Dict[str, Any]] = {}

    if args.win_exe:
        p = Path(args.win_exe)
        artifacts[PLATFORM_WINDOWS_X86_64_NSIS] = _build_artifact_entry(
            p,
            install_kind=INSTALL_KIND_WINDOWS_NSIS,
        )
    if args.macos_app_tar_gz:
        p = Path(args.macos_app_tar_gz)
        artifacts[PLATFORM_DARWIN_AARCH64_APP_TAR] = _build_artifact_entry(
            p,
            install_kind=INSTALL_KIND_MACOS_APP_TAR_GZ,
        )
    if args.macos_dmg:
        p = Path(args.macos_dmg)
        artifacts[PLATFORM_DARWIN_AARCH64_DMG] = _build_artifact_entry(
            p,
            install_kind=INSTALL_KIND_MACOS_DMG,
        )
    if args.linux_appimage:
        p = Path(args.linux_appimage)
        artifacts[PLATFORM_LINUX_X86_64_APPIMAGE] = _build_artifact_entry(
            p,
            install_kind=INSTALL_KIND_LINUX_APPIMAGE,
        )
    if args.linux_deb:
        p = Path(args.linux_deb)
        artifacts[PLATFORM_LINUX_X86_64_DEB] = _build_artifact_entry(
            p,
            install_kind=INSTALL_KIND_LINUX_DEB,
        )

    if not artifacts:
        raise ValueError("At least one artifact path must be supplied")

    manifest = build_manifest_v1(
        version=args.version,
        tag=args.tag,
        published_at=published_at,
        key_id=args.key_id,
        artifacts=artifacts,
        min_supported_version=args.min_supported_version,
        notes_summary_zh=args.notes_summary_zh,
    )
    out_path = Path(args.output)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    raw_bytes = serialize_manifest_bytes(manifest)
    out_path.write_bytes(raw_bytes)
    print(f"Wrote manifest: {out_path} ({len(raw_bytes)} bytes)")
    return 0


def _load_private_key_from_args(args: argparse.Namespace) -> bytes:
    if args.private_key_file:
        return parse_private_key_seed(Path(args.private_key_file).read_text(encoding="utf-8"))
    env_name = args.private_key_env
    raw = os.environ.get(env_name, "")
    if not raw.strip():
        raise ValueError(f"Environment variable {env_name} is not set or empty")
    return parse_private_key_seed(raw)


def _cmd_sign(args: argparse.Namespace) -> int:
    manifest_path = Path(args.manifest)
    manifest_bytes = manifest_path.read_bytes()
    seed = _load_private_key_from_args(args)
    sig = ed25519_sign(seed, manifest_bytes)
    pub = ed25519_public_key_from_seed(seed)

    # Self-verify immediately before writing .sig
    if not ed25519_verify(pub, manifest_bytes, sig):
        raise RuntimeError("Internal Ed25519 self-verification failed")

    sig_path = Path(args.output)
    sig_path.parent.mkdir(parents=True, exist_ok=True)
    sig_path.write_text(base64.b64encode(sig).decode("ascii") + "\n", encoding="utf-8")
    print(f"Signed {manifest_path} -> {sig_path} (public key sha256={hashlib.sha256(pub).hexdigest()[:16]})")
    return 0


def _cmd_verify(args: argparse.Namespace) -> int:
    manifest_path = Path(args.manifest)
    sig_path = Path(args.signature)
    manifest_bytes = manifest_path.read_bytes()
    sig_b64 = sig_path.read_text(encoding="utf-8").strip()
    sig_bytes = base64.b64decode(sig_b64)

    if args.public_key:
        pub = parse_public_key_bytes(args.public_key)
    elif args.public_key_file:
        pub = parse_public_key_bytes(Path(args.public_key_file).read_text(encoding="utf-8"))
    elif args.derive_from_private_key_env:
        raw = os.environ.get(args.derive_from_private_key_env, "")
        if not raw.strip():
            raise ValueError(f"Environment variable {args.derive_from_private_key_env} is not set")
        pub = ed25519_public_key_from_seed(parse_private_key_seed(raw))
    else:
        raise ValueError("Must specify --public-key, --public-key-file, or --derive-from-private-key-env")

    if not ed25519_verify(pub, manifest_bytes, sig_bytes):
        print("Signature verification FAILED", file=sys.stderr)
        return 1

    # Also sanity-check canonical JSON schema and field integrity
    parsed = json.loads(manifest_bytes.decode("utf-8"))
    if parsed.get("schema_version") != 1:
        print(f"Unsupported schema_version: {parsed.get('schema_version')}", file=sys.stderr)
        return 1
    if not str(parsed.get("key_id", "")).strip():
        print("Manifest missing key_id", file=sys.stderr)
        return 1
    version = str(parsed.get("version", "")).strip()
    tag = str(parsed.get("tag", "")).strip()
    if not version or not tag or _normalize_version(version) != _normalize_version(tag):
        print(f"Manifest version/tag mismatch: version={version!r}, tag={tag!r}", file=sys.stderr)
        return 1
    artifacts = parsed.get("artifacts")
    if not isinstance(artifacts, dict) or not artifacts:
        print("Manifest missing non-empty artifacts map", file=sys.stderr)
        return 1
    for platform_key, entry in artifacts.items():
        if not isinstance(entry, dict):
            print(f"Artifact entry for '{platform_key}' must be an object", file=sys.stderr)
            return 1
        fname = str(entry.get("filename", ""))
        sha = str(entry.get("sha256", ""))
        size = entry.get("size")
        install_kind = str(entry.get("install_kind", "")).strip()
        if not fname or "/" in fname or "\\" in fname or ".." in fname:
            print(f"Invalid filename for '{platform_key}': {fname!r}", file=sys.stderr)
            return 1
        if len(sha) != 64 or not all(c in "0123456789abcdefABCDEF" for c in sha):
            print(f"Invalid sha256 for '{platform_key}'", file=sys.stderr)
            return 1
        if not isinstance(size, int) or isinstance(size, bool) or size <= 0:
            print(f"Invalid size for '{platform_key}': {size!r}", file=sys.stderr)
            return 1
        if not install_kind:
            print(f"Missing install_kind for '{platform_key}'", file=sys.stderr)
            return 1

    print(
        f"Signature verification PASSED for {manifest_path} "
        f"(version={version}, tag={tag}, key_id={parsed.get('key_id')})"
    )
    return 0


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(
        description="Build, sign, and verify EOStage release-manifest.v1.json with Ed25519."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_keygen = sub.add_parser("keygen", help="Generate an offline Ed25519 release keypair")
    p_keygen.add_argument(
        "--key-id",
        default=DEFAULT_KEY_ID,
        help=f"Logical key identifier (e.g. {DEFAULT_KEY_ID} or {STANDBY_KEY_ID})",
    )
    p_keygen.set_defaults(func=_cmd_keygen)

    p_build = sub.add_parser("build", help="Build release-manifest.v1.json from release artifacts")
    p_build.add_argument("--version", required=True)
    p_build.add_argument("--tag", required=True, help="Release tag matching version (e.g. v0.1.4)")
    p_build.add_argument("--published-at", default="")
    p_build.add_argument("--min-supported-version", default="0.1.0")
    p_build.add_argument("--notes-summary-zh", default="")
    p_build.add_argument("--key-id", default=DEFAULT_KEY_ID)
    p_build.add_argument("--win-exe", default="")
    p_build.add_argument("--macos-app-tar-gz", default="")
    p_build.add_argument("--macos-dmg", default="")
    p_build.add_argument("--linux-appimage", default="")
    p_build.add_argument("--linux-deb", default="")
    p_build.add_argument("--output", required=True)
    p_build.set_defaults(func=_cmd_build)

    p_sign = sub.add_parser("sign", help="Sign a manifest file and emit a base64 .sig file")
    p_sign.add_argument("--manifest", required=True)
    p_sign.add_argument("--output", required=True)
    p_sign.add_argument(
        "--private-key-env",
        default="EOSTAGE_UPDATE_ED25519_PRIVATE_KEY",
        help="Environment variable holding Ed25519 private key",
    )
    p_sign.add_argument("--private-key-file", default="")
    p_sign.set_defaults(func=_cmd_sign)

    p_verify = sub.add_parser("verify", help="Verify a manifest file against its base64 .sig file")
    p_verify.add_argument("--manifest", required=True)
    p_verify.add_argument("--signature", required=True)
    p_verify.add_argument("--public-key", default="")
    p_verify.add_argument("--public-key-file", default="")
    p_verify.add_argument("--derive-from-private-key-env", default="")
    p_verify.set_defaults(func=_cmd_verify)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
