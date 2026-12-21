#!/usr/bin/env bash
set -euo pipefail

# Strict automated verification gate for the self-contained macOS Apple Silicon
# (aarch64-apple-darwin) native GIS runtime bundle.
#
# Usage:
#   scripts/verify_macos_gis_runtime.sh <runtime_gis_dir> [--archive <path.zip>] [--team-id <ID>] [--max-archive-mib <N>] [--egm96-dir <dir>]

if [[ $# -lt 1 ]]; then
  echo "Usage: $0 <runtime_gis_dir> [--archive <path.zip>] [--team-id <ID>] [--max-archive-mib <N>] [--egm96-dir <dir>]" >&2
  exit 2
fi

RUNTIME_DIR="$1"
shift

ARCHIVE_PATH=""
EXPECTED_TEAM_ID=""
MAX_ARCHIVE_MIB="35"
EGM96_DIR=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --archive)
      ARCHIVE_PATH="${2:-}"
      shift 2
      ;;
    --team-id)
      EXPECTED_TEAM_ID="${2:-}"
      shift 2
      ;;
    --max-archive-mib)
      MAX_ARCHIVE_MIB="${2:-}"
      shift 2
      ;;
    --egm96-dir)
      EGM96_DIR="${2:-}"
      shift 2
      ;;
    *)
      echo "ERROR: Unknown argument: $1" >&2
      exit 2
      ;;
  esac
done

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

pass() {
  echo "PASS: $*"
}

if [[ ! -d "$RUNTIME_DIR" ]]; then
  fail "Runtime directory does not exist: $RUNTIME_DIR"
fi
RUNTIME_DIR="$(cd "$RUNTIME_DIR" && pwd)"

# ---------------------------------------------------------------------------
# Optional archive size check (< 35 MiB by default)
# ---------------------------------------------------------------------------
if [[ -n "$ARCHIVE_PATH" ]]; then
  if [[ ! -f "$ARCHIVE_PATH" ]]; then
    fail "Archive does not exist: $ARCHIVE_PATH"
  fi
  ARCHIVE_BYTES="$(stat -f%z "$ARCHIVE_PATH")"
  MAX_BYTES="$((MAX_ARCHIVE_MIB * 1024 * 1024))"
  echo "Archive: $ARCHIVE_PATH (${ARCHIVE_BYTES} bytes, limit ${MAX_BYTES} bytes / ${MAX_ARCHIVE_MIB} MiB)"
  if [[ "$ARCHIVE_BYTES" -gt "$MAX_BYTES" ]]; then
    fail "Archive size ${ARCHIVE_BYTES} exceeds limit ${MAX_BYTES} bytes (${MAX_ARCHIVE_MIB} MiB)"
  fi
  pass "Archive size is within ${MAX_ARCHIVE_MIB} MiB budget (${ARCHIVE_BYTES} bytes)"
fi

# ---------------------------------------------------------------------------
# Check 1: Core files, canonical single-copy layout (no symlinks), forbidden files
# ---------------------------------------------------------------------------
for req in \
  "manifest.json" \
  "lib/libgdal.dylib" \
  "lib/libproj.dylib" \
  "share/proj/proj.db" \
  "share/gdal"
do
  if [[ ! -e "${RUNTIME_DIR}/${req}" ]]; then
    fail "Check 1: Missing required runtime artifact: ${req}"
  fi
done

SYMLINK_COUNT="$(find "$RUNTIME_DIR" -type l | wc -l | tr -d ' ')"
if [[ "$SYMLINK_COUNT" != "0" ]]; then
  find "$RUNTIME_DIR" -type l >&2
  fail "Check 1: Runtime bundle contains ${SYMLINK_COUNT} symbolic links (must be 0)"
fi

FORBIDDEN="$(find "$RUNTIME_DIR" -type f \( -name '*.py' -o -name '*.pyc' -o -name '*.pyo' -o -name '*.pyd' -o -name '*.exe' -o -name '*.bat' -o -name '*.cmd' -o -name '*.ps1' -o -name '*.sh' \) | head -n 5)"
if [[ -n "$FORBIDDEN" ]]; then
  echo "$FORBIDDEN" >&2
  fail "Check 1: Runtime bundle contains forbidden script/executable files"
fi

