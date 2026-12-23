#!/usr/bin/env python3
"""Comprehensive public-repository hygiene gate for EOStage."""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SELF_REL = "scripts/check_public_hygiene.py"
FORBIDDEN_TRACKED_PATHS = (
    "AGENTS.md",
    "CLAUDE.md",
    ".agents",
    ".agent",
    ".superpowers",
    "memories",
    "docs/agent-handoff.md",
    "docs/development-standard.md",
)

MIN_PEM_PRIVATE_KEY_BODY_CHARS = 60

# Known synthetic non-production test fixture values preserved in repo/history tests.
SYNTHETIC_TEST_CREDENTIAL_LITERALS: frozenset[str] = frozenset(
    {
        "SECRET-ACCESS-TOKEN-VALUE",
        "ya29.legacy-ee-oauth",
        "agent-dl-token-xyz",
        "confinement-token-xyz",
        "script-agent-token",
        "vault-oauth-secret-xyz",
        "untouched-through-symlink",
        "ya29.invalid_expired_token_abc",
        "ya29.a0AWY7CkkL983jd8_SECRET_TOKEN",
    }
)

HARDCODED_SECRET_ASSIGN_RE = re.compile(
    r"""(?i)(?:["'])?\b(?:api[_-]?key|access[_-]?token|refresh[_-]?token|secret[_-]?key|client[_-]?secret|private[_-]?token|auth[_-]?token|bearer[_-]?token|password|passwd|secret|token)\b(?:["'])?\s*(?::(?!=)|=(?![=>]))\s*(?:["']((?!demo(?:\b|[-_])|example(?:\b|[-_])|fixture(?:\b|[-_])|placeholder(?:\b|[-_])|dummy(?:\b|[-_])|fake(?:\b|[-_])|test(?:\b|[-_])|mock(?:\b|[-_])|your(?:\b|[-_])|redacted(?:\b|[-_])|sample(?:\b|[-_])|sentinel(?:\b|[-_])|must[-_]not(?:\b|[-_])|must[-_]never(?:\b|[-_])|not[-_]a[-_]real(?:\b|[-_])|synthetic(?:\b|[-_])|do[-_]not[-_]echo(?:\b|[-_])|\*{3,}|x{4,}|<[^>]+>)[A-Za-z0-9_./+=!@#$%^&*-]{16,})["']|((?!demo(?:\b|[-_])|example(?:\b|[-_])|fixture(?:\b|[-_])|placeholder(?:\b|[-_])|dummy(?:\b|[-_])|fake(?:\b|[-_])|test(?:\b|[-_])|mock(?:\b|[-_])|your(?:\b|[-_])|redacted(?:\b|[-_])|sample(?:\b|[-_])|sentinel(?:\b|[-_])|must[-_]not(?:\b|[-_])|must[-_]never(?:\b|[-_])|not[-_]a[-_]real(?:\b|[-_])|synthetic(?:\b|[-_])|do[-_]not[-_]echo(?:\b|[-_])|\*{3,}|x{4,})[A-Za-z0-9_./+=!@#$%^*~-]{16,})(?=$|[\s#,;&]))"""
)


def is_plausible_unquoted_secret(val: str) -> bool:
    if val.isalpha() or re.fullmatch(r"[A-Za-z_]+", val):
        return False
    if (
        "." in val
        and not val.startswith("eyJ")
        and all(seg.replace("_", "").isalpha() for seg in val.split(".") if seg)
    ):
        return False
    return True

