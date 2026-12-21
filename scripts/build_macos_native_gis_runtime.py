#!/usr/bin/env python3
"""Reproducible minimal source CMake builder for the macOS arm64 native GIS runtime.

Builds a self-contained `aarch64-apple-darwin` runtime bundle from locked,
SHA-256-verified upstream source tarballs with zero Homebrew / `/usr/local`
dependencies, converging to 4 canonical `.dylib` files (`libgdal.dylib`,
`libproj.dylib`, `libgeos_c.dylib`, `libgeos.dylib`) and an archive under
35 MiB (excluding the separately hosted EGM2008 grid).

All static helper libraries are compiled with `-fPIC` and
`MACOSX_DEPLOYMENT_TARGET=12.0`. Dynamic libraries are linked strictly against
macOS system libraries (`/usr/lib/*`, `/System/Library/*`, `/usr/lib/libc++.1.dylib`)
and macOS native TLS/cert chain (`/usr/lib/libcurl.4.dylib` + `/etc/ssl/cert.pem`).

Mach-O relocation is strictly fail-closed:
  1. Single-copy canonical `.dylib` files (no symlinks).
  2. `LC_ID_DYLIB` rewritten to `@rpath/<name>`.
  3. Inter-library edges rewritten to `@loader_path/<dep>`.
  4. All `LC_RPATH` entries deleted (zero build-host or duplicate RPATHs).
  5. Debug symbols stripped safely (`strip -x`) before signing.
  6. Signed with `codesign --force -s <identity_or_->` (zero entitlements on `.dylib`s).
  7. Complete license manifest (`BINARY-PROVENANCE.json`, `NOTICE-NATIVE-GIS.md`,
     and upstream license texts) staged under `licenses/`.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import urllib.request
import zipfile
from pathlib import Path
from typing import Iterable

LOCKED_SOURCES: dict[str, dict[str, str]] = {
    "sqlite": {
        "filename": "sqlite-amalgamation-3490100.zip",
        "url": "https://www.sqlite.org/2025/sqlite-amalgamation-3490100.zip",
        "sha256": "6cebd1d8403fc58c30e93939b246f3e6e58d0765a5cd50546f16c00fd805d2c3",
        "version": "3.49.1",
        "license": "Public Domain",
        "license_file": "",
    },
    "zstd": {
        "filename": "zstd-1.5.7.tar.gz",
        "url": "https://github.com/facebook/zstd/releases/download/v1.5.7/zstd-1.5.7.tar.gz",
        "sha256": "eb33e51f49a15e023950cd7825ca74a4a2b43db8354825ac24fc1b7ee09e6fa3",
        "version": "1.5.7",
        "license": "BSD-3-Clause",
        "license_file": "LICENSE",
    },
    "libjpeg-turbo": {
        "filename": "libjpeg-turbo-3.1.0.tar.gz",
        "url": "https://github.com/libjpeg-turbo/libjpeg-turbo/releases/download/3.1.0/libjpeg-turbo-3.1.0.tar.gz",
        "sha256": "9564c72b1dfd1d6fe6274c5f95a8d989b59854575d4bbee44ade7bc17aa9bc93",
        "version": "3.1.0",
        "license": "BSD-3-Clause / IJG / Zlib",
        "license_file": "LICENSE.md",
    },
    "libpng": {
        "filename": "libpng-1.6.47.tar.xz",
        "url": "https://download.sourceforge.net/libpng/libpng-1.6.47.tar.xz",
        "sha256": "b213cb381fbb1175327bd708a77aab708a05adde7b471bc267bd15ac99893631",
        "version": "1.6.47",
        "license": "libpng-2.0",
        "license_file": "LICENSE",
    },
    "openjpeg": {
        "filename": "openjpeg-2.5.3.tar.gz",
        "url": "https://github.com/uclouvain/openjpeg/archive/refs/tags/v2.5.3.tar.gz",
        "sha256": "368fe0468228e767433c9ebdea82ad9d801a3ad1e4234421f352c8b06e7aa707",
        "version": "2.5.3",
        "license": "BSD-2-Clause",
        "license_file": "LICENSE",
    },
    "libtiff": {
        "filename": "tiff-4.7.0.tar.gz",
        "url": "https://download.osgeo.org/libtiff/tiff-4.7.0.tar.gz",
        "sha256": "67160e3457365ab96c5b3286a0903aa6e78bdc44c4bc737d2e486bcecb6ba976",
        "version": "4.7.0",
        "license": "libtiff (BSD-like)",
        "license_file": "LICENSE.md",
    },
    "libgeotiff": {
        "filename": "libgeotiff-1.7.4.tar.gz",
        "url": "https://download.osgeo.org/geotiff/libgeotiff/libgeotiff-1.7.4.tar.gz",
        "sha256": "c598d04fdf2ba25c4352844dafa81dde3f7fd968daa7ad131228cd91e9d3dc47",
        "version": "1.7.4",
        "license": "MIT / X11",
        "license_file": "LICENSE",
    },
    "geos": {
        "filename": "geos-3.13.1.tar.bz2",
        "url": "https://download.osgeo.org/geos/geos-3.13.1.tar.bz2",
        "sha256": "df2c50503295f325e7c8d7b783aca8ba4773919cde984193850cf9e361dfd28c",
        "version": "3.13.1",
        "license": "LGPL-2.1-or-later",
        "license_file": "COPYING",
    },
    "proj": {
        "filename": "proj-9.5.1.tar.gz",
        "url": "https://download.osgeo.org/proj/proj-9.5.1.tar.gz",
        "sha256": "a8395f9696338ffd46b0feb603edbb730fad6746fba77753c77f7f997345e3d3",
        "version": "9.5.1",
        "license": "MIT",
        "license_file": "COPYING",
    },
    "gdal": {
        "filename": "gdal-3.10.3.tar.xz",
        "url": "https://download.osgeo.org/gdal/3.10.3/gdal-3.10.3.tar.xz",
        "sha256": "335a8d2c7567d783563d3fed37e8b58d72d9c1723f6fd1d8c299fe4c0d936781",
        "version": "3.10.3",
        "license": "MIT",
        "license_file": "LICENSE.TXT",
    },
    "egm96": {
        "filename": "us_nga_egm96_15.tif",
        "url": "https://cdn.proj.org/us_nga_egm96_15.tif",
        "sha256": "db493027562c9b004d7220fa881f5603adada4e1c5029b933fa7de4547b0e78d",
        "version": "NGA EGM96 15 arc-minute",
        "license": "Public Domain",
        "license_file": "",
    },
}

FORBIDDEN_DATA_SUFFIXES = (
    ".py",
    ".pyc",
    ".pyo",
    ".pyd",
    ".exe",
    ".bat",
    ".cmd",
    ".ps1",
    ".sh",
)

DEPLOYMENT_TARGET = "12.0"
HEADERPAD_FLAG = "-Wl,-headerpad_max_install_names"
IGNORE_PREFIXES = "/opt/homebrew;/usr/local"
MAX_ARCHIVE_BYTES = 35 * 1024 * 1024


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(262144), b""):
            digest.update(chunk)
    return digest.hexdigest().lower()


def clean_build_env(sdk_path: str) -> dict[str, str]:
    env = {
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
        "HOME": os.environ.get("HOME", "/tmp"),
        "TMPDIR": os.environ.get("TMPDIR", "/tmp"),
        "MACOSX_DEPLOYMENT_TARGET": DEPLOYMENT_TARGET,
        "SDKROOT": sdk_path,
        "ZERO_AR_DATE": "1",
        "COPYFILE_DISABLE": "1",
        "LANG": "C",
        "LC_ALL": "C",
    }
    return env


def resolve_tool(name: str, extra_dirs: Iterable[str] = ()) -> str:
    found = shutil.which(name)
    if found:
        return found
    for d in extra_dirs:
        cand = Path(d) / name
        if cand.is_file() and os.access(cand, os.X_OK):
            return str(cand)
    raise RuntimeError(f"Required build tool not found: {name}")


def run(cmd: list[str], *, env: dict[str, str], cwd: Path | None = None) -> None:
    print(f"+ {' '.join(cmd)}", flush=True)
    subprocess.run(cmd, env=env, cwd=str(cwd) if cwd else None, check=True)


def run_capture(cmd: list[str], *, env: dict[str, str] | None = None) -> str:
    proc = subprocess.run(cmd, env=env, check=True, capture_output=True, text=True)
    return proc.stdout


def download_and_verify(sources_dir: Path, name: str) -> Path:
    meta = LOCKED_SOURCES[name]
    dest = sources_dir / meta["filename"]
    if not dest.is_file():
        sources_dir.mkdir(parents=True, exist_ok=True)
        tmp = dest.with_suffix(dest.suffix + ".part")
        req = urllib.request.Request(
            meta["url"], headers={"User-Agent": "EOStage-MacGIS-Builder/1.0"}
        )
        print(f"Downloading {name} from {meta['url']} ...", flush=True)
        with urllib.request.urlopen(req, timeout=300) as resp, tmp.open("wb") as fh:
            while True:
                chunk = resp.read(262144)
                if not chunk:
                    break
                fh.write(chunk)
        tmp.replace(dest)
    actual = sha256_file(dest)
    expected = meta["sha256"].lower()
    if actual != expected:
        raise RuntimeError(
            f"SHA-256 mismatch for {name} ({dest}): expected {expected}, got {actual}"
        )
    return dest


def extract_archive(archive: Path, dest_parent: Path) -> Path:
    dest_parent.mkdir(parents=True, exist_ok=True)
    before = {p.name for p in dest_parent.iterdir()}
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive, "r") as zf:
            base = dest_parent.resolve()
            for info in zf.infolist():
                target = (dest_parent / info.filename).resolve()
                if target != base and not str(target).startswith(str(base) + os.sep):
                    raise RuntimeError(f"Unsafe zip entry in {archive}: {info.filename}")
            zf.extractall(dest_parent)
    else:
        with tarfile.open(archive, "r:*") as tf:
            base = dest_parent.resolve()
            for member in tf.getmembers():
                target = (dest_parent / member.name).resolve()
                if target != base and not str(target).startswith(str(base) + os.sep):
                    raise RuntimeError(f"Unsafe tar entry in {archive}: {member.name}")
            tf.extractall(dest_parent)
    after = sorted(p for p in dest_parent.iterdir() if p.name not in before)
    dirs = [p for p in after if p.is_dir()]
    if len(dirs) != 1:
        raise RuntimeError(f"Expected 1 top-level dir from {archive}, got: {dirs}")
    return dirs[0]


def base_cmake_args(
    cmake_bin: str,
    src_dir: Path,
    build_dir: Path,
    prefix: Path,
    sdk_path: str,
    extra: list[str],
    *,
    shared: bool = False,
) -> list[str]:
    args = [
        cmake_bin,
        "-S",
        str(src_dir),
        "-B",
        str(build_dir),
        "-G",
        "Unix Makefiles",
        "-DCMAKE_MAKE_PROGRAM=/usr/bin/make",
        "-DCMAKE_C_COMPILER=/usr/bin/clang",
        "-DCMAKE_CXX_COMPILER=/usr/bin/clang++",
        "-DCMAKE_BUILD_TYPE=Release",
        f"-DCMAKE_INSTALL_PREFIX={prefix}",
        f"-DCMAKE_PREFIX_PATH={prefix}",
        f"-DCMAKE_IGNORE_PREFIX_PATH={IGNORE_PREFIXES}",
        "-DCMAKE_FIND_USE_SYSTEM_ENVIRONMENT_PATH=OFF",
        "-DCMAKE_FIND_FRAMEWORK=NEVER",
        "-DCMAKE_FIND_APPBUNDLE=NEVER",
        "-DCMAKE_OSX_ARCHITECTURES=arm64",
        f"-DCMAKE_OSX_DEPLOYMENT_TARGET={DEPLOYMENT_TARGET}",
        f"-DCMAKE_OSX_SYSROOT={sdk_path}",
        "-DCMAKE_POSITION_INDEPENDENT_CODE=ON",
        "-DCMAKE_INSTALL_LIBDIR=lib",
        f"-DBUILD_SHARED_LIBS={'ON' if shared else 'OFF'}",
    ]
    if shared and not any(a.startswith("-DCMAKE_SHARED_LINKER_FLAGS=") for a in extra):
        args.append(f"-DCMAKE_SHARED_LINKER_FLAGS={HEADERPAD_FLAG}")
    if shared:
        args.extend(
            [
                "-DCMAKE_BUILD_WITH_INSTALL_RPATH=OFF",
                "-DCMAKE_INSTALL_NAME_DIR=@rpath",
            ]
        )
    args.extend(extra)
    return args


def cmake_build_install(
    cmake_bin: str,
    src_dir: Path,
    build_dir: Path,
    prefix: Path,
    sdk_path: str,
    extra: list[str],
    jobs: int,
    env: dict[str, str],
    *,
    shared: bool = False,
) -> None:
    if build_dir.exists():
        shutil.rmtree(build_dir)
    cmd = base_cmake_args(
        cmake_bin, src_dir, build_dir, prefix, sdk_path, extra, shared=shared
    )
    run(cmd, env=env)
    run([cmake_bin, "--build", str(build_dir), "--parallel", str(jobs)], env=env)
    run([cmake_bin, "--install", str(build_dir)], env=env)


def build_sqlite_static(src_dir: Path, prefix: Path, sdk_path: str, env: dict[str, str]) -> None:
    inc_dir = prefix / "include"
    lib_dir = prefix / "lib"
    inc_dir.mkdir(parents=True, exist_ok=True)
    lib_dir.mkdir(parents=True, exist_ok=True)
    obj = src_dir / "sqlite3.o"
    archive = lib_dir / "libsqlite3.a"
    run(
        [
            "/usr/bin/clang",
            "-O2",
            "-fPIC",
            "-arch",
            "arm64",
            f"-mmacosx-version-min={DEPLOYMENT_TARGET}",
            "-isysroot",
            sdk_path,
            "-DSQLITE_THREADSAFE=1",
            "-DSQLITE_ENABLE_RTREE=1",
            "-DSQLITE_ENABLE_COLUMN_METADATA=1",
            "-DSQLITE_ENABLE_FTS5=1",
            "-DSQLITE_ENABLE_MATH_FUNCTIONS=1",
            "-DSQLITE_DQS=0",
            "-c",
            str(src_dir / "sqlite3.c"),
            "-o",
            str(obj),
        ],
        env=env,
    )
    run(["/usr/bin/ar", "rcs", str(archive), str(obj)], env=env)
    shutil.copyfile(src_dir / "sqlite3.h", inc_dir / "sqlite3.h")
    shutil.copyfile(src_dir / "sqlite3ext.h", inc_dir / "sqlite3ext.h")


def parse_otool_deps(output: str) -> list[str]:
    deps: list[str] = []
    for idx, line in enumerate(output.splitlines()):
        # Skip line 0 (filename:) and line 1 (LC_ID_DYLIB)
        if idx < 2:
            continue
        stripped = line.strip()
        if not stripped:
            continue
        dep = stripped.split(" (", 1)[0].strip()
        if dep:
            deps.append(dep)
    return deps


def list_rpaths(dylib: Path) -> list[str]:
    out = run_capture(["/usr/bin/otool", "-l", str(dylib)])
    rpaths: list[str] = []
    lines = out.splitlines()
    for i, line in enumerate(lines):
        if line.strip() == "cmd LC_RPATH":
            for j in range(i + 1, min(i + 5, len(lines))):
                m = re.match(r"\s*path\s+(.*?)\s+\(offset\s+\d+\)", lines[j])
                if m:
                    rpaths.append(m.group(1))
                    break
    return rpaths


def relocate_and_sign_dylibs(
    staged_lib_dir: Path,
    canonical_map: dict[str, Path],
    signing_identity: str,
) -> list[dict[str, object]]:
    """Copy canonical single-copy dylibs, rewrite Mach-O IDs/edges, strip, and sign.

    Fails closed on any unresolved dependency, install_name_tool failure,
    residual LC_RPATH, strip failure, or codesign failure.
    """
    staged_lib_dir.mkdir(parents=True, exist_ok=True)
    # Build lookup from every source filename/alias basename -> canonical target name
    alias_to_canonical: dict[str, str] = {}
    for canonical_name, src_path in canonical_map.items():
        if not src_path.is_file():
            raise RuntimeError(f"Missing built dylib for {canonical_name}: {src_path}")
        alias_to_canonical[canonical_name] = canonical_name
        alias_to_canonical[src_path.name] = canonical_name
        alias_to_canonical[src_path.resolve().name] = canonical_name
        # Also include sibling symlinks pointing to the same real file
        resolved = src_path.resolve()
        for sibling in src_path.parent.iterdir():
            if sibling.suffix == ".dylib" and sibling.resolve() == resolved:
                alias_to_canonical[sibling.name] = canonical_name

    # Copy single dereferenced regular files
    for canonical_name, src_path in sorted(canonical_map.items()):
        dest = staged_lib_dir / canonical_name
        if dest.exists() or dest.is_symlink():
            dest.unlink()
        shutil.copyfile(src_path.resolve(), dest)
        os.chmod(dest, 0o755)

    canonical_names = set(canonical_map.keys())
    audit_entries: list[dict[str, object]] = []

    for canonical_name in sorted(canonical_names):
        dylib = staged_lib_dir / canonical_name
        deps = parse_otool_deps(run_capture(["/usr/bin/otool", "-L", str(dylib)]))
        changes: list[str] = ["-id", f"@rpath/{canonical_name}"]

        for dep in deps:
            if dep.startswith("/usr/lib/") or dep.startswith("/System/Library/"):
                continue
            dep_leaf = os.path.basename(dep)
            target_canonical = alias_to_canonical.get(dep_leaf)
            if not target_canonical or target_canonical not in canonical_names:
                raise RuntimeError(
                    f"Unresolved non-system Mach-O dependency in {canonical_name}: {dep}"
                )
            desired = f"@loader_path/{target_canonical}"
            if dep != desired:
                changes.extend(["-change", dep, desired])

        for rpath in dict.fromkeys(list_rpaths(dylib)):
            changes.extend(["-delete_rpath", rpath])

        run_capture(["/usr/bin/install_name_tool", *changes, str(dylib)])

        # Loop-delete any duplicate LC_RPATH entries one pass at a time
        for _ in range(16):
            remaining_rpaths = list_rpaths(dylib)
            if not remaining_rpaths:
                break
            dup_changes: list[str] = []
            for rpath in dict.fromkeys(remaining_rpaths):
                dup_changes.extend(["-delete_rpath", rpath])
            run_capture(["/usr/bin/install_name_tool", *dup_changes, str(dylib)])

        # Confirm zero LC_RPATH remain
        remaining_rpaths = list_rpaths(dylib)
        if remaining_rpaths:
            raise RuntimeError(
                f"Residual LC_RPATH entries in {canonical_name}: {remaining_rpaths}"
            )

        # Strip local/debug symbols safely before signing
        run_capture(["/usr/bin/strip", "-x", str(dylib)])

        # Ad-hoc or Developer ID sign with zero entitlements
        run_capture(
            [
                "/usr/bin/codesign",
                "--force",
                "--sign",
                signing_identity,
                str(dylib),
            ]
        )
        run_capture(["/usr/bin/codesign", "--verify", "--strict", str(dylib)])

        # Confirm final otool -L strictly satisfies the whitelist
        final_deps = parse_otool_deps(run_capture(["/usr/bin/otool", "-L", str(dylib)]))
        for dep in final_deps:
            if dep.startswith("/usr/lib/") or dep.startswith("/System/Library/"):
                continue
            if dep.startswith("@loader_path/"):
                target = staged_lib_dir / dep[len("@loader_path/") :]
                if not target.is_file():
                    raise RuntimeError(
                        f"Missing bundled dependency referenced by {canonical_name}: {dep}"
                    )
                continue
            raise RuntimeError(
                f"Disallowed final dependency in {canonical_name}: {dep}"
            )

        audit_entries.append(
            {
                "filename": canonical_name,
                "bytes": dylib.stat().st_size,
                "sha256": sha256_file(dylib),
                "install_name": f"@rpath/{canonical_name}",
                "dependencies": final_deps,
            }
        )

    return audit_entries


def copy_filtered_data_tree(source_dir: Path, dest_dir: Path) -> None:
    if not source_dir.is_dir():
        raise FileNotFoundError(f"Required data directory is missing: {source_dir}")
    dest_dir.mkdir(parents=True, exist_ok=True)
    for root, dirs, files in os.walk(source_dir, followlinks=False):
        root_path = Path(root)
        dirs[:] = [
            d
            for d in sorted(dirs)
            if d.lower() != "gdalplugins" and not (root_path / d).is_symlink()
        ]
        rel = root_path.relative_to(source_dir)
        out_root = dest_dir / rel
        out_root.mkdir(parents=True, exist_ok=True)
        for fname in sorted(files):
            if fname.startswith("._") or fname == ".DS_Store":
                continue
            src = root_path / fname
            if src.is_symlink() or not src.is_file():
                continue
            if fname.lower().endswith(FORBIDDEN_DATA_SUFFIXES):
                continue
            shutil.copyfile(src, out_root / fname)


def stage_licenses(
    licenses_dir: Path,
    extracted_dirs: dict[str, Path],
    dylib_audit: list[dict[str, object]],
    repo_root: Path,
) -> None:
    licenses_dir.mkdir(parents=True, exist_ok=True)
    copied_license_files: list[str] = []

    for pkg_name, meta in sorted(LOCKED_SOURCES.items()):
        lic_rel = meta["license_file"]
        if not lic_rel:
            if pkg_name == "sqlite":
                tmpl = repo_root / "scripts" / "native_gis_notice_templates" / "sqlite-blessing-LICENSE.txt"
                if tmpl.is_file():
                    dst_name = "sqlite-LICENSE.txt"
                    shutil.copyfile(tmpl, licenses_dir / dst_name)
                    copied_license_files.append(dst_name)
            continue
        src_dir = extracted_dirs.get(pkg_name)
        if not src_dir:
            continue
        src_lic = src_dir / lic_rel
        if not src_lic.is_file():
            raise FileNotFoundError(f"Expected license file missing for {pkg_name}: {src_lic}")
        dst_name = f"{pkg_name}-{meta['version']}-LICENSE.txt"
        shutil.copyfile(src_lic, licenses_dir / dst_name)
        copied_license_files.append(dst_name)

    pkg_for_dylib = {
        "libgdal.dylib": "gdal",
        "libproj.dylib": "proj",
        "libgeos_c.dylib": "geos",
        "libgeos.dylib": "geos",
    }
    provenance_dylibs = []
    for entry in dylib_audit:
        fname = str(entry["filename"])
        pkg_key = pkg_for_dylib[fname]
        meta = LOCKED_SOURCES[pkg_key]
        provenance_dylibs.append(
            {
                "filename": fname,
                "bytes": entry["bytes"],
                "sha256": entry["sha256"],
                "install_name": entry["install_name"],
                "dependencies": entry["dependencies"],
                "package": {
                    "name": pkg_key,
                    "version": meta["version"],
                    "url": meta["url"],
                    "sha256": meta["sha256"],
                    "license": meta["license"],
                },
            }
        )

    static_deps = []
    for pkg_key in ("sqlite", "zstd", "libjpeg-turbo", "libpng", "openjpeg", "libtiff", "libgeotiff"):
        meta = LOCKED_SOURCES[pkg_key]
        static_deps.append(
            {
                "name": pkg_key,
                "version": meta["version"],
                "url": meta["url"],
                "sha256": meta["sha256"],
                "license": meta["license"],
            }
        )

    provenance = {
        "kind": "isolated-native-source-build-audit",
        "architecture": "macOS arm64 (aarch64-apple-darwin)",
        "minimum_macos": DEPLOYMENT_TARGET,
        "system_libraries_only": True,
        "dylibs": provenance_dylibs,
        "statically_linked_dependencies": static_deps,
        "license_files_copied": sorted(copied_license_files),
    }
    (licenses_dir / "BINARY-PROVENANCE.json").write_text(
        json.dumps(provenance, indent=2) + "\n", encoding="utf-8"
    )

    notice_lines = [
        "# EOStage native GIS runtime notice (macOS arm64)",
        "",
        "This self-contained runtime is built from locked upstream source tarballs",
        "for `aarch64-apple-darwin` (minimum macOS 12.0). It has zero dependencies on",
        "Homebrew, `/usr/local`, Conda, QGIS, Python, or Qt.",
        "",
        "Dynamic libraries (`lib/`):",
        "- `libgdal.dylib` (GDAL 3.10.3, MIT) - drivers: GTiff/COG, VRT, ENVI, JP2OpenJPEG, HFA, PNG, JPEG, MEM, GeoJSON, ESRI Shapefile, KML",
        "- `libproj.dylib` (PROJ 9.5.1, MIT) - `proj_network = disabled`",
        "- `libgeos_c.dylib` / `libgeos.dylib` (GEOS 3.13.1, LGPL-2.1-or-later)",
        "",
        "Statically linked helper libraries:",
        "- SQLite 3.49.1 (Public Domain)",
        "- Zstandard 1.5.7 (BSD-3-Clause)",
        "- libjpeg-turbo 3.1.0 (BSD-3-Clause / IJG / Zlib)",
        "- libpng 1.6.47 (libpng-2.0)",
        "- OpenJPEG 2.5.3 (BSD-2-Clause)",
        "- libtiff 4.7.0 (libtiff)",
        "- libgeotiff 1.7.4 (MIT / X11)",
        "",
        "System libraries linked directly: `/usr/lib/libc++.1.dylib`, `/usr/lib/libcurl.4.dylib`,",
        "`/usr/lib/libexpat.1.dylib`, `/usr/lib/libiconv.2.dylib`, `/usr/lib/libz.1.dylib`,",
        "and `/usr/lib/libSystem.B.dylib` (native macOS TLS and certificate chain).",
        "",
        "Bundled vertical grid: `vertical-grids/egm96/us_nga_egm96_15.tif` (NGA EGM96, Public Domain).",
        "The larger EGM2008 grid is distributed separately as an on-demand component.",
        "",
        "Exact archive URLs, SHA-256 digests, and license texts are recorded in",
        "`BINARY-PROVENANCE.json` and the adjacent license files in this directory.",
        "",
    ]
    (licenses_dir / "NOTICE-NATIVE-GIS.md").write_text(
        "\n".join(notice_lines), encoding="utf-8"
    )


def build_archive(bundle_dir: Path, archive_path: Path) -> str:
    archive_path.parent.mkdir(parents=True, exist_ok=True)
    if archive_path.exists():
        archive_path.unlink()
    with zipfile.ZipFile(
        archive_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9
    ) as zf:
        for item in sorted(bundle_dir.rglob("*")):
            if item.is_dir() or item.name.startswith("._") or item.name == ".DS_Store":
                continue
            rel = item.relative_to(bundle_dir).as_posix()
            info = zipfile.ZipInfo(rel)
            info.date_time = (2025, 1, 1, 0, 0, 0)
            info.compress_type = zipfile.ZIP_DEFLATED
            mode = 0o755 if os.access(item, os.X_OK) else 0o644
            info.external_attr = (0o100000 | mode) << 16
            zf.writestr(info, item.read_bytes())
    size = archive_path.stat().st_size
    if size > MAX_ARCHIVE_BYTES:
        raise RuntimeError(
            f"Archive {archive_path} exceeds 35 MiB limit: {size} bytes ({size / 1048576:.2f} MiB)"
        )
    digest = sha256_file(archive_path)
    sums_path = archive_path.with_suffix(archive_path.suffix + ".sha256")
    sums_path.write_text(f"{digest}  {archive_path.name}\n", encoding="utf-8")
    return digest


def main(argv: list[str] | None = None) -> int:
    repo_root = Path(__file__).resolve().parents[1]
    parser = argparse.ArgumentParser(
        description="Build self-contained macOS arm64 native GIS runtime from locked sources."
    )
    parser.add_argument(
        "--work-dir",
        type=Path,
        required=True,
        help="External build staging root (sources, build trees, prefix, output).",
    )
    parser.add_argument(
        "--runtime-version",
        type=str,
        default="0.1.3",
        help="Runtime bundle version string (default: 0.1.3).",
    )
    parser.add_argument(
        "--signing-identity",
        type=str,
        default="-",
        help="codesign identity (default: '-' ad-hoc).",
    )
    parser.add_argument(
        "--team-id",
        type=str,
        default="",
        help="Optional Apple Team ID enforced by verify_macos_gis_runtime.sh.",
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=max(2, os.cpu_count() or 4),
        help="Parallel make jobs.",
    )
    parser.add_argument(
        "--skip-verify",
        action="store_true",
        help="Skip running scripts/verify_macos_gis_runtime.sh (debug only).",
    )
    parser.add_argument(
        "--keep-build-trees",
        action="store_true",
        help="Retain intermediate src/build/prefix directories after packaging.",
    )
    args = parser.parse_args(argv)

    if sys.platform != "darwin":
        raise SystemExit("build_macos_native_gis_runtime.py must run on macOS")

    cmake_bin = resolve_tool("cmake", ("/opt/homebrew/bin", "/usr/local/bin"))
    sdk_path = run_capture(["/usr/bin/xcrun", "--show-sdk-path"]).strip()
    env = clean_build_env(sdk_path)

    work_dir = args.work_dir.resolve()
    sources_dir = work_dir / "sources"
    src_root = work_dir / "src"
    build_root = work_dir / "build"
    prefix = work_dir / "prefix"
    dist_dir = work_dir / "dist"
    bundle_dir = dist_dir / "gis"
    runtime_id = f"native-gis-gdal3.10.3-proj9.5.1-macos-aarch64-{args.runtime_version}"
    archive_name = f"native-gis-runtime-{args.runtime_version}-macos-aarch64.zip"
    archive_path = dist_dir / archive_name

    # 1. Download and verify all locked upstream sources
    archives: dict[str, Path] = {}
    for pkg in LOCKED_SOURCES:
        archives[pkg] = download_and_verify(sources_dir, pkg)

    # 2. Extract source trees cleanly
    if src_root.exists():
        shutil.rmtree(src_root)
    if prefix.exists():
        shutil.rmtree(prefix)
    extracted: dict[str, Path] = {}
    for pkg, arch in archives.items():
        if pkg == "egm96":
            continue
        extracted[pkg] = extract_archive(arch, src_root / pkg)

    # 3. Build static helper libraries
    build_sqlite_static(extracted["sqlite"], prefix, sdk_path, env)

    cmake_build_install(
        cmake_bin,
        extracted["zstd"] / "build" / "cmake",
        build_root / "zstd",
        prefix,
        sdk_path,
        [
            "-DZSTD_BUILD_PROGRAMS=OFF",
            "-DZSTD_BUILD_TESTS=OFF",
            "-DZSTD_BUILD_SHARED=OFF",
            "-DZSTD_BUILD_STATIC=ON",
            "-DZSTD_MULTITHREAD_SUPPORT=ON",
        ],
        args.jobs,
        env,
    )

    cmake_build_install(
        cmake_bin,
        extracted["libjpeg-turbo"],
        build_root / "libjpeg-turbo",
        prefix,
        sdk_path,
        [
            "-DENABLE_SHARED=OFF",
            "-DENABLE_STATIC=ON",
            "-DWITH_TURBOJPEG=OFF",
            "-DWITH_SIMD=ON",
        ],
        args.jobs,
        env,
    )

    cmake_build_install(
        cmake_bin,
        extracted["libpng"],
        build_root / "libpng",
        prefix,
        sdk_path,
        [
            "-DPNG_SHARED=OFF",
            "-DPNG_STATIC=ON",
            "-DPNG_TESTS=OFF",
            "-DPNG_TOOLS=OFF",
            f"-DZLIB_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DZLIB_LIBRARY={sdk_path}/usr/lib/libz.tbd",
        ],
        args.jobs,
        env,
    )

    cmake_build_install(
        cmake_bin,
        extracted["openjpeg"],
        build_root / "openjpeg",
        prefix,
        sdk_path,
        [
            "-DBUILD_CODEC=OFF",
            "-DBUILD_TESTING=OFF",
            "-DBUILD_SHARED_LIBS=OFF",
            "-DBUILD_STATIC_LIBS=ON",
        ],
        args.jobs,
        env,
    )

    cmake_build_install(
        cmake_bin,
        extracted["libtiff"],
        build_root / "libtiff",
        prefix,
        sdk_path,
        [
            "-Dtiff-tools=OFF",
            "-Dtiff-tests=OFF",
            "-Dtiff-contrib=OFF",
            "-Dtiff-docs=OFF",
            "-Dlzma=OFF",
            "-Dwebp=OFF",
            "-Djbig=OFF",
            "-Dlerc=OFF",
            "-Dlibdeflate=OFF",
            "-Dzlib=ON",
            "-Djpeg=ON",
            "-Dzstd=ON",
            f"-DZLIB_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DZLIB_LIBRARY={sdk_path}/usr/lib/libz.tbd",
            f"-DJPEG_INCLUDE_DIR={prefix}/include",
            f"-DJPEG_LIBRARY={prefix}/lib/libjpeg.a",
            f"-DZSTD_INCLUDE_DIR={prefix}/include",
            f"-DZSTD_LIBRARY={prefix}/lib/libzstd.a",
        ],
        args.jobs,
        env,
    )
    # Remove libtiff's generated CMake config package so PROJ, libgeotiff, and
    # GDAL bind cleanly to our explicit static TIFF_INCLUDE_DIR / TIFF_LIBRARY
    # flags without tripping over unfound imported ZLIB/JPEG/ZSTD targets.
    tiff_cmake_dir = prefix / "lib" / "cmake" / "tiff"
    if tiff_cmake_dir.exists():
        shutil.rmtree(tiff_cmake_dir)

    # 4. Build shared GEOS (libgeos.dylib + libgeos_c.dylib)
    cmake_build_install(
        cmake_bin,
        extracted["geos"],
        build_root / "geos",
        prefix,
        sdk_path,
        [
            "-DBUILD_TESTING=OFF",
            "-DBUILD_GEOSOP=OFF",
            "-DBUILD_DOCUMENTATION=OFF",
        ],
        args.jobs,
        env,
        shared=True,
    )

    # 5. Build shared PROJ (libproj.dylib, network disabled)
    cmake_build_install(
        cmake_bin,
        extracted["proj"],
        build_root / "proj",
        prefix,
        sdk_path,
        [
            "-DBUILD_APPS=OFF",
            "-DBUILD_TESTING=OFF",
            "-DENABLE_CURL=OFF",
            "-DENABLE_TIFF=ON",
            "-DUSE_EXTERNAL_NLOHMANN_JSON=OFF",
            "-DBUILD_PROJSYNC=OFF",
            f"-DSQLite3_INCLUDE_DIR={prefix}/include",
            f"-DSQLite3_LIBRARY={prefix}/lib/libsqlite3.a",
            f"-DTIFF_INCLUDE_DIR={prefix}/include",
            f"-DTIFF_LIBRARY={prefix}/lib/libtiff.a",
            f"-DZLIB_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DZLIB_LIBRARY={sdk_path}/usr/lib/libz.tbd",
            f"-DJPEG_INCLUDE_DIR={prefix}/include",
            f"-DJPEG_LIBRARY={prefix}/lib/libjpeg.a",
            f"-DZSTD_INCLUDE_DIR={prefix}/include",
            f"-DZSTD_LIBRARY={prefix}/lib/libzstd.a",
            "-DCMAKE_SHARED_LINKER_FLAGS="
            f"{HEADERPAD_FLAG} {prefix}/lib/libjpeg.a {prefix}/lib/libzstd.a {sdk_path}/usr/lib/libz.tbd",
        ],
        args.jobs,
        env,
        shared=True,
    )

    # Build static libgeotiff now that PROJ headers/lib are installed
    cmake_build_install(
        cmake_bin,
        extracted["libgeotiff"],
        build_root / "libgeotiff",
        prefix,
        sdk_path,
        [
            "-DWITH_UTILITIES=OFF",
            "-DWITH_TOWGS84=ON",
            "-DWITH_TIFF=ON",
            "-DWITH_ZLIB=ON",
            "-DWITH_JPEG=ON",
            f"-DTIFF_INCLUDE_DIR={prefix}/include",
            f"-DTIFF_LIBRARY={prefix}/lib/libtiff.a",
            f"-DZLIB_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DZLIB_LIBRARY={sdk_path}/usr/lib/libz.tbd",
            f"-DJPEG_INCLUDE_DIR={prefix}/include",
            f"-DJPEG_LIBRARY={prefix}/lib/libjpeg.a",
            f"-DPROJ_ROOT={prefix}",
            f"-DCMAKE_EXE_LINKER_FLAGS={prefix}/lib/libjpeg.a {prefix}/lib/libzstd.a {sdk_path}/usr/lib/libz.tbd",
        ],
        args.jobs,
        env,
    )

    # 6. Build shared minimal GDAL (libgdal.dylib)
    cmake_build_install(
        cmake_bin,
        extracted["gdal"],
        build_root / "gdal",
        prefix,
        sdk_path,
        [
            "-DBUILD_APPS=OFF",
            "-DBUILD_TESTING=OFF",
            "-DBUILD_PYTHON_BINDINGS=OFF",
            "-DBUILD_JAVA_BINDINGS=OFF",
            "-DBUILD_CSHARP_BINDINGS=OFF",
            "-DGDAL_USE_EXTERNAL_LIBS=OFF",
            "-DGDAL_BUILD_OPTIONAL_DRIVERS=OFF",
            "-DOGR_BUILD_OPTIONAL_DRIVERS=OFF",
            # Explicitly enable only required libraries (system + static helpers + PROJ/GEOS)
            "-DGDAL_USE_ZLIB=ON",
            "-DGDAL_USE_CURL=ON",
            "-DGDAL_USE_ICONV=ON",
            "-DGDAL_USE_EXPAT=ON",
            "-DGDAL_USE_SQLITE3=ON",
            "-DGDAL_USE_TIFF=ON",
            "-DGDAL_USE_GEOTIFF=ON",
            "-DGDAL_USE_PNG=ON",
            "-DGDAL_USE_JPEG=ON",
            "-DGDAL_USE_OPENJPEG=ON",
            "-DGDAL_USE_ZSTD=ON",
            "-DGDAL_USE_GEOS=ON",
            # Explicitly disable heavy optional deps
            "-DGDAL_USE_ARROW=OFF",
            "-DGDAL_USE_PARQUET=OFF",
            "-DGDAL_USE_POSTGRESQL=OFF",
            "-DGDAL_USE_ODBC=OFF",
            "-DGDAL_USE_MYSQL=OFF",
            "-DGDAL_USE_HDF5=OFF",
            "-DGDAL_USE_NETCDF=OFF",
            "-DGDAL_USE_LIBXML2=OFF",
            "-DGDAL_USE_XERCESC=OFF",
            "-DGDAL_USE_WEBP=OFF",
            "-DGDAL_USE_LIBLZMA=OFF",
            "-DGDAL_USE_OPENSSL=OFF",
            # Exact required raster & vector drivers
            "-DGDAL_ENABLE_DRIVER_GTIFF=ON",
            "-DGDAL_ENABLE_DRIVER_VRT=ON",
            "-DGDAL_ENABLE_DRIVER_RAW=ON",
            "-DGDAL_ENABLE_DRIVER_MEM=ON",
            "-DGDAL_ENABLE_DRIVER_HFA=ON",
            "-DGDAL_ENABLE_DRIVER_PNG=ON",
            "-DGDAL_ENABLE_DRIVER_JPEG=ON",
            "-DGDAL_ENABLE_DRIVER_JP2OPENJPEG=ON",
            "-DOGR_ENABLE_DRIVER_GEOJSON=ON",
            "-DOGR_ENABLE_DRIVER_SHAPE=ON",
            "-DOGR_ENABLE_DRIVER_KML=ON",
            "-DOGR_ENABLE_DRIVER_MEM=ON",
            "-DOGR_ENABLE_DRIVER_VRT=ON",
            # Explicit paths for system + static dependencies
            f"-DZLIB_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DZLIB_LIBRARY={sdk_path}/usr/lib/libz.tbd",
            f"-DCURL_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DCURL_LIBRARY={sdk_path}/usr/lib/libcurl.4.tbd",
            f"-DEXPAT_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DEXPAT_LIBRARY={sdk_path}/usr/lib/libexpat.1.tbd",
            f"-DIconv_INCLUDE_DIR={sdk_path}/usr/include",
            f"-DIconv_LIBRARY={sdk_path}/usr/lib/libiconv.2.tbd",
            f"-DSQLite3_INCLUDE_DIR={prefix}/include",
            f"-DSQLite3_LIBRARY={prefix}/lib/libsqlite3.a",
            f"-DTIFF_INCLUDE_DIR={prefix}/include",
            f"-DTIFF_LIBRARY={prefix}/lib/libtiff.a",
            f"-DGEOTIFF_INCLUDE_DIR={prefix}/include",
            f"-DGEOTIFF_LIBRARY={prefix}/lib/libgeotiff.a",
            f"-DPNG_PNG_INCLUDE_DIR={prefix}/include",
            f"-DPNG_LIBRARY={prefix}/lib/libpng.a",
            f"-DJPEG_INCLUDE_DIR={prefix}/include",
            f"-DJPEG_LIBRARY={prefix}/lib/libjpeg.a",
            f"-DOPENJPEG_INCLUDE_DIR={prefix}/include/openjpeg-2.5",
            f"-DOPENJPEG_LIBRARY={prefix}/lib/libopenjp2.a",
            f"-DZSTD_INCLUDE_DIR={prefix}/include",
            f"-DZSTD_LIBRARY={prefix}/lib/libzstd.a",
            f"-DPROJ_ROOT={prefix}",
            f"-DGEOS_INCLUDE_DIR={prefix}/include",
            f"-DGEOS_LIBRARY={prefix}/lib/libgeos_c.dylib",
        ],
        args.jobs,
        env,
        shared=True,
    )

    # 7. Stage canonical single-copy bundle
    if bundle_dir.exists():
        shutil.rmtree(bundle_dir)
    lib_out = bundle_dir / "lib"
    proj_out = bundle_dir / "share" / "proj"
    gdal_out = bundle_dir / "share" / "gdal"
    vg_out = bundle_dir / "vertical-grids"
    licenses_out = bundle_dir / "licenses"

    canonical_map = {
        "libgdal.dylib": prefix / "lib" / "libgdal.dylib",
        "libproj.dylib": prefix / "lib" / "libproj.dylib",
        "libgeos_c.dylib": prefix / "lib" / "libgeos_c.dylib",
        "libgeos.dylib": prefix / "lib" / "libgeos.dylib",
    }
    if not canonical_map["libgeos.dylib"].is_file():
        geos_matches = sorted(
            p for p in (prefix / "lib").glob("libgeos.*.dylib") if p.is_file()
        )
        if not geos_matches:
            raise RuntimeError("Built GEOS library (libgeos*.dylib) not found in prefix/lib")
        canonical_map["libgeos.dylib"] = geos_matches[0]

    dylib_audit = relocate_and_sign_dylibs(lib_out, canonical_map, args.signing_identity)
    copy_filtered_data_tree(prefix / "share" / "proj", proj_out)
    copy_filtered_data_tree(prefix / "share" / "gdal", gdal_out)

    # Bundle lightweight EGM96 grid (EGM2008 stays separately hosted)
    egm96_src = archives["egm96"]
    egm96_dst = vg_out / "egm96" / "us_nga_egm96_15.tif"
    egm96_dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(egm96_src, egm96_dst)
    egm96_manifest = [
        {
            "grid_id": "egm96-global",
            "model": "EGM96",
            "vertical_crs": "EPSG:5773",
            "target_vertical_crs": "EPSG:5773",
            "source_horizontal_crs": "EPSG:4326",
            "source_vertical_crs": "EPSG:4979",
            "target_horizontal_crs": "EPSG:4326",
            "direction": "bidirectional",
            "filename": "egm96/us_nga_egm96_15.tif",
            "version": "NGA EGM96 GeoTIFF converted from egm96_15.gtx; TIFF date 2019-12-27",
            "source": "https://cdn.proj.org/us_nga_egm96_15.tif",
            "sha256": sha256_file(egm96_dst),
            "expected_bytes": egm96_dst.stat().st_size,
            "coverage": "global; 90S to 90N; 180W to 180E",
            "resolution": "15 arc-minute; 0.25 degree",
            "license": "Public Domain",
            "bundled": True,
            "production_admitted": True,
            "applicable_transformations": [
                "WGS84_ELLIPSOID_TO_EGM96",
                "EGM96_TO_WGS84_ELLIPSOID",
            ],
        }
    ]
    (vg_out / "manifest.json").write_text(
        json.dumps(egm96_manifest, indent=2) + "\n", encoding="utf-8"
    )

    stage_licenses(licenses_out, extracted, dylib_audit, repo_root)

    # Emit runtime manifest.json (excludes vertical-grids/ per runtime.rs contract)
    manifest_files = []
    for file_path in sorted(bundle_dir.rglob("*")):
        if file_path.is_dir() or file_path.name.startswith("._") or file_path.name == ".DS_Store":
            continue
        rel = file_path.relative_to(bundle_dir).as_posix()
        if rel == "manifest.json" or rel.startswith("vertical-grids/"):
            continue
        manifest_files.append(
            {
                "relative_path": rel,
                "bytes": file_path.stat().st_size,
                "sha256": sha256_file(file_path),
            }
        )
    manifest = {
        "schema_version": 1,
        "runtime_id": runtime_id,
        "gdal_version": LOCKED_SOURCES["gdal"]["version"],
        "proj_version": LOCKED_SOURCES["proj"]["version"],
        "gdal_library": "lib/libgdal.dylib",
        "proj_library": "lib/libproj.dylib",
        "proj_data_dir": "share/proj",
        "gdal_data_dir": "share/gdal",
        "proj_network": "disabled",
        "drivers": ["GTiff", "ENVI"],
        "files": manifest_files,
    }
    (bundle_dir / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
    )

    # 8. Package versioned zip archive + SHA-256 checksum
    archive_sha = build_archive(bundle_dir, archive_path)
    archive_bytes = archive_path.stat().st_size
    print(
        json.dumps(
            {
                "ok": True,
                "runtime_id": runtime_id,
                "bundle_dir": str(bundle_dir),
                "archive_path": str(archive_path),
                "archive_bytes": archive_bytes,
                "archive_mib": round(archive_bytes / 1048576, 2),
                "archive_sha256": archive_sha,
                "dylibs": [d["filename"] for d in dylib_audit],
            },
            indent=2,
        )
    )

    # 9. Run automated 7-gate verification script
    if not args.skip_verify:
        verifier = repo_root / "scripts" / "verify_macos_gis_runtime.sh"
        cmd = ["bash", str(verifier), str(bundle_dir), "--archive", str(archive_path)]
        if args.team_id:
            cmd.extend(["--team-id", args.team_id])
        run(cmd, env=env)

    if not args.keep_build_trees:
        for tree in (src_root, build_root, prefix):
            if tree.exists():
                shutil.rmtree(tree)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