PLUGIN_DIRS="$(find "$RUNTIME_DIR" -type d \( -iname 'gdalplugins' -o -iname 'gdalplugins-external' \) | head -n 5)"
if [[ -n "$PLUGIN_DIRS" ]]; then
  echo "$PLUGIN_DIRS" >&2
  fail "Check 1: Runtime bundle contains GDAL plugin directory"
fi

DYLIBS=()
while IFS= read -r dylib; do
  DYLIBS+=("$dylib")
done < <(find "${RUNTIME_DIR}/lib" -maxdepth 1 -type f -name '*.dylib' | sort)

if [[ "${#DYLIBS[@]}" -lt 2 ]]; then
  fail "Check 1: Expected at least 2 dylibs under lib/, found ${#DYLIBS[@]}"
fi
if [[ "${#DYLIBS[@]}" -gt 4 ]]; then
  printf '  %s\n' "${DYLIBS[@]}" >&2
  fail "Check 1: Expected 2-4 dylibs under lib/, found ${#DYLIBS[@]}"
fi

if [[ -z "$EGM96_DIR" ]]; then
  if [[ -f "${RUNTIME_DIR}/vertical-grids/egm96/us_nga_egm96_15.tif" ]]; then
    EGM96_DIR="${RUNTIME_DIR}/vertical-grids/egm96"
  elif [[ -f "${RUNTIME_DIR}/share/proj/us_nga_egm96_15.tif" ]]; then
    EGM96_DIR="${RUNTIME_DIR}/share/proj"
  else
    fail "Check 1: Missing lightweight EGM96 grid (us_nga_egm96_15.tif)"
  fi
fi

# Verify manifest.json file hashes and closure
/usr/bin/python3 - "$RUNTIME_DIR" <<'PY'
import hashlib, json, sys
from pathlib import Path

root = Path(sys.argv[1])
manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
if manifest.get("schema_version") != 1:
    raise SystemExit(f"Unexpected schema_version: {manifest.get('schema_version')}")
if manifest.get("proj_network") != "disabled":
    raise SystemExit(f"proj_network must be disabled, got: {manifest.get('proj_network')}")
if sorted(manifest.get("drivers", [])) != ["ENVI", "GTiff"]:
    raise SystemExit(f"manifest drivers must be exactly [GTiff, ENVI], got: {manifest.get('drivers')}")

declared = set()
for entry in manifest["files"]:
    rel = entry["relative_path"]
    if rel.startswith("vertical-grids/"):
        continue
    if rel in declared:
        raise SystemExit(f"Duplicate manifest entry: {rel}")
    declared.add(rel)
    p = root / rel
    if not p.is_file():
        raise SystemExit(f"Manifest file missing on disk: {rel}")
    actual_size = p.stat().st_size
    if actual_size != entry["bytes"]:
        raise SystemExit(f"Size mismatch for {rel}: {actual_size} != {entry['bytes']}")
    h = hashlib.sha256()
    with p.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    actual_sha = h.hexdigest()
    if actual_sha.lower() != entry["sha256"].lower():
        raise SystemExit(f"SHA-256 mismatch for {rel}: {actual_sha} != {entry['sha256']}")

actual = set()
for p in root.rglob("*"):
    if p.is_dir():
        continue
    rel = p.relative_to(root).as_posix()
    if rel == "manifest.json" or rel.startswith("vertical-grids/"):
        continue
    actual.add(rel)

if actual != declared:
    extra = sorted(actual - declared)[:5]
    missing = sorted(declared - actual)[:5]
    raise SystemExit(f"Manifest file closure mismatch: extra={extra}, missing={missing}")
print(f"Manifest verified: {len(declared)} files match size and SHA-256.")
PY

pass "Check 1: Core files, ${#DYLIBS[@]} canonical dylibs, EGM96 grid, manifest closure, zero symlinks/forbidden files"

# ---------------------------------------------------------------------------
# Check 2: lipo -archs is strictly pure arm64 (reject fat/x86_64 binaries)
# ---------------------------------------------------------------------------
for dylib in "${DYLIBS[@]}"; do
  archs="$(/usr/bin/lipo -archs "$dylib")"
  if [[ "$archs" != "arm64" ]]; then
    fail "Check 2: $(basename "$dylib") must be pure arm64 (found: '${archs}')"
  fi
done
pass "Check 2: All ${#DYLIBS[@]} dylibs are pure arm64"