FORBIDDEN_PATTERNS: list[tuple[str, re.Pattern[str]]] = [
    (
        "developer macOS home path",
        re.compile(r"(?<![A-Za-z0-9._/-])/Users/(?!demo\b|alice\b|bob\b|fake\b|me\b|owner\b|someone\b|user\b|you\b|x\b|Zhang\b|zhang\b|secret\b|private\b|example\b|fixture(?:-secret)?\b|<user>)[A-Za-z0-9._-]+|/Volumes/[A-Za-z0-9._-]+"),
    ),
    (
        "developer Linux home path",
        re.compile(r"(?<![A-Za-z0-9._/-])/home/(?!demo\b|alice\b|bob\b|fake\b|me\b|owner\b|someone\b|user\b|you\b|x\b|Zhang\b|zhang\b|runner\b|builder\b|secret\b|private\b|example\b|fixture(?:-secret)?\b|\.|<user>)[A-Za-z0-9._-]+"),
    ),
    (
        "developer Windows path",
        re.compile(
            r"(?i)C:\\+Users\\+(?!demo\b|you\b|user\b|alice\b|bob\b|fake\b|me\b|owner\b|someone\b|x\b|zhang\b|private\b|example\b|fixture(?:-secret)?\b|<user>)[A-Za-z0-9._-]+"
        ),
    ),
    ("private SSH/root leak", re.compile(r"BatchMode=yes\s+root@|ssh\s+-i\s+[^\s]+", re.I)),
    (
        "personal email leak",
        re.compile(r"(?<![A-Za-z0-9._%+-])[A-Za-z0-9._%+-]+@(?:gmail|foxmail|qq|163|126|outlook|hotmail|icloud|yahoo|proton|protonmail)\.com\b", re.I),
    ),
    (
        "generic API key or token prefix",
        re.compile(
            r"\b(?:sk-(?:proj|ant|live|test|svcacct)-(?!FAKE|fake|abc123|ABC123|secret-test|demo|dummy|example|test[-_])[A-Za-z0-9_-]{24,}|sk-(?!proj-|ant-|live-|test-|svcacct-|FAKE|fake|demo|dummy|test)[A-Za-z0-9]{20,}|(?:ghp|gho|ghu|ghs|ghr)_(?!FAKE|fake|abcdefghij)[A-Za-z0-9]{20,}|github_pat_(?!FAKE|fake|11ABCDEFG0)[A-Za-z0-9_]{30,}|(?:AKIA|ASIA)(?!IOSFODNN7EXAMPLE)[0-9A-Z]{16}|AIza(?!SyA1234567890)[0-9A-Za-z_-]{35}|xox[baprs]-(?!FAKE|fake|1234567890)[0-9A-Za-z-]{10,}|hf_(?!FAKE|fake)[A-Za-z0-9]{25,})\b"
        ),
    ),
]

PEM_BEGIN_BYTES_RE = re.compile(
    rb"-----BEGIN (?:RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"
)
PEM_END_BYTES_RE = re.compile(
    rb"-----END (?:RSA |EC |DSA |OPENSSH |ENCRYPTED )?PRIVATE KEY-----"
)


def is_known_synthetic_credential(val: str) -> bool:
    return val in SYNTHETIC_TEST_CREDENTIAL_LITERALS or (
        val.startswith("sv=2021-06-08&") and val.endswith(("&sig=mocksig", "&sig=loopbacksig"))
    )


def find_pem_private_key_line(raw: bytes) -> int | None:
    """Linear-time O(N) PEM private key detector with no quadratic wildcard backtracking."""
    if b"PRIVATE KEY-----" not in raw:
        return None
    pos = 0
    while True:
        m_begin = PEM_BEGIN_BYTES_RE.search(raw, pos)
        if not m_begin:
            return None
        m_end = PEM_END_BYTES_RE.search(raw, m_begin.end())
        if not m_end:
            return None
        # Advance past any nested unclosed BEGIN header before the closing END delimiter.
        nested = PEM_BEGIN_BYTES_RE.search(raw, m_begin.end(), m_end.start())
        while nested:
            m_begin = nested
            nested = PEM_BEGIN_BYTES_RE.search(raw, m_begin.end(), m_end.start())
        body_clean = re.sub(rb"(?:\\n|\\r|\s)+", b"", raw[m_begin.end() : m_end.start()])
        if len(body_clean) >= MIN_PEM_PRIVATE_KEY_BODY_CHARS:
            return raw[: m_begin.start()].count(b"\n") + 1
        pos = m_end.end()
PUBLIC_ROOT_OR_SSH_IP_RE = re.compile(r"\b(?:root@|ssh\b[^\n]{0,200}?[\s@])(\d{1,3}(?:\.\d{1,3}){3})\b")
MAX_TEXT_SCAN_BYTES = 25_000_000

