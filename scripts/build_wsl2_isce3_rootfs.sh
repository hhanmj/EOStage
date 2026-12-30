#!/usr/bin/env bash
# Reproducible Dockerless WSL2 rootfs builder for EOStage-ISCE3.
# Produces a pinned Ubuntu 24.04 x86_64 rootfs tarball with:
#   - /etc/wsl.conf enforcing [interop] enabled=false and appendWindowsPath=false
#   - dedicated non-root user `eostage` and ext4 scratch root `/var/eostage`
#   - `bubblewrap` (`bwrap`) for kernel-level Zone-R EROFS confinement
#   - pinned conda-forge `isce3`, `nisar`, `compass`, `mintpy`, `snaphu`, `numpy<2`
#   - deterministic gzip tarball + SHA-256 manifest JSON

set -euo pipefail

ROOTFS_VERSION="${EOSTAGE_ROOTFS_VERSION:-0.2.1}"
ARCH="${EOSTAGE_ROOTFS_ARCH:-x86_64}"
DISTRO_NAME="EOStage-ISCE3"
WSL_USER="eostage"
CONDA_ENV_DIR="/opt/eostage-env"
WORK_ROOT="/var/eostage"
UBUNTU_SUITE="${EOSTAGE_UBUNTU_SUITE:-noble}"
UBUNTU_MIRROR="${EOSTAGE_UBUNTU_MIRROR:-https://archive.ubuntu.com/ubuntu}"
SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-1767052800}"

ISCE3_VERSION="${EOSTAGE_ISCE3_VERSION:-0.23.0}"
NISAR_VERSION="${EOSTAGE_NISAR_VERSION:-0.14.0}"
COMPASS_VERSION="${EOSTAGE_COMPASS_VERSION:-0.5.4}"
DOLPHIN_VERSION="${EOSTAGE_DOLPHIN_VERSION:-0.28.0}"
MINTPY_VERSION="${EOSTAGE_MINTPY_VERSION:-1.6.1}"
SNAPHU_VERSION="${EOSTAGE_SNAPHU_VERSION:-2.0.7}"
NUMPY_SPEC="${EOSTAGE_NUMPY_SPEC:-numpy>=1.26,<2}"
GDAL_VERSION="${EOSTAGE_GDAL_VERSION:-3.9.2}"
H5PY_VERSION="${EOSTAGE_H5PY_VERSION:-3.11.0}"
MICROMAMBA_URL="${EOSTAGE_MICROMAMBA_URL:-https://micro.mamba.pm/api/micromamba/linux-64/latest}"

OUT_DIR="${1:-./dist/wsl2-rootfs}"
WORK_DIR=""