# ---------------------------------------------------------------------------
# Check 3: otool -L whitelist (only /usr/lib/*, /System/Library/*, @loader_path/*)
# ---------------------------------------------------------------------------
for dylib in "${DYLIBS[@]}"; do
  base="$(basename "$dylib")"
  id_line="$(/usr/bin/otool -D "$dylib" | sed -n '2p' | tr -d '[:space:]')"
  if [[ "$id_line" != "@rpath/${base}" ]]; then
    fail "Check 3: ${base} LC_ID_DYLIB is '${id_line}', expected '@rpath/${base}'"
  fi

  otool_out="$(/usr/bin/otool -L "$dylib")"
  line_no=0
  while IFS= read -r raw_line; do
    line_no=$((line_no + 1))
    # Line 1 is the file header; line 2 is LC_ID_DYLIB
    if [[ "$line_no" -le 2 ]]; then
      continue
    fi
    trimmed="$(echo "$raw_line" | sed 's/^[[:space:]]*//')"
    [[ -z "$trimmed" ]] && continue
    dep="${trimmed%% (*}"

    case "$dep" in
      *"/opt/homebrew"*|*"/usr/local"*|*"/Users/"*|*"conda"*|*"miniconda"*|*"anaconda"*|"@rpath/"*|"@executable_path/"*)
        fail "Check 3: ${base} has forbidden dependency: ${dep}"
        ;;
      /usr/lib/*|/System/Library/*)
        ;;
      @loader_path/*)
        rel_dep="${dep#@loader_path/}"
        if [[ "$rel_dep" == *".."* || "$rel_dep" == *"/"* ]]; then
          fail "Check 3: ${base} has non-flat @loader_path dependency: ${dep}"
        fi
        if [[ ! -f "${RUNTIME_DIR}/lib/${rel_dep}" ]]; then
          fail "Check 3: ${base} references missing bundled dependency: ${dep}"
        fi
        ;;
      *)
        fail "Check 3: ${base} has disallowed dependency path: ${dep}"
        ;;
    esac
  done <<< "$otool_out"
done
pass "Check 3: All dylib install names (@rpath/<name>) and otool -L edges are strictly system or bundled @loader_path/*"

# ---------------------------------------------------------------------------
# Check 4: Zero LC_RPATH entries (zero stale or duplicate RPATHs)
# ---------------------------------------------------------------------------
for dylib in "${DYLIBS[@]}"; do
  base="$(basename "$dylib")"
  rpath_count="$(/usr/bin/otool -l "$dylib" | grep -c 'cmd LC_RPATH' || true)"
  if [[ "$rpath_count" != "0" ]]; then
    /usr/bin/otool -l "$dylib" | grep -A 3 'cmd LC_RPATH' >&2 || true
    fail "Check 4: ${base} contains ${rpath_count} LC_RPATH entries (expected 0)"
  fi
done
pass "Check 4: Zero LC_RPATH entries across all ${#DYLIBS[@]} dylibs"

# ---------------------------------------------------------------------------
# Check 5: vtool -show-build confirms minos <= 12.0
# ---------------------------------------------------------------------------
for dylib in "${DYLIBS[@]}"; do
  base="$(basename "$dylib")"
  vtool_out="$(/usr/bin/vtool -show-build "$dylib")"
  minos="$(echo "$vtool_out" | awk '/^[[:space:]]*minos[[:space:]]+/ { print $2; exit }')"
  if [[ -z "$minos" ]]; then
    fail "Check 5: Could not read minos from vtool -show-build for ${base}"
  fi
  /usr/bin/python3 - "$base" "$minos" <<'PY'
import sys
base, minos = sys.argv[1], sys.argv[2]
parts = [int(p) for p in minos.split(".")]
while len(parts) < 3:
    parts.append(0)
if tuple(parts[:3]) > (12, 0, 0):
    raise SystemExit(f"FAIL: Check 5: {base} minos {minos} exceeds 12.0")
print(f"  {base}: minos={minos} (<= 12.0)")
PY
done
pass "Check 5: All dylibs satisfy minos <= 12.0"

# ---------------------------------------------------------------------------
# Check 6: codesign --verify --strict, zero entitlements on dylibs, optional Team ID
# ---------------------------------------------------------------------------
for dylib in "${DYLIBS[@]}"; do
  base="$(basename "$dylib")"
  /usr/bin/codesign --verify --strict --verbose=2 "$dylib" \
    || fail "Check 6: codesign --verify --strict failed for ${base}"

  ent_xml="$(/usr/bin/codesign -d --entitlements :- "$dylib" 2>/dev/null || true)"
  if echo "$ent_xml" | grep -q '<key>'; then
    echo "$ent_xml" >&2
    fail "Check 6: ${base} must have zero entitlements"
  fi

  if [[ -n "$EXPECTED_TEAM_ID" ]]; then
    info="$(/usr/bin/codesign -dv --verbose=4 "$dylib" 2>&1 || true)"
    actual_team="$(echo "$info" | awk -F= '/^TeamIdentifier=/ { print $2; exit }')"
    if [[ "$actual_team" != "$EXPECTED_TEAM_ID" ]]; then
      fail "Check 6: ${base} TeamIdentifier='${actual_team}', expected '${EXPECTED_TEAM_ID}'"
    fi
  fi
done
pass "Check 6: codesign --verify --strict passed with zero entitlements${EXPECTED_TEAM_ID:+ and TeamIdentifier=${EXPECTED_TEAM_ID}}"

# ---------------------------------------------------------------------------
# Check 7: Clean-room env -i isolated smoke test
# ---------------------------------------------------------------------------
SMOKE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/eostage-gis-smoke.XXXXXX")"
cleanup() {
  rm -rf "$SMOKE_DIR"
}
trap cleanup EXIT

SMOKE_SRC="${SMOKE_DIR}/smoke.c"
SMOKE_BIN="${SMOKE_DIR}/smoke"

cat > "$SMOKE_SRC" <<'EOF'
#include <dlfcn.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef void *(*proj_ctx_create_fn)(void);
typedef void (*proj_ctx_destroy_fn)(void *);
typedef void (*proj_ctx_set_net_fn)(void *, int);
typedef void (*proj_ctx_set_paths_fn)(void *, int, const char *const *);
typedef int (*proj_ctx_set_db_fn)(void *, const char *, const char *const *, const char *const *);
typedef void *(*proj_create_crs_to_crs_fn)(void *, const char *, const char *, void *);
typedef void *(*proj_normalize_fn)(void *, void *);
typedef void (*proj_destroy_fn)(void *);

typedef struct { double x, y, z, t; } PJ_COORD;
typedef PJ_COORD (*proj_trans_fn)(void *, int, PJ_COORD);

typedef void (*gdal_all_register_fn)(void);
typedef void (*cpl_set_cfg_fn)(const char *, const char *);
typedef void (*osr_set_proj_paths_fn)(const char *const *);
typedef void *(*gdal_get_driver_fn)(const char *);
typedef void *(*gdal_create_fn)(void *, const char *, int, int, int, int, char **);
typedef void *(*gdal_create_copy_fn)(void *, const char *, void *, int, char **, void *, void *);
typedef void *(*gdal_open_ex_fn)(const char *, unsigned int, const char *const *, const char *const *, const char *const *);
typedef int (*gdal_close_fn)(void *);
typedef int (*gdal_set_gt_fn)(void *, double *);
typedef int (*gdal_set_proj_fn)(void *, const char *);
typedef void *(*gdal_get_band_fn)(void *, int);
typedef int (*gdal_raster_io_fn)(void *, int, int, int, int, int, void *, int, int, int, int, int);
typedef int (*gdal_get_x_fn)(void *);
typedef int (*gdal_get_y_fn)(void *);

typedef void *(*ogr_g_from_wkt_fn)(char **, void *, void **);
typedef void *(*ogr_g_buffer_fn)(void *, double, int);
typedef double (*ogr_g_area_fn)(void *);
typedef void (*ogr_g_destroy_fn)(void *);
typedef const char *(*geos_version_fn)(void);

static void *require_sym(void *lib, const char *name) {
  void *sym = dlsym(lib, name);
  if (!sym) {
    fprintf(stderr, "Missing symbol: %s (%s)\n", name, dlerror());
    exit(1);
  }
  return sym;
}

int main(int argc, char **argv) {
  if (argc != 4) {
    fprintf(stderr, "usage: smoke <runtime_dir> <egm96_dir> <tmp_dir>\n");
    return 2;
  }
  const char *rt = argv[1];
  const char *egm96_dir = argv[2];
  const char *tmp = argv[3];

  char path[1024];
  snprintf(path, sizeof(path), "%s/lib/libproj.dylib", rt);
  void *proj = dlopen(path, RTLD_NOW | RTLD_LOCAL);
  if (!proj) {
    fprintf(stderr, "dlopen libproj failed: %s\n", dlerror());
    return 1;
  }

  snprintf(path, sizeof(path), "%s/lib/libgeos_c.dylib", rt);
  void *geos_c = dlopen(path, RTLD_NOW | RTLD_LOCAL);
  if (geos_c) {
    geos_version_fn gv = (geos_version_fn)dlsym(geos_c, "GEOSversion");
    if (gv) {
      printf("  GEOS version: %s\n", gv());
    }
  } else {
    fprintf(stderr, "WARN: libgeos_c.dylib not separate, verifying GEOS through OGR_G_Buffer\n");
  }

  snprintf(path, sizeof(path), "%s/lib/libgdal.dylib", rt);
  void *gdal = dlopen(path, RTLD_NOW | RTLD_LOCAL);
  if (!gdal) {
    fprintf(stderr, "dlopen libgdal failed: %s\n", dlerror());
    return 1;
  }

  char gdal_data[1024], proj_data[1024], proj_db[1024];
  snprintf(gdal_data, sizeof(gdal_data), "%s/share/gdal", rt);
  snprintf(proj_data, sizeof(proj_data), "%s/share/proj", rt);
  snprintf(proj_db, sizeof(proj_db), "%s/share/proj/proj.db", rt);

  cpl_set_cfg_fn set_cfg = (cpl_set_cfg_fn)require_sym(gdal, "CPLSetConfigOption");
  osr_set_proj_paths_fn set_osr_paths = (osr_set_proj_paths_fn)require_sym(gdal, "OSRSetPROJSearchPaths");
  gdal_all_register_fn all_reg = (gdal_all_register_fn)require_sym(gdal, "GDALAllRegister");
  gdal_get_driver_fn get_drv = (gdal_get_driver_fn)require_sym(gdal, "GDALGetDriverByName");

  set_cfg("GDAL_DATA", gdal_data);
  set_cfg("PROJ_DATA", proj_data);
  set_cfg("GDAL_DRIVER_PATH", "");
  set_cfg("PROJ_NETWORK", "OFF");
  set_cfg("CURL_CA_BUNDLE", "/etc/ssl/cert.pem");
  const char *osr_paths[] = { proj_data, egm96_dir, NULL };
  set_osr_paths(osr_paths);
  all_reg();

  const char *drivers[] = {
    "GTiff", "COG", "VRT", "ENVI", "JP2OpenJPEG", "HFA",
    "PNG", "JPEG", "MEM", "GeoJSON", "ESRI Shapefile", "KML"
  };
  size_t n_drivers = sizeof(drivers) / sizeof(drivers[0]);
  for (size_t i = 0; i < n_drivers; i++) {
    if (!get_drv(drivers[i])) {
      fprintf(stderr, "Missing required GDAL/OGR driver: %s\n", drivers[i]);
      return 1;
    }
  }
  printf("  GDAL/OGR drivers verified: %zu/%zu\n", n_drivers, n_drivers);

  /* Verify GEOS geometry operation via OGR */
  ogr_g_from_wkt_fn from_wkt = (ogr_g_from_wkt_fn)require_sym(gdal, "OGR_G_CreateFromWkt");
  ogr_g_buffer_fn g_buf = (ogr_g_buffer_fn)require_sym(gdal, "OGR_G_Buffer");
  ogr_g_area_fn g_area = (ogr_g_area_fn)require_sym(gdal, "OGR_G_Area");
  ogr_g_destroy_fn g_destroy = (ogr_g_destroy_fn)require_sym(gdal, "OGR_G_DestroyGeometry");
  char wkt_buf[] = "POINT (120.0 30.0)";
  char *wkt_ptr = wkt_buf;
  void *pt = NULL;
  void *err_check = from_wkt(&wkt_ptr, NULL, &pt);
  (void)err_check;
  if (!pt) {
    fprintf(stderr, "OGR_G_CreateFromWkt failed\n");
    return 1;
  }
  void *poly = g_buf(pt, 1.0, 16);
  if (!poly) {
    fprintf(stderr, "OGR_G_Buffer failed (GEOS missing or disabled?)\n");
    g_destroy(pt);
    return 1;
  }
  double area = g_area(poly);
  g_destroy(poly);
  g_destroy(pt);
  if (!(area > 3.0 && area < 3.2)) {
    fprintf(stderr, "Unexpected buffer(1.0) area: %f (expected ~pi)\n", area);
    return 1;
  }
  printf("  GEOS buffer area verified: %.6f\n", area);

  /* Verify PROJ EGM96 -> WGS84 ellipsoid vertical transform */
  proj_ctx_create_fn ctx_new = (proj_ctx_create_fn)require_sym(proj, "proj_context_create");
  proj_ctx_destroy_fn ctx_free = (proj_ctx_destroy_fn)require_sym(proj, "proj_context_destroy");
  proj_ctx_set_net_fn ctx_net = (proj_ctx_set_net_fn)require_sym(proj, "proj_context_set_enable_network");
  proj_ctx_set_paths_fn ctx_paths = (proj_ctx_set_paths_fn)require_sym(proj, "proj_context_set_search_paths");
  proj_ctx_set_db_fn ctx_db = (proj_ctx_set_db_fn)require_sym(proj, "proj_context_set_database_path");
  proj_create_crs_to_crs_fn crs2crs = (proj_create_crs_to_crs_fn)require_sym(proj, "proj_create_crs_to_crs");
  proj_normalize_fn norm = (proj_normalize_fn)require_sym(proj, "proj_normalize_for_visualization");
  proj_trans_fn ptrans = (proj_trans_fn)require_sym(proj, "proj_trans");
  proj_destroy_fn pdestroy = (proj_destroy_fn)require_sym(proj, "proj_destroy");

  void *ctx = ctx_new();
  if (!ctx) {
    fprintf(stderr, "proj_context_create failed\n");
    return 1;
  }
  const char *p_paths[] = { proj_data, egm96_dir };
  ctx_paths(ctx, 2, p_paths);
  const char *aux[] = { "", NULL };
  if (ctx_db(ctx, proj_db, aux, NULL) != 1) {
    fprintf(stderr, "proj_context_set_database_path failed\n");
    ctx_free(ctx);
    return 1;
  }
  ctx_net(ctx, 0);

  void *raw_pj = crs2crs(ctx, "EPSG:4326+5773", "EPSG:4979", NULL);
  if (!raw_pj) {
    fprintf(stderr, "proj_create_crs_to_crs(EPSG:4326+5773 -> EPSG:4979) failed\n");
    ctx_free(ctx);
    return 1;
  }
  void *pj = norm(ctx, raw_pj);
  pdestroy(raw_pj);
  if (!pj) {
    fprintf(stderr, "proj_normalize_for_visualization failed\n");
    ctx_free(ctx);
    return 1;
  }
  PJ_COORD in = { 120.0, 30.0, 100.0, 0.0 };
  PJ_COORD out = ptrans(pj, 1, in); /* PJ_FWD = 1 */
  pdestroy(pj);
  ctx_free(ctx);
  if (!isfinite(out.z) || fabs(out.z - 100.0) < 1.0 || fabs(out.z - 100.0) > 50.0) {
    fprintf(stderr, "PROJ EGM96->WGS84 vertical shift unexpected: in.z=100.0 -> out.z=%.4f\n", out.z);
    return 1;
  }
  printf("  PROJ EGM96->WGS84 ellipsoid verified: (120,30,100) -> z=%.4f (N=%.4f m)\n", out.z, out.z - 100.0);

  /* Verify GTiff create + SARscape ENVI export + reopen */
  gdal_create_fn g_create = (gdal_create_fn)require_sym(gdal, "GDALCreate");
  gdal_create_copy_fn g_copy = (gdal_create_copy_fn)require_sym(gdal, "GDALCreateCopy");
  gdal_open_ex_fn g_open = (gdal_open_ex_fn)require_sym(gdal, "GDALOpenEx");
  gdal_close_fn g_close = (gdal_close_fn)require_sym(gdal, "GDALClose");
  gdal_set_gt_fn g_set_gt = (gdal_set_gt_fn)require_sym(gdal, "GDALSetGeoTransform");
  gdal_set_proj_fn g_set_proj = (gdal_set_proj_fn)require_sym(gdal, "GDALSetProjection");
  gdal_get_band_fn g_band = (gdal_get_band_fn)require_sym(gdal, "GDALGetRasterBand");
  gdal_raster_io_fn g_io = (gdal_raster_io_fn)require_sym(gdal, "GDALRasterIO");
  gdal_get_x_fn g_x = (gdal_get_x_fn)require_sym(gdal, "GDALGetRasterXSize");
  gdal_get_y_fn g_y = (gdal_get_y_fn)require_sym(gdal, "GDALGetRasterYSize");

  char tif_path[1024], envi_path[1024], hdr_path[1024];
  snprintf(tif_path, sizeof(tif_path), "%s/dem.tif", tmp);
  snprintf(envi_path, sizeof(envi_path), "%s/dem_sarscape.img", tmp);
  snprintf(hdr_path, sizeof(hdr_path), "%s/dem_sarscape.hdr", tmp);

  void *gtiff_drv = get_drv("GTiff");
  void *envi_drv = get_drv("ENVI");
  void *ds = g_create(gtiff_drv, tif_path, 8, 8, 1, 6 /* GDT_Float32 */, NULL);
  if (!ds) { fprintf(stderr, "GTiff GDALCreate failed\n"); return 1; }
  double gt[6] = { 120.0, 0.001, 0.0, 30.0, 0.0, -0.001 };
  g_set_gt(ds, gt);
  g_set_proj(ds, "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]");
  float pixels[64];
  for (int i = 0; i < 64; i++) pixels[i] = 100.0f + (float)i;
  if (g_io(g_band(ds, 1), 1 /* GF_Write */, 0, 0, 8, 8, pixels, 8, 8, 6, 0, 0) != 0) {
    fprintf(stderr, "GTiff write failed\n");
    return 1;
  }
  void *envi_ds = g_copy(envi_drv, envi_path, ds, 0, NULL, NULL, NULL);
  if (!envi_ds) { fprintf(stderr, "ENVI GDALCreateCopy failed\n"); return 1; }
  g_close(envi_ds);
  g_close(ds);

  FILE *hdr = fopen(hdr_path, "r");
  if (!hdr) { fprintf(stderr, "ENVI header missing: %s\n", hdr_path); return 1; }
  char hdr_buf[4096];
  size_t nr = fread(hdr_buf, 1, sizeof(hdr_buf) - 1, hdr);
  fclose(hdr);
  hdr_buf[nr] = '\0';
  if (!strstr(hdr_buf, "ENVI") || !strstr(hdr_buf, "samples = 8") || !strstr(hdr_buf, "lines   = 8") || !strstr(hdr_buf, "data type = 4")) {
    fprintf(stderr, "Unexpected ENVI header:\n%s\n", hdr_buf);
    return 1;
  }

  void *reopen = g_open(envi_path, 2 /* GDAL_OF_RASTER */, NULL, NULL, NULL);
  if (!reopen || g_x(reopen) != 8 || g_y(reopen) != 8) {
    fprintf(stderr, "Failed to reopen ENVI export\n");
    return 1;
  }
  float readback[64] = {0};
  if (g_io(g_band(reopen, 1), 0 /* GF_Read */, 0, 0, 8, 8, readback, 8, 8, 6, 0, 0) != 0) {
    fprintf(stderr, "Failed to read back ENVI pixels\n");
    return 1;
  }
  g_close(reopen);
  if (fabsf(readback[63] - 163.0f) > 1e-4f) {
    fprintf(stderr, "ENVI pixel mismatch: %f != 163.0\n", readback[63]);
    return 1;
  }
  printf("  SARscape ENVI export + round-trip verified\n");
  return 0;
}
EOF

/usr/bin/clang -O2 -Wall -Wextra -o "$SMOKE_BIN" "$SMOKE_SRC" -lm \
  || fail "Check 7: Failed to compile isolated smoke harness"

env -i \
  PATH="/usr/bin:/bin" \
  TMPDIR="$SMOKE_DIR" \
  "$SMOKE_BIN" "$RUNTIME_DIR" "$EGM96_DIR" "$SMOKE_DIR" \
  || fail "Check 7: Clean-room env -i smoke test failed"

pass "Check 7: Clean-room env -i smoke test passed (dlopen + 12 drivers + GEOS + PROJ EGM96->WGS84 + ENVI export)"
echo "ALL 7 VERIFICATION GATES PASSED for ${RUNTIME_DIR}"