MD_LINK_RE = re.compile(r"\[[^\]]*\]\(([^)]+)\)")


def is_non_public_or_doc_ipv4(ip: str) -> bool:
    parts = [int(p) for p in ip.split(".")]
    if any(p > 255 for p in parts):
        return True
    a, b, c, _ = parts
    return (
        a in (0, 10, 127)
        or (a == 169 and b == 254)
        or (a == 172 and 16 <= b <= 31)
        or (a == 192 and b == 168)
        or (a == 100 and 64 <= b <= 127)
        or (a == 192 and b == 0 and c == 2)
        or (a == 198 and b == 51 and c == 100)
        or (a == 203 and b == 0 and c == 113)
    )


def tracked_files() -> list[str]:
    return subprocess.check_output(["git", "-C", str(ROOT), "ls-files"], text=True).splitlines()


def is_text_bytes(raw: bytes) -> bool:
    if b"\x00" in raw[:8192]:
        return False
    return True


def check_markdown_links(rel: str, text: str) -> list[str]:
    errs: list[str] = []
    base = (ROOT / rel).parent
    in_fence = False
    for line_no, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if stripped.startswith("```"):
            in_fence = not in_fence
            continue
        if in_fence:
            continue
        for match in MD_LINK_RE.finditer(line):
            target = match.group(1).strip()
            if (
                not target
                or target.startswith("#")
                or target.startswith("http://")
                or target.startswith("https://")
                or target.startswith("mailto:")
                or target.startswith("file://")
            ):
                continue
            target_path = target.split("#", 1)[0].split("?", 1)[0]
            if not target_path:
                continue
            resolved = (base / target_path).resolve()
            if not resolved.exists():
                errs.append(f"{rel}:{line_no}: broken relative markdown link {target!r}")
    return errs


def scan_text_payload(
    display_label: str, text: str, errors: list[str], *, check_pem: bool = True
) -> None:
    lines = text.splitlines()
    for label, pat in FORBIDDEN_PATTERNS:
        for line_no, line in enumerate(lines, start=1):
            if pat.search(line):
                errors.append(f"{display_label}:{line_no}: {label}: {line.strip()[:120]}")
                break
    for line_no, line in enumerate(lines, start=1):
        for m in HARDCODED_SECRET_ASSIGN_RE.finditer(line):
            quoted_val, unquoted_val = m.group(1), m.group(2)
            val = quoted_val if quoted_val is not None else unquoted_val
            if val is None or is_known_synthetic_credential(val):
                continue
            if unquoted_val is not None and not is_plausible_unquoted_secret(unquoted_val):
                continue
            errors.append(
                f"{display_label}:{line_no}: hardcoded secret literal assignment: {line.strip()[:120]}"
            )
            break
        else:
            continue
        break
    if check_pem:
        pem_line = find_pem_private_key_line(text.encode("utf-8", errors="ignore"))
        if pem_line is not None:
            errors.append(
                f"{display_label}:{pem_line}: private key material (>= {MIN_PEM_PRIVATE_KEY_BODY_CHARS} PEM body chars)"
            )
    if "root@" in text or "ssh" in text:
        for line_no, line in enumerate(lines, start=1):
            for m in PUBLIC_ROOT_OR_SSH_IP_RE.finditer(line):
                if not is_non_public_or_doc_ipv4(m.group(1)):
                    errors.append(f"{display_label}:{line_no}: hardcoded public SSH/root IPv4: {line.strip()[:120]}")
                    break