usage() {
  cat <<'EOF'
Usage: build_wsl2_isce3_rootfs.sh [OUTPUT_DIR]

Builds a reproducible WSL2 rootfs archive for EOStage-ISCE3 on Linux x86_64.
Requires root privileges (or fakechroot/proot) plus `debootstrap`, `curl`, `tar`,
`gzip`, and `sha256sum`.
EOF
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi

cleanup() {
  if [[ -n "${WORK_DIR}" && -d "${WORK_DIR}" ]]; then
    for mp in proc sys dev; do
      if mountpoint -q "${WORK_DIR}/rootfs/${mp}" 2>/dev/null; then
        umount -lf "${WORK_DIR}/rootfs/${mp}" || true
      fi
    done
    rm -rf "${WORK_DIR}"
  fi
}
trap cleanup EXIT

require_tool() {
  if ! command -v "$1" >/dev/null 2>&1; then
    echo "ERROR: required build tool '$1' not found in PATH" >&2
    exit 1
  fi
}

if [[ "$(uname -s)" != "Linux" ]]; then
  echo "ERROR: build_wsl2_isce3_rootfs.sh must run on Linux (detected $(uname -s))" >&2
  exit 1
fi

if [[ "$(id -u)" -ne 0 ]]; then
  echo "ERROR: build_wsl2_isce3_rootfs.sh requires root privileges for debootstrap/chroot" >&2
  exit 1
fi

for tool in debootstrap chroot curl tar gzip sha256sum bzip2; do
  require_tool "${tool}"
done

mkdir -p "${OUT_DIR}"
WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/eostage-wsl2-rootfs.XXXXXX")"
ROOTFS_DIR="${WORK_DIR}/rootfs"
mkdir -p "${ROOTFS_DIR}"

echo "[1/7] Bootstrapping minimal Ubuntu ${UBUNTU_SUITE} (${ARCH}) rootfs..."
debootstrap \
  --arch=amd64 \
  --variant=minbase \
  --include=ca-certificates,bash,coreutils,findutils,grep,sed,gawk,tar,gzip,bzip2,xz-utils,bubblewrap,python3,procps,util-linux,passwd,login,iproute2 \
  "${UBUNTU_SUITE}" \
  "${ROOTFS_DIR}" \
  "${UBUNTU_MIRROR}"

echo "[2/7] Writing hardened /etc/wsl.conf (interop disabled, Windows PATH disabled)..."
cat > "${ROOTFS_DIR}/etc/wsl.conf" <<EOF
[user]
default=${WSL_USER}

[automount]
enabled=true
options="metadata,umask=22,fmask=11"

[interop]
enabled=false
appendWindowsPath=false

[boot]
systemd=false
EOF
chmod 0644 "${ROOTFS_DIR}/etc/wsl.conf"

echo "[3/7] Creating non-root user '${WSL_USER}' and ext4 workspace layout..."
chroot "${ROOTFS_DIR}" /usr/sbin/groupadd -g 1000 "${WSL_USER}"
chroot "${ROOTFS_DIR}" /usr/sbin/useradd -m -u 1000 -g 1000 -s /bin/bash "${WSL_USER}"
install -d -m 0750 -o 1000 -g 1000 "${ROOTFS_DIR}${WORK_ROOT}"
install -d -m 0750 -o 1000 -g 1000 "${ROOTFS_DIR}${WORK_ROOT}/runs"
install -d -m 0750 -o 1000 -g 1000 "${ROOTFS_DIR}${WORK_ROOT}/workspaces"
install -d -m 0755 -o 0 -g 0 "${ROOTFS_DIR}/zone_r" "${ROOTFS_DIR}/zone_w" "${ROOTFS_DIR}/opt/eostage/bin"

echo "[4/7] Installing pinned conda-forge ISCE3 + MintPy + numpy<2 environment via micromamba..."
curl -fsSL --proto '=https' --tlsv1.2 "${MICROMAMBA_URL}" \
  | tar -xj -C "${WORK_DIR}" bin/micromamba
install -m 0755 "${WORK_DIR}/bin/micromamba" "${ROOTFS_DIR}/usr/local/bin/micromamba"

mount --bind /dev "${ROOTFS_DIR}/dev"
mount -t proc proc "${ROOTFS_DIR}/proc"
mount -t sysfs sysfs "${ROOTFS_DIR}/sys"

chroot "${ROOTFS_DIR}" /usr/bin/env -i \
  PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  MAMBA_ROOT_PREFIX=/opt/micromamba \
  /usr/local/bin/micromamba create -y -p "${CONDA_ENV_DIR}" \
    -c conda-forge --override-channels \
    "python=3.11" \
    "${NUMPY_SPEC}" \
    "isce3=${ISCE3_VERSION}" \
    "nisar=${NISAR_VERSION}" \
    "compass=${COMPASS_VERSION}" \
    "dolphin=${DOLPHIN_VERSION}" \
    "mintpy=${MINTPY_VERSION}" \
    "snaphu=${SNAPHU_VERSION}" \
    "gdal=${GDAL_VERSION}" \
    "h5py=${H5PY_VERSION}" \
    "pyyaml" \
    "scipy"

chroot "${ROOTFS_DIR}" /usr/local/bin/micromamba clean -a -y
rm -rf "${ROOTFS_DIR}/opt/micromamba" "${ROOTFS_DIR}/var/lib/apt/lists/"* "${ROOTFS_DIR}/var/cache/apt/archives/"*.deb

for bin_name in python3 insar.py s1_cslc.py smallbaselineApp.py dolphin snaphu gdalinfo; do
  if [[ -x "${ROOTFS_DIR}${CONDA_ENV_DIR}/bin/${bin_name}" ]]; then
    ln -sf "${CONDA_ENV_DIR}/bin/${bin_name}" "${ROOTFS_DIR}/usr/local/bin/${bin_name}"
  fi
done

echo "[5/7] Installing EOStage read-only preflight and verification helpers..."
cat > "${ROOTFS_DIR}/opt/eostage/bin/verify_rootfs.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
id -u eostage >/dev/null 2>&1
bwrap --version >/dev/null 2>&1
/usr/bin/env PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  python3 -I -s - <<'PY'
import configparser, isce3, mintpy, numpy
assert int(numpy.__version__.split('.')[0]) < 2, f"numpy<2 required, got {numpy.__version__}"
cfg = configparser.RawConfigParser(inline_comment_prefixes=('#', ';'))
read_ok = cfg.read('/etc/wsl.conf', encoding='utf-8')
assert read_ok and cfg.has_section('interop'), "missing [interop] section in /etc/wsl.conf"
assert cfg.getboolean('interop', 'enabled') is False, "[interop] enabled must be false"
assert cfg.getboolean('interop', 'appendWindowsPath') is False, "[interop] appendWindowsPath must be false"
PY
/usr/bin/env PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  which insar.py s1_cslc.py smallbaselineApp.py >/dev/null
echo "EOSTAGE_WSL2_ROOTFS_OK"
EOF
chmod 0755 "${ROOTFS_DIR}/opt/eostage/bin/verify_rootfs.sh"

cat > "${ROOTFS_DIR}/opt/eostage/bin/preflight_probe.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
/opt/eostage-env/bin/python3 -I -s - <<'PY'
import configparser, errno, importlib, json, os, shutil, stat, subprocess, tempfile

def pkg_ver(name):
    try:
        mod = importlib.import_module(name)
        return str(getattr(mod, "__version__", getattr(mod, "release_version", "installed")))
    except Exception:
        return None

def bwrap_ro_self_test():
    bwrap = shutil.which("bwrap")
    if not bwrap:
        return False, None, "bwrap binary not found"
    ver = None
    try:
        out = subprocess.run([bwrap, "--version"], capture_output=True, text=True, timeout=5)
        if out.returncode == 0:
            ver = out.stdout.strip()
    except Exception:
        pass
    with tempfile.TemporaryDirectory(prefix="eostage_ro_probe_") as td:
        probe_py = (
            "import errno,sys\n"
            "try:\n"
            " open('/zone_r/probe/ro_write_test','w').close()\n"
            " sys.exit(42)\n"
            "except OSError as e:\n"
            " sys.exit(0 if e.errno==errno.EROFS else 43)\n"
        )
        cmd = [
            bwrap, "--unshare-net", "--unshare-pid", "--die-with-parent", "--new-session",
            "--ro-bind", "/usr", "/usr", "--ro-bind", "/lib", "/lib",
            "--ro-bind", "/lib64", "/lib64", "--ro-bind", "/bin", "/bin",
            "--ro-bind", "/etc", "/etc",
            "--ro-bind", "/opt/eostage-env", "/opt/eostage-env",
            "--ro-bind", td, "/zone_r/probe",
            "--tmpfs", "/tmp", "--dev", "/dev", "--proc", "/proc",
            "--", "/opt/eostage-env/bin/python3", "-I", "-s", "-c", probe_py,
        ]
        try:
            res = subprocess.run(cmd, capture_output=True, text=True, timeout=10)
            if res.returncode == 0:
                return True, ver, None
            return False, ver, f"bwrap RO probe failed (rc={res.returncode}): {res.stderr.strip()}"
        except Exception as exc:
            return False, ver, str(exc)

def check_gpu():
    has_dxg = False
    try:
        has_dxg = stat.S_ISCHR(os.stat("/dev/dxg").st_mode)
    except OSError:
        has_dxg = False
    has_cuda = os.access("/usr/lib/wsl/lib/libcuda.so.1", os.R_OK)
    gpu_model = None
    nvidia_smi = "/usr/lib/wsl/lib/nvidia-smi"
    if has_dxg and has_cuda and os.access(nvidia_smi, os.X_OK):
        try:
            r = subprocess.run(
                [nvidia_smi, "--query-gpu=name,memory.total,driver_version", "--format=csv,noheader"],
                capture_output=True, text=True, timeout=5,
            )
            if r.returncode == 0:
                line = next((l.strip() for l in r.stdout.splitlines() if l.strip()), None)
                gpu_model = line
        except Exception:
            gpu_model = None
    return bool(has_dxg and has_cuda and gpu_model), gpu_model

def check_wsl_conf():
    try:
        cfg = configparser.RawConfigParser(inline_comment_prefixes=("#", ";"))
        if not cfg.read("/etc/wsl.conf", encoding="utf-8"):
            return False
        if not cfg.has_section("interop"):
            return False
        return (
            cfg.getboolean("interop", "enabled") is False
            and cfg.getboolean("interop", "appendWindowsPath") is False
        )
    except Exception:
        return False

bwrap_ok, bwrap_ver, bwrap_err = bwrap_ro_self_test()
gpu_ok, gpu_model = check_gpu()
target_fs = "/var/eostage" if os.path.isdir("/var/eostage") else "/"
st = os.statvfs(target_fs)
free_gb = (st.f_bavail * st.f_frsize) / (1024.0 ** 3)

report = {
    "bwrap_ro_verified": bwrap_ok,
    "bwrap_version": bwrap_ver,
    "bwrap_error": bwrap_err,
    "wsl_conf_hardened": check_wsl_conf(),
    "ext4_free_gb": round(free_gb, 3),
    "gpu_available": gpu_ok,
    "gpu_model": gpu_model,
    "packages": {
        "isce3": pkg_ver("isce3"),
        "nisar": pkg_ver("nisar"),
        "compass": pkg_ver("compass"),
        "dolphin": pkg_ver("dolphin"),
        "mintpy": pkg_ver("mintpy"),
        "numpy": pkg_ver("numpy"),
        "gdal": pkg_ver("osgeo.gdal"),
        "h5py": pkg_ver("h5py"),
    },
}
print(json.dumps(report, sort_keys=True))
PY
EOF
chmod 0755 "${ROOTFS_DIR}/opt/eostage/bin/preflight_probe.sh"

echo "[6/7] Running rootfs smoke verification inside chroot..."
chroot "${ROOTFS_DIR}" /opt/eostage/bin/verify_rootfs.sh

NUMPY_INSTALLED="$(chroot "${ROOTFS_DIR}" "${CONDA_ENV_DIR}/bin/python3" -I -s -c 'import numpy; print(numpy.__version__)')"
BWRAP_INSTALLED="$(chroot "${ROOTFS_DIR}" /usr/bin/bwrap --version | awk '{print $NF}')"

umount "${ROOTFS_DIR}/sys" "${ROOTFS_DIR}/proc" "${ROOTFS_DIR}/dev"

echo "[7/7] Packing deterministic rootfs tarball and SHA-256 manifest..."
TAR_BASENAME="eostage-isce3-rootfs-${ROOTFS_VERSION}-${ARCH}.tar"
TAR_PATH="${WORK_DIR}/${TAR_BASENAME}"
GZ_PATH="${OUT_DIR}/${TAR_BASENAME}.gz"
MANIFEST_PATH="${OUT_DIR}/wsl2-isce3-rootfs.manifest.json"

tar \
  --sort=name \
  --mtime="@${SOURCE_DATE_EPOCH}" \
  --owner=0 \
  --group=0 \
  --numeric-owner \
  --xattrs \
  -cf "${TAR_PATH}" \
  -C "${ROOTFS_DIR}" .

UNCOMPRESSED_SHA256="$(sha256sum "${TAR_PATH}" | awk '{print $1}')"
gzip -n -9 -c "${TAR_PATH}" > "${GZ_PATH}"
COMPRESSED_SHA256="$(sha256sum "${GZ_PATH}" | awk '{print $1}')"
DOWNLOAD_ORIGIN="https://github.com/hhanmj/EOStage/releases/download/"
DOWNLOAD_URL_TEMPLATE="${DOWNLOAD_ORIGIN}wsl2-rootfs-v{rootfs_version}/eostage-isce3-rootfs-{rootfs_version}-{arch}.tar.gz"
DOWNLOAD_URL="${DOWNLOAD_ORIGIN}wsl2-rootfs-v${ROOTFS_VERSION}/${TAR_BASENAME}.gz"

cat > "${MANIFEST_PATH}" <<EOF
{
  "schema_version": 1,
  "distro_name": "${DISTRO_NAME}",
  "default_user": "${WSL_USER}",
  "work_root_posix": "${WORK_ROOT}",
  "conda_env_dir": "${CONDA_ENV_DIR}",
  "rootfs_version": "${ROOTFS_VERSION}",
  "arch": "${ARCH}",
  "archive_format": "tar.gz",
  "allowed_https_origins": [
    "${DOWNLOAD_ORIGIN}"
  ],
  "download_url_template": "${DOWNLOAD_URL_TEMPLATE}",
  "download_url": "${DOWNLOAD_URL}",
  "compressed_sha256": "${COMPRESSED_SHA256}",
  "uncompressed_tar_sha256": "${UNCOMPRESSED_SHA256}",
  "max_archive_bytes": 6442450944,
  "min_free_disk_gb": 25.0,
  "min_wsl_kernel": "5.15.0",
  "recommended_gpu_wsl_kernel": "5.15.0",
  "expected_packages": {
    "isce3": "${ISCE3_VERSION}",
    "nisar": "${NISAR_VERSION}",
    "compass": "${COMPASS_VERSION}",
    "dolphin": "${DOLPHIN_VERSION}",
    "mintpy": "${MINTPY_VERSION}",
    "snaphu": "${SNAPHU_VERSION}",
    "numpy": "${NUMPY_INSTALLED}",
    "gdal": "${GDAL_VERSION}",
    "h5py": "${H5PY_VERSION}",
    "bwrap": "${BWRAP_INSTALLED}"
  },
  "wsl_conf_policy": {
    "default_user": "${WSL_USER}",
    "automount_enabled": true,
    "automount_options": "metadata,umask=22,fmask=11",
    "interop_enabled": false,
    "append_windows_path": false
  }
}
EOF

echo "Built: ${GZ_PATH}"
echo "compressed_sha256=${COMPRESSED_SHA256}"
echo "uncompressed_tar_sha256=${UNCOMPRESSED_SHA256}"
echo "manifest=${MANIFEST_PATH}"