def scan_raw_payload(
    rel: str,
    display_label: str,
    raw: bytes,
    is_self: bool,
    errors: list[str],
    check_md_links: bool = False,
) -> bool:
    pem_line = find_pem_private_key_line(raw)
    if pem_line is not None:
        errors.append(
            f"{display_label}:{pem_line}: private key material (>= {MIN_PEM_PRIVATE_KEY_BODY_CHARS} PEM body chars)"
        )
    if is_self:
        self_dec = raw.decode("utf-8", errors="ignore")
        if re.search(r"\b\d{1,3}(?:\.\d{1,3}){3}\b", self_dec) or re.search(
            r"(?<![A-Za-z0-9._%+-])[A-Za-z0-9._%+-]+@(?:gmail|foxmail|qq|163|126|outlook|hotmail|icloud|yahoo|proton|protonmail)\.com\b",
            self_dec,
            re.I,
        ):
            errors.append(f"{display_label}: script itself must not embed literal IPv4 or personal email addresses")
        # Intentionally avoid exempting `is_self` from generic path/SSH/credential checks:
        # scan `check_public_hygiene.py` itself with the exact same `scan_text_payload` gate.
        scan_text_payload(display_label, self_dec, errors, check_pem=False)
        return True
    if not is_text_bytes(raw):
        # Also catch literal developer paths / SSH commands / personal emails / credentials inside binary blobs.
        decoded_lossy = raw.decode("utf-8", errors="ignore")
        scan_text_payload(display_label, decoded_lossy, errors, check_pem=False)
        return False
    text = raw.decode("utf-8", errors="ignore")
    scan_text_payload(display_label, text, errors, check_pem=False)
    if check_md_links and rel.endswith(".md") and not rel.startswith("ui/public/skills/"):
        errors.extend(check_markdown_links(rel, text))
    return True


class _LimitedReader:
    """Incremental exact-byte reader over `cat-file --batch` payload without loading huge blobs into RAM."""

    def __init__(self, inner, limit: int) -> None:
        self._inner = inner
        self.remaining = limit

    def read(self, n: int = -1) -> bytes:
        if self.remaining <= 0 or n == 0:
            return b""
        to_read = self.remaining if n < 0 else min(n, self.remaining)
        data = self._inner.read(to_read)
        self.remaining -= len(data)
        return data

    def drain(self) -> None:
        while self.remaining > 0:
            chunk = self.read(min(self.remaining, 1024 * 1024))
            if not chunk:
                break


def scan_stream_chunked_secrets(stream, display_label: str, errors: list[str]) -> None:
    chunk_size = 8 * 1024 * 1024
    delimiter_overlap = 256
    text_overlap = 64 * 1024
    delim_tail = b""
    text_tail = b""
    chunk_idx = 0
    in_pem_block = False
    pem_body_len = 0
    pem_reported = False
    while True:
        chunk = stream.read(chunk_size)
        if not chunk:
            break
        chunk_label = f"{display_label}[chunk {chunk_idx}]"
        # Stateful PEM state machine handles arbitrarily huge PEM blocks spanning multiple 8 MiB chunks.
        prev_tail_len = len(delim_tail)
        buf = delim_tail + chunk
        pos = prev_tail_len
        search_from = 0
        while True:
            if not in_pem_block:
                m_begin = PEM_BEGIN_BYTES_RE.search(buf, max(search_from, max(0, pos - prev_tail_len)))
                if not m_begin:
                    break
                if m_begin.end() <= prev_tail_len:
                    search_from = m_begin.end()
                    continue
                in_pem_block = True
                pem_body_len = 0
                pos = m_begin.end()
                search_from = pos
            else:
                m_end = PEM_END_BYTES_RE.search(buf, max(search_from, max(0, pos - prev_tail_len)))
                if m_end and m_end.end() <= prev_tail_len:
                    search_from = m_end.end()
                    continue
                if m_end:
                    slice_start = max(pos, prev_tail_len)
                    body_piece = buf[slice_start:m_end.start()] if m_end.start() > slice_start else b""
                    cleaned_len = len(re.sub(rb"(?:\\n|\\r|\s)+", b"", body_piece))
                    spill_raw = buf[m_end.start():prev_tail_len] if m_end.start() < prev_tail_len else b""
                    spill = len(re.sub(rb"(?:\\n|\\r|\s)+", b"", spill_raw))
                    total_body = max(0, pem_body_len + cleaned_len - spill)
                    if total_body >= MIN_PEM_PRIVATE_KEY_BODY_CHARS and not pem_reported:
                        errors.append(
                            f"{chunk_label}: private key material (>= {MIN_PEM_PRIVATE_KEY_BODY_CHARS} PEM body chars)"
                        )
                        pem_reported = True
                    in_pem_block = False
                    pem_body_len = 0
                    pos = m_end.end()
                    search_from = pos
                else:
                    slice_start = max(pos, prev_tail_len)
                    pem_body_len += len(re.sub(rb"(?:\\n|\\r|\s)+", b"", buf[slice_start:]))
                    break
        delim_tail = buf[-delimiter_overlap:] if len(buf) > delimiter_overlap else buf

        text_window = text_tail + chunk
        scan_text_payload(
            chunk_label, text_window.decode("utf-8", errors="ignore"), errors, check_pem=False
        )
        text_tail = text_window[-text_overlap:] if len(text_window) > text_overlap else text_window
        chunk_idx += 1


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--check-history",
        action="store_true",
        help="Also verify git history contains zero personal emails or SSH root commands.",
    )
    parser.add_argument(
        "--require-single-commit",
        action="store_true",
        help="With --check-history, also require a squashed 1-commit history.",
    )
    args = parser.parse_args()

    errors: list[str] = []
    files = tracked_files()
    for rel in files:
        if any(
            rel == forbidden or rel.startswith(forbidden + "/")
            for forbidden in FORBIDDEN_TRACKED_PATHS
        ):
            errors.append(
                f"{rel}: local agent governance files must never be tracked in the public repository"
            )
    text_scanned = 0
    binary_skipped = 0
    oversized_skipped: list[str] = []

    # 1. Scan ALL tracked files (including binary, oversized via chunking, & self for PEM keys)
    for rel in files:
        p = ROOT / rel
        if not p.is_file():
            continue
        if p.stat().st_size > MAX_TEXT_SCAN_BYTES:
            oversized_skipped.append(rel)
            with p.open("rb") as fh:
                scan_stream_chunked_secrets(fh, rel, errors)
            continue
        raw = p.read_bytes()
        is_text = scan_raw_payload(
            rel,
            rel,
            raw,
            is_self=(rel == SELF_REL),
            errors=errors,
            check_md_links=True,
        )
        if is_text:
            text_scanned += 1
        else:
            binary_skipped += 1

    # 2. Verify built-in skills license, copyright vs manifest consistency, and THIRD-PARTY-NOTICES coverage
    notices_text = (ROOT / "THIRD-PARTY-NOTICES.md").read_text(encoding="utf-8")
    manifest_path = ROOT / "ui/public/skills/manifest.json"
    if manifest_path.is_file():
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        for skill in manifest.get("skills", []):
            sid = str(skill.get("id", ""))
            author = str(skill.get("author", "")).strip()
            lic = str(skill.get("license", "")).strip()
            if not lic or "未声明" in lic or "no license" in lic.lower():
                errors.append(f"ui/public/skills/manifest.json: skill {sid!r} lacks a valid license ({lic!r})")
            if author != "EOStage":
                if sid not in notices_text:
                    errors.append(f"THIRD-PARTY-NOTICES.md: missing third-party built-in skill entry {sid!r} ({author})")
                skill_dir = ROOT / "ui/public/skills" / sid
                lic_files = list(skill_dir.glob("LICENSE*"))
                if not lic_files:
                    errors.append(f"ui/public/skills/{sid}: third-party skill missing LICENSE file")
                else:
                    combined_lic = "\n".join(lf.read_text(encoding="utf-8", errors="ignore") for lf in lic_files)
                    if "EOStage Contributors" in combined_lic:
                        errors.append(f"ui/public/skills/{sid}: third-party LICENSE wrongly names EOStage Contributors")

    # 2b. Verify every bundledFileContents entry in geoscienceSkillsCatalog.ts / geoscienceSkillsPayloads.ts exists on disk (fail-closed)
    catalog_ts_path = ROOT / "ui/src/lib/geoscienceSkillsCatalog.ts"
    payloads_ts_path = ROOT / "ui/src/lib/geoscienceSkillsPayloads.ts"
    if not catalog_ts_path.is_file():
        errors.append("ui/src/lib/geoscienceSkillsCatalog.ts: missing generated skills catalog")
    else:
        ts_raw = catalog_ts_path.read_text(encoding="utf-8")
        ts_match = re.search(
            r"export\s+const\s+GEOSCIENCE_SKILL_PACKAGES\s*:\s*readonly\s+GeoscienceSkillPackage\[\]\s*=\s*(\[\s*\{[\s\S]*?\n\]);",
            ts_raw,
        )
        if not ts_match:
            errors.append(
                "ui/src/lib/geoscienceSkillsCatalog.ts: failed to parse GEOSCIENCE_SKILL_PACKAGES array"
            )
        else:
            ts_packages = json.loads(ts_match.group(1))
            if not ts_packages:
                errors.append("ui/src/lib/geoscienceSkillsCatalog.ts: GEOSCIENCE_SKILL_PACKAGES is empty")
            for pkg in ts_packages:
                sid = str(pkg.get("id", ""))
                for rel_file in pkg.get("bundledFileContents", {}).keys():
                    if not (ROOT / "ui/public/skills" / sid / rel_file).is_file():
                        errors.append(
                            f"ui/src/lib/geoscienceSkillsCatalog.ts: skill {sid!r} bundles deleted file {rel_file!r}"
                        )
                if sid == "radar-satellite-analysis" and "天气雷达" in json.dumps(pkg, ensure_ascii=False):
                    errors.append(
                        "ui/src/lib/geoscienceSkillsCatalog.ts: radar-satellite-analysis still contains weather-radar metadata"
                    )

    if not payloads_ts_path.is_file():
        errors.append("ui/src/lib/geoscienceSkillsPayloads.ts: missing lazy-loaded skills payload chunk")
    else:
        pl_raw = payloads_ts_path.read_text(encoding="utf-8")
        pl_match = re.search(
            r"export\s+const\s+GEOSCIENCE_SKILL_PAYLOADS\s*:\s*Readonly<Record<string,\s*GeoscienceSkillPayload>>\s*=\s*(\{[\s\S]*\n\});",
            pl_raw,
        )
        if not pl_match:
            errors.append(
                "ui/src/lib/geoscienceSkillsPayloads.ts: failed to parse GEOSCIENCE_SKILL_PAYLOADS map"
            )
        else:
            ts_payloads = json.loads(pl_match.group(1))
            if not ts_payloads:
                errors.append("ui/src/lib/geoscienceSkillsPayloads.ts: GEOSCIENCE_SKILL_PAYLOADS is empty")
            for sid, payload in ts_payloads.items():
                for rel_file in payload.get("bundledFileContents", {}).keys():
                    if not (ROOT / "ui/public/skills" / sid / rel_file).is_file():
                        errors.append(
                            f"ui/src/lib/geoscienceSkillsPayloads.ts: skill {sid!r} bundles deleted file {rel_file!r}"
                        )
                if sid == "radar-satellite-analysis" and "天气雷达" in json.dumps(payload, ensure_ascii=False):
                    errors.append(
                        "ui/src/lib/geoscienceSkillsPayloads.ts: radar-satellite-analysis still contains weather-radar metadata"
                    )

    # 2c. Verify eoAgentSuite.ts comments referencing Python scripts attribute GeoAgent or cite an existing file
    eo_suite_path = ROOT / "ui/src/lib/eoAgentSuite.ts"
    if eo_suite_path.is_file():
        all_py_basenames = {Path(f).name for f in files if f.endswith(".py")}
        for line_no, line in enumerate(eo_suite_path.read_text(encoding="utf-8").splitlines(), start=1):
            if "/*" in line or line.lstrip().startswith("*"):
                for py_name in re.findall(r"\b([A-Za-z0-9_]+\.py)\b", line):
                    if py_name not in all_py_basenames and "GeoAgent" not in line:
                        errors.append(
                            f"ui/src/lib/eoAgentSuite.ts:{line_no}: external Python ref {py_name!r} without opengeos/GeoAgent attribution"
                        )

    # 3. Verify Taiwan admin boundary policy SHA-256 integrity
    tw_path = ROOT / "contracts/taiwan-admin/taiwan-admin-identities.v1.json"
    if tw_path.is_file():
        tw = json.loads(tw_path.read_text(encoding="utf-8"))
        ev_rel = tw.get("verification", {}).get("evidence_path", "")
        ev_sha = tw.get("verification", {}).get("evidence_sha256", "")
        ev_file = ROOT / ev_rel
        if not ev_file.is_file():
            errors.append(f"contracts/taiwan-admin: missing evidence_path {ev_rel!r}")
        else:
            actual_sha = hashlib.sha256(ev_file.read_bytes()).hexdigest()
            if actual_sha != ev_sha:
                errors.append(f"contracts/taiwan-admin: sha256 mismatch ({ev_sha} != {actual_sha})")

    # 4. Verify license consistency across Cargo.toml, ui/package.json, CITATION.cff, LICENSE
    cargo_toml = (ROOT / "Cargo.toml").read_text(encoding="utf-8")
    if 'license = "GPL-3.0-or-later"' not in cargo_toml:
        errors.append("Cargo.toml: workspace license must be GPL-3.0-or-later")
    ui_pkg = json.loads((ROOT / "ui/package.json").read_text(encoding="utf-8"))
    if ui_pkg.get("license") != "GPL-3.0-or-later":
        errors.append("ui/package.json: license must be GPL-3.0-or-later")
    citation = (ROOT / "CITATION.cff").read_text(encoding="utf-8")
    if "license: GPL-3.0-or-later" not in citation:
        errors.append("CITATION.cff: license must be GPL-3.0-or-later")

    # 5. Verify all runtime plugins & nested SKILL.md have consistent EOStage attribution & GPL-3.0-or-later license
    for pj in sorted((ROOT / "runtime/plugins").glob("eostage-*/plugin.json")):
        data = json.loads(pj.read_text(encoding="utf-8"))
        if data.get("author") != "EOStage":
            errors.append(f"{pj.relative_to(ROOT)}: unexpected plugin author {data.get('author')!r}")
        if data.get("license") != "GPL-3.0-or-later":
            errors.append(f"{pj.relative_to(ROOT)}: plugin license must be GPL-3.0-or-later")
    for sm in sorted((ROOT / "runtime/plugins").rglob("SKILL.md")):
        sm_text = sm.read_text(encoding="utf-8")
        if "OSGeo / Pangeo" in sm_text:
            errors.append(f"{sm.relative_to(ROOT)}: invalid third-party author attribution")
        if not re.search(r"^author:[ \t]+EOStage\s*$", sm_text, flags=re.M):
            errors.append(f"{sm.relative_to(ROOT)}: nested plugin SKILL.md must declare author: EOStage")
        if not re.search(r"^license:[ \t]+GPL-3\.0-or-later\s*$", sm_text, flags=re.M):
            errors.append(f"{sm.relative_to(ROOT)}: nested plugin SKILL.md must declare license: GPL-3.0-or-later")

    # 6. Verify local CLI credential scanner is absent from src-tauri
    oauth_text = (ROOT / "src-tauri/src/oauth_login.rs").read_text(encoding="utf-8")
    for forbidden_sym in ("detect_local_cli_credentials", "import_local_cli_credential", "gh/hosts.yml", "application_default_credentials.json"):
        if forbidden_sym in oauth_text:
            errors.append(f"src-tauri/src/oauth_login.rs: forbidden local CLI scanner symbol {forbidden_sym!r}")

    # 7. Optional full git history scan
    if args.check_history:
        if args.require_single_commit:
            commit_count = int(
                subprocess.check_output(["git", "-C", str(ROOT), "rev-list", "--count", "--all"], text=True).strip()
            )
            if commit_count != 1:
                errors.append(
                    f"git-history: expected single-commit orphan history for public export, found {commit_count} commits"
                )
        log_out = subprocess.check_output(
            ["git", "-C", str(ROOT), "log", "--all", "--format=%H%x1f%ae%x1f%ce%x1f%B%x1e"], text=True
        )
        for rec in log_out.split("\x1e"):
            rec = rec.strip()
            if not rec:
                continue
            parts = rec.split("\x1f", 3)
            if len(parts) >= 3:
                ae, ce = parts[1].strip().lower(), parts[2].strip().lower()
                if not ae.endswith("@users.noreply.github.com") or not ce.endswith("@users.noreply.github.com"):
                    errors.append(
                        f"git-history: commit author/committer email must use @users.noreply.github.com: {ae!r} / {ce!r}"
                    )
            msg = parts[3] if len(parts) > 3 else rec
            sha = parts[0].strip() if parts else "?"
            scan_text_payload(f"git-commit:{sha[:8]}", msg, errors)
        # Inspect EVERY unique historical blob object (text & binary) via `rev-list --all --objects`
        # + `cat-file --batch` fed from a writer thread so pipes never deadlock.
        rev_objs = subprocess.check_output(
            ["git", "-C", str(ROOT), "rev-list", "--all", "--objects"],
            text=True,
        )
        seen_blobs: dict[str, str] = {}
        for obj_line in rev_objs.splitlines():
            parts_obj = obj_line.split(" ", 1)
            if len(parts_obj) == 2 and parts_obj[1]:
                oid, obj_rel = parts_obj
                if oid not in seen_blobs or seen_blobs[oid] == SELF_REL:
                    seen_blobs[oid] = obj_rel
        if seen_blobs:
            cat_proc = subprocess.Popen(
                ["git", "-C", str(ROOT), "cat-file", "--batch"],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
            )
            assert cat_proc.stdin is not None and cat_proc.stdout is not None
            oids_snapshot = list(seen_blobs.keys())

            def _feed_oids() -> None:
                try:
                    assert cat_proc.stdin is not None
                    for oid_item in oids_snapshot:
                        cat_proc.stdin.write((oid_item + "\n").encode("utf-8"))
                except BrokenPipeError:
                    pass
                finally:
                    try:
                        assert cat_proc.stdin is not None
                        cat_proc.stdin.close()
                    except OSError:
                        pass

            feeder = threading.Thread(target=_feed_oids, daemon=True)
            feeder.start()
            while True:
                hdr_line = cat_proc.stdout.readline()
                if not hdr_line:
                    break
                hdr_parts = hdr_line.decode("utf-8", errors="replace").strip().split()
                if len(hdr_parts) < 3 or hdr_parts[1] == "missing":
                    continue
                oid, obj_type, size_s = hdr_parts[0], hdr_parts[1], hdr_parts[2]
                obj_size = int(size_s)
                obj_rel = seen_blobs.get(oid, oid)
                hist_label = f"git-blob:{obj_rel}@{oid[:8]}"
                if obj_type == "blob" and obj_size > MAX_TEXT_SCAN_BYTES:
                    limited = _LimitedReader(cat_proc.stdout, obj_size)
                    scan_stream_chunked_secrets(limited, hist_label, errors)
                    limited.drain()
                    cat_proc.stdout.read(1)  # trailing LF
                else:
                    payload = cat_proc.stdout.read(obj_size)
                    cat_proc.stdout.read(1)  # trailing LF
                    if obj_type != "blob":
                        continue
                    scan_raw_payload(
                        obj_rel,
                        hist_label,
                        payload,
                        is_self=(obj_rel == SELF_REL),
                        errors=errors,
                        check_md_links=False,
                    )
            feeder.join(timeout=5)
            rc = cat_proc.wait()
            if rc != 0:
                errors.append(f"git-history: git cat-file --batch exited with code {rc}")
    self_text = (ROOT / SELF_REL).read_text(encoding="utf-8")
    if re.search(r"\b\d{1,3}(?:\.\d{1,3}){3}\b", self_text) or re.search(
        r"[A-Za-z0-9._%+-]+@(?:gmail|foxmail|qq|163|126|outlook|hotmail|icloud|yahoo|proton|protonmail)\.com\b",
        self_text,
        re.I,
    ):
        errors.append(f"{SELF_REL}: script itself must not embed literal IPv4 or personal email addresses")

    if errors:
        for err in errors:
            print(f"ERROR: {err}", file=sys.stderr)
        return 1
    oversized_note = (
        f" [oversized: {', '.join(oversized_skipped)}]" if oversized_skipped else ""
    )
    print(
        f"Public repository hygiene check passed "
        f"(tracked={len(files)}, text_scanned={text_scanned}, binary_skipped={binary_skipped}, oversized_skipped={len(oversized_skipped)}{oversized_note})."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
